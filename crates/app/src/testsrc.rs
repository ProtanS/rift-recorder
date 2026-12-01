//! Test source window: 640x360, 60 fps. A moving bar, a frame counter and a full-white flash for 2 frames every 2 s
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
const W: i32 = 640;
const H: i32 = 360;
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

fn draw(hwnd: HWND, n: i64, secs: f64) {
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
            let x = ((n * 8) % (W as i64 - 60)) as i32;
            let bar = RECT { left: x, top: 150, right: x + 60, bottom: 210 };
            let bb = CreateSolidBrush(COLORREF(0x00FF_C800));
            FillRect(mem, &bar, bb);
            let _ = DeleteObject(bb.into());
            // a thin marker that moves every frame so each frame is distinguishable
            let mx = ((n % 64) * 10) as i32;
            let t = RECT { left: mx, top: 300, right: mx + 8, bottom: 330 };
            let tb = CreateSolidBrush(COLORREF(0x0000_FF00));
            FillRect(mem, &t, tb);
            let _ = DeleteObject(tb.into());
        }
        SetBkMode(mem, TRANSPARENT);
        SetTextColor(mem, if flash { COLORREF(0) } else { COLORREF(0x00FF_FFFF) });
        let face = wide("Consolas");
        let font = CreateFontW(
            44, 0, 0, 0, 700, 0, 0, 0,
            FONT_CHARSET(DEFAULT_CHARSET.0 as u8),
            FONT_OUTPUT_PRECISION(OUT_DEFAULT_PRECIS.0 as u8),
            FONT_CLIP_PRECISION(CLIP_DEFAULT_PRECIS.0 as u8),
            FONT_QUALITY(DEFAULT_QUALITY.0 as u8),
            0,
            PCWSTR(face.as_ptr()),
        );
        let oldf = SelectObject(mem, font.into());
        let text: Vec<u16> = format!("frame {n:6}  t={secs:7.3}s").encode_utf16().collect();
        let _ = TextOutW(mem, 16, 20, &text);
        SelectObject(mem, oldf);
        let _ = DeleteObject(font.into());
        let _ = BitBlt(hdc, 0, 0, W, H, Some(mem), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(Some(hwnd), hdc);
    }
}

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
        let title = wide("rift-recorder testsrc");
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_VISIBLE,
            100,
            100,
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
