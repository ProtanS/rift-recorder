//! rift-recorder.exe: the tray app (phase 2) plus the phase-1 test subcommands.
//!   rift-recorder [tray] [--test-root DIR] [--simulate FILE] [--console] [--keep] [--no-audio] [--alerts] [--class C] [--quit-after S]
//!   rift-recorder ctl quit [--test-root DIR]      press Quit in the running tray instance's menu
//!   rift-recorder alert-test                      run settings integrations.alertCommand once with a test alert, then clear it
//!   rift-recorder record [--class RiotWindowClass | --testsrc [--size WxH] | --exe NAME.exe] [--settings FILE] --seconds N --out <file.mp4>
//!   rift-recorder recover <file.mp4.part>
//!   rift-recorder testsrc --seconds N [--click] [--size WxH]
//!   rift-recorder gpuload --seconds N [--mb 512] [--mode copy|clear|both] [--priority -7..7]   (test aid: GPU contention)
//!   rift-recorder abi          (check the NVENC FFI layout against the C header values)
#![cfg_attr(not(windows), allow(dead_code))]
// GUI subsystem: started by the "Rift Recorder" task directly (no conhost wrapper), no console window ever appears, and
// the task sees the real process, so restart-on-failure works. Console subcommands attach to the caller's console.
#![cfg_attr(windows, windows_subsystem = "windows")]
mod alert;
mod applog;
mod clock;
mod config;
mod diag;
mod finalise;
mod fortnite_replay;
mod fortnite_watch;
mod fps;
mod live;
mod logic;
mod shared;
mod simscript;
#[cfg(windows)]
mod app;
#[cfg(windows)]
mod crashlog;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod http;
#[cfg(windows)]
mod inputs;
#[cfg(windows)]
mod record;
#[cfg(windows)]
mod switch;
#[cfg(windows)]
mod testsrc;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod workers;

#[cfg_attr(not(windows), allow(dead_code))]
fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// GUI-subsystem exe: give the console subcommands (and `tray --console`) a console to print to. Output that is already
/// redirected (ssh, a pipe, a log file) is left alone; otherwise attach to the parent's console, and for `tray --console`
/// open a new one if there is none.
#[cfg(windows)]
fn attach_console(alloc: bool) {
    use windows::Win32::System::Console::{AllocConsole, AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE};
    unsafe {
        let redirected = GetStdHandle(STD_OUTPUT_HANDLE).map(|h| !h.is_invalid() && !h.0.is_null()).unwrap_or(false);
        if redirected {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() && alloc {
            let _ = AllocConsole();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // no arguments = the tray app (a double-click on the exe, a Startup-folder shortcut); `version` prints the version
    let cmd = args.first().map(|s| s.as_str()).unwrap_or("tray");
    #[cfg(windows)]
    {
        let console = args.iter().any(|a| a == "--console");
        if cmd != "tray" || console {
            attach_console(cmd == "tray");
        }
    }
    let r: Result<(), String> = match cmd {
        "recover" => match args.get(1) {
            Some(p) => rift_mux::recover(std::path::Path::new(p))
                .map(|out| println!("{{\"recovered\":\"{}\"}}", out.display().to_string().replace('\\', "\\\\")))
                .map_err(|e| e.to_string()),
            None => Err("usage: rift-recorder recover <file.mp4.part>".into()),
        },
        // repair a recording made before 2026-12-10 whose video decode times ignored skipped ticks (froze in review)
        "retime" => match (args.get(1), args.get(2)) {
            (Some(src), Some(dst)) => rift_mux::clip::retime(std::path::Path::new(src), std::path::Path::new(dst))
                .map(|r| match r {
                    None => println!("{{\"retimed\":false,\"why\":\"video decode times already match\"}}"),
                    Some(i) => println!(
                        "{{\"retimed\":true,\"max_offset_before_s\":{:.3},\"max_offset_after_s\":{:.3},\"video_s_before\":{:.2},\"video_s_after\":{:.2},\"bytes\":{}}}",
                        i.max_offset_before, i.max_offset_after, i.video_secs_before, i.video_secs_after, i.bytes
                    ),
                })
                .map_err(|e| e.to_string()),
            _ => Err("usage: rift-recorder retime <in.mp4> <out.mp4>".into()),
        },
        "abi" => rift_encode::ffi::layout::check().map(|n| println!("NVENC FFI layout: {n} values match the C header")),
        #[cfg(windows)]
        "record" => {
            let o = record::Opts {
                class: arg(&args, "--class").unwrap_or_else(|| "RiotWindowClass".into()),
                testsrc: args.iter().any(|a| a == "--testsrc"),
                seconds: arg(&args, "--seconds").and_then(|s| s.parse().ok()).unwrap_or(10.0),
                out: arg(&args, "--out").unwrap_or_else(|| "out.mp4".into()),
                audio: !args.iter().any(|a| a == "--no-audio"),
                no_cursor: args.iter().any(|a| a == "--no-cursor"),
                exe: arg(&args, "--exe"),
                settings: arg(&args, "--settings"),
            };
            arg(&args, "--size").map_or(Ok(()), |sz| testsrc::set_size(&sz)).and_then(|_| record::run(o))
        }
        #[cfg(windows)]
        "testsrc" => {
            arg(&args, "--size")
                .map_or(Ok(()), |sz| testsrc::set_size(&sz))
                .and_then(|_| testsrc::run_window(arg(&args, "--seconds").and_then(|s| s.parse().ok()).unwrap_or(10.0), None, args.iter().any(|a| a == "--click")))
        }
        // test aid: keep the GPU busy from a second process (see testsrc::gpu_load)
        #[cfg(windows)]
        "gpuload" => testsrc::gpu_load(
            arg(&args, "--seconds").and_then(|s| s.parse().ok()).unwrap_or(30.0),
            arg(&args, "--mb").and_then(|s| s.parse().ok()).unwrap_or(512),
            &arg(&args, "--mode").unwrap_or_else(|| "both".into()),
            arg(&args, "--priority").and_then(|s| s.parse().ok()).unwrap_or(0),
        ),
        #[cfg(windows)]
        "tray" => app::run(&args),
        #[cfg(windows)]
        "ctl" => match args.get(1).map(|s| s.as_str()) {
            Some("quit") => {
                let port = if args.iter().any(|a| a == "--test-root") { config::TEST_LOCK_PORT } else { config::LOCK_PORT };
                // The tray window is only visible from the same Windows session; from SSH (session 0) leave a quit
                // request in the state folder instead, which the running app polls once a second (2026-12-01).
                tray::ctl_quit(port).or_else(|_| {
                    let mut targs = vec!["tray".to_string()];
                    targs.extend(args.iter().skip(2).cloned());
                    let up = std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
                    let cfg = config::AppConfig::parse(&targs, &up)?;
                    let f = cfg.paths.quit_file();
                    std::fs::write(&f, b"quit").map_err(|e| format!("write {}: {e}", f.display()))?;
                    println!("tray window not visible from this session: left {} (the app quits within ~1 s)", f.display());
                    Ok(())
                })
            }
            _ => Err("usage: rift-recorder ctl quit [--test-root DIR]".into()),
        },
        "alert-test" => {
            let up = std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
            let s = rift_core::settings::load(&rift_core::settings::settings_path(&up));
            alert::Alerter::test_roundtrip(&s.integrations.alert_command).map(|_| println!("alert path ok (test alert set and cleared)"))
        }
        "version" | "--version" => {
            println!("rift-recorder {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        other => Err(format!("unknown command {other:?}; see the header of main.rs")),
    };
    if let Err(e) = r {
        eprintln!("ERROR {cmd}: {e}");
        std::process::exit(1);
    }
}
