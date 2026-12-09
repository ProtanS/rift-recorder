//! Background threads: the finaliser (stopped recording -> MP4 in its folder -> queued), the post-game round
//! (rift_core::postgame::run_round, only while no game runs) and the mark handler.
use crate::alert::Alerter;
use crate::applog;
use crate::finalise;
use crate::logic::{add_mark, MarkOutcome};
use crate::shared::Shared;
use rift_core::config::Paths;
use rift_core::postgame::{run_round_with, Tools};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

const NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL: u32 = 0x0000_4000;

fn sleep_unless_quit(sh: &Shared, secs: u64) -> bool {
    for _ in 0..secs * 10 {
        if sh.quit.load(Ordering::SeqCst) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    sh.quit.load(Ordering::SeqCst)
}

/// Find `name` (e.g. "ffmpeg.exe") in a PATH string (`;`-separated, as on Windows). Pure, so it is tested.
pub fn which_in(path_var: &str, name: &str, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    path_var.split(';').map(str::trim).filter(|d| !d.is_empty()).map(|d| Path::new(d.trim_matches('"')).join(name)).find(|p| exists(p))
}

/// ffmpeg and ffprobe, resolved once at startup (a task started at logon can have a shorter PATH than a shell).
pub struct FfTools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub missing: Vec<&'static str>,
}

pub fn resolve_ff() -> FfTools {
    let path = std::env::var("PATH").unwrap_or_default();
    let find = |n: &str| which_in(&path, n, &|p| p.is_file());
    let (ffmpeg, ffprobe) = (find("ffmpeg.exe"), find("ffprobe.exe"));
    let mut missing = Vec::new();
    if ffmpeg.is_none() {
        missing.push("ffmpeg");
    }
    if ffprobe.is_none() {
        missing.push("ffprobe");
    }
    FfTools { ffmpeg: ffmpeg.unwrap_or_else(|| PathBuf::from("ffmpeg")), ffprobe: ffprobe.unwrap_or_else(|| PathBuf::from("ffprobe")), missing }
}

/// One job object for the whole app with KILL_ON_JOB_CLOSE: every ffmpeg child is put in it, so if rift-recorder is
/// killed (taskkill /f, a crash) Windows kills its ffmpeg with it instead of leaving an orphan that keeps writing a .part.
fn kill_on_close_job() -> Option<isize> {
    use std::sync::OnceLock;
    use windows::core::PCWSTR;
    use windows::Win32::System::JobObjects::*;
    static JOB: OnceLock<Option<isize>> = OnceLock::new();
    *JOB.get_or_init(|| unsafe {
        let h = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(h, JobObjectExtendedLimitInformation, &info as *const _ as *const std::ffi::c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32).ok()?;
        Some(h.0 as isize)
    })
}

fn put_in_job(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::AssignProcessToJobObject;
    if let Some(j) = kill_on_close_job() {
        unsafe {
            let _ = AssignProcessToJobObject(HANDLE(j as *mut _), HANDLE(child.as_raw_handle()));
        }
    }
}

/// ffmpeg / ffprobe as recorder.py runs them: low priority, no console window, killed when a game starts.
pub struct AppTools {
    pub busy: Arc<dyn Fn() -> bool + Send + Sync>,
    pub quit: Arc<dyn Fn() -> bool + Send + Sync>,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// where Fortnite's log and replays are (the kills of a Fortnite match come from its replay file)
    pub fortnite: crate::fortnite_replay::Where,
    /// what the replay lookup found for a waiting job (so a retry every few seconds does not read the log again)
    pub replay_cache: Arc<crate::fortnite_replay::Cache>,
    /// the round is doing real work now (the tray's "finishing" and the updater's idle check look at this)
    pub working: Arc<dyn Fn() + Send + Sync>,
}

impl Tools for AppTools {
    fn fortnite_replay(&self, job: &rift_core::queue::Job, original: &Path) -> rift_core::postgame::FnReplay {
        use rift_core::postgame::FnReplay;
        let age = std::fs::metadata(original).ok().and_then(|m| m.modified().ok()).and_then(|m| m.elapsed().ok()).map_or(0.0, |d| d.as_secs_f64());
        let r = crate::fortnite_replay::lookup(&self.fortnite, job, age, &self.replay_cache);
        // one line, once per outcome change (a waiting job is asked again every few seconds)
        let note = match &r {
            FnReplay::Found(f) => Some(format!("replay: {} events, {} eliminations, placement {:?}", f.events.len(), f.elims, f.placement)),
            FnReplay::Absent(why) => Some(format!("no kills from the replay for {}: {why}", original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())),
            FnReplay::Wait(_) => None,
        };
        if let Some(n) = note {
            applog::info(&n);
            self.replay_cache.lock().unwrap_or_else(|e| e.into_inner()).remove(&job.src);
        }
        r
    }

    fn work_started(&self) {
        (self.working)();
    }

    fn ffmpeg(&self, args: &[String]) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        let mut child = Command::new(&self.ffmpeg)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .creation_flags(NO_WINDOW | BELOW_NORMAL)
            .spawn()?;
        put_in_job(&child);
        let mut err = child.stderr.take();
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(e) = err.as_mut() {
                let _ = io::Read::read_to_string(e, &mut s);
            }
            s
        });
        loop {
            if let Some(st) = child.try_wait()? {
                let text = reader.join().unwrap_or_default();
                if st.success() {
                    return Ok(());
                }
                let tail: String = text.chars().rev().take(500).collect::<Vec<_>>().into_iter().rev().collect();
                return Err(io::Error::new(io::ErrorKind::Other, format!("ffmpeg failed: {tail}")));
            }
            if (self.busy)() {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(io::Error::new(io::ErrorKind::Interrupted, "game started"));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn duration(&self, path: &Path) -> Option<f64> {
        use std::os::windows::process::CommandExt;
        // ffprobe first (what recorder.py used); our own mvhd reader when ffprobe is missing or fails
        let probed = Command::new(&self.ffprobe)
            .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
            .arg(path)
            .stdin(Stdio::null())
            .creation_flags(NO_WINDOW | BELOW_NORMAL)
            .output()
            .ok()
            .and_then(|out| String::from_utf8_lossy(&out.stdout).trim().parse().ok());
        probed.or_else(|| rift_mux::demux::duration_secs(path))
    }

    fn lookup_game_id(&self, started_ts: f64) -> Option<u64> {
        crate::inputs::lookup_game_id(started_ts, &*self.quit)
    }
}

/// Turn a caught panic into text.
pub fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into())
}

pub fn finaliser(paths: Paths, sh: Arc<Shared>, alerter: Arc<Alerter>, rx: Receiver<PathBuf>, lookup: Box<dyn Fn(f64) -> Option<u64> + Send>) {
    while let Ok(job_file) = rx.recv() {
        // Wait until the first real game check has happened (a recording left by a crash is found at startup, when the
        // app does not know yet whether a game runs: review #6), and for the game to end: rewriting a 2 GB file costs disk
        // time. A Quit does not wait.
        while (!sh.game_checked.load(Ordering::SeqCst) || sh.game_running.load(Ordering::SeqCst)) && !sh.quit.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(500));
        }
        if sh.quit_fast.load(Ordering::SeqCst) || (sh.quit.load(Ordering::SeqCst) && !sh.game_checked.load(Ordering::SeqCst)) {
            applog::info(&format!("shutdown: {} is finalised at the next start", job_file.display()));
            sh.finalising.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let mut tries = 0;
        loop {
            tries += 1;
            // a panic inside must not leave `finalising` counted (Quit would wait for it) or kill the thread
            let paths = crate::live::paths(&paths); // the folders of the newest settings
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| finalise::finalise(&paths, &job_file, &mut |ts| lookup(ts), &sh.queue_lock)));
            let r = r.unwrap_or_else(|p| Err(format!("panic: {}", panic_text(&*p))));
            match r {
                Ok(finalise::Outcome::Saved(dst)) => {
                    applog::info(&format!("saved {}", dst.display()));
                    alerter.clear("finalise");
                    break;
                }
                Ok(finalise::Outcome::Discarded(why)) => {
                    applog::warn(&format!("nothing to keep: {why}"));
                    break;
                }
                Err(e) => {
                    applog::error(&format!("finalise failed (try {tries}): {e}"));
                    if tries >= 3 || sh.quit.load(Ordering::SeqCst) {
                        alerter.raise("finalise", &format!("finalising a recording failed: {e}. The recording stays in .recording and is retried at the next start."));
                        break;
                    }
                    if sleep_unless_quit(&sh, 60) {
                        break;
                    }
                }
            }
        }
        sh.finalising.fetch_sub(1, Ordering::SeqCst);
    }
}

fn queue_nonempty(file: &Path) -> bool {
    match std::fs::read_to_string(file) {
        Ok(t) => {
            let t: String = t.split_whitespace().collect();
            t != "[]" && !t.is_empty()
        }
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

pub fn postgame(base: Paths, sh: Arc<Shared>, alerter: Arc<Alerter>, tools: AppTools) {
    let mut fails = 0u32;
    let busy: Arc<dyn Fn() -> bool + Send + Sync> = tools.busy.clone();
    while !sh.quit.load(Ordering::SeqCst) {
        if sleep_unless_quit(&sh, 5) {
            break;
        }
        let (paths, limits) = (crate::live::paths(&base), crate::live::get().map(|a| a.limits()).unwrap_or_default());
        if busy() || !queue_nonempty(&paths.queue_file()) {
            continue;
        }
        // "post-game active" (the tray's finishing, the updater's idle check) only once the round really works: a Fortnite job that
        // is just waiting for its replay file asks again every few seconds and must not hold either
        let round = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = sh.queue_lock.lock().unwrap_or_else(|e| e.into_inner());
            run_round_with(&paths, &limits, &tools, &*busy)
        }));
        sh.pg_active.store(false, Ordering::SeqCst);
        let report = match round {
            Ok(r) => r,
            Err(p) => {
                let msg = panic_text(&*p);
                applog::error(&format!("post-game round panicked: {msg}"));
                alerter.raise("postgame-panic", &format!("the post-game round crashed: {msg}"));
                sleep_unless_quit(&sh, 60);
                continue;
            }
        };
        for p in &report.pruned {
            applog::info(&format!("pruned {}", p.display()));
        }
        if let Some(p) = &report.processed {
            applog::info(&format!("post-game done: {}", p.display()));
        }
        if report.queue_corrupt {
            applog::error("queue.json is corrupt: backed up, nothing processed or pruned");
            alerter.raise("queue-corrupt", "queue.json is corrupt. A copy was saved next to it; nothing is processed or pruned until it is fixed.");
            sleep_unless_quit(&sh, 60);
            continue;
        }
        alerter.clear("queue-corrupt");
        if report.failed {
            fails += 1;
            applog::warn(&format!("post-processing failed ({fails} in a row)"));
            if fails >= 3 {
                alerter.raise("postgame", "post-game processing (review copy) failed 3 times in a row; see rift-recorder.log");
            }
            sleep_unless_quit(&sh, 60);
        } else if report.processed.is_some() {
            fails = 0;
            alerter.clear("postgame");
        }
    }
}

fn beep(ok: bool) {
    use windows::Win32::System::Diagnostics::Debug::Beep;
    unsafe {
        let _ = if ok { Beep(1400, 90) } else { Beep(400, 200) };
    }
}

/// One thread per app: takes the mark when the hotkey was pressed (the Live Client is asked here, not on the UI thread).
pub fn marks(rx: Receiver<()>, sh: Arc<Shared>, game_time: Box<dyn Fn() -> Option<f64> + Send>) {
    while rx.recv().is_ok() {
        if sh.marks.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            continue; // no game being recorded
        }
        let t = game_time();
        let out = add_mark(&mut sh.marks.lock().unwrap_or_else(|e| e.into_inner()), t);
        match out {
            MarkOutcome::Added(t) => {
                beep(true);
                applog::info(&format!("mark at {}:{:02}", t as i64 / 60, t as i64 % 60));
            }
            MarkOutcome::ClockNotStarted => beep(false),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_finds_the_first_match_on_a_path() {
        let has = |p: &Path| p == Path::new(r"C:\tools\ffmpeg.exe") || p == Path::new(r"D:\other\ffmpeg.exe");
        assert_eq!(which_in(r#"C:\x;"C:\tools";D:\other"#, "ffmpeg.exe", &has), Some(PathBuf::from(r"C:\tools\ffmpeg.exe")));
        assert_eq!(which_in(r"C:\x;;", "ffmpeg.exe", &has), None);
        assert_eq!(which_in("", "ffmpeg.exe", &has), None);
    }

    #[test]
    fn a_panic_text_is_recovered() {
        let r = std::panic::catch_unwind(|| panic!("boom {}", 7));
        assert_eq!(panic_text(&*r.unwrap_err()), "boom 7");
        let r = std::panic::catch_unwind(|| panic!("plain"));
        assert_eq!(panic_text(&*r.unwrap_err()), "plain");
    }

    #[test]
    fn queue_nonempty_cases() {
        let dir = std::env::temp_dir().join(format!("rift-app-q-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("queue.json");
        assert!(!queue_nonempty(&f));
        std::fs::write(&f, "[]").unwrap();
        assert!(!queue_nonempty(&f));
        std::fs::write(&f, "[\r\n]").unwrap();
        assert!(!queue_nonempty(&f));
        std::fs::write(&f, "[{\"src\":\"a\"}]").unwrap();
        assert!(queue_nonempty(&f));
        std::fs::write(&f, "{bad").unwrap();
        assert!(queue_nonempty(&f), "corrupt counts: the round reports it");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// state\capture-secs\<part name>.csv for a new recording (record.rs SessionOpts::secs_csv); files older than 30 days
/// there are deleted first (~100 KB per game).
pub fn capture_csv(state: &std::path::Path, part: &std::path::Path) -> Option<std::path::PathBuf> {
    let dir = state.join("capture-secs");
    std::fs::create_dir_all(&dir).ok()?;
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let month = std::time::Duration::from_secs(30 * 86_400);
        for e in rd.flatten() {
            if e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map_or(false, |a| a > month) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let name = part.file_name()?.to_string_lossy().trim_end_matches(".mp4.part").to_string();
    Some(dir.join(format!("{name}.csv")))
}
