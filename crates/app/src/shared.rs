//! State shared between the tray (UI thread), the supervisor, the switch check, the finaliser and the post-game thread.
use crate::logic::Phase;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU8, AtomicUsize, Ordering};
use std::sync::Mutex;

pub struct Shared {
    /// Quit asked (tray, Ctrl+C, shutdown): stop recording, finish pending work, exit
    pub quit: AtomicBool,
    /// Windows is shutting down: stop recording and leave the .part for the next start, do not wait for finalising
    pub quit_fast: AtomicBool,
    /// the supervisor has stopped the recording (what WM_ENDSESSION waits for)
    pub stopped: AtomicBool,
    pub game_running: AtomicBool,
    /// the supervisor has made its first game check (startup recovery waits for it, review #6)
    pub game_checked: AtomicBool,
    pub switch_on: AtomicBool,
    /// the live on/off settings (recording.enabled, recording.games.*), kept current by the supervisor's tick
    pub enabled: AtomicBool,
    pub league_on: AtomicBool,
    pub fortnite_on: AtomicBool,
    /// settings `updates.auto`, kept current by the supervisor's tick (live)
    pub auto_update: AtomicBool,
    /// a Fortnite process runs (seen by the watcher while Fortnite is watched)
    pub fortnite_up: AtomicBool,
    /// the version of a downloaded, verified update waiting to be applied
    pub update_ready: Mutex<Option<String>>,
    /// QPC (100 ns) of tick 0 of the Fortnite recording that runs, 0 = none: a mark's time is seconds since then
    pub fortnite_t0: AtomicI64,
    phase: AtomicU8,
    pub finalising: AtomicUsize,
    pub pg_active: AtomicBool,
    pub status: Mutex<String>,
    /// the tray window (HWND as isize), 0 until created
    pub hwnd: AtomicIsize,
    /// game-time marks while a game is being recorded (None otherwise)
    pub marks: Mutex<Option<Vec<f64>>>,
    /// queue.json: the finaliser enqueues, the post-game round rewrites
    pub queue_lock: Mutex<()>,
}

impl Shared {
    pub fn new(switch_on: bool) -> Shared {
        Shared {
            quit: AtomicBool::new(false),
            quit_fast: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            game_running: AtomicBool::new(false),
            game_checked: AtomicBool::new(false),
            switch_on: AtomicBool::new(switch_on),
            enabled: AtomicBool::new(true),
            league_on: AtomicBool::new(true),
            fortnite_on: AtomicBool::new(true),
            auto_update: AtomicBool::new(true),
            fortnite_up: AtomicBool::new(false),
            update_ready: Mutex::new(None),
            fortnite_t0: AtomicI64::new(0),
            phase: AtomicU8::new(0),
            finalising: AtomicUsize::new(0),
            pg_active: AtomicBool::new(false),
            status: Mutex::new(String::new()),
            hwnd: AtomicIsize::new(0),
            marks: Mutex::new(None),
            queue_lock: Mutex::new(()),
        }
    }

    pub fn set_phase(&self, p: Phase) {
        self.phase.store(p as u8, Ordering::SeqCst);
    }

    pub fn phase(&self) -> Phase {
        match self.phase.load(Ordering::SeqCst) {
            1 => Phase::Client,
            2 => Phase::Recording,
            3 => Phase::Finalising,
            4 => Phase::PostGame,
            _ => Phase::Idle,
        }
    }

    pub fn background(&self) -> Option<Phase> {
        if self.finalising.load(Ordering::SeqCst) > 0 {
            Some(Phase::Finalising)
        } else if self.pg_active.load(Ordering::SeqCst) {
            Some(Phase::PostGame)
        } else {
            None
        }
    }

    pub fn set_status(&self, s: String) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// What the status line adds: recording switched off, an update waiting ("" otherwise).
pub fn off_detail(sh: &Shared) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !sh.enabled.load(Ordering::SeqCst) {
        parts.push("recording is off".into());
    }
    if let Some(v) = sh.update_ready.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        parts.push(format!("Update ready (v{v})"));
    }
    parts.join(", ")
}

/// "idle", "recording game 5689..", with the switch and test mode: the tray's status line and tooltip.
pub fn status_line(phase: Phase, switch_on: bool, test: bool, detail: &str) -> String {
    let mut s = String::from("rift-recorder");
    if test {
        s.push_str(" [test]");
    }
    s.push_str(": ");
    s.push_str(phase.name());
    if !detail.is_empty() {
        s.push_str(" (");
        s.push_str(detail);
        s.push(')');
    }
    if !switch_on {
        s.push_str(", switched off on Regimen");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_round_trips_through_the_atomic() {
        let s = Shared::new(true);
        for p in [Phase::Idle, Phase::Client, Phase::Recording, Phase::Finalising, Phase::PostGame] {
            s.set_phase(p);
            assert_eq!(s.phase(), p);
        }
    }

    #[test]
    fn background_prefers_finalising() {
        let s = Shared::new(true);
        assert_eq!(s.background(), None);
        s.pg_active.store(true, Ordering::SeqCst);
        assert_eq!(s.background(), Some(Phase::PostGame));
        s.finalising.fetch_add(1, Ordering::SeqCst);
        assert_eq!(s.background(), Some(Phase::Finalising));
    }

    #[test]
    fn status_text() {
        assert_eq!(status_line(Phase::Idle, true, false, ""), "rift-recorder: idle");
        assert_eq!(status_line(Phase::Recording, false, true, "game 5"), "rift-recorder [test]: recording (game 5), switched off on Regimen");
    }
}
