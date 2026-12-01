//! capture-twice --class CLS [--runs 3] [--seconds 2]: runs rift_capture::Capture::start/stop several times in ONE process,
//! each on its own thread with its own MTA (CoInitializeEx + CoUninitialize), the pattern that crashed the long-lived app
//! in GraphicsCapture.dll on the second run before keep_mta_alive() (phase 2, 2026-11-30). Prints frames per run.
#[cfg(not(windows))]
fn main() {
    eprintln!("capture-twice is Windows only");
}

#[cfg(windows)]
fn main() {
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    let a: Vec<String> = std::env::args().collect();
    let arg = |n: &str| a.iter().position(|x| x == n).and_then(|i| a.get(i + 1)).cloned();
    let class = arg("--class").unwrap_or_else(|| "Shell_TrayWnd".into());
    let runs: u32 = arg("--runs").and_then(|s| s.parse().ok()).unwrap_or(3);
    let secs: f64 = arg("--seconds").and_then(|s| s.parse().ok()).unwrap_or(2.0);
    for i in 1..=runs {
        let class = class.clone();
        let r = std::thread::spawn(move || -> Result<u64, String> {
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| e.to_string())? };
            let res = (|| {
                let (dev, dctx) = rift_capture::create_device()?;
                let hwnd = rift_capture::find_window_by_class(&class).ok_or(format!("no window of class {class}"))?;
                let cap = rift_capture::Capture::start(&dev, &dctx, hwnd)?;
                std::thread::sleep(std::time::Duration::from_secs_f64(secs));
                let n = cap.shared.seq.load(std::sync::atomic::Ordering::Acquire);
                cap.stop();
                Ok(n)
            })();
            unsafe { CoUninitialize() };
            res
        })
        .join();
        match r {
            Ok(Ok(n)) => println!("{{\"run\":{i},\"ok\":true,\"frames\":{n}}}"),
            Ok(Err(e)) => println!("{{\"run\":{i},\"ok\":false,\"error\":{e:?}}}"),
            Err(_) => println!("{{\"run\":{i},\"ok\":false,\"error\":\"thread panicked\"}}"),
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    println!("{{\"done\":true}}");
}
