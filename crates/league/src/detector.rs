//! Start/stop decision for one game: a port of recorder.py's record() (lines 452-537) and of the cache rule in
//! watch_client() (lines 426-435). Pure: no clocks, no I/O. The caller feeds `(t, Input)` with `t` in seconds and
//! carries out the returned Actions.
//!
//! Inputs come from the app: GameWindow / GameWindowGone are the game process (recorder.py checks it with
//! window_pid() and psutil.pid_exists()), Session is one `/lol-gameflow/v1/session` answer (None = client
//! unreachable), GameStats / Events are the Live Client answers, SwitchOn / SwitchOff are Regimen's switch.
//! SwitchOn is not in the brief's list: record() needs the switch state at game start (line 472), and an Off-only
//! input could never turn it back on. Tick is a backstop only (see WAIT_BACKSTOP_S).

use crate::lcu::{GameflowPhase, Session};
use crate::live::LiveEvent;

/// recorder.py END_GRACE_S (line 49): keep recording this long after the GameEnd event (record() line 508).
pub const END_GRACE_S: f64 = 4.0;
/// recorder.py SESS_MAX_AGE_S (line 423): a cached champ-select session is used for this long.
pub const SESS_MAX_AGE_S: f64 = 300.0;
/// recorder.py record() lines 456-468: `for _ in range(15)` with a 1 s sleep between polls, so the loop gives up
/// after about 15 s. DEVIATION: the port decides on elapsed time (this many seconds since the GameWindow input),
/// not on the count of Session inputs. The app may feed Session from the websocket, where 15 answers can arrive in
/// well under a second, and a real game would then be skipped.
pub const POLL_WINDOW_S: f64 = 15.0;
/// recorder.py record() line 499: the game clock is only trusted once gameTime >= 20.
pub const GAME_CLOCK_START_S: f64 = 20.0;
/// NOT in recorder.py. Backstop: if the app feeds no Session answer at all, give up after this long. recorder.py
/// has no clock limit because its 15 polls already take at most ~60 s (15 x (3 s timeout + 1 s sleep)).
pub const WAIT_BACKSTOP_S: f64 = 90.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// RiotWindowClass window of a League of Legends.exe process appeared (recorder.py game_pid(), line 136).
    GameWindow { pid: u32 },
    /// The game process is gone (recorder.py `psutil.pid_exists(pid)` is False, line 493).
    GameWindowGone,
    /// One session answer; None = client unreachable / error body.
    Session(Option<Session>),
    /// Live Client gamestats (gameTime) and seconds since the recording started (OBS outputDuration, line 500).
    GameStats { game_time: f64, rec_s: f64 },
    /// Live Client eventdata, the events the app read this tick.
    Events(Vec<LiveEvent>),
    /// Regimen switch seen on (recorder.py switch_on(), line 472 is checked at game start).
    SwitchOn,
    /// Regimen switch seen off: while recording, stop now (line 510-512, one-second check).
    SwitchOff,
    Tick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// GameEnd event, then END_GRACE_S of recording (lines 506-509).
    GameEnd,
    /// The game process exited (loop condition line 493 false).
    ProcessExit,
    /// Regimen switched off mid-game (lines 510-512).
    SwitchedOff,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// OBS StartRecord (line 485). game_id None when the session had 0 / no gameId (line 537 `game_id or None`).
    StartRecording { game_id: Option<u64>, queue_id: Option<i64>, pid: u32 },
    /// Not recording. `reason` is the recorder.py log text (without the timestamp) for that branch.
    Skip { reason: String },
    /// The in-game clock started: offset = seconds into the recording where 0:00 is (line 501).
    ZeroAt { offset_s: f64 },
    /// Look up the champion now (line 503-504). Emitted once, after ZeroAt.
    NeedChampion,
    /// Stop recording at `t_stop` (= GameEnd time + END_GRACE_S, line 508).
    StopAt { t_stop: f64, reason: StopReason },
    /// Stop recording now.
    StopNow { reason: StopReason },
}

/// A session cached by watch_client() (`_last_sess`, time.time() stamp, line 434).
#[derive(Debug, Clone, PartialEq)]
struct Cached {
    t: f64,
    session: Session,
}

#[derive(Debug, Clone, PartialEq)]
struct Waiting {
    pid: u32,
    window_t: f64,
    /// The process exited while we were still polling (psutil check only runs in the recording loop, line 493).
    gone: bool,
    /// The session cached in champ select, taken when record() started (line 455).
    cached: Option<Cached>,
}

#[derive(Debug, Clone, PartialEq)]
enum State {
    Idle,
    Waiting(Waiting),
    Recording { zeroed: bool },
    /// After GameEnd: the recording continues until `until` (END_GRACE_S), then the game is over.
    Stopping { until: f64 },
}

#[derive(Debug, Clone)]
pub struct Detector {
    state: State,
    /// Last Regimen switch state seen (recorder.py `_on`).
    switched_on: bool,
    /// recorder.py `done_pid` (main(), line 779-797): a process is handled once, even if it was skipped.
    done_pid: Option<u32>,
    /// `_last_sess` (watch_client): the last champ-select / live session seen while no game ran.
    cache: Option<Cached>,
    /// A game window that appeared while the previous game was still being stopped.
    pending: Option<u32>,
}

impl Default for Detector {
    fn default() -> Self {
        Self::new()
    }
}

/// recorder.py SESS_PHASES = ("ChampSelect",) + LIVE_STATES (line 422), as used by watch_client() line 430.
fn sess_phase(p: &GameflowPhase) -> bool {
    p.is_session_phase()
}

impl Detector {
    /// Switch assumed on until told otherwise (recorder.py `_on = not OFF_FILE.exists()`, line 83 at startup).
    pub fn new() -> Detector {
        Detector { state: State::Idle, switched_on: true, done_pid: None, cache: None, pending: None }
    }

    /// The caller decided not to record this game (switched off, another game is recording, queue not wanted) or stopped
    /// it on its own: forget it, so none of this game's later events (GameEnd, clock, process exit) act on anything else.
    /// The process stays handled (`done_pid`): it is not started again.
    pub fn abandon(&mut self) {
        self.state = State::Idle;
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.state, State::Idle)
    }

    pub fn feed(&mut self, t: f64, input: Input) -> Vec<Action> {
        let mut out = Vec::new();
        // The stop grace is over: back to idle, and start a game window that appeared during it.
        if let State::Stopping { until } = self.state {
            if t >= until {
                self.state = State::Idle;
                if let Some(pid) = self.pending.take() {
                    self.begin_wait(pid, t);
                }
            }
        }
        match input {
            Input::GameWindow { pid } => self.on_window(t, pid),
            Input::GameWindowGone => self.on_gone(&mut out),
            Input::Session(sess) => self.on_session(t, sess, &mut out),
            Input::GameStats { game_time, rec_s } => self.on_stats(game_time, rec_s, &mut out),
            Input::Events(evs) => self.on_events(t, &evs, &mut out),
            Input::SwitchOn => self.switched_on = true,
            Input::SwitchOff => self.on_switch_off(&mut out),
            Input::Tick => self.on_tick(t, &mut out),
        }
        out
    }

    /// main() line 797: `if pid and pid != done_pid:` then record(pid, obs).
    fn on_window(&mut self, t: f64, pid: u32) {
        if self.done_pid == Some(pid) {
            return;
        }
        match self.state {
            State::Idle => self.begin_wait(pid, t),
            State::Stopping { .. } => self.pending = Some(pid),
            // Waiting: already handling a game. Recording: the main loop is blocked in record() (line 800).
            State::Waiting(_) | State::Recording { .. } => {}
        }
    }

    /// record() start, lines 452-456: the cache is consumed here (line 455).
    fn begin_wait(&mut self, pid: u32, t: f64) {
        self.done_pid = Some(pid);
        let cached = self.cache.take();
        self.state = State::Waiting(Waiting { pid, window_t: t, gone: false, cached });
    }

    fn on_gone(&mut self, out: &mut Vec<Action>) {
        match &mut self.state {
            State::Waiting(w) => w.gone = true,
            State::Recording { .. } => {
                out.push(Action::StopNow { reason: StopReason::ProcessExit });
                self.state = State::Idle;
            }
            // The pending window's game may have exited; the input carries no pid, so only clear it.
            State::Stopping { .. } => self.pending = None,
            State::Idle => {}
        }
    }

    /// watch_client() lines 426-435: while no game runs, champ-select and live sessions are cached.
    fn on_session(&mut self, t: f64, sess: Option<Session>, out: &mut Vec<Action>) {
        let State::Waiting(w) = &mut self.state else {
            if let State::Idle = self.state {
                if let Some(s) = sess {
                    if sess_phase(&s.phase) {
                        self.cache = Some(Cached { t, session: s });
                    }
                }
            }
            return;
        };
        // record() lines 457-462.
        let answer: Option<Session> = match sess {
            Some(s) => Some(s),
            None => match &w.cached {
                // Line 458: client unreachable, and the champ-select session is fresh: use it as InProgress.
                Some(c) if t - c.t < SESS_MAX_AGE_S => {
                    Some(Session { phase: GameflowPhase::InProgress, ..c.session.clone() })
                }
                _ => None,
            },
        };
        let phase = answer.as_ref().map(|s| s.phase.clone()).unwrap_or(GameflowPhase::None);
        let live = answer.as_ref().filter(|s| s.phase.is_live()).cloned();
        if let Some(s) = live {
            self.start_game(s, out);
            return;
        }
        // Lines 466-468: after the last poll (about POLL_WINDOW_S after the window), a phase that is not live means
        // replay/spectate (or not in a game). This answer is the one being judged, so at least one was seen.
        if t - w.window_t >= POLL_WINDOW_S {
            let pid = w.pid;
            let reason = format!(
                "game process {pid} but client phase is {}: replay/spectate, not recording",
                phase.name()
            );
            out.push(Action::Skip { reason });
            self.state = State::Idle;
        }
    }

    /// record() lines 469-485: the session is live; check the switch (472), then StartRecord (485).
    fn start_game(&mut self, s: Session, out: &mut Vec<Action>) {
        let State::Waiting(w) = std::mem::replace(&mut self.state, State::Idle) else { return };
        // Line 474 logs the game id as Python prints it: 0 for champ select, which is what `game_id` holds there.
        let id_text = s.game_id.unwrap_or(0);
        if !self.switched_on {
            out.push(Action::Skip {
                reason: format!("game {id_text}: recorder is switched off on Regimen, not recording"),
            });
            return;
        }
        let game_id = s.game_id.filter(|&id| id != 0);
        out.push(Action::StartRecording { game_id, queue_id: s.queue_id, pid: w.pid });
        if w.gone {
            // The recording loop (line 493) never runs: the process was already gone when recording started.
            out.push(Action::StopNow { reason: StopReason::ProcessExit });
        } else {
            self.state = State::Recording { zeroed: false };
        }
    }

    /// Lines 498-504: once gameTime >= 20, offset = max(0, rec_s - gameTime), logged once.
    fn on_stats(&mut self, game_time: f64, rec_s: f64, out: &mut Vec<Action>) {
        if let State::Recording { zeroed } = &mut self.state {
            if !*zeroed && game_time >= GAME_CLOCK_START_S {
                *zeroed = true;
                out.push(Action::ZeroAt { offset_s: (rec_s - game_time).max(0.0) });
                out.push(Action::NeedChampion);
            }
        }
    }

    /// Lines 505-509: any GameEnd event ends the recording after END_GRACE_S.
    fn on_events(&mut self, t: f64, evs: &[LiveEvent], out: &mut Vec<Action>) {
        if let State::Recording { .. } = self.state {
            if evs.iter().any(|e| e.name == "GameEnd") {
                let until = t + END_GRACE_S;
                out.push(Action::StopAt { t_stop: until, reason: StopReason::GameEnd });
                self.state = State::Stopping { until };
            }
        }
    }

    /// Switch: lines 510-512 stop a recording at its next check; the state is kept for the next game.
    fn on_switch_off(&mut self, out: &mut Vec<Action>) {
        self.switched_on = false;
        if let State::Recording { .. } = self.state {
            out.push(Action::StopNow { reason: StopReason::SwitchedOff });
            self.state = State::Idle;
        }
    }

    fn on_tick(&mut self, t: f64, out: &mut Vec<Action>) {
        if let State::Waiting(w) = &self.state {
            if t - w.window_t >= WAIT_BACKSTOP_S {
                let reason = format!("game process {}: no client session answer in {WAIT_BACKSTOP_S} s, not recording", w.pid);
                out.push(Action::Skip { reason });
                self.state = State::Idle;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sess(phase: GameflowPhase, game_id: Option<u64>, queue: Option<i64>) -> Option<Session> {
        Some(Session { phase, game_id, queue_id: queue, game_mode: None })
    }

    fn start(d: &mut Detector, t: f64, pid: u32) -> Vec<Action> {
        d.feed(t, Input::GameWindow { pid })
    }

    #[test]
    fn happy_path_zero_champion_and_game_end() {
        let mut d = Detector::new();
        assert!(start(&mut d, 0.0, 10).is_empty());
        let a = d.feed(1.0, Input::Session(sess(GameflowPhase::InProgress, Some(77), Some(420))));
        assert_eq!(a, vec![Action::StartRecording { game_id: Some(77), queue_id: Some(420), pid: 10 }]);
        assert!(d.feed(2.0, Input::GameStats { game_time: 19.9, rec_s: 25.0 }).is_empty());
        let a = d.feed(3.0, Input::GameStats { game_time: 20.0, rec_s: 25.0 });
        assert_eq!(a, vec![Action::ZeroAt { offset_s: 5.0 }, Action::NeedChampion]);
        assert!(d.feed(4.0, Input::GameStats { game_time: 21.0, rec_s: 26.0 }).is_empty(), "ZeroAt is once");
        let a = d.feed(100.0, Input::Events(vec![LiveEvent { id: 9, name: "GameEnd".into(), time: 99.0 }]));
        assert_eq!(a, vec![Action::StopAt { t_stop: 104.0, reason: StopReason::GameEnd }]);
        assert!(d.feed(101.0, Input::GameWindowGone).is_empty(), "grace: nothing else until t_stop");
    }

    #[test]
    fn offset_is_clamped_at_zero() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 1);
        d.feed(0.5, Input::Session(sess(GameflowPhase::GameStart, Some(5), Some(420))));
        assert_eq!(d.feed(1.0, Input::GameStats { game_time: 20.0, rec_s: 15.0 }), vec![Action::ZeroAt { offset_s: 0.0 }, Action::NeedChampion]);
    }

    #[test]
    fn stopping_grace_then_next_game_on_new_pid() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 1);
        d.feed(1.0, Input::Session(sess(GameflowPhase::InProgress, Some(5), Some(420))));
        d.feed(10.0, Input::Events(vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 9.0 }]));
        // A new game window during the grace is remembered, not started.
        assert!(start(&mut d, 11.0, 2).is_empty());
        // The grace ends at t=14; the next input moves on and the pending window is handled.
        assert!(d.feed(14.5, Input::Tick).is_empty());
        let a = d.feed(15.0, Input::Session(sess(GameflowPhase::InProgress, Some(6), Some(440))));
        assert_eq!(a, vec![Action::StartRecording { game_id: Some(6), queue_id: Some(440), pid: 2 }]);
    }

    #[test]
    fn same_pid_is_not_recorded_twice() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 1);
        d.feed(1.0, Input::Session(sess(GameflowPhase::GameStart, Some(5), Some(420))));
        d.feed(2.0, Input::GameWindowGone);
        assert!(start(&mut d, 3.0, 1).is_empty(), "done_pid: the same process is handled once");
    }

    #[test]
    fn non_live_answers_in_a_burst_do_not_skip() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 7);
        for i in 0..20 {
            let a = d.feed(i as f64 * 0.02, Input::Session(sess(GameflowPhase::Lobby, None, None)));
            assert!(a.is_empty(), "burst answer {i} must not skip: {a:?}");
        }
        assert!(!d.is_idle());
    }

    #[test]
    fn non_live_answers_spread_over_15_seconds_skip() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 7);
        for i in 1..15 {
            assert!(d.feed(i as f64, Input::Session(sess(GameflowPhase::Lobby, None, None))).is_empty(), "t={i}");
        }
        let a = d.feed(15.0, Input::Session(sess(GameflowPhase::Lobby, None, None)));
        assert_eq!(a, vec![Action::Skip { reason: "game process 7 but client phase is Lobby: replay/spectate, not recording".into() }]);
    }

    #[test]
    fn live_at_14_seconds_records() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 7);
        for i in 1..14 {
            d.feed(i as f64, Input::Session(sess(GameflowPhase::Lobby, None, None)));
        }
        let a = d.feed(14.0, Input::Session(sess(GameflowPhase::InProgress, Some(8), Some(420))));
        assert_eq!(a, vec![Action::StartRecording { game_id: Some(8), queue_id: Some(420), pid: 7 }]);
    }

    #[test]
    fn abandon_forgets_the_game_and_its_process_is_not_started_again() {
        let mut d = Detector::new();
        assert!(start(&mut d, 0.0, 5).is_empty());
        let a = d.feed(1.0, Input::Session(sess(GameflowPhase::InProgress, Some(77), Some(420))));
        assert!(a.iter().any(|x| matches!(x, Action::StartRecording { .. })), "{a:?}");
        d.abandon();
        assert!(d.is_idle());
        assert!(d.feed(2.0, Input::Events(vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 9.0 }])).is_empty(), "no stop for a game nobody records");
        assert!(d.feed(3.0, Input::GameWindowGone).is_empty());
        assert!(start(&mut d, 4.0, 5).is_empty(), "done_pid");
    }

    #[test]
    fn fifteen_polls_then_skip_with_recorder_text() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 7);
        for i in 1..15 {
            assert!(d.feed(i as f64, Input::Session(sess(GameflowPhase::Lobby, None, None))).is_empty(), "poll {i}");
        }
        let a = d.feed(15.0, Input::Session(sess(GameflowPhase::Lobby, None, None)));
        assert_eq!(a, vec![Action::Skip { reason: "game process 7 but client phase is Lobby: replay/spectate, not recording".into() }]);
    }

    #[test]
    fn live_on_the_fifteenth_poll_still_records() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 7);
        for i in 1..15 {
            d.feed(i as f64, Input::Session(None));
        }
        let a = d.feed(15.0, Input::Session(sess(GameflowPhase::InProgress, Some(8), Some(420))));
        assert_eq!(a, vec![Action::StartRecording { game_id: Some(8), queue_id: Some(420), pid: 7 }]);
    }

    #[test]
    fn unreachable_client_uses_fresh_champ_select_cache() {
        let mut d = Detector::new();
        // Watched while no game ran: champ select is cached; a lobby is not.
        assert!(d.feed(10.0, Input::Session(sess(GameflowPhase::Lobby, None, None))).is_empty());
        d.feed(10.0, Input::Session(sess(GameflowPhase::ChampSelect, Some(0), Some(420))));
        start(&mut d, 60.0, 3);
        let a = d.feed(61.0, Input::Session(None));
        assert_eq!(a, vec![Action::StartRecording { game_id: None, queue_id: Some(420), pid: 3 }]);
    }

    #[test]
    fn stale_champ_select_cache_is_not_used() {
        let mut d = Detector::new();
        d.feed(0.0, Input::Session(sess(GameflowPhase::ChampSelect, Some(0), Some(420))));
        start(&mut d, SESS_MAX_AGE_S + 1.0, 4);
        let mut last = Vec::new();
        for i in 1..=15 {
            last = d.feed(SESS_MAX_AGE_S + 1.0 + i as f64, Input::Session(None));
        }
        assert_eq!(last, vec![Action::Skip { reason: "game process 4 but client phase is None: replay/spectate, not recording".into() }]);
    }

    #[test]
    fn switched_off_at_start_is_skipped_with_game_id() {
        let mut d = Detector::new();
        assert!(d.feed(0.0, Input::SwitchOff).is_empty());
        start(&mut d, 1.0, 5);
        let a = d.feed(2.0, Input::Session(sess(GameflowPhase::InProgress, Some(42), Some(420))));
        assert_eq!(a, vec![Action::Skip { reason: "game 42: recorder is switched off on Regimen, not recording".into() }]);
        assert!(d.is_idle());
        d.feed(3.0, Input::SwitchOn);
        start(&mut d, 4.0, 6);
        let a = d.feed(5.0, Input::Session(sess(GameflowPhase::InProgress, Some(43), Some(420))));
        assert_eq!(a, vec![Action::StartRecording { game_id: Some(43), queue_id: Some(420), pid: 6 }]);
    }

    #[test]
    fn switch_off_mid_game_stops_now() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 5);
        d.feed(1.0, Input::Session(sess(GameflowPhase::InProgress, Some(42), Some(420))));
        assert_eq!(d.feed(2.0, Input::SwitchOff), vec![Action::StopNow { reason: StopReason::SwitchedOff }]);
        assert!(d.is_idle());
    }

    #[test]
    fn window_gone_before_live_starts_then_stops() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 5);
        assert!(d.feed(0.5, Input::GameWindowGone).is_empty());
        let a = d.feed(1.0, Input::Session(sess(GameflowPhase::InProgress, Some(42), Some(420))));
        assert_eq!(a, vec![
            Action::StartRecording { game_id: Some(42), queue_id: Some(420), pid: 5 },
            Action::StopNow { reason: StopReason::ProcessExit },
        ]);
    }

    #[test]
    fn window_gone_while_recording_is_process_exit() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 5);
        d.feed(1.0, Input::Session(sess(GameflowPhase::InProgress, Some(42), Some(420))));
        assert_eq!(d.feed(2.0, Input::GameWindowGone), vec![Action::StopNow { reason: StopReason::ProcessExit }]);
    }

    #[test]
    fn no_session_answer_gives_up_after_backstop() {
        let mut d = Detector::new();
        start(&mut d, 0.0, 9);
        assert!(d.feed(WAIT_BACKSTOP_S - 1.0, Input::Tick).is_empty());
        let a = d.feed(WAIT_BACKSTOP_S, Input::Tick);
        assert!(matches!(&a[0], Action::Skip { reason } if reason.starts_with("game process 9:")));
        assert!(d.is_idle());
    }

    #[test]
    fn switch_state_is_not_touched_by_session_cache() {
        // Session(None) with nothing cached while waiting is a non-live poll, nothing else.
        let mut d = Detector::new();
        start(&mut d, 0.0, 1);
        assert!(d.feed(1.0, Input::Session(None)).is_empty());
        assert!(!d.is_idle());
    }
}
