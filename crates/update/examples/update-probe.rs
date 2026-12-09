//! update-probe: drives the Updater against a TEST install folder (end-to-end tests on the PC, no recorder needed).
//!   update-probe run --install DIR --state DIR --version V --feed URL [--auto] [--busy] [--lock FILE] [--request] [--wait-secs S]
//!   update-probe ticks N --install DIR --state DIR --version V --feed URL     (idle cost of N ticks; no network, check is hours away)
//!   update-probe cleanup --install DIR --state DIR --version V --feed URL    (cleanup_old, prints how many files it removed)
//! `run` skips the 2 minute delay with a virtual clock, waits for the check/download thread, then keeps ticking; on ApplyNow it
//! calls apply() and prints the result. Output: key=value lines.
use rift_update::{Action, Updater};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn arg(a: &[String], k: &str) -> Option<String> {
    a.iter().position(|x| x == k).and_then(|i| a.get(i + 1).cloned())
}

#[cfg(windows)]
fn cpu_ms() -> u64 {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe {
        let _ = GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
    }
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) / 10_000;
    t(k) + t(u)
}
#[cfg(not(windows))]
fn cpu_ms() -> u64 {
    0
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mode = a.first().cloned().unwrap_or_default();
    let install = PathBuf::from(arg(&a, "--install").expect("--install"));
    let state = PathBuf::from(arg(&a, "--state").expect("--state"));
    let version = arg(&a, "--version").expect("--version");
    let feed = arg(&a, "--feed").expect("--feed");
    let auto = a.iter().any(|x| x == "--auto");
    let idle = !a.iter().any(|x| x == "--busy");
    let mut u = Updater::new(&install, &state, &version, &feed, auto);
    match mode.as_str() {
        "ticks" => {
            let n: u64 = a.get(1).and_then(|x| x.parse().ok()).unwrap_or(1000);
            let base = Instant::now();
            let (c0, t0) = (cpu_ms(), Instant::now());
            for i in 0..n {
                assert!(u.tick(base + Duration::from_secs(i % 100), idle).is_none());
            }
            println!("ticks={n} wall_us={} cpu_ms={}", t0.elapsed().as_micros(), cpu_ms() - c0);
        }
        "relaunch" => {
            // Relaunch::spawn_after_exit with cmd.exe as the "recorder": it must start only AFTER this process has exited
            let out = arg(&a, "--out").expect("--out");
            let r = rift_update::Relaunch { exe: PathBuf::from(r"C:\Windows\System32\cmd.exe"), args: vec!["/c".into(), format!("echo relaunched>{out}").into(), "--after-update".into()], from: "a".into(), to: "b".into() };
            r.spawn_after_exit(1).expect("spawn");
            println!("spawned pid={}", std::process::id());
            std::thread::sleep(Duration::from_millis(3000));
            println!("exit_ms={}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
        }
        "cleanup" => println!("removed={}", rift_update::cleanup_old(&install)),
        "run" => {
            let _lock = arg(&a, "--lock").map(|f| {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    // share read+write but NOT delete: renaming the file fails with a sharing violation
                    std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&f).expect("lock")
                }
                #[cfg(not(windows))]
                {
                    std::fs::File::open(&f).expect("lock")
                }
            });
            if a.iter().any(|x| x == "--request") {
                rift_update::write_request(&state).unwrap();
            }
            let wait: u64 = arg(&a, "--wait-secs").and_then(|x| x.parse().ok()).unwrap_or(30);
            let base = Instant::now();
            let first = u.tick(base, idle);
            let mut now = base + Duration::from_secs(121);
            let mut applied = false;
            let t = Instant::now();
            let mut peak_ticks = 0;
            while t.elapsed() < Duration::from_secs(wait) {
                let act = first.filter(|_| peak_ticks == 0).or(u.tick(now, idle));
                peak_ticks += 1;
                if act == Some(Action::ApplyNow) {
                    println!("action=ApplyNow ready={}", u.ready_version().unwrap_or("?"));
                    match u.apply() {
                        Ok(r) => println!("apply=ok from={} to={} exe={}", r.from, r.to, r.exe.display()),
                        Err(e) => println!("apply=ERR {e}"),
                    }
                    applied = true;
                    break;
                }
                if !u.busy() && t.elapsed() > Duration::from_secs(2) && (u.ready_version().is_none() || !idle) {
                    break; // the check is over and nothing is going to be applied
                }
                std::thread::sleep(Duration::from_millis(20));
                now += Duration::from_millis(20);
            }
            println!("action_taken={applied} ready={} ticks={peak_ticks}", u.ready_version().unwrap_or("none"));
            println!("state={}", rift_update::state_json(&state));
            if let Some(ms) = arg(&a, "--hold-ms").and_then(|x| x.parse().ok()) {
                std::thread::sleep(Duration::from_millis(ms));
            }
            println!("cpu_ms={}", cpu_ms());
        }
        _ => eprintln!("usage: update-probe run|ticks ..."),
    }
}
