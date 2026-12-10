//! Test source window: 640x360 (`--size WxH` for another size, e.g. 2560x1440), 60 fps. A moving bar, a frame counter and a full-white flash for 2 frames every 2 s
//! (frames 0,1 of every 120). Frame numbers come from elapsed QPC time since the window started, so flashes stay
//! exactly periodic even when a frame is late. Later (job 1c) a click sound goes on each flash for A/V sync.
use rift_capture::{qpc_100ns, HiResTimer};
use std::sync::mpsc::Sender;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const CLASS: &str = "RiftTestSrc";
use std::sync::atomic::{AtomicI32, Ordering};
static SIZE_W: AtomicI32 = AtomicI32::new(640);
static SIZE_H: AtomicI32 = AtomicI32::new(360);

/// `--size WxH` (multiples of 2, 320x180 .. 7680x4320): the window's client size; the drawing scales with it.
pub fn set_size(s: &str) -> Result<(), String> {
    let (w, h) = s.split_once(['x', 'X']).and_then(|(w, h)| Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?))).ok_or_else(|| format!("--size {s}: expected WxH like 2560x1440"))?;
    if !(320..=7680).contains(&w) || !(180..=4320).contains(&h) || w % 2 != 0 || h % 2 != 0 {
        return Err(format!("--size {s}: width 320..7680 and height 180..4320, both even"));
    }
    SIZE_W.store(w, Ordering::Relaxed);
    SIZE_H.store(h, Ordering::Relaxed);
    Ok(())
}
const STEP_100NS: i64 = 10_000_000 / 60; // frame number = elapsed / step (integer division of exact QPC time)

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, w, l),
    }
}

#[allow(non_snake_case)]
fn draw(hwnd: HWND, n: i64, secs: f64) {
    let (W, H) = (SIZE_W.load(Ordering::Relaxed), SIZE_H.load(Ordering::Relaxed));
    let sc = (W / 640).max(1); // geometry scales with the window; 640 wide = the original drawing
    unsafe {
        let hdc = GetDC(Some(hwnd));
        let mem = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, W, H);
        let old = SelectObject(mem, bmp.into());
        let flash = n % 120 < 2;
        let bg = if flash { COLORREF(0x00FF_FFFF) } else { COLORREF(0x0028_1E1E) };
        let b = CreateSolidBrush(bg);
        let full = RECT { left: 0, top: 0, right: W, bottom: H };
        FillRect(mem, &full, b);
        let _ = DeleteObject(b.into());
        if !flash {
            let x = ((n * 8 * sc as i64) % (W as i64 - 60 * sc as i64)) as i32;
            let bar = RECT { left: x, top: 150 * sc, right: x + 60 * sc, bottom: 210 * sc };
            let bb = CreateSolidBrush(COLORREF(0x00FF_C800));
            FillRect(mem, &bar, bb);
            let _ = DeleteObject(bb.into());
            // a thin marker that moves every frame so each frame is distinguishable
            let mx = ((n % 64) * 10) as i32 * sc;
            let t = RECT { left: mx, top: 300 * sc, right: mx + 8 * sc, bottom: 330 * sc };
            let tb = CreateSolidBrush(COLORREF(0x0000_FF00));
            FillRect(mem, &t, tb);
            let _ = DeleteObject(tb.into());
        }
        SetBkMode(mem, TRANSPARENT);
        SetTextColor(mem, if flash { COLORREF(0) } else { COLORREF(0x00FF_FFFF) });
        let face = wide("Consolas");
        let font = CreateFontW(
            44 * sc, 0, 0, 0, 700, 0, 0, 0,
            FONT_CHARSET(DEFAULT_CHARSET.0 as u8),
            FONT_OUTPUT_PRECISION(OUT_DEFAULT_PRECIS.0 as u8),
            FONT_CLIP_PRECISION(CLIP_DEFAULT_PRECIS.0 as u8),
            FONT_QUALITY(DEFAULT_QUALITY.0 as u8),
            0,
            PCWSTR(face.as_ptr()),
        );
        let oldf = SelectObject(mem, font.into());
        let text: Vec<u16> = format!("frame {n:6}  t={secs:7.3}s").encode_utf16().collect();
        let _ = TextOutW(mem, 16 * sc, 20 * sc, &text);
        SelectObject(mem, oldf);
        let _ = DeleteObject(font.into());
        let _ = BitBlt(hdc, 0, 0, W, H, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(Some(hwnd), hdc);
    }
}

#[allow(non_snake_case)]
/// Create the window, run it for `seconds`, destroy it. `ready` gets a message once the window exists.
pub fn run_window(seconds: f64, ready: Option<Sender<()>>, click: bool) -> Result<(), String> {
    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let cls = wide(CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let (W, H) = (SIZE_W.load(Ordering::Relaxed), SIZE_H.load(Ordering::Relaxed));
        let at = if W > 800 { 0 } else { 100 }; // a big window starts at the screen's corner
        let title = wide("rift-recorder testsrc");
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_VISIBLE,
            at,
            at,
            W,
            H,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;
        let timer = HiResTimer::new()?;
        let start = qpc_100ns();
        draw(hwnd, 0, 0.0);
        let stop_click = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let click_handle = if click {
            let st = stop_click.clone();
            Some(std::thread::spawn(move || {
                if let Err(e) = click_thread(start, st) {
                    eprintln!("testsrc click: {e}");
                }
            }))
        } else {
            None
        };
        if let Some(r) = ready {
            let _ = r.send(());
        }
        let end = start + (seconds * 1e7) as i64;
        let mut msg = MSG::default();
        'outer: loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'outer;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let now = qpc_100ns();
            if now >= end {
                break;
            }
            let n = (now - start) / STEP_100NS;
            draw(hwnd, n, (now - start) as f64 / 1e7);
            // wake at the start of the next frame
            timer.sleep_until_100ns(start + (n + 1) * STEP_100NS);
        }
        stop_click.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(h) = click_handle {
            let _ = h.join();
        }
        let _ = DestroyWindow(hwnd);
        let _ = UnregisterClassW(PCWSTR(cls.as_ptr()), Some(hinst.into()));
    }
    Ok(())
}

/// Plays a 5 ms 1 kHz burst (-10 dBFS) through the default render device at the QPC instant of every white flash
/// (`start + k * 120 * STEP`, k >= 1; the stream needs ~100 ms to start, so k = 0 is skipped). Each written frame's
/// play time is estimated as write time + (buffer padding + position) / 48 kHz, and the burst starts on the first
/// frame whose estimated play time reaches the flash time. The device's own output latency beyond the buffer is not known here
/// and shows up as a constant in the measured A/V offset.
fn click_thread(start: i64, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    use wasapi::*;
    let w = |s: &str, e: WasapiError| format!("{s}: {e}");
    let _ = initialize_mta();
    let en = DeviceEnumerator::new().map_err(|e| w("enumerator", e))?;
    let dev = en.get_default_device(Direction::Render).map_err(|e| w("default render", e))?;
    let mut client = dev.get_iaudioclient().map_err(|e| w("iaudioclient", e))?;
    let fmt = WaveFormat::new(32, 32, SampleType::Float, 48000, 2, None);
    let (def, _min) = client.get_device_period().map_err(|e| w("period", e))?;
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: def * 5 };
    client.initialize_client(&fmt, Direction::Render, mode, None).map_err(|e| w("init render", e))?;
    let ev = client.set_get_eventhandle().map_err(|e| w("event", e))?;
    let rc = client.get_audiorenderclient().map_err(|e| w("render client", e))?;
    let clock = client.get_audioclock().map_err(|e| w("audioclock", e))?;
    let freq = clock.get_frequency().map_err(|e| w("clock freq", e))? as i128;
    let mut written: i64 = 0; // frames handed to the device so far
    let mut k: i64 = 1; // next flash index
    let mut burst: Option<u32> = None;
    let mut write = |client: &AudioClient, frames: usize| -> Result<(), String> {
        let padding = client.get_current_padding().unwrap_or(0) as i64;
        let now = qpc_100ns();
        // exact: the device clock reports (position, QPC at that position); frame f plays at qpc + (f - position) / 48 kHz.
        // Falls back to write time + buffer padding before the stream runs.
        let clk = clock.get_position().ok().filter(|(pos, q)| *pos > 0 && *q > 0);
        let mut data = Vec::with_capacity(frames * 8);
        for i in 0..frames as i64 {
            let play = match clk {
                Some((pos, q)) => q as i64 + (((written + i) as i128 * 10_000_000 / 48000) - (pos as i128 * 10_000_000 / freq)) as i64,
                None => now + (padding + i) * 10_000_000 / 48000,
            };
            let target = start + k * 120 * STEP_100NS;
            if burst.is_none() && play >= target {
                burst = Some(0);
                k += 1;
            }
            let mut a = 0.0f32;
            if let Some(p) = burst {
                a = 0.316 * (2.0 * std::f32::consts::PI * 1000.0 * p as f32 / 48000.0).sin();
                burst = if p + 1 >= 240 { None } else { Some(p + 1) };
            }
            data.extend_from_slice(&a.to_le_bytes());
            data.extend_from_slice(&a.to_le_bytes());
        }
        written += frames as i64;
        rc.write_to_device(&data, None).map_err(|e| w("write", e))
    };
    let avail = client.get_available_space_in_frames().map_err(|e| w("space", e))? as usize;
    write(&client, avail)?;
    client.start_stream().map_err(|e| w("start render", e))?;
    while !stop.load(Ordering::Relaxed) {
        if ev.wait_for_event(1000).is_err() {
            continue;
        }
        let avail = client.get_available_space_in_frames().map_err(|e| w("space", e))? as usize;
        if avail > 0 {
            write(&client, avail)?;
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

/// `rift-recorder gpuload --seconds N [--mb 512] [--mode copy|clear|both] [--priority 7]`: a second D3D11 process that keeps
/// the GPU busy (no shaders: big CopyResource and ClearRenderTargetView loops over 4096x4096 RGBA-float textures, 256 MB each),
/// to see what the recorder does when something else competes for the GPU. Each pass ends in a one-texel Map so the GPU queue
/// never runs more than one pass ahead. `--priority` is IDXGIDevice::SetGPUThreadPriority (-7..7).
/// Prints passes per second. Test aid only (started by hand or by a test script, never by the app).
pub fn gpu_load(seconds: f64, mb: u32, mode: &str, prio: i32) -> Result<(), String> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    let (dev, ctx) = rift_capture::create_device()?;
    if let Ok(d) = dev.cast::<IDXGIDevice>() {
        let r = unsafe { d.SetGPUThreadPriority(prio) };
        eprintln!("gpuload: SetGPUThreadPriority({prio}) -> {r:?}");
    }
    let n = ((mb / 256).max(1)) as usize;
    let mk = |bind: u32, usage: D3D11_USAGE, cpu: u32, w: u32, h: u32| -> Result<ID3D11Texture2D, String> {
        let d = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: usage,
            BindFlags: bind,
            CPUAccessFlags: cpu,
            MiscFlags: 0,
        };
        let mut t: Option<ID3D11Texture2D> = None;
        unsafe { dev.CreateTexture2D(&d, None, Some(&mut t)) }.map_err(|e| format!("CreateTexture2D: {e}"))?;
        t.ok_or_else(|| "CreateTexture2D: none".to_string())
    };
    let mut a = Vec::new();
    let mut b = Vec::new();
    for _ in 0..n {
        a.push(mk(D3D11_BIND_RENDER_TARGET.0 as u32, D3D11_USAGE_DEFAULT, 0, 4096, 4096)?);
        b.push(mk(D3D11_BIND_RENDER_TARGET.0 as u32, D3D11_USAGE_DEFAULT, 0, 4096, 4096)?);
    }
    let mut rtvs = Vec::new();
    for t in &a {
        let mut r: Option<ID3D11RenderTargetView> = None;
        unsafe { dev.CreateRenderTargetView(t, None, Some(&mut r)) }.map_err(|e| format!("CreateRenderTargetView: {e}"))?;
        rtvs.push(r.ok_or("rtv none")?);
    }
    let stage = mk(0, D3D11_USAGE_STAGING, D3D11_CPU_ACCESS_READ.0 as u32, 1, 1)?;
    let (copy, clear) = (mode == "copy" || mode == "both", mode == "clear" || mode == "both");
    let t0 = std::time::Instant::now();
    let (mut passes, mut last, mut last_t) = (0u64, 0u64, std::time::Instant::now());
    let mut hue = 0.0f32;
    while t0.elapsed().as_secs_f64() < seconds {
        unsafe {
            for i in 0..n {
                if copy {
                    ctx.CopyResource(&b[i], &a[i]);
                    ctx.CopyResource(&a[i], &b[i]);
                }
                if clear {
                    hue = (hue + 0.01) % 1.0;
                    ctx.ClearRenderTargetView(&rtvs[i], &[hue, 0.5, 1.0 - hue, 1.0]);
                }
            }
            ctx.CopySubresourceRegion(&stage, 0, 0, 0, 0, &a[0], 0, Some(&D3D11_BOX { left: 0, top: 0, front: 0, right: 1, bottom: 1, back: 1 }));
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            if ctx.Map(&stage, 0, D3D11_MAP_READ, 0, Some(&mut m)).is_ok() {
                ctx.Unmap(&stage, 0);
            }
        }
        passes += 1;
        if last_t.elapsed().as_secs() >= 5 {
            eprintln!("gpuload: {:.1} passes/s ({} textures x 2 x 256 MB, mode {mode})", (passes - last) as f64 / last_t.elapsed().as_secs_f64(), n);
            last = passes;
            last_t = std::time::Instant::now();
        }
    }
    eprintln!("gpuload: done, {passes} passes in {:.1} s", t0.elapsed().as_secs_f64());
    Ok(())
}
