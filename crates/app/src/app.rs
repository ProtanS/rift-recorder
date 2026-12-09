//! The tray app: `rift-recorder tray [--test-root DIR] [--simulate FILE] ...`. Wires the supervisor (logic.rs) to the
//! machine and runs the tray's message loop on the main thread.
use crate::alert::Alerter;
use crate::applog;
use crate::config::{AppConfig, FPS_TASK};
use crate::finalise;
use crate::fps::Fps;
use crate::host::RealHost;
use crate::inputs::{live_game_time, Inputs, RealInputs, SimClock, SimInputs};
use crate::logic::{Phase, Supervisor};
use crate::shared::{status_line, Shared};
use crate::simscript;
use crate::switch::SwitchCtl;
use crate::tray;
use crate::workers::{self, AppTools};
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use windows::core::BOOL;
use windows::Win32::System::Console::{FreeConsole, SetConsoleCtrlHandler};

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

/// Ctrl+C, console close, logoff, shutdown: stop and finalise (review #15), then let the process end.
unsafe extern "system" fn ctrl_handler(kind: u32) -> BOOL {
    if let Some(sh) = SHARED.get() {
        let fast = kind >= 5; // CTRL_CLOSE / LOGOFF / SHUTDOWN: little time
        tray::request_quit(sh, fast);
        let t = Instant::now();
        let limit = if fast { 4 } else { 600 };
        while !sh.stopped.load(Ordering::SeqCst) && t.elapsed().as_secs() < limit {
            std::thread::sleep(Duration::from_millis(100));
        }
        if !fast {
            // the tray exits the process by itself shortly
            std::thread::sleep(Duration::from_millis(300));
        }
        return true.into();
    }
    false.into()
}

fn queue_pending(cfg: &AppConfig) -> bool {
    std::fs::read_to_string(cfg.paths.queue_file()).map(|t| t.split_whitespace().collect::<String>() != "[]").unwrap_or(false)
}

pub fn run(args: &[String]) -> Result<(), String> {
    let userprofile = std::env::var("USERPROFILE").map_err(|_| "USERPROFILE not set")?;
    let cfg = AppConfig::parse(args, std::path::Path::new(&userprofile))?;
    std::fs::create_dir_all(&cfg.paths.state).map_err(|e| format!("create {}: {e}", cfg.paths.state.display()))?;
    // the default recordings home (Videos\Rift Recorder) is ours to create; a home set in settings must already exist
    let _ = std::fs::create_dir_all(&cfg.paths.originals);
    applog::init(&cfg.log_file, cfg.console);
    crate::crashlog::install();
    // a previous update left *.old files next to the exe (it was running then): delete them now
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        rift_update::cleanup_old(&dir);
    }
    // a panic in any thread leaves its text and place in the log (the threads that matter also catch it)
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        applog::error(&format!("PANIC in thread {}: {} at {place}", std::thread::current().name().unwrap_or("?"), workers::panic_text(info.payload())));
    }));
    // Keep the process's COM multithreaded apartment alive for its whole life. The recording thread initialises WinRT/COM
    // for WGC and exits when a game ends; without this the apartment is torn down with its last thread, Windows unloads
    // GraphicsCapture.dll, and the next capture (or a late callback) jumps into the unloaded DLL: access violation
    // (found on the desktop 2026-11-30, GraphicsCapture.dll_unloaded; the phase-1 `record` command never saw it
    // because its main thread lived for the whole run).
    if let Err(e) = unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() } {
        applog::warn(&format!("CoIncrementMTAUsage failed: {e}"));
    }
    // single instance, as recorder.py: a TCP port nobody else uses
    // (just after an update the old process may still be quitting: retry for ~10 s before giving up)
    let _guard = {
        let tries = if cfg.after_update { 40 } else { 1 };
        let mut bound = None;
        for i in 0..tries {
            match TcpListener::bind(("127.0.0.1", cfg.lock_port)) {
                Ok(l) => {
                    if i > 0 {
                        applog::info(&format!("single-instance port free after {} ms", i * 250));
                    }
                    bound = Some(l);
                    break;
                }
                Err(_) if i + 1 < tries => std::thread::sleep(Duration::from_millis(250)),
                Err(_) => {}
            }
        }
        match bound {
            Some(l) => l,
            None => {
                applog::info(&format!("already running (port {})", cfg.lock_port));
                return Ok(());
            }
        }
    };
    applog::info(&format!(
        "rift-recorder {} started{}",
        env!("CARGO_PKG_VERSION"),
        cfg.test_root.as_ref().map(|r| format!(" in TEST mode, root {}", r.display())).unwrap_or_default()
    ));

    // the settings file: read now and again at each game start (host.rs game_starting); this launch's values first
    let live = crate::live::reload(&cfg);
    if let Err(e) = crate::live::write_supported(&cfg) {
        applog::warn(&format!("settings-supported.json not written: {e}"));
    }

    // Disconnected from Regimen (Jason 2026-11-30): no on/off switch; always on (only a --simulate script can switch off).
    // Normal priority whatever starts us (the task default is BelowNormal): under a game-like CPU load BelowNormal gave
    // late and dropped ticks and a 127 ms encode stall, Normal none (phase-1 session's job A test, 2026-11-30)
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, NORMAL_PRIORITY_CLASS};
        if SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS).is_err() {
            applog::error("couldn't set Normal process priority");
        }
    }
    let sh = Arc::new(Shared::new(true));
    let _ = SHARED.set(sh.clone());
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
        if !cfg.console {
            let _ = FreeConsole(); // tray mode: no console window
        }
    }
    sh.set_status(status_line(Phase::Idle, sh.switch_on.load(Ordering::SeqCst), cfg.test_mode(), ""));
    let alerter = Arc::new(Alerter::new(cfg.alerts, &live.s.integrations.alert_command));
    // ffmpeg / ffprobe: resolved once, logged; a task started at logon can have a shorter PATH than a shell
    let ff = workers::resolve_ff();
    applog::info(&format!("ffmpeg: {}, ffprobe: {}", ff.ffmpeg.display(), ff.ffprobe.display()));
    if !ff.missing.is_empty() {
        // FFmpeg is optional (review copies are off; tracks and durations are read in Rust): no alert, one line saying what
        // would still use it
        applog::info(&format!(
            "{} not on PATH: fine. Only cutting a long loading screen out of a job queued by an older version (and a ffprobe duration check) would use it",
            ff.missing.join(" and ")
        ));
    }

    // inputs: the machine, or a simulated game
    let (inputs, clock): (Box<dyn Inputs>, Option<Arc<SimClock>>) = match &cfg.simulate {
        Some(f) => {
            let text = std::fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?;
            let games = simscript::parse(&text)?;
            applog::info(&format!("simulating {} game(s) from {}", games.len(), f.display()));
            let c = Arc::new(SimClock::new(games));
            (Box::new(SimInputs::new(c.clone())), Some(c))
        }
        None => (Box::new(RealInputs::new(&cfg.window_class)), None),
    };
    let fake_switch: Option<Arc<dyn Fn() -> bool + Send + Sync>> = clock.clone().map(|c| Arc::new(move || c.switch_on()) as Arc<dyn Fn() -> bool + Send + Sync>);
    let switch_ctl = |sh: &Arc<Shared>| SwitchCtl { off_file: cfg.paths.off_file(), shared: sh.clone(), fake: fake_switch.clone() };

    let (fin_tx, fin_rx) = mpsc::channel();
    let (marks_tx, marks_rx) = mpsc::channel::<()>();

    // finaliser (and the crash recovery of parts left by a killed run)
    for jf in finalise::pending(&live.paths) {
        applog::info(&format!("recovering {}", jf.display()));
        sh.finalising.fetch_add(1, Ordering::SeqCst);
        let _ = fin_tx.send(jf);
    }
    {
        let (paths, sh2, al) = (cfg.paths.clone(), sh.clone(), alerter.clone());
        let sh3 = sh.clone();
        let sim = clock.is_some();
        std::thread::Builder::new()
            .name("finalise".into())
            .spawn(move || workers::finaliser(paths, sh2, al, fin_rx, Box::new(move |ts| if sim { None } else { crate::inputs::lookup_game_id(ts, &|| sh3.quit.load(Ordering::SeqCst)) })))
            .map_err(|e| e.to_string())?;
    }
    // post-game
    {
        let (paths, sh2, al) = (cfg.paths.clone(), sh.clone(), alerter.clone());
        let (b, q) = (sh.clone(), sh.clone());
        let tools = AppTools {
            busy: Arc::new(move || b.game_running.load(Ordering::SeqCst) || b.quit.load(Ordering::SeqCst)),
            quit: Arc::new(move || q.quit.load(Ordering::SeqCst)),
            ffmpeg: ff.ffmpeg.clone(),
            ffprobe: ff.ffprobe.clone(),
            replay_cache: Default::default(),
            working: { let w = sh.clone(); Arc::new(move || w.pg_active.store(true, Ordering::SeqCst)) },
            fortnite: crate::fortnite_replay::Where { log: cfg.fortnite_log.clone(), demos: crate::fortnite_replay::Where::demos_dir(&cfg.fortnite_log) },
        };
        std::thread::Builder::new().name("postgame".into()).spawn(move || workers::postgame(paths, sh2, al, tools)).map_err(|e| e.to_string())?;
    }
    // marks (hotkey) and, when simulating, the scheduled presses
    {
        let sh2 = sh.clone();
        let gt: Box<dyn Fn() -> Option<f64> + Send> = match &clock {
            Some(c) => {
                let c = c.clone();
                Box::new(move || c.game_time())
            }
            // a Fortnite recording: seconds since its tick 0 (League: the Live Client's clock)
            None => {
                let sh3 = sh.clone();
                Box::new(move || {
                    let t0 = sh3.fortnite_t0.load(Ordering::SeqCst);
                    if t0 != 0 {
                        Some(((rift_capture::qpc_100ns() - t0) as f64 / 1e7).max(0.1))
                    } else {
                        live_game_time()
                    }
                })
            }
        };
        std::thread::Builder::new().name("marks".into()).spawn(move || workers::marks(marks_rx, sh2, gt)).map_err(|e| e.to_string())?;
        if let Some(c) = &clock {
            let (c, tx) = (c.clone(), marks_tx.clone());
            std::thread::spawn(move || {
                let mut pending: Vec<f64> = c.games.iter().flat_map(|g| g.marks_at.clone()).collect();
                pending.sort_by(|a, b| a.total_cmp(b));
                for t in pending {
                    while c.t() < t {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    let _ = tx.send(());
                }
            });
        }
    }
    // simulated switch only (a --simulate script's switch_off_at); real runs never ask Regimen
    if fake_switch.is_some() {
        let ctl = switch_ctl(&sh);
        std::thread::Builder::new().name("switch".into()).spawn(move || ctl.run_loop()).map_err(|e| e.to_string())?;
    }
    // supervisor
    {
        let host = RealHost::new(
            cfg.clone(),
            sh.clone(),
            inputs,
            switch_ctl(&sh),
            fin_tx,
            cfg.fps_handoff.then(|| Fps::new(&cfg.paths.state, FPS_TASK)),
            alerter.clone(),
        );
        let (sh2, cfg2) = (sh.clone(), cfg.clone());
        std::thread::Builder::new().name("supervisor".into()).spawn(move || supervise(host, sh2, cfg2, clock)).map_err(|e| e.to_string())?;
    }
    if let Some(secs) = cfg.quit_after {
        let port = cfg.lock_port;
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs_f64(secs));
            if let Err(e) = tray::ctl_quit(port) {
                applog::error(&format!("--quit-after: {e}"));
            }
        });
    }
    tray::run(sh.clone(), cfg.clone(), marks_tx)?;
    applog::info("rift-recorder exited");
    Ok(())
}

/// recorder.py main(): once a second, look at the machine and decide. A panic in one pass is logged and survived.
/// The ctl-quit file exists and is fresh (< 60 s): consume it.
fn quit_requested(f: &std::path::Path) -> bool {
    let Ok(m) = std::fs::metadata(f) else { return false };
    let fresh = m.modified().ok().and_then(|t| t.elapsed().ok()).map_or(true, |age| age.as_secs() < 60);
    let _ = std::fs::remove_file(f);
    fresh
}

/// The self-updater (contract: Auto-update). Off in test mode unless RIFT_UPDATE_URL points it at a test feed.
fn make_updater(cfg: &AppConfig, auto: bool) -> Option<rift_update::Updater> {
    if cfg.test_mode() && std::env::var_os("RIFT_UPDATE_URL").is_none() {
        return None;
    }
    let install = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let state = cfg.settings_file.parent()?.to_path_buf();
    applog::info(&format!("updates: install folder {}, state {}, feed {}, auto {auto}", install.display(), state.display(), rift_update::feed_url()));
    let u = rift_update::Updater::new(&install, &state, env!("CARGO_PKG_VERSION"), &rift_update::feed_url(), auto);
    // test aid: the first check after this many seconds (default 120)
    Some(match std::env::var("RIFT_UPDATE_FIRST_S").ok().and_then(|v| v.parse::<u64>().ok()) {
        Some(n) => u.with_schedule(std::time::Duration::from_secs(n), std::time::Duration::from_secs(24 * 3600)),
        None => u,
    })
}

/// Once a second: the updater's clock, and the swap when it says so and the recorder is idle. Returns true when the new
/// version was installed and this process is quitting so it can start.
fn update_tick(u: &mut rift_update::Updater, sh: &Arc<Shared>, recording: bool, alerter: &Alerter) -> bool {
    u.set_auto(sh.auto_update.load(Ordering::SeqCst));
    let ready = u.ready_version().map(str::to_string);
    {
        let mut g = sh.update_ready.lock().unwrap_or_else(|e| e.into_inner());
        if *g != ready {
            if let Some(v) = &ready {
                applog::info(&format!("update v{v} is downloaded and verified"));
            }
            *g = ready;
            tray::poke(sh);
        }
    }
    // idle = nothing recording, no post-game work, no League game or match, no Fortnite process: all flags the loop already keeps
    let idle = !recording
        && sh.background().is_none()
        && !sh.game_running.load(Ordering::SeqCst)
        && !sh.fortnite_up.load(Ordering::SeqCst)
        && !sh.quit.load(Ordering::SeqCst);
    if u.tick(Instant::now(), idle) != Some(rift_update::Action::ApplyNow) {
        return false;
    }
    match u.apply() {
        Ok(rel) => {
            applog::info(&format!("updated {} -> {}: relaunching {}", rel.from, rel.to, rel.exe.display()));
            // the single-instance guard is a TCP port: start the new one after this process has quit and released it
            match rel.spawn_after_exit(2) {
                Ok(()) => tray::request_quit(sh, false),
                Err(e) => {
                    // the new files are in place; this process keeps running (quitting now would leave nothing running)
                    let text = format!("updated to v{}, but the new version could not be started ({e}); it starts at the next launch", rel.to);
                    applog::error(&text);
                    alerter.raise("update-relaunch", &text);
                }
            }
            true
        }
        Err(e) => {
            applog::error(&format!("update not applied (rolled back): {e}"));
            false
        }
    }
}

fn supervise(mut host: RealHost, sh: Arc<Shared>, cfg: AppConfig, clock: Option<Arc<SimClock>>) {
    let mut sup = Supervisor::new(sh.switch_on.load(Ordering::SeqCst));
    let mut updater = make_updater(&cfg, crate::live::get().map_or(true, |a| a.s.updates.auto));
    let mut last_status = String::new();
    let mut over_since: Option<Instant> = None;
    let quit_file = cfg.paths.quit_file();
    let _ = std::fs::remove_file(&quit_file); // a request left from before this start is not for us
    while !sh.quit.load(Ordering::SeqCst) {
        if quit_requested(&quit_file) {
            applog::info("quit asked (ctl quit from another session)");
            tray::request_quit(&sh, false);
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sup.tick(&mut host)));
        if let Err(p) = r {
            let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            applog::error(&format!("supervisor pass panicked: {msg}"));
        }
        if let Some(u) = updater.as_mut() {
            if update_tick(u, &sh, sup.recording(), &host.alerter) {
                updater = None; // installed; this process is quitting (or, if the new one could not be started, stays on the old image)
            }
        }
        let st = status_line(sh.phase(), sh.switch_on.load(Ordering::SeqCst), cfg.test_mode(), &crate::shared::off_detail(&sh));
        if st != last_status {
            sh.set_status(st.clone());
            last_status = st;
            tray::poke(&sh);
        }
        // a simulation ends by itself once its games are over and everything is saved
        if let Some(c) = &clock {
            if !cfg.keep && c.over() && !sup.recording() && sh.background().is_none() && !queue_pending(&cfg) {
                let since = over_since.get_or_insert_with(Instant::now);
                if since.elapsed().as_secs() >= 3 {
                    applog::info("simulation finished: quitting");
                    tray::request_quit(&sh, false);
                }
            } else if c.over() && over_since.map_or(false, |s| s.elapsed().as_secs() > 900) {
                applog::warn("simulation: work still pending after 15 min: quitting anyway");
                tray::request_quit(&sh, false);
            }
        }
        for _ in 0..10 {
            if sh.quit.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    // quit: stop the recording, let the finaliser finish (not on a Windows shutdown: the next start does it)
    sup.shutdown(&mut host, "quit");
    sh.stopped.store(true, Ordering::SeqCst);
    let started = Instant::now();
    if !sh.quit_fast.load(Ordering::SeqCst) {
        while sh.finalising.load(Ordering::SeqCst) > 0 && started.elapsed().as_secs() < 900 {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    // a post-game ffmpeg is killed by the quit (its busy check) and the round returns: wait for that, so no ffmpeg
    // outlives us and none is running when the next start begins a new one on the same .part (review #1)
    let pg = Instant::now();
    while sh.pg_active.load(Ordering::SeqCst) && pg.elapsed().as_secs() < 30 {
        std::thread::sleep(Duration::from_millis(100));
    }
    if sh.pg_active.load(Ordering::SeqCst) {
        applog::warn("the post-game round did not stop within 30 s; exiting (its ffmpeg dies with the app's job object)");
    }
    sh.set_status("rift-recorder: exiting".into());
    for _ in 0..100 {
        if sh.hwnd.load(Ordering::SeqCst) != 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    tray::post_exit(&sh);
}
