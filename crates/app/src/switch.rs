//! The on/off switch. Disconnected from Regimen 2026-11-30: real runs are always on and never call Regimen; only a
//! --simulate script's fake answer drives it (tests of the switch-off paths). Was: Regimen's switch (recorder.py switch_on / switch_loop). The answer is applied to the local off file through
//! rift_core::switch, so the state survives restarts and an offline server. In test mode the GET carries no `state`
//! parameter: Regimen's heartbeat only records a state when `state` is idle/client/recording, so a test instance is
//! invisible to the Games page (recorder_switch.heartbeat; without `state` the call is a plain status read).
use crate::shared::Shared;
use rift_core::switch;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

pub struct SwitchCtl {
    pub off_file: PathBuf,
    pub shared: Arc<Shared>,
    /// simulation: the answer instead of the HTTP call
    pub fake: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl SwitchCtl {
    /// One GET (3 s timeout). Returns the switch state afterwards; unreachable keeps the last answer.
    pub fn check(&self) -> bool {
        // Disconnected from Regimen (Jason 2026-11-30): only a simulation's fake answer can switch off; no HTTP.
        let Some(f) = &self.fake else { return true };
        let answer = Some(f());
        let last = self.shared.switch_on.load(Ordering::SeqCst);
        let now = switch::apply(&self.off_file, last, answer);
        if now != last {
            crate::applog::info(&format!("switched {} on Regimen", if now { "on" } else { "off" }));
        }
        self.shared.switch_on.store(now, Ordering::SeqCst);
        now
    }

    /// recorder.py switch_loop(): every 60 s, every 15 s while recording.
    pub fn run_loop(self) {
        while !self.shared.quit.load(Ordering::SeqCst) {
            self.check();
            for i in 0..60 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                if self.shared.quit.load(Ordering::SeqCst) {
                    return;
                }
                if self.shared.phase() == crate::logic::Phase::Recording && i >= 14 {
                    break;
                }
            }
        }
    }
}
