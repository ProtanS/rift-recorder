//! rift-capture: Windows.Graphics.Capture of a window into one "latest frame" D3D11 texture, plus QPC / timer helpers.
//! Everything here is Windows-only; on other targets the crate is empty so `cargo check --workspace` works.
#![cfg(windows)]

/// WGC GraphicsCaptureSession.MinUpdateInterval in 100 ns units (4 ms); see the comment at its use.
pub const MIN_UPDATE_INTERVAL_100NS: i64 = 40_000;

/// Keep the process-wide COM MTA alive for the life of the process (once). Without it, when the thread whose MTA
/// loaded GraphicsCapture.dll ends, the DLL unloads and the NEXT capture in the same process crashes with an access
/// violation inside it (found by phase 2 in the long-lived app, 2026-11-30, commit 0bef8e0). The app also calls
/// CoIncrementMTAUsage at startup; the count is cumulative, so calling it here too is harmless.
fn keep_mta_alive() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if let Err(e) = unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() } {
            eprintln!("rift-capture: CoIncrementMTAUsage failed: {e}");
        }
    });
}

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use windows::core::{Interface, IInspectable, PCWSTR};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind, GraphicsCaptureItem,
    GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HANDLE, HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessTimes,
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
    TIMER_ALL_ACCESS,
};
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

pub use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D};
pub use windows::Win32::Foundation::HWND as Hwnd;

pub type Res<T> = Result<T, String>;

pub mod scale;
pub use scale::Scaler;

/// WinRT objects obtained from a free-threaded pool are agile in practice; the windows crate just doesn't mark
/// IDirect3DDevice Send. Used only for the device clone the FrameArrived handler needs for Recreate.
struct SendBox<T>(T);
unsafe impl<T> Send for SendBox<T> {}
impl<T> SendBox<T> {
    fn get(&self) -> &T {
        &self.0
    }
}

pub fn ctx<T>(step: &str, r: windows::core::Result<T>) -> Res<T> {
    r.map_err(|e| format!("{step}: 0x{:08X} {}", e.code().0 as u32, e.message()))
}

// ---------------------------------------------------------------- time
pub fn qpc_freq() -> i64 {
    let mut f = 0i64;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut f);
    }
    f.max(1)
}
pub fn qpc_raw() -> i64 {
    let mut c = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
    }
    c
}
/// QPC in 100 ns units (the unit of WGC SystemRelativeTime and WASAPI timestamps).
pub fn qpc_100ns() -> i64 {
    (qpc_raw() as i128 * 10_000_000 / qpc_freq() as i128) as i64
}

/// (CPU seconds used by this process so far (kernel + user, all threads), working set in bytes).
pub fn proc_stats() -> (f64, u64) {
    unsafe {
        let h = GetCurrentProcess();
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let ft = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e7;
        let cpu = if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).is_ok() { ft(&k) + ft(&u) } else { 0.0 };
        let mut m = PROCESS_MEMORY_COUNTERS::default();
        let ws = if K32GetProcessMemoryInfo(h, &mut m, std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32).as_bool() {
            m.WorkingSetSize as u64
        } else {
            0
        };
        (cpu, ws)
    }
}

/// High-resolution waitable timer for the 60 Hz loops (plain Sleep is ~15 ms granular).
pub struct HiResTimer(HANDLE);
unsafe impl Send for HiResTimer {}
impl HiResTimer {
    pub fn new() -> Res<HiResTimer> {
        let h = ctx("CreateWaitableTimerExW", unsafe {
            CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
        })?;
        Ok(HiResTimer(h))
    }
    /// Sleep until the QPC (100 ns) time `target`; returns immediately if it already passed.
    pub fn sleep_until_100ns(&self, target: i64) {
        loop {
            let now = qpc_100ns();
            if target <= now {
                return;
            }
            let due = -(target - now); // negative = relative, in 100 ns
            unsafe {
                if SetWaitableTimer(self.0, &due, 0, None, None, false).is_ok() {
                    WaitForSingleObject(self.0, 2000);
                } else {
                    return;
                }
            }
        }
    }
}

// ---------------------------------------------------------------- device
pub fn create_device() -> Res<(ID3D11Device, ID3D11DeviceContext)> {
    let mut dev: Option<ID3D11Device> = None;
    let mut dctx: Option<ID3D11DeviceContext> = None;
    ctx("D3D11CreateDevice", unsafe {
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut dctx),
        )
    })?;
    let dev = dev.ok_or("D3D11CreateDevice: no device")?;
    let dctx = dctx.ok_or("D3D11CreateDevice: no context")?;
    // the WGC callback thread and the encode thread share the immediate context
    let mt: ID3D11Multithread = ctx("cast ID3D11Multithread", dctx.cast())?;
    unsafe {
        let _ = mt.SetMultithreadProtected(true);
    }
    Ok((dev, dctx))
}

pub fn find_window_by_class(class: &str) -> Option<HWND> {
    let w: Vec<u16> = class.encode_utf16().chain(std::iter::once(0)).collect();
    let h = unsafe { FindWindowW(PCWSTR(w.as_ptr()), PCWSTR::null()) }.ok()?;
    if h.0.is_null() {
        None
    } else {
        Some(h)
    }
}

/// The main window of a process: the largest visible top-level window it owns (no owner window, not a tool window).
/// For a game whose window class is shared with other apps (Fortnite's "UnrealWindow"), where FindWindow by class is no use.
pub fn find_window_of_pid(pid: u32) -> Option<HWND> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindow, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER};
    struct Search {
        pid: u32,
        best: Option<(i64, HWND)>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let s = &mut *(lparam.0 as *mut Search);
        let mut p = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut p));
        if p == s.pid && IsWindowVisible(hwnd).as_bool() && GetWindow(hwnd, GW_OWNER).map_or(true, |o| o.0.is_null()) {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() {
                let area = (r.right - r.left).max(0) as i64 * (r.bottom - r.top).max(0) as i64;
                if area > 0 && s.best.map_or(true, |(a, _)| area > a) {
                    s.best = Some((area, hwnd));
                }
            }
        }
        BOOL(1)
    }
    let mut s = Search { pid, best: None };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut s as *mut _ as isize));
    }
    s.best.map(|(_, h)| h)
}

// ---------------------------------------------------------------- capture
#[derive(Default)]
pub struct Shared {
    /// Number of frames copied into `latest` so far (the encode loop compares it with the last value it saw).
    pub seq: AtomicU64,
    /// SystemRelativeTime (QPC, 100 ns) of the newest frame.
    pub qpc: AtomicI64,
    pub resizes: AtomicU64,
    pub content_w: AtomicU64,
    pub content_h: AtomicU64,
    /// (QPC 100 ns, new content width, height) for every content-size change.
    pub resize_log: Mutex<Vec<(i64, i32, i32)>>,
}

pub struct Capture {
    /// Fixed-size BGRA texture holding the newest captured frame (size = the encoder size).
    pub latest: ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
    pub shared: Arc<Shared>,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    token: i64,
    /// Item size when capture started (before rounding to even), and whether MinUpdateInterval (MIN_UPDATE_INTERVAL_100NS) was accepted.
    pub item_size: (i32, i32),
    pub min_update_interval_ok: bool,
}

fn make_texture(dev: &ID3D11Device, w: u32, h: u32) -> Res<ID3D11Texture2D> {
    let d = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut t: Option<ID3D11Texture2D> = None;
    ctx("CreateTexture2D", unsafe { dev.CreateTexture2D(&d, None, Some(&mut t)) })?;
    t.ok_or_else(|| "CreateTexture2D: no texture".to_string())
}

/// Texture factory for the encoder pool, same format/flags as `latest`.
pub fn create_bgra_texture(dev: &ID3D11Device, w: u32, h: u32) -> Res<ID3D11Texture2D> {
    make_texture(dev, w, h)
}

fn clear_black(dev: &ID3D11Device, dctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> Res<()> {
    let mut rtv: Option<ID3D11RenderTargetView> = None;
    ctx("CreateRenderTargetView", unsafe { dev.CreateRenderTargetView(tex, None, Some(&mut rtv)) })?;
    let rtv = rtv.ok_or("no RTV")?;
    unsafe { dctx.ClearRenderTargetView(&rtv, &[0.0, 0.0, 0.0, 1.0]) };
    Ok(())
}

/// Current size of the window as WGC sees it (a minimised window is 0x0 or tiny).
pub fn window_item_size(hwnd: HWND) -> Res<(i32, i32)> {
    let interop = ctx("factory IGraphicsCaptureItemInterop", windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>())?;
    let item: GraphicsCaptureItem = ctx("CreateForWindow", unsafe { interop.CreateForWindow(hwnd) })?;
    let s = ctx("item.Size", item.Size())?;
    Ok((s.Width, s.Height))
}

impl Capture {
    /// Start capturing `hwnd`. The encoder size is the window's size right now, rounded down to even numbers.
    pub fn start(dev: &ID3D11Device, dctx: &ID3D11DeviceContext, hwnd: HWND) -> Res<Capture> {
        Capture::start_with(dev, dctx, hwnd, true)
    }

    /// `cursor`: draw the mouse cursor into the frames (WGC `IsCursorCaptureEnabled`; settings `video.captureCursor`).
    /// Before 2026-12-03 this was hard-coded off, which is why recordings had no cursor.
    pub fn start_with(dev: &ID3D11Device, dctx: &ID3D11DeviceContext, hwnd: HWND, cursor: bool) -> Res<Capture> {
        keep_mta_alive();
        let dxgi: IDXGIDevice = ctx("cast IDXGIDevice", dev.cast())?;
        let winrt_dev: IDirect3DDevice = ctx(
            "CreateDirect3D11DeviceFromDXGIDevice",
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.and_then(|i| i.cast()),
        )?;
        let interop = ctx(
            "factory IGraphicsCaptureItemInterop",
            windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>(),
        )?;
        let item: GraphicsCaptureItem = ctx("CreateForWindow", unsafe { interop.CreateForWindow(hwnd) })?;
        let size = ctx("item.Size", item.Size())?;
        if size.Width < 64 || size.Height < 64 {
            return Err(format!("window item size {}x{} is too small (minimised?)", size.Width, size.Height));
        }
        let (w, h) = ((size.Width as u32) & !1, (size.Height as u32) & !1);

        // Borderless capture (no yellow border); failures are not fatal.
        let _ = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless).and_then(|op| op.join());

        let fmt = DirectXPixelFormat::B8G8R8A8UIntNormalized;
        let pool = ctx("CreateFreeThreaded", Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_dev, fmt, 3, size))?;
        let session = ctx("CreateCaptureSession", pool.CreateCaptureSession(&item))?;
        let _ = session.SetIsBorderRequired(false);
        // the property exists from Windows 10 2004; on older builds the call fails and WGC keeps its default (cursor drawn)
        let _ = session.SetIsCursorCaptureEnabled(cursor);
        // at most one frame per 16 ms: no point copying 100-240 game frames/s into `latest` when we encode 60 (Windows 11 22H2+)
        // 4 ms: WGC delivers on DWM vblank steps (6.06 ms on the 165 Hz monitor). Measured 2026-11-30 on League in a
        // Practice Tool game (rift-recorder.html#capture-rate): 16 ms waited 3 vblanks = 55 frames/s and 8.7% of the
        // 60 Hz ticks repeated a frame; 8.33 ms = 83/s but still 8.7% repeats in the real recorder (the frame copy waits
        // behind the encoder's submit for up to ~9 ms, so 12 ms spacing leaves gaps); 4 ms = every vblank (151/s), 1.4%
        // repeats, ~5% of one core, GPU about +1-2 points for the extra copies.
        let min_update_interval_ok = session.SetMinUpdateInterval(TimeSpan { Duration: MIN_UPDATE_INTERVAL_100NS }).is_ok();

        let latest = make_texture(dev, w, h)?;
        clear_black(dev, dctx, &latest)?;
        let shared = Arc::new(Shared::default());
        shared.content_w.store(size.Width as u64, Ordering::Relaxed);
        shared.content_h.store(size.Height as u64, Ordering::Relaxed);

        let (d2, c2, l2, s2, w2) = (dev.clone(), dctx.clone(), latest.clone(), shared.clone(), SendBox(winrt_dev.clone()));
        let cur = Mutex::new(size);
        let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |sender, _| {
            let Some(pool) = sender.as_ref() else { return Ok(()) };
            // take everything queued, keep the newest
            let mut newest = None;
            while let Ok(f) = pool.TryGetNextFrame() {
                newest = Some(f);
            }
            let Some(frame) = newest else { return Ok(()) };
            let cs = frame.ContentSize()?;
            {
                let mut c = cur.lock().unwrap();
                if cs.Width != c.Width || cs.Height != c.Height {
                    // content size changed: new pool size, encoder size stays; old content is cleared
                    let _ = pool.Recreate(w2.get(), fmt, 3, SizeInt32 { Width: cs.Width, Height: cs.Height });
                    let _ = clear_black(&d2, &c2, &l2);
                    s2.resizes.fetch_add(1, Ordering::Relaxed);
                    if let Ok(mut l) = s2.resize_log.lock() {
                        if l.len() < 200 {
                            l.push((qpc_100ns(), cs.Width, cs.Height));
                        }
                    }
                    s2.content_w.store(cs.Width as u64, Ordering::Relaxed);
                    s2.content_h.store(cs.Height as u64, Ordering::Relaxed);
                    *c = cs;
                }
            }
            let surf = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surf.cast()?;
            let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let mut td = D3D11_TEXTURE2D_DESC::default();
            unsafe { tex.GetDesc(&mut td) };
            let cw = (cs.Width as u32).min(td.Width).min(w);
            let ch = (cs.Height as u32).min(td.Height).min(h);
            let b = D3D11_BOX { left: 0, top: 0, front: 0, right: cw, bottom: ch, back: 1 };
            unsafe { c2.CopySubresourceRegion(&l2, 0, 0, 0, 0, &tex, 0, Some(&b)) };
            s2.qpc.store(frame.SystemRelativeTime()?.Duration, Ordering::Relaxed);
            s2.seq.fetch_add(1, Ordering::Release);
            Ok(())
        });
        let token = ctx("FrameArrived", pool.FrameArrived(&handler))?;
        ctx("StartCapture", session.StartCapture())?;
        Ok(Capture { latest, width: w, height: h, shared, pool, session, token, item_size: (size.Width, size.Height), min_update_interval_ok })
    }

    pub fn stop(self) {
        let _ = self.pool.RemoveFrameArrived(self.token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
