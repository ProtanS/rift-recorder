//! d3d-testsrc: a real D3D11 flip-model swapchain window (class "RiftTestD3D", 640x360, vsync on, presents every vblank)
//! plus a click on the default render device, for measuring A/V offset without the GDI test window's draw delay.
//!   d3d-testsrc --seconds N --out LOG.jsonl
//! Every 2.000 s (first flash at +2 s) the window goes fully white for 60 ms and a 5 ms 1 kHz click (-10 dBFS) is played
//! through WASAPI shared mode. The planned instant P_k is the first predicted vblank >= start + k*2 s (vblank grid from
//! DXGI GetFrameStatistics); it is fixed ~150 ms ahead, the click is scheduled against the audio clock
//! (IAudioClock position + QPC), and the first white frame is presented ~25 ms before P_k.
//! Frame area: 24 bit squares of the frame number (top left), a moving bar, a marker; bottom-right 60x60 stays dark
//! except in the flash (use `wgc-rate --luma 590,310,30,30`).
//! --resize-from S --resize-steps N --resize-every SEC: from S seconds on, every SEC seconds SetWindowPos the window alternately to
//! 800x450 / 640x360 (N steps) and ResizeBuffers; each step is logged as a `resize` line (QPC). Default: no resizing.
//! LOG.jsonl: one `header` line (start QPC, audio stream latency, device period, refresh period, ...), one `flash` line per
//! flash (planned_qpc, present_call_qpc, present_count, display_qpc = DXGI SyncQPCTime of that frame, click_play_est_qpc,
//! click_write_qpc) and a `summary`. All QPC values are 100 ns units (same clock as WGC SystemRelativeTime and WASAPI stamps).
//! Windows only. Docs: rift-recorder.html#build
#[cfg(not(windows))]
fn main() {
    eprintln!("d3d-testsrc is Windows only");
}

#[cfg(windows)]
fn main() {
    if let Err(e) = src::run() {
        eprintln!("d3d-testsrc failed: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod src {
    use rift_capture::*;
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    use std::sync::{Arc, Mutex};
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::Win32::Graphics::Dxgi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;

    const CLASS: &str = "RiftTestD3D";
    const W: usize = 640;
    const H: usize = 360;

    fn arg(name: &str) -> Option<String> {
        let a: Vec<String> = std::env::args().collect();
        a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).cloned()
    }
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

    fn fill(buf: &mut [u32], bw: usize, bh: usize, x0: usize, y0: usize, w: usize, h: usize, c: u32) {
        for y in y0..(y0 + h).min(bh) {
            for x in x0..(x0 + w).min(bw) {
                buf[y * bw + x] = c;
            }
        }
    }
    fn draw(buf: &mut [u32], bw: usize, bh: usize, n: u64, flash: bool) {
        if flash {
            buf.iter_mut().for_each(|p| *p = 0xFFFF_FFFF);
            return;
        }
        buf.iter_mut().for_each(|p| *p = 0xFF1E_1E28);
        for b in 0..24 {
            let on = (n >> b) & 1 == 1;
            fill(buf, bw, bh, 8 + b * 26, 10, 22, 22, if on { 0xFFFF_FFFF } else { 0xFF00_0000 });
        }
        let x = ((n * 8) % (bw as u64 - 60)) as usize;
        fill(buf, bw, bh, x, 150, 60, 60, 0xFF00_C8FF);
        fill(buf, bw, bh, ((n % 32) * 10) as usize, 300, 8, 30, 0xFF00_FF00);
    }

    #[derive(Clone, Default, Debug)]
    struct Click {
        planned: i64,
        play_est: i64,
        write_qpc: i64,
    }

    struct Latency {
        stream_hns: i64,
        period_def_hns: i64,
        period_min_hns: i64,
        buffer_frames: u32,
        device: String,
    }

    pub fn run() -> Result<(), String> {
        let seconds: f64 = arg("--seconds").and_then(|s| s.parse().ok()).unwrap_or(30.0);
        let out = arg("--out").ok_or("--out LOG required")?;
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let cls = wide(CLASS);
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: PCWSTR(cls.as_ptr()), hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(), ..Default::default() };
            RegisterClassW(&wc);
            let title = wide("rift-recorder d3d-testsrc");
            let hwnd = CreateWindowExW(WS_EX_APPWINDOW, PCWSTR(cls.as_ptr()), PCWSTR(title.as_ptr()), WS_POPUP | WS_VISIBLE, 100, 100, W as i32, H as i32, None, None, Some(hinst.into()), None)
                .map_err(|e| format!("CreateWindowExW: {e}"))?;

            let (dev, dctx) = create_device()?;
            let dxgi_dev: IDXGIDevice1 = ctx("IDXGIDevice1", dev.cast())?;
            let _ = dxgi_dev.SetMaximumFrameLatency(1);
            let adapter = ctx("GetAdapter", dxgi_dev.GetAdapter())?;
            let factory: IDXGIFactory2 = ctx("GetParent factory", adapter.GetParent())?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: W as u32,
                Height: H as u32,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            let swap = ctx("CreateSwapChainForHwnd", factory.CreateSwapChainForHwnd(&dev, hwnd, &desc, None, None))?;
            let src_tex = create_bgra_texture(&dev, W as u32, H as u32)?;
            let mut buf = vec![0u32; W * H];
            let (mut cw, mut ch) = (W, H);
            let mut src_tex = src_tex;
            let rz_from: f64 = arg("--resize-from").and_then(|v| v.parse().ok()).unwrap_or(-1.0);
            let rz_steps: i64 = arg("--resize-steps").and_then(|v| v.parse().ok()).unwrap_or(0);
            let rz_every: f64 = arg("--resize-every").and_then(|v| v.parse().ok()).unwrap_or(1.3);
            let mut rz_done: i64 = 0;
            let mut rz_log: Vec<(i64, usize, usize)> = Vec::new();

            // audio click thread
            let planned = Arc::new(AtomicI64::new(0));
            let clicks: Arc<Mutex<Vec<Click>>> = Arc::new(Mutex::new(Vec::new()));
            let lat: Arc<Mutex<Option<Latency>>> = Arc::new(Mutex::new(None));
            let stop = Arc::new(AtomicBool::new(false));
            let (p2, c2, l2, s2) = (planned.clone(), clicks.clone(), lat.clone(), stop.clone());
            let ah = std::thread::spawn(move || click_thread(p2, c2, l2, s2));

            // wait for the audio stream to be up (header needs its latency); the window already shows frames meanwhile
            let mut stats: Vec<(u32, i64, u32)> = Vec::new(); // (PresentCount, SyncQPC 100ns, SyncRefreshCount)
            let start = qpc_100ns();
            let end = start + (seconds * 1e7) as i64;
            let mut n: u64 = 0;
            let mut k: i64 = 1;
            let mut flash_planned: i64 = 0; // P_k of the flash being prepared
            let mut flash_on_at: i64 = 0;
            let mut flash_end: i64 = 0;
            struct Fl { planned: i64, call_qpc: i64, count: u32 }
            let mut flashes: Vec<Fl> = Vec::new();
            let mut cur_fl: Option<usize> = None;
            let mut msg = MSG::default();
            let mut period: f64 = 0.0; // vblank period, 100 ns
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
                // prepare flash k: fix P_k 150 ms ahead, once audio is running and the vblank grid is known
                let t_k = start + k * 20_000_000;
                if flash_planned == 0 && now >= t_k - 1_500_000 && now < t_k + 5_000_000 && stats.len() > 20 && lat.lock().unwrap().is_some() {
                    let (_, s, r) = *stats.last().unwrap();
                    let (_, s0, r0) = stats[stats.len() - 20];
                    if r > r0 {
                        period = (s - s0) as f64 / (r - r0) as f64;
                        let m = ((t_k - s) as f64 / period).ceil().max(1.0);
                        flash_planned = s + (m * period) as i64;
                        flash_on_at = flash_planned - 250_000;
                        flash_end = flash_on_at + 600_000;
                        planned.store(flash_planned, Ordering::SeqCst);
                    }
                }
                let flash = flash_planned != 0 && now >= flash_on_at && now < flash_end;
                if rz_from >= 0.0 && rz_done < rz_steps && (now - start) as f64 / 1e7 >= rz_from + rz_done as f64 * rz_every {
                    let (nw, nh) = if rz_done % 2 == 0 { (800usize, 450usize) } else { (W, H) };
                    rz_done += 1;
                    let _ = SetWindowPos(hwnd, None, 100, 100, nw as i32, nh as i32, SWP_NOZORDER | SWP_NOACTIVATE);
                    ctx("ResizeBuffers", swap.ResizeBuffers(0, nw as u32, nh as u32, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0)))?;
                    src_tex = create_bgra_texture(&dev, nw as u32, nh as u32)?;
                    buf = vec![0u32; nw * nh];
                    cw = nw;
                    ch = nh;
                    rz_log.push((qpc_100ns(), nw, nh));
                }
                draw(&mut buf, cw, ch, n, flash);
                dctx.UpdateSubresource(&src_tex, 0, None, buf.as_ptr() as *const _, (cw * 4) as u32, 0);
                let bb: ID3D11Texture2D = ctx("GetBuffer", swap.GetBuffer(0))?;
                dctx.CopyResource(&bb, &src_tex);
                let call = qpc_100ns();
                let hr = swap.Present(1, DXGI_PRESENT(0));
                if hr.is_err() {
                    return Err(format!("Present: 0x{:08X}", hr.0 as u32));
                }
                let cnt = swap.GetLastPresentCount().unwrap_or(0);
                if flash {
                    if cur_fl.is_none() {
                        flashes.push(Fl { planned: flash_planned, call_qpc: call, count: cnt });
                        cur_fl = Some(flashes.len() - 1);
                    }
                } else if cur_fl.is_some() && now >= flash_end {
                    cur_fl = None;
                    flash_planned = 0;
                    k += 1;
                }
                let mut fs = DXGI_FRAME_STATISTICS::default();
                if swap.GetFrameStatistics(&mut fs).is_ok() && fs.SyncQPCTime != 0 {
                    let q = (fs.SyncQPCTime as i128 * 10_000_000 / qpc_freq() as i128) as i64;
                    if stats.last().map(|l| l.1 != q).unwrap_or(true) {
                        stats.push((fs.PresentCount, q, fs.SyncRefreshCount));
                    }
                }
                n += 1;
            }
            let frames = n;
            stop.store(true, Ordering::SeqCst);
            let _ = ah.join();
            let _ = DestroyWindow(hwnd);

            // log
            use std::fmt::Write as _;
            let mut s = String::new();
            let l = lat.lock().unwrap();
            let l = l.as_ref();
            let _ = writeln!(s, "{{\"type\":\"header\",\"start_qpc_100ns\":{},\"seconds\":{},\"frames\":{},\"vblank_period_ms\":{:.4},\"audio_device\":{:?},\"stream_latency_hns\":{},\"device_period_default_hns\":{},\"device_period_min_hns\":{},\"audio_buffer_frames\":{}}}",
                start, seconds, frames, period / 1e4, l.map(|x| x.device.clone()).unwrap_or_default(), l.map(|x| x.stream_hns).unwrap_or(-1),
                l.map(|x| x.period_def_hns).unwrap_or(-1), l.map(|x| x.period_min_hns).unwrap_or(-1), l.map(|x| x.buffer_frames).unwrap_or(0));
            let cl = clicks.lock().unwrap();
            for (i, f) in flashes.iter().enumerate() {
                // display time of the flash frame: first stats record with PresentCount >= the flash's count
                let d = stats.iter().find(|r| r.0 >= f.count);
                let c = cl.iter().find(|c| (c.planned - f.planned).abs() < 10);
                let _ = writeln!(s, "{{\"type\":\"flash\",\"k\":{},\"planned_qpc\":{},\"present_call_qpc\":{},\"present_count\":{},\"display_qpc\":{},\"display_present_count\":{},\"click_play_est_qpc\":{},\"click_write_qpc\":{}}}",
                    i + 1, f.planned, f.call_qpc, f.count, d.map(|r| r.1).unwrap_or(0), d.map(|r| r.0).unwrap_or(0),
                    c.map(|c| c.play_est).unwrap_or(0), c.map(|c| c.write_qpc).unwrap_or(0));
            }
            for (q, w, h) in &rz_log {
                let _ = writeln!(s, "{{\"type\":\"resize\",\"qpc\":{},\"w\":{},\"h\":{}}}", q, w, h);
            }
            let _ = writeln!(s, "{{\"type\":\"summary\",\"flashes\":{},\"clicks\":{}}}", flashes.len(), cl.len());
            std::fs::write(&out, &s).map_err(|e| e.to_string())?;
            print!("{s}");
        }
        Ok(())
    }

    /// Plays the 5 ms click at the instant stored in `planned` (QPC 100 ns, set ~150 ms ahead), positioned with the audio
    /// clock: frame f plays at QPC_pos + (f - position)/48 kHz (IAudioClock::GetPosition = position + the QPC when it was read).
    fn click_thread(planned: Arc<AtomicI64>, clicks: Arc<Mutex<Vec<Click>>>, lat: Arc<Mutex<Option<Latency>>>, stop: Arc<AtomicBool>) -> Result<(), String> {
        use wasapi::*;
        let w = |s: &str, e: WasapiError| format!("{s}: {e}");
        let _ = initialize_mta();
        let en = DeviceEnumerator::new().map_err(|e| w("enumerator", e))?;
        let dev = en.get_default_device(Direction::Render).map_err(|e| w("default render", e))?;
        let mut client = dev.get_iaudioclient().map_err(|e| w("iaudioclient", e))?;
        let fmt = WaveFormat::new(32, 32, SampleType::Float, 48000, 2, None);
        let (def, min) = client.get_device_period().map_err(|e| w("period", e))?;
        let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: def * 5 };
        client.initialize_client(&fmt, Direction::Render, mode, None).map_err(|e| w("init render", e))?;
        let ev = client.set_get_eventhandle().map_err(|e| w("event", e))?;
        let rc = client.get_audiorenderclient().map_err(|e| w("render client", e))?;
        let clock = client.get_audioclock().map_err(|e| w("audioclock", e))?;
        let freq = clock.get_frequency().map_err(|e| w("clock freq", e))? as i128;
        let sl = client.get_stream_latency().unwrap_or(-1);
        let bs = client.get_buffer_size().unwrap_or(0);
        *lat.lock().unwrap() = Some(Latency { stream_hns: sl, period_def_hns: def, period_min_hns: min, buffer_frames: bs, device: dev.get_friendlyname().unwrap_or_default() });
        let mut written: i64 = 0;
        let mut burst: Option<u32> = None;
        let mut cur = Click::default();
        let mut write = |client: &AudioClient, frames: usize| -> Result<(), String> {
            let padding = client.get_current_padding().unwrap_or(0) as i64;
            let now = qpc_100ns();
            let clk = clock.get_position().ok().filter(|(pos, q)| *pos > 0 && *q > 0);
            let mut data = Vec::with_capacity(frames * 8);
            for i in 0..frames as i64 {
                let play = match clk {
                    Some((pos, q)) => q as i64 + (((written + i) as i128 * 10_000_000 / 48000) - (pos as i128 * 10_000_000 / freq)) as i64,
                    None => now + (padding + i) * 10_000_000 / 48000,
                };
                let target = planned.load(Ordering::SeqCst);
                if burst.is_none() && target != 0 && play >= target {
                    burst = Some(0);
                    cur = Click { planned: target, play_est: play, write_qpc: now };
                    planned.store(0, Ordering::SeqCst);
                }
                let mut a = 0.0f32;
                if let Some(p) = burst {
                    a = 0.316 * (2.0 * std::f32::consts::PI * 1000.0 * p as f32 / 48000.0).sin();
                    if p + 1 >= 240 {
                        burst = None;
                        clicks.lock().unwrap().push(cur.clone());
                    } else {
                        burst = Some(p + 1);
                    }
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
}
