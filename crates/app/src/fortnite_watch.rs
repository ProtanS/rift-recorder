//! Watches Fortnite: is FortniteClient-Win64-Shipping.exe running, and what do the new lines of FortniteGame.log say.
//! No Windows dependency (the process lookups are handed in), so the whole thing is tested on Linux with a temp log.
//!
//! Cost: while nobody needs Fortnite (recording off, Fortnite switched off) nothing at all. While it is wanted but not
//! running: one process lookup by exe name every `FIND_EVERY_S` s. While it runs: one `stat` of the log per call and a
//! read of only the new bytes, plus one cheap "is this pid alive" check.
use crate::logic::FnPoll;
use rift_league::fortnite::{Action, Detector};
use rift_league::fortnite_tail::LogTail;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

/// Looking for the process (a Toolhelp snapshot) is done at most this often while Fortnite is not known.
pub const FIND_EVERY_S: f64 = 3.0;
/// While Fortnite is not known, the process list is only looked at when its log file changed (a launch writes it at once),
/// plus this often as a safety net: measured, a snapshot every 3 s cost 0.17% of a core for nothing.
pub const SAFETY_FIND_S: f64 = 60.0;
/// A log that already existed when we attached counts as "a match is on" only if it was written this recently.
const FRESH_S: u64 = 120;

pub struct FortniteWatch {
    tail: LogTail,
    det: Detector,
    pid: Option<u32>,
    next_find: Option<Instant>,
    last_find: Option<Instant>,
    last_stat: Option<(Option<SystemTime>, u64)>,
    find: Box<dyn FnMut() -> Option<u32> + Send>,
    alive: Box<dyn Fn(u32) -> bool + Send>,
    /// when the process started (unix seconds): a log last written before that is from an earlier launch
    started: Box<dyn Fn(u32) -> Option<f64> + Send>,
}

impl FortniteWatch {
    pub fn new(log: &Path, find: Box<dyn FnMut() -> Option<u32> + Send>, alive: Box<dyn Fn(u32) -> bool + Send>, started: Box<dyn Fn(u32) -> Option<f64> + Send>) -> FortniteWatch {
        FortniteWatch { tail: LogTail::new(log), det: Detector::new(), pid: None, next_find: None, last_find: None, last_stat: None, find, alive, started }
    }

    fn forget(&mut self) {
        self.pid = None;
        self.next_find = None;
        self.last_find = None;
        self.last_stat = None;
        self.tail.detach();
        self.det.reset();
    }

    /// `want` false: stop watching and spend nothing (the next `want` reads the log's history again).
    pub fn poll(&mut self, want: bool) -> FnPoll {
        if !want {
            if self.pid.is_some() || self.next_find.is_some() {
                self.forget();
            }
            return FnPoll::default();
        }
        if let Some(p) = self.pid {
            if !(self.alive)(p) {
                // Fortnite closed: the log it wrote is history now
                self.forget();
                return FnPoll::default();
            }
        }
        if self.pid.is_none() {
            let now = Instant::now();
            let spaced = self.next_find.map_or(true, |t| now >= t);
            let stat = std::fs::metadata(self.tail.path()).ok().map(|m| (m.modified().ok(), m.len()));
            let safety = self.last_find.map_or(true, |t| now.duration_since(t).as_secs_f64() >= SAFETY_FIND_S);
            if !(spaced && (stat != self.last_stat || safety)) {
                return FnPoll::default();
            }
            self.next_find = Some(now + Duration::from_secs_f64(FIND_EVERY_S));
            self.last_find = Some(now);
            self.last_stat = stat;
            self.pid = (self.find)();
            if self.pid.is_none() {
                return FnPoll::default();
            }
        }
        let mut acts: Vec<Action> = Vec::new();
        let was_in_match = self.det.in_match();
        let det = &mut self.det;
        let polled = self.tail.poll(|line| acts.extend(det.feed(line)));
        let mut out = FnPoll { pid: self.pid, actions: Vec::new(), synced: None };
        match polled {
            Ok(p) if p.first_read => {
                // the log was already there when we started: its actions are history; only the state counts
                let modified = self.tail.modified();
                let fresh = modified.and_then(|m| SystemTime::now().duration_since(m).ok()).map_or(false, |a| a.as_secs() < FRESH_S);
                // a log last written before this process started belongs to an earlier launch (the new log is not there yet)
                let from_earlier_launch = match (modified.and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok()), self.pid.and_then(|p| (self.started)(p))) {
                    (Some(m), Some(s)) => m.as_secs_f64() + 2.0 < s,
                    _ => false,
                };
                if !fresh || from_earlier_launch {
                    self.det.reset();
                }
                out.synced = Some(self.det.in_match());
                // the history's actions are not replayed, except who is signed in (the replay lookup needs it)
                out.actions = acts.into_iter().filter(|a| matches!(a, Action::Account(_))).collect();
            }
            Ok(p) => {
                // a new launch's log replaced the old one: whatever match the old one was in is over
                if p.restarted && was_in_match {
                    acts.insert(0, Action::MatchEnd { tail_s: 0.0, why: "Fortnite was restarted" });
                }
                out.actions = acts;
            }
            Err(_) => {} // the file is busy this second: next time
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;

    const START: &str = "[2026.12.08-02.00.00:000][  1]LogLoad: LoadMap: 1.2.3.4:9000/Vega_Map/Maps/Vega_Terrain?x?game=/Game/Athena/Athena_GameMode.Athena_GameMode_C\n";
    const DEATH: &str = "[2026.12.08-02.05.00:000][ 70]LogFort: Warning: AFortPlayerControllerAthena::FixupInvalidRespawnVisuals has been triggered. also triggering OnPlayerPawnDied().Broadcast(PlayerDeathReport)\n";
    const END: &str = "[2026.12.08-02.05.01:000][ 71]LogFort: ClientSendEndBattleRoyaleMatchForPlayer_Implementation: 0\n";

    struct Rig {
        dir: std::path::PathBuf,
        log: std::path::PathBuf,
        up: Arc<AtomicBool>,
        finds: Arc<AtomicU32>,
        w: FortniteWatch,
    }

    fn rig(n: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("rift-fnwatch-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("FortniteGame.log");
        let (up, finds) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU32::new(0)));
        let (u1, f1, u2) = (up.clone(), finds.clone(), up.clone());
        let w = FortniteWatch::new(
            &log,
            Box::new(move || {
                f1.fetch_add(1, Ordering::SeqCst);
                u1.load(Ordering::SeqCst).then_some(4242)
            }),
            Box::new(move |_| u2.load(Ordering::SeqCst)),
            Box::new(|_| Some(0.0)),
        );
        Rig { dir, log, up, finds, w }
    }

    fn append(p: &Path, text: &str) {
        std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap().write_all(text.as_bytes()).unwrap();
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn nothing_is_looked_at_while_not_wanted_and_the_process_lookup_is_throttled() {
        let mut r = rig("idle");
        for _ in 0..5 {
            assert_eq!(r.w.poll(false), FnPoll::default());
        }
        assert_eq!(r.finds.load(Ordering::SeqCst), 0, "no process lookup while not wanted");
        for _ in 0..50 {
            assert_eq!(r.w.poll(true).pid, None);
        }
        assert_eq!(r.finds.load(Ordering::SeqCst), 1, "50 quick polls = one lookup (every 3 s)");
        // nothing changes (no log): no further lookups however long we wait, until the 60 s safety net
        for _ in 0..5 {
            r.w.next_find = Some(Instant::now());
            r.w.poll(true);
        }
        assert_eq!(r.finds.load(Ordering::SeqCst), 1, "an unchanged log is not a reason to scan the process list");
        // a launch writes the log: the next due poll looks (and finds it)
        r.up.store(true, Ordering::SeqCst);
        append(&r.log, "Log file open, x\n");
        r.w.next_find = Some(Instant::now());
        assert_eq!(r.w.poll(true).pid, Some(4242));
        assert_eq!(r.finds.load(Ordering::SeqCst), 2);
        // the safety net: no log change but a minute passed
        let mut r2 = rig("safety");
        r2.w.poll(true);
        r2.w.next_find = Some(Instant::now());
        r2.w.last_find = Some(Instant::now() - Duration::from_secs(61));
        r2.w.poll(true);
        assert_eq!(r2.finds.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn live_lines_become_actions_and_history_becomes_a_state() {
        let mut r = rig("live");
        // Fortnite already runs, in a match, with a fresh log: the history is a state, not actions
        append(&r.log, &format!("Log file open, 12/07/26 20:49:20\n{START}"));
        r.up.store(true, Ordering::SeqCst);
        let p = r.w.poll(true);
        assert_eq!((p.pid, p.synced, p.actions.len()), (Some(4242), Some(true), 0));
        // new lines: actions, one poll later
        append(&r.log, DEATH);
        let p = r.w.poll(true);
        assert!(matches!(p.actions.as_slice(), [Action::Death { at_unix: Some(_) }]), "{p:?}");
        append(&r.log, END);
        let p = r.w.poll(true);
        assert!(matches!(p.actions.as_slice(), [Action::MatchEnd { .. }]));
        assert_eq!(r.w.poll(true), FnPoll { pid: Some(4242), actions: vec![], synced: None }, "nothing new, nothing reported");
        // a new launch replaces the log with a shorter one: the old match is forgotten, the new one is live
        std::fs::write(&r.log, format!("Log file open, 12/08/26 10:00:00\n{START}")).unwrap();
        let p = r.w.poll(true);
        assert_eq!(p.actions, vec![Action::MatchStart]);
    }

    #[test]
    fn a_log_that_was_not_written_for_minutes_is_not_a_running_match() {
        let mut r = rig("stale");
        append(&r.log, &format!("Log file open, x\n{START}"));
        let old = SystemTime::now() - Duration::from_secs(3600);
        std::fs::OpenOptions::new().write(true).open(&r.log).unwrap().set_modified(old).unwrap();
        r.up.store(true, Ordering::SeqCst);
        assert_eq!(r.w.poll(true).synced, Some(false), "a crashed session's last LoadMap is not now");
    }

    #[test]
    fn a_new_launchs_log_ends_the_match_the_old_one_was_in() {
        let mut r = rig("relaunch");
        append(&r.log, &format!("Log file open, x\n{START}"));
        r.up.store(true, Ordering::SeqCst);
        assert_eq!(r.w.poll(true).synced, Some(true));
        // Fortnite crashed and was started again: the new log has no match yet
        std::fs::write(&r.log, "Log file open, y\n[2026.12.08-03.00.00:000][  0]LogLoad: LoadMap: /Game/Maps/Frontend?Name=Player\n").unwrap();
        let p = r.w.poll(true);
        assert!(matches!(p.actions.first(), Some(Action::MatchEnd { tail_s, .. }) if *tail_s == 0.0), "{p:?}");
    }

    #[test]
    fn a_log_older_than_the_process_is_an_earlier_launchs_and_starts_nothing() {
        let dir = std::env::temp_dir().join(format!("rift-fnwatch-{}-stale2", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("FortniteGame.log");
        append(&log, &format!("Log file open, x\n{START}")); // written just now, in a match (a crash a few seconds ago)
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs_f64();
        // the process started 30 s after that log was last written
        let mut w = FortniteWatch::new(&log, Box::new(|| Some(7)), Box::new(|_| true), Box::new(move |_| Some(now + 30.0)));
        let p = w.poll(true);
        assert_eq!((p.pid, p.synced), (Some(7), Some(false)), "no phantom match");
        // the process started before the log's last write: the match counts
        let mut w = FortniteWatch::new(&log, Box::new(|| Some(7)), Box::new(|_| true), Box::new(move |_| Some(now - 30.0)));
        assert_eq!(w.poll(true).synced, Some(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_fortnite_and_switching_off_drop_the_state() {
        let mut r = rig("close");
        append(&r.log, &format!("Log file open, x\n{START}"));
        r.up.store(true, Ordering::SeqCst);
        assert_eq!(r.w.poll(true).synced, Some(true));
        r.up.store(false, Ordering::SeqCst);
        assert_eq!(r.w.poll(true).pid, None, "process gone");
        // started again and in a match: read as new history
        r.up.store(true, Ordering::SeqCst);
        r.w.next_find = None;
        r.w.last_find = None;
        assert_eq!(r.w.poll(true).synced, Some(true));
        assert_eq!(r.w.poll(false), FnPoll::default());
        r.w.next_find = None;
        r.w.last_find = None;
        assert_eq!(r.w.poll(true).synced, Some(true), "after being switched off the log is read again from the start");
    }
}
