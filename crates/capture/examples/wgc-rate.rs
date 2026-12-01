//! wgc-rate: measures how many frames Windows.Graphics.Capture really delivers, with no encoder involved.
//!   wgc-rate (--class CLS | --monitor-of CLS) --seconds N [--min-interval-ms 0|1|16|none] [--buffers 2|3|4]
//!            [--luma x,y,w,h] [--wait S] --out CSV
//! --class CLS       capture the top-level window of that class (CreateForWindow), as the recorder does
//! --monitor-of CLS  capture the whole monitor that window is on (CreateForMonitor)
//! --min-interval-ms SetMinUpdateInterval in ms, fractional ok (8.3 = 83000 x 100 ns; default 16 like the recorder; `none` = never call it;
//!                   note robmikh/Win32CaptureSample#82: values < 1 ms act like the default)
//! --buffers         frame pool size (default 2, free-threaded pool)
//! --luma x,y,w,h    also record the mean luma (0-255) of that box of the captured frame (copy of just the box to a tiny
//!                   staging texture + Map; a test tool, it stalls the callback a little)
//! --wait S          wait up to S seconds (default 30) for the window to exist
//! CSV columns: idx,cb,qpc_now_100ns,sysrel_100ns,w,h,fg,luma   (one row per delivered frame; cb = callback number, so
//! several rows with the same cb = frames drained in one callback). The summary JSON goes to stdout and CSV.summary.json.
//! Windows only. Docs: rift-recorder.html#build
#[cfg(not(windows))]
fn main() {
    eprintln!("wgc-rate is Windows only");
}

#[cfg(windows)]
fn main() {
    if let Err(e) = rate::run() {
        eprintln!("wgc-rate failed: {e}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod rate {
    use rift_capture::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use windows::core::{IInspectable, Interface};
    use windows::Foundation::{TimeSpan, TypedEventHandler};
    use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind, GraphicsCaptureItem};
    use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
    use windows::Graphics::DirectX::DirectXPixelFormat;
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    fn arg(name: &str) -> Option<String> {
        let a: Vec<String> = std::env::args().collect();
        a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).cloned()
    }

    struct Row {
        cb: u64,
        now: i64,
        sys: i64,
        w: i32,
        h: i32,
        fg: bool,
        luma: f64,
    }

    pub fn run() -> Result<(), String> {
        let seconds: f64 = arg("--seconds").and_then(|s| s.parse().ok()).unwrap_or(15.0);
        let out = arg("--out").ok_or("--out CSV required")?;
        let buffers: i32 = arg("--buffers").and_then(|s| s.parse().ok()).unwrap_or(2);
        let min_ms = arg("--min-interval-ms").unwrap_or_else(|| "16".into());
        let wait: f64 = arg("--wait").and_then(|s| s.parse().ok()).unwrap_or(30.0);
        let luma: Option<(u32, u32, u32, u32)> = arg("--luma").and_then(|s| {
            let v: Vec<u32> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            if v.len() == 4 { Some((v[0], v[1], v[2], v[3])) } else { None }
        });
        let (class, monitor) = match (arg("--class"), arg("--monitor-of")) {
            (Some(c), _) => (c, false),
            (None, Some(c)) => (c, true),
            _ => return Err("--class CLS or --monitor-of CLS required".into()),
        };
        // wait for the window
        let t0 = qpc_100ns();
        let hwnd = loop {
            if let Some(h) = find_window_by_class(&class) {
                break h;
            }
            if (qpc_100ns() - t0) as f64 / 1e7 > wait {
                return Err(format!("window class {class} not found in {wait} s"));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        let (dev, dctx) = create_device()?;
        let dxgi: IDXGIDevice = ctx("cast IDXGIDevice", dev.cast())?;
        let winrt_dev: IDirect3DDevice = ctx("CreateDirect3D11DeviceFromDXGIDevice", unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }.and_then(|i| i.cast()))?;
        let interop = ctx("interop factory", windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>())?;
        let item: GraphicsCaptureItem = if monitor {
            let hm = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            ctx("CreateForMonitor", unsafe { interop.CreateForMonitor(hm) })?
        } else {
            ctx("CreateForWindow", unsafe { interop.CreateForWindow(hwnd) })?
        };
        let size = ctx("item.Size", item.Size())?;
        let _ = GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless).and_then(|op| op.join());
        let pool = ctx(
            "CreateFreeThreaded",
            Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt_dev, DirectXPixelFormat::B8G8R8A8UIntNormalized, buffers, size),
        )?;
        let session = ctx("CreateCaptureSession", pool.CreateCaptureSession(&item))?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(false);
        let mut min_ok = "not set".to_string();
        if min_ms != "none" {
            let ms: f64 = min_ms.parse().map_err(|_| "bad --min-interval-ms")?;
            min_ok = format!("{} ms {}", ms, if session.SetMinUpdateInterval(TimeSpan { Duration: (ms * 10_000.0).round() as i64 }).is_ok() { "ok" } else { "REFUSED" });
        }
        // staging texture for the luma box
        let stage = if let Some((_, _, w, h)) = luma {
            let d = D3D11_TEXTURE2D_DESC {
                Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING, BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0,
            };
            let mut t: Option<ID3D11Texture2D> = None;
            ctx("staging", unsafe { dev.CreateTexture2D(&d, None, Some(&mut t)) })?;
            t
        } else {
            None
        };

        let rows: Arc<Mutex<Vec<Row>>> = Arc::new(Mutex::new(Vec::with_capacity(20000)));
        let cbs = Arc::new(AtomicU64::new(0));
        let (rows2, cbs2, dctx2) = (rows.clone(), cbs.clone(), dctx.clone());
        let hwnd_addr = hwnd.0 as usize;
        let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |sender, _| {
            let Some(pool) = sender.as_ref() else { return Ok(()) };
            let cb = cbs2.fetch_add(1, Ordering::Relaxed) + 1;
            while let Ok(frame) = pool.TryGetNextFrame() {
                let now = qpc_100ns();
                let sys = frame.SystemRelativeTime()?.Duration;
                let cs = frame.ContentSize()?;
                let fg = unsafe { GetForegroundWindow() }.0 as usize == hwnd_addr;
                let mut l = -1.0;
                if let (Some((x, y, w, h)), Some(st)) = (luma, stage.as_ref()) {
                    let surf = frame.Surface()?;
                    let access: IDirect3DDxgiInterfaceAccess = surf.cast()?;
                    let tex: ID3D11Texture2D = unsafe { access.GetInterface()? };
                    let b = D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 };
                    unsafe {
                        dctx2.CopySubresourceRegion(st, 0, 0, 0, 0, &tex, 0, Some(&b));
                        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                        if dctx2.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m)).is_ok() {
                            let mut sum = 0.0f64;
                            for r in 0..h as usize {
                                let row = std::slice::from_raw_parts((m.pData as *const u8).add(r * m.RowPitch as usize), w as usize * 4);
                                for p in row.chunks_exact(4) {
                                    sum += 0.0722 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.2126 * p[2] as f64; // BGRA
                                }
                            }
                            dctx2.Unmap(st, 0);
                            l = sum / (w * h) as f64;
                        }
                    }
                }
                if let Ok(mut r) = rows2.lock() {
                    r.push(Row { cb, now, sys, w: cs.Width, h: cs.Height, fg, luma: l });
                }
            }
            Ok(())
        });
        let token = ctx("FrameArrived", pool.FrameArrived(&handler))?;
        let start = qpc_100ns();
        ctx("StartCapture", session.StartCapture())?;
        while ((qpc_100ns() - start) as f64 / 1e7) < seconds {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let end = qpc_100ns();
        let _ = pool.RemoveFrameArrived(token);
        let _ = session.Close();
        let _ = pool.Close();

        let rows = rows.lock().unwrap();
        let mut f = std::io::BufWriter::new(std::fs::File::create(&out).map_err(|e| e.to_string())?);
        let _ = writeln!(f, "idx,cb,qpc_now_100ns,sysrel_100ns,w,h,fg,luma");
        for (i, r) in rows.iter().enumerate() {
            let _ = writeln!(f, "{},{},{},{},{},{},{},{:.2}", i, r.cb, r.now, r.sys, r.w, r.h, r.fg as u8, r.luma);
        }
        drop(f);

        // summary
        let dur = (end - start) as f64 / 1e7;
        let callbacks = cbs.load(Ordering::Relaxed);
        let mut uniq: Vec<i64> = rows.iter().map(|r| r.sys).collect();
        uniq.sort();
        uniq.dedup();
        let mut iv: Vec<f64> = uniq.windows(2).map(|w| (w[1] - w[0]) as f64 / 1e4).collect(); // ms
        iv.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pct = |p: f64| if iv.is_empty() { 0.0 } else { iv[((iv.len() - 1) as f64 * p).round() as usize] };
        // 16.667 ms ticks over the delivered span
        let (mut zero, mut multi, mut ticks) = (0u64, 0u64, 0u64);
        if uniq.len() > 2 {
            let (a, b) = (uniq[0], *uniq.last().unwrap());
            let step = 10_000_000.0 / 60.0;
            ticks = ((b - a) as f64 / step).floor() as u64;
            let mut cnt = vec![0u32; ticks as usize + 1];
            for t in &uniq {
                let k = ((*t - a) as f64 / step) as usize;
                if k < cnt.len() { cnt[k] += 1; }
            }
            for c in &cnt[..ticks as usize] {
                if *c == 0 { zero += 1 } else if *c >= 2 { multi += 1 }
            }
        }
        let fg_share = if rows.is_empty() { 0.0 } else { rows.iter().filter(|r| r.fg).count() as f64 / rows.len() as f64 };
        let (cw, ch) = rows.last().map(|r| (r.w, r.h)).unwrap_or((0, 0));
        let sum = format!(
            "{{\"target\":\"{}{}\",\"seconds\":{:.2},\"buffers\":{},\"min_interval\":\"{}\",\"content\":\"{}x{}\",\"frames\":{},\"callbacks\":{},\"callbacks_per_s\":{:.2},\"unique_ts_frames_per_s\":{:.2},\"frames_per_callback\":{:.2},\"interval_ms_p50\":{:.2},\"interval_ms_p95\":{:.2},\"interval_ms_max\":{:.2},\"ticks_16_7ms\":{},\"ticks_0_frames_share\":{:.4},\"ticks_2plus_frames_share\":{:.4},\"foreground_share\":{:.3}}}",
            if monitor { "monitor-of " } else { "window " }, class, dur, buffers, min_ok, cw, ch, rows.len(), callbacks,
            callbacks as f64 / dur, uniq.len() as f64 / dur, rows.len() as f64 / callbacks.max(1) as f64,
            pct(0.5), pct(0.95), iv.last().copied().unwrap_or(0.0), ticks,
            zero as f64 / ticks.max(1) as f64, multi as f64 / ticks.max(1) as f64, fg_share
        );
        let _ = std::fs::write(format!("{out}.summary.json"), &sum);
        println!("{sum}");
        Ok(())
    }
}
