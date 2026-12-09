//! The app's decision logic, with no Windows dependency (unit tests run anywhere): one `Supervisor::tick` per second
//! drives rift_league's Detector from real inputs and carries out its Actions through the `Host` trait. Everything
//! that touches the machine (window checks, HTTP, the recording session, files, tray, alerts) is behind `Host`.
//!
//! Ports recorder.py's main() and record() minus OBS: the loop that watches the client (watch_client), the fresh
//! Regimen check at game start (review #1), the champion lookup retried until found (#6), marks, the stop rules
//! (GameEnd + grace, process exit, switched off) and the hand-off to the finaliser.
use rift_core::queue::{FnAnchor, Job};
use rift_league::detector::{Action, Detector, Input, StopReason};
use rift_league::fortnite::Action as FnAction;
use rift_league::lcu::{GameflowPhase, Session};
use rift_league::live::LiveEvent;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// What the champion lookup does while the name is still unknown: try again this often (review #6).
pub const CHAMP_RETRY_S: f64 = 5.0;
/// watch_client(): seconds until the next call when the client has nothing to watch / from champ select on.
pub const WATCH_IDLE_S: f64 = 3.0;
pub const WATCH_ACTIVE_S: f64 = 1.0;
/// recorder.py MARK_MIN_GAP_S: presses closer than this count once.
pub const MARK_MIN_GAP_S: f64 = 3.0;

/// The app's lifecycle as shown on the tray and (idle / client / recording) reported to Regimen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Client,
    Recording,
    Finalising,
    PostGame,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Client => "client",
            Phase::Recording => "recording",
            Phase::Finalising => "finalising",
            Phase::PostGame => "post-game",
        }
    }

    /// The `state` Regimen's heartbeat knows: idle / client / recording (recorder_switch.STATES).
    pub fn regimen_state(self) -> &'static str {
        match self {
            Phase::Recording => "recording",
            Phase::Client => "client",
            _ => "idle",
        }
    }
}

/// A recording on disk that still has to be finalised and moved: the `.part`, and what recorder.py's queue job would
/// say. Written next to the part as `<name>.job.json` while recording (so a hard kill loses nothing) and handed to
/// the finaliser at the end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingJob {
    pub part: String,
    pub job: Job,
    /// true once the recording session has been stopped (false in a file found after a crash)
    #[serde(default)]
    pub stopped: bool,
    /// why it stopped, for the log
    #[serde(default)]
    pub reason: String,
    /// cut the loading screen when finalising (settings `recording.trimLoadingScreen` as it was when the game started)
    #[serde(default = "yes")]
    pub trim: bool,
}

fn yes() -> bool {
    true
}

/// `<dir>\<name>.mp4.part` -> `<dir>\<name>.job.json`
pub fn job_path(part: &Path) -> PathBuf {
    let s = part.to_string_lossy();
    let base = s.strip_suffix(".mp4.part").or_else(|| s.strip_suffix(".part")).unwrap_or(&s);
    PathBuf::from(format!("{base}.job.json"))
}

/// `<name>.mp4.part` -> `<name>.mp4`
pub fn final_of(part: &Path) -> PathBuf {
    let s = part.to_string_lossy();
    PathBuf::from(s.strip_suffix(".part").unwrap_or(&s).to_string())
}

/// The games the recorder knows. One is recorded at a time: the one that started first keeps the recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Game {
    League,
    Fortnite,
}

impl Game {
    pub fn name(self) -> &'static str {
        match self {
            Game::League => "league",
            Game::Fortnite => "fortnite",
        }
    }
}

/// The three live settings (`recording.enabled`, `recording.games.*`); a change is seen within about a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    pub enabled: bool,
    pub league: bool,
    pub fortnite: bool,
}

impl Gate {
    pub const ALL_ON: Gate = Gate { enabled: true, league: true, fortnite: true };

    pub fn allows(&self, g: Game) -> bool {
        self.enabled
            && match g {
                Game::League => self.league,
                Game::Fortnite => self.fortnite,
            }
    }
}

/// What the Fortnite watcher saw since the last tick.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FnPoll {
    /// the pid of FortniteClient-Win64-Shipping.exe while it runs
    pub pid: Option<u32>,
    /// log lines turned into actions, in order
    pub actions: Vec<FnAction>,
    /// Some(in a match?) after the first read of a log that already existed: its history is not replayed as actions
    pub synced: Option<bool>,
}

/// What the status file should say now (the host adds pid, times and the Fortnite-found flag, and dedupes).
#[derive(Debug, Clone, PartialEq)]
pub struct StatusInfo {
    pub state: &'static str,
    pub game: Option<Game>,
    pub gate: Gate,
}

pub struct StartInfo {
    pub game: Game,
    pub pid: u32,
    /// "2026-11-30 14-05" (recorder.py `started`), the base of the part file name
    pub started: String,
    /// 1 for the first recording of the game; a restarted one (the session died, the window came back) is 2, 3, ...
    pub seg: u32,
}

/// How the latest `start_recording` is doing (it runs on its own thread and never blocks a tick).
#[derive(Debug, Clone, PartialEq)]
pub enum SessState {
    Starting,
    Running,
    Failed(String),
}

/// Everything the supervisor needs from the machine.
pub trait Host {
    /// The live on/off settings now. The host looks at the settings file's mtime and size about once a second and
    /// re-reads it only when it changed.
    fn gate(&mut self) -> Gate {
        Gate::ALL_ON
    }
    /// Look at Fortnite: its process and the new lines of its log. `want` false = nobody needs it (recording off or
    /// Fortnite switched off): the host should stop watching and spend nothing.
    fn fortnite_poll(&mut self, _want: bool) -> FnPoll {
        FnPoll::default()
    }
    /// The state for status.json, called every tick.
    fn status(&mut self, _s: &StatusInfo) {}
    /// A new game's window was found and nothing is being recorded: the moment to re-read the settings file.
    fn game_starting(&mut self) {}
    /// Is a game of this queue to be recorded (settings `recording.recordQueues`)?
    fn queue_wanted(&self, _queue: Option<i64>) -> bool {
        true
    }
    /// settings `recording.trimLoadingScreen`
    fn trim_loading_screen(&self) -> bool {
        true
    }
    /// Monotonic seconds.
    fn now(&self) -> f64;
    /// ("2026-11-30 14-05", unix seconds) of now, local time.
    fn wall(&self) -> (String, f64);
    /// pid of the League game process owning a RiotWindowClass window (None while the window does not exist).
    fn game_pid(&mut self) -> Option<u32>;
    /// Is this game PROCESS still running? recorder.py stops on this (psutil.pid_exists), not on the window.
    fn game_alive(&mut self, pid: u32) -> bool;
    /// Told once per tick whether a game process is known to run (background work waits for it).
    fn note_game(&mut self, _running: bool) {}
    fn client_open(&mut self) -> bool;
    fn gameflow_phase(&mut self) -> Option<GameflowPhase>;
    fn session(&mut self) -> Option<Session>;
    /// Live Client gameTime, None until the game answers.
    fn game_time(&mut self) -> Option<f64>;
    fn events(&mut self) -> Vec<LiveEvent>;
    fn champion(&mut self) -> Option<String>;
    /// A FRESH GET of Regimen's switch, right now; returns the switch state afterwards (last known if unreachable).
    fn switch_fresh(&mut self) -> bool;
    /// The last known switch state (kept current by the periodic check).
    fn switch_on(&self) -> bool;
    /// Begin a recording session in the background; returns the `.part` path at once. Poll `rec_state`.
    fn start_recording(&mut self, info: &StartInfo) -> Result<PathBuf, String>;
    fn rec_state(&mut self) -> SessState;
    /// Seconds of media recorded so far (recorder.py's OBS outputDuration).
    fn rec_seconds(&self) -> f64;
    /// Unix seconds of the running recording's tick 0 (what video time 0 is); None when unknown.
    fn rec_start_unix(&self) -> Option<f64> {
        None
    }
    /// Stop the running session (flushes the .part).
    fn stop_recording(&mut self) -> Result<(), String>;
    /// A recording that never ran: abort a pending start and delete its part and job file.
    fn discard_part(&mut self, job: &PendingJob);
    fn save_job(&mut self, job: &PendingJob);
    fn queue_finalise(&mut self, job: &PendingJob);
    fn marks_begin(&mut self);
    fn marks_snapshot(&self) -> Vec<f64>;
    fn marks_end(&mut self) -> Vec<f64>;
    fn fps_start(&mut self, pid: u32, game_id: Option<u64>, queue: Option<i64>);
    fn fps_event(&mut self, ev: &str);
    /// A problem that needs Jason. `key` dedupes; nothing is sent in test mode.
    fn alert(&mut self, key: &str, text: &str);
    /// The problem of `key` is gone.
    fn alert_clear(&mut self, _key: &str) {}
    fn log(&mut self, msg: &str);
    /// What to show / report now (Recording, or the background phase, or Client / Idle).
    fn publish(&mut self, phase: Phase);
    /// A background phase (Finalising / PostGame) if one is running.
    fn background(&self) -> Option<Phase>;
    /// False when the running session ended by itself (an error inside it).
    fn rec_alive(&self) -> bool {
        true
    }
}

/// Seconds to wait before the next try to start a recording after `attempts` failures in a row.
pub fn backoff_s(attempts: u32) -> f64 {
    match attempts {
        0 | 1 => 3.0,
        2 => 10.0,
        _ => 30.0,
    }
}
/// Failed starts in a row before Jason is told (a single failure that the retry fixes is not worth a ping).
pub const ALERT_AFTER_ATTEMPTS: u32 = 3;
/// A game window that comes back after being gone this long gets a fresh capture (the old one is bound to the old window).
pub const WINDOW_BACK_MIN_S: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sess {
    /// start_recording called, thread not ready yet
    Starting,
    Running,
    /// waiting to try again at this time
    Backoff(f64),
}

struct Rec {
    game: Game,
    pj: PendingJob,
    sess: Sess,
    attempts: u32,
    seg: u32,
    pid: u32,
    started: String,
    /// marks already given to finished segments
    marks_base: usize,
    zeroed: bool,
    need_champ: bool,
    next_champ: f64,
    stop_at: Option<(f64, StopReason)>,
    saved_marks: usize,
}

pub struct Supervisor {
    det: Detector,
    known_pid: Option<u32>,
    /// since when the game's window is missing while its process lives
    window_gone_since: Option<f64>,
    switch: bool,
    waiting: bool,
    next_watch: f64,
    last_live: Option<Session>,
    rec: Option<Rec>,
    last_published: Option<Phase>,
    gate: Gate,
    /// Fortnite: between a match's start line and its end line, and the process is known to run
    fn_in_match: bool,
    fn_running: bool,
    fn_pid: u32,
    /// the skip of a Fortnite match (another game is recording) was logged
    fn_skip_logged: bool,
    /// the signed-in Epic account (from the log) and where this match's replay starts (from the log), for the post-game lookup
    fn_account: Option<String>,
    fn_replay_at: Option<f64>,
    /// the game of the last recording, for the "finishing" status
    last_game: Option<Game>,
}

impl Default for Supervisor {
    fn default() -> Self {
        Self::new(true)
    }
}

/// Write the job file of a recording that exists (a start pending or running); never for a discarded part.
fn save(h: &mut dyn Host, r: &Rec) {
    if matches!(r.sess, Sess::Starting | Sess::Running) && !r.pj.part.is_empty() {
        h.save_job(&r.pj);
    }
}

fn is_switched_off_skip(reason: &str) -> bool {
    reason.contains("recorder is switched off")
}

impl Supervisor {
    /// `switch_on`: the switch state at startup (off file).
    pub fn new(switch_on: bool) -> Supervisor {
        let mut det = Detector::new();
        if !switch_on {
            det.feed(0.0, Input::SwitchOff);
        }
        Supervisor {
            det,
            known_pid: None,
            window_gone_since: None,
            switch: switch_on,
            waiting: false,
            next_watch: 0.0,
            last_live: None,
            rec: None,
            last_published: None,
            gate: Gate::ALL_ON,
            fn_in_match: false,
            fn_running: false,
            fn_pid: 0,
            fn_skip_logged: false,
            fn_account: None,
            fn_replay_at: None,
            last_game: None,
        }
    }

    pub fn recording(&self) -> bool {
        self.rec.is_some()
    }

    fn feed(&mut self, h: &mut dyn Host, t: f64, input: Input) {
        let actions = self.det.feed(t, input);
        self.apply(h, t, actions);
    }

    /// One pass; call about once a second.
    pub fn tick(&mut self, h: &mut dyn Host) {
        let t = h.now();

        // the live on/off settings: switching off the game that records stops it now and saves what there is
        self.gate = h.gate();
        let gate = self.gate;
        if let Some(g) = self.rec.as_ref().map(|r| r.game) {
            if !gate.allows(g) {
                h.log("recording stopped: switched off in settings");
                self.do_stop(h, "switched off in settings");
                if g == Game::League {
                    self.det.abandon(); // the game goes on, but nobody records it: its later events are not ours
                }
            }
        }

        // the switch changed (periodic check): a switch-off mid-game stops the recording (recorder.py line 510)
        let on = h.switch_on();
        if on != self.switch {
            self.switch = on;
            self.feed(h, t, if on { Input::SwitchOn } else { Input::SwitchOff });
        }

        // the game window: a new pid gets a FRESH switch check before anything is decided (review #1)
        match h.game_pid() {
            Some(pid) if self.known_pid != Some(pid) => {
                self.known_pid = Some(pid);
                self.window_gone_since = None;
                if self.rec.is_none() {
                    h.game_starting();
                }
                let on = h.switch_fresh();
                self.switch = on;
                self.feed(h, t, if on { Input::SwitchOn } else { Input::SwitchOff });
                self.waiting = true;
                self.last_live = None;
                self.feed(h, t, Input::GameWindow { pid });
            }
            Some(_) => {
                if let Some(since) = self.window_gone_since.take() {
                    if t - since >= WINDOW_BACK_MIN_S {
                        self.window_back(h, t);
                    }
                }
            }
            None => {
                if self.known_pid.is_some() {
                    self.window_gone_since.get_or_insert(t);
                }
            }
        }
        // the game is over when its PROCESS is gone (recorder.py pid_exists), not when the window is
        if let Some(pid) = self.known_pid {
            if !h.game_alive(pid) {
                self.known_pid = None;
                self.window_gone_since = None;
                self.feed(h, t, Input::GameWindowGone);
            }
        }

        let rec_game = self.rec.as_ref().map(|r| r.game);
        if rec_game == Some(Game::League) {
            self.tick_recording(h, t);
        } else {
            // Fortnite records: League is still looked at, so a game that starts meanwhile is logged and skipped
            // (start() says so) instead of being picked up late
            if rec_game.is_some() {
                self.tick_recording(h, t);
            }
            if self.waiting {
                // record() lines 456-468: poll the session about once a second until it is live or the process is gone
                let s = h.session();
                if let Some(s) = &s {
                    if s.phase.is_live() {
                        self.last_live = Some(s.clone());
                    }
                }
                self.feed(h, t, Input::Session(s));
            } else if rec_game.is_none() && self.known_pid.is_none() {
                self.tick_client(h, t);
            }
        }

        self.tick_fortnite(h, t, gate);

        // a stop scheduled by GameEnd: at the end of the grace, or as soon as the game process is gone
        if let Some(rec) = &self.rec {
            if let Some((ts, reason)) = rec.stop_at {
                let gone = match rec.game {
                    Game::League => self.known_pid.is_none(),
                    Game::Fortnite => !self.fn_running,
                };
                if t >= ts || gone {
                    self.do_stop(h, stop_reason_at(t, ts, reason));
                }
            }
        }
        self.save_changes(h);
        self.feed(h, t, Input::Tick);
        h.note_game(self.known_pid.is_some() || self.fn_in_match || self.rec.as_ref().map_or(false, |r| r.game == Game::Fortnite));
        self.publish(h);
        let state = rift_core::status::state_word(gate.enabled, self.rec.is_some(), self.rec.is_none() && h.background().is_some());
        let game = if self.rec.is_some() { self.rec.as_ref().map(|r| r.game) } else if state == "finishing" { self.last_game } else { None };
        h.status(&StatusInfo { state, game, gate });
    }

    /// Fortnite, after the League branch (which is unchanged): the process and log tell when a match starts and ends.
    fn tick_fortnite(&mut self, h: &mut dyn Host, t: f64, gate: Gate) {
        let fortnite_rec = self.rec.as_ref().map_or(false, |r| r.game == Game::Fortnite);
        let want = gate.allows(Game::Fortnite) || fortnite_rec;
        let p = h.fortnite_poll(want);
        if !want {
            self.fn_in_match = false;
            self.fn_running = false;
            self.fn_skip_logged = false;
            return;
        }
        self.fn_running = p.pid.is_some();
        if let Some(pid) = p.pid {
            self.fn_pid = pid;
        }
        if let Some(s) = p.synced {
            h.log(&format!("Fortnite is running: {}", if s { "a match is in progress" } else { "not in a match" }));
            self.fn_in_match = s;
        }
        for a in p.actions {
            match a {
                FnAction::MatchStart => {
                    if self.rec.as_ref().map_or(false, |r| r.game == Game::Fortnite) {
                        h.log("a new Fortnite match began: the last recording ends");
                        self.do_stop(h, "new match");
                    }
                    self.fn_in_match = true;
                    self.fn_skip_logged = false;
                    self.fn_replay_at = None;
                }
                FnAction::Account(id) => self.fn_account = Some(id),
                FnAction::ReplayStart { at_unix } => {
                    self.fn_replay_at = Some(at_unix);
                    let anchor = self.fn_anchor(h);
                    if let Some(r) = self.rec.as_mut() {
                        if r.game == Game::Fortnite {
                            r.pj.job.fn_anchor = anchor;
                            save(h, r); // on disk now: a Fortnite relaunch before the post-game step cannot lose it
                        }
                    }
                }
                FnAction::MatchEnd { tail_s, why } => {
                    self.fn_in_match = false;
                    self.fn_skip_logged = false;
                    if self.rec.as_ref().map_or(false, |r| r.game == Game::Fortnite) {
                        if tail_s > 0.0 {
                            h.log(&format!("Fortnite: {why}, recording {tail_s:.0} s more"));
                            if let Some(r) = self.rec.as_mut() {
                                r.stop_at.get_or_insert((t + tail_s, StopReason::GameEnd));
                            }
                        } else {
                            self.do_stop(h, why);
                        }
                    }
                }
                FnAction::Death { at_unix } => {
                    let now_s = h.rec_seconds();
                    let wall = h.wall().1;
                    if let Some(r) = self.rec.as_mut() {
                        if r.game == Game::Fortnite && r.sess == Sess::Running {
                            // the log line is a moment older than this read: place the death where it happened in the video
                            let lag = at_unix.map_or(0.0, |u| (wall - u).clamp(0.0, now_s));
                            let at = (now_s - lag).max(0.0);
                            r.pj.job.deaths.push(at);
                            h.log(&format!("Fortnite: died at {:.1} s into the recording", at));
                            save(h, r);
                        }
                    }
                }
                FnAction::Exited => {
                    self.fn_in_match = false;
                    if self.rec.as_ref().map_or(false, |r| r.game == Game::Fortnite) {
                        self.do_stop(h, "Fortnite exited");
                    }
                }
            }
        }
        // the process is gone: the match is over whatever the log says
        if !self.fn_running {
            self.fn_in_match = false;
            if self.rec.as_ref().map_or(false, |r| r.game == Game::Fortnite) {
                self.do_stop(h, "Fortnite process exited");
            }
            return;
        }
        if self.fn_in_match && self.rec.is_none() {
            self.start_fortnite(h, t);
        } else if self.fn_in_match && !self.fn_skip_logged && self.rec.as_ref().map_or(false, |r| r.game != Game::Fortnite) {
            self.fn_skip_logged = true;
            h.log("a Fortnite match began while League is being recorded: not recording it");
        }
    }

    /// What ties the match's replay file to the video, as far as the log has said so.
    fn fn_anchor(&self, h: &mut dyn Host) -> Option<FnAnchor> {
        let replay_utc = self.fn_replay_at?;
        let (started, unix) = h.wall();
        Some(FnAnchor { replay_utc, account: self.fn_account.clone(), offset_s: local_offset_s(&started, unix) })
    }

    fn start_fortnite(&mut self, h: &mut dyn Host, t: f64) {
        h.game_starting();
        let (started, _ts) = h.wall();
        let job = Job {
            src: String::new(),
            game_id: None,
            queue: Some(0),
            champ: Some(rift_core::naming::FORTNITE_NAME.to_string()),
            offset: None,
            started: started.clone(),
            started_ts: None, // set when the session runs: the wall clock of video time 0 (no League lookup uses it)
            marks: Vec::new(),
            cut_s: None,
            original: None,
            tries: None,
            id_lookup_done: None,
            game: Some(rift_core::naming::GAME_FORTNITE.to_string()),
            deaths: Vec::new(),
            fn_anchor: None,
            extra: Default::default(),
        };
        let mut job = job;
        job.fn_anchor = self.fn_anchor(h); // a match already under way when recording began
        let pj = PendingJob { part: String::new(), job, stopped: false, reason: String::new(), trim: false };
        h.log(&format!("recording a Fortnite match (pid {})", self.fn_pid));
        self.rec = Some(Rec {
            game: Game::Fortnite,
            pj,
            sess: Sess::Backoff(0.0),
            attempts: 0,
            seg: 0,
            pid: self.fn_pid,
            started,
            marks_base: 0,
            zeroed: true, // there is no loading screen to cut and no clock to wait for
            need_champ: false,
            next_champ: 0.0,
            stop_at: None,
            saved_marks: 0,
        });
        h.marks_begin();
        h.publish(Phase::Recording);
        self.last_published = Some(Phase::Recording);
        self.begin_segment(h, t);
    }

    /// main(): with no game, watch the client (watch_client) so a champ-select session is cached.
    fn tick_client(&mut self, h: &mut dyn Host, t: f64) {
        if !h.client_open() {
            return;
        }
        if t < self.next_watch {
            return;
        }
        let next = match h.gameflow_phase() {
            Some(p) if p.is_session_phase() => {
                let s = h.session();
                self.feed(h, t, Input::Session(s));
                WATCH_ACTIVE_S
            }
            _ => WATCH_IDLE_S,
        };
        self.next_watch = t + next;
    }

    fn tick_recording(&mut self, h: &mut dyn Host, t: f64) {
        let Some(r) = self.rec.as_ref() else { return };
        let (sess, stopping) = (r.sess, r.stop_at.is_some());
        if stopping {
            return;
        }
        match sess {
            Sess::Backoff(until) => {
                if t >= until {
                    self.begin_segment(h, t);
                }
            }
            Sess::Starting => match h.rec_state() {
                SessState::Starting => {}
                SessState::Running => self.on_running(h),
                SessState::Failed(e) => self.fail_start(h, t, &e),
            },
            Sess::Running => {
                if !h.rec_alive() {
                    h.log("the recording session ended by itself");
                    self.end_segment(h, t, "session ended");
                }
            }
        }
        let Some(r) = self.rec.as_ref() else { return };
        if r.game != Game::League {
            return; // the League clock, champion and GameEnd do not exist for Fortnite
        }
        let (running, zeroed, need_champ, next_champ) = (r.sess == Sess::Running, r.zeroed, r.need_champ, r.next_champ);
        if running && !zeroed {
            // gameTime is already > 0 during the loading screen, so the Detector only trusts it from 20 s on
            if let Some(gt) = h.game_time() {
                let rec_s = h.rec_seconds();
                self.feed(h, t, Input::GameStats { game_time: gt, rec_s });
            }
        }
        if need_champ && t >= next_champ {
            let found = h.champion();
            if let Some(r) = self.rec.as_mut() {
                match found {
                    Some(c) => {
                        h.log(&format!("champion: {c}"));
                        r.pj.job.champ = Some(c);
                        r.need_champ = false;
                        save(h, r);
                    }
                    None => r.next_champ = t + CHAMP_RETRY_S,
                }
            }
        }
        // GameEnd is watched whatever the recording is doing
        let evs = h.events();
        if !evs.is_empty() {
            self.feed(h, t, Input::Events(evs));
        }
    }

    fn apply(&mut self, h: &mut dyn Host, t: f64, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Skip { reason } => {
                    self.waiting = false;
                    h.log(&reason);
                    if is_switched_off_skip(&reason) {
                        // recorder.py still hands the game to the FPS log when recording is switched off
                        if let (Some(pid), Some(s)) = (self.known_pid, self.last_live.clone()) {
                            h.fps_start(pid, s.game_id, s.queue_id);
                        }
                    }
                }
                Action::StartRecording { game_id, queue_id, pid } => {
                    self.waiting = false;
                    self.start(h, t, game_id, queue_id, pid);
                }
                // the League detector's later actions are about the League game: they never touch a Fortnite recording
                Action::ZeroAt { .. } | Action::NeedChampion | Action::StopAt { .. } | Action::StopNow { .. }
                    if !self.rec.as_ref().map_or(false, |r| r.game == Game::League) => {}
                Action::ZeroAt { offset_s } => {
                    h.log(&format!("game clock started {offset_s:.1}s into the recording"));
                    if let Some(r) = self.rec.as_mut() {
                        r.zeroed = true;
                        r.pj.job.offset = Some(offset_s);
                        save(h, r);
                    }
                }
                Action::NeedChampion => {
                    if let Some(r) = self.rec.as_mut() {
                        r.need_champ = true;
                        r.next_champ = t;
                    }
                }
                Action::StopAt { t_stop, reason } => {
                    h.log("GameEnd event");
                    if let Some(r) = self.rec.as_mut() {
                        r.stop_at = Some((t_stop, reason));
                    }
                }
                Action::StopNow { reason } => {
                    if reason == StopReason::SwitchedOff {
                        h.log("switched off on Regimen mid-game: stopping (the part so far is kept)");
                    }
                    self.do_stop(h, reason_text(reason));
                }
            }
        }
    }

    fn start(&mut self, h: &mut dyn Host, t: f64, game_id: Option<u64>, queue_id: Option<i64>, pid: u32) {
        h.fps_start(pid, game_id, queue_id);
        let what = format!("game {} (queue {})", game_id.unwrap_or(0), queue_id.map(|q| q.to_string()).unwrap_or_default());
        if !self.gate.allows(Game::League) {
            h.log(&format!("{what}: recording is switched off in settings, not recording"));
            self.det.abandon();
            return;
        }
        if let Some(r) = &self.rec {
            h.log(&format!("{what}: {} is being recorded, not recording this one", r.game.name()));
            self.det.abandon();
            return;
        }
        if !h.queue_wanted(queue_id) {
            h.log(&format!("game {} (queue {}): turned off in the settings, not recording", game_id.unwrap_or(0), queue_id.map(|q| q.to_string()).unwrap_or_default()));
            self.det.abandon();
            return;
        }
        let (started, started_ts) = h.wall();
        let job = Job {
            src: String::new(),
            game_id,
            queue: queue_id.and_then(|q| u32::try_from(q).ok()),
            champ: None,
            offset: None,
            started: started.clone(),
            started_ts: Some(started_ts),
            marks: Vec::new(),
            cut_s: None,
            original: None,
            tries: None,
            id_lookup_done: None,
            game: None,
            deaths: Vec::new(),
            fn_anchor: None,
            extra: Default::default(),
        };
        let pj = PendingJob { part: String::new(), job, stopped: false, reason: String::new(), trim: h.trim_loading_screen() };
        h.log(&format!(
            "recording game {} (queue {}, pid {pid})",
            game_id.unwrap_or(0),
            queue_id.map(|q| q.to_string()).unwrap_or_else(|| "None".into())
        ));
        self.rec = Some(Rec {
            game: Game::League,
            pj,
            sess: Sess::Backoff(0.0),
            attempts: 0,
            seg: 0,
            pid,
            started,
            marks_base: 0,
            zeroed: false,
            need_champ: false,
            next_champ: 0.0,
            stop_at: None,
            saved_marks: 0,
        });
        h.marks_begin();
        h.publish(Phase::Recording);
        self.last_published = Some(Phase::Recording);
        self.begin_segment(h, t);
    }

    /// Start (or restart) the recording session. Never blocks: the Host starts it in the background.
    fn begin_segment(&mut self, h: &mut dyn Host, t: f64) {
        let Some(r) = self.rec.as_mut() else { return };
        r.seg += 1;
        let info = StartInfo { game: r.game, pid: r.pid, started: r.started.clone(), seg: r.seg };
        match h.start_recording(&info) {
            Ok(part) => {
                r.pj.part = part.to_string_lossy().into_owned();
                r.pj.job.src = final_of(&part).to_string_lossy().into_owned();
                r.pj.stopped = false;
                r.sess = Sess::Starting;
                h.save_job(&r.pj);
            }
            Err(e) => {
                r.seg -= 1;
                self.fail_start(h, t, &e);
            }
        }
    }

    fn on_running(&mut self, h: &mut dyn Host) {
        let Some(r) = self.rec.as_mut() else { return };
        r.sess = Sess::Running;
        let again = r.attempts > 0 || r.seg > 1;
        r.attempts = 0;
        if again {
            h.log(&format!("recording running (segment {})", r.seg));
        }
        if r.game == Game::League {
            h.fps_event("rec_start");
        } else {
            // Fortnite: video time 0 on the wall clock, to tie the game's replay file to this video afterwards
            r.pj.job.started_ts = h.rec_start_unix();
            save(h, r);
        }
        // recovered: whatever was alerted is over
        h.alert_clear("record-start");
        h.alert_clear("record-stop");
    }

    fn fail_start(&mut self, h: &mut dyn Host, t: f64, e: &str) {
        let Some(r) = self.rec.as_mut() else { return };
        r.attempts += 1;
        let (n, pj) = (r.attempts, r.pj.clone());
        let wait = backoff_s(n);
        r.sess = Sess::Backoff(t + wait);
        h.discard_part(&pj);
        r.pj.part = String::new();
        r.pj.job.src = String::new();
        h.log(&format!("recording failed to start (try {n}, next in {wait:.0} s): {e}"));
        if n == ALERT_AFTER_ATTEMPTS {
            let id = pj.job.game_id.unwrap_or(0);
            let what = if pj.job.game.is_some() { "a Fortnite match".to_string() } else { format!("game {id}") };
            h.alert("record-start", &format!("could not start recording {what}: {e} (still retrying every 30 s)"));
        }
    }

    /// The current segment ends but the game goes on (session died, window came back): finalise what there is and
    /// start another segment. Its job has no offset: 0:00 lies in an earlier file.
    fn end_segment(&mut self, h: &mut dyn Host, t: f64, why: &str) {
        let Some(mut r) = self.rec.take() else { return };
        let all = h.marks_snapshot();
        r.pj.job.marks = all.get(r.marks_base..).unwrap_or(&[]).to_vec();
        r.marks_base = all.len();
        let res = h.stop_recording();
        if r.game == Game::League {
            h.fps_event("rec_stop");
        }
        r.pj.stopped = true;
        r.pj.reason = why.to_string();
        match res {
            Ok(()) => h.log(&format!("segment {} stopped ({why}): {}", r.seg, r.pj.part)),
            Err(e) => h.log(&format!("segment {} stop failed ({why}): {e}", r.seg)),
        }
        h.save_job(&r.pj);
        h.queue_finalise(&r.pj);
        // the next segment
        r.pj.job.offset = None;
        r.pj.job.cut_s = None;
        r.pj.job.marks = Vec::new();
        r.pj.job.deaths = Vec::new();
        r.pj.stopped = false;
        r.pj.reason.clear();
        r.pj.part = String::new();
        r.pj.job.src = String::new();
        r.sess = Sess::Backoff(t + 2.0);
        self.rec = Some(r);
        self.last_published = None;
    }

    /// The window of a game whose process kept running is back after being gone: the capture is bound to the old window.
    fn window_back(&mut self, h: &mut dyn Host, t: f64) {
        if self.rec.as_ref().map_or(false, |r| r.game == Game::League && r.sess == Sess::Running && r.stop_at.is_none()) {
            h.log("the game window is back after being gone: new capture");
            self.end_segment(h, t, "window came back");
        }
    }

    /// Stop the session and hand the part to the finaliser. Also the path for tray Quit / shutdown.
    fn do_stop(&mut self, h: &mut dyn Host, reason: &str) {
        let Some(mut rec) = self.rec.take() else { return };
        self.last_game = Some(rec.game);
        if rec.pj.job.champ.is_none() && rec.zeroed {
            // last attempt while the Live Client may still answer
            rec.pj.job.champ = h.champion();
        }
        let all = h.marks_end();
        rec.pj.job.marks = all.get(rec.marks_base..).unwrap_or(&[]).to_vec();
        if rec.sess != Sess::Running {
            // nothing was recording (a start pending or waiting to retry): drop the empty part
            h.discard_part(&rec.pj);
            h.log(&format!("stopped ({reason}) with no recording running"));
            h.publish(Phase::Idle);
            self.last_published = None;
            return;
        }
        let res = h.stop_recording();
        if rec.game == Game::League {
            h.fps_event("rec_stop");
        }
        rec.pj.stopped = true;
        rec.pj.reason = reason.to_string();
        match res {
            Ok(()) => h.log(&format!("stopped ({reason}): {}", rec.pj.part)),
            Err(e) => {
                h.log(&format!("recording stop failed ({reason}): {e}"));
                h.alert("record-stop", &format!("stopping the recording failed ({e}); the part so far is kept in .recording"));
            }
        }
        h.save_job(&rec.pj);
        h.queue_finalise(&rec.pj);
        h.publish(Phase::Idle);
        self.last_published = None;
    }

    fn save_changes(&mut self, h: &mut dyn Host) {
        if let Some(r) = self.rec.as_mut() {
            let all = h.marks_snapshot();
            if all.len() != r.saved_marks {
                r.saved_marks = all.len();
                r.pj.job.marks = all.get(r.marks_base..).unwrap_or(&[]).to_vec();
                save(h, r);
            }
        }
    }

    fn publish(&mut self, h: &mut dyn Host) {
        let phase = if self.rec.is_some() {
            Phase::Recording
        } else if let Some(bg) = h.background() {
            bg
        } else if self.known_pid.is_none() && h.client_open() {
            Phase::Client
        } else {
            Phase::Idle
        };
        if self.last_published != Some(phase) {
            self.last_published = Some(phase);
            h.publish(phase);
        }
    }

    /// Tray Quit, Ctrl+C, shutdown: stop a running recording now (graceful stop, review #15).
    pub fn shutdown(&mut self, h: &mut dyn Host, why: &str) {
        if self.rec.is_some() {
            h.log(&format!("{why}: stopping the recording"));
            self.do_stop(h, why);
        }
    }
}

/// Local time minus UTC in seconds, in 15 minute steps, from the recorder's minute-resolution local start text
/// ("2026-11-30 14-05") against the same moment's unix time.
pub fn local_offset_s(started: &str, unix: f64) -> i64 {
    let n: Vec<i64> = started.split(|c| c == '-' || c == ' ').filter_map(|x| x.parse().ok()).collect();
    if n.len() != 5 {
        return 0;
    }
    let local = rift_league::fortnite::civil_to_unix(n[0], n[1], n[2], n[3], n[4], 30); // mid-minute
    (((local - unix) / 900.0).round() as i64) * 900
}

/// The reason to log for a scheduled stop that fires now: the planned one once its time came; when the game process
/// was gone first (program review 2: stopped 2.4 s after GameEnd, before the 4 s grace, but logged "game end"), that.
fn stop_reason_at(now: f64, planned_at: f64, planned: StopReason) -> &'static str {
    if now >= planned_at {
        reason_text(planned)
    } else {
        "game process exited before the end grace"
    }
}

fn reason_text(r: StopReason) -> &'static str {
    match r {
        StopReason::GameEnd => "game end",
        StopReason::ProcessExit => "game process exited",
        StopReason::SwitchedOff => "switched off",
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MarkOutcome {
    /// no game is being recorded: nothing happens (recorder.py on_mark line 372)
    NoGame,
    /// the loading screen: the clock has not started, low beep
    ClockNotStarted,
    /// closer than MARK_MIN_GAP_S to the last mark: counts once, no beep
    TooSoon,
    Added(f64),
}

/// recorder.py on_mark(): `marks` is Some while a game is being recorded; `game_time` the Live Client clock.
pub fn add_mark(marks: &mut Option<Vec<f64>>, game_time: Option<f64>) -> MarkOutcome {
    let Some(list) = marks else { return MarkOutcome::NoGame };
    let t = match game_time {
        Some(t) if t != 0.0 => t,
        _ => return MarkOutcome::ClockNotStarted,
    };
    if let Some(&last) = list.last() {
        if t - last < MARK_MIN_GAP_S {
            return MarkOutcome::TooSoon;
        }
    }
    let r = (t * 10.0).round() / 10.0;
    list.push(r);
    MarkOutcome::Added(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Fake {
        t: f64,
        pid: Option<u32>,
        client: bool,
        phase: Option<GameflowPhase>,
        session: Option<Session>,
        game_time: Option<f64>,
        events: Vec<LiveEvent>,
        champs: VecDeque<Option<String>>,
        switch_remote: bool,
        switch_known: bool,
        fresh_calls: u32,
        start_fails: bool,
        rec_s: f64,
        log: Vec<String>,
        calls: Vec<String>,
        alerts: Vec<String>,
        jobs: Vec<PendingJob>,
        finalised: Vec<PendingJob>,
        marks: Option<Vec<f64>>,
        published: Vec<Phase>,
        bg: Option<Phase>,
        alive: bool,
        proc_alive: bool,
        states: VecDeque<SessState>,
        discarded: Vec<String>,
        cleared: Vec<String>,
        starts: Vec<u32>,
        stops: u32,
        noted: Vec<bool>,
        /// queues the settings turned off
        off_queues: Vec<i64>,
        trim_off: bool,
        game_starts: u32,
        gate_set: Option<Gate>,
        fn_pid: Option<u32>,
        fn_actions: Vec<FnAction>,
        fn_synced: Option<bool>,
        fn_wants: Vec<bool>,
        statuses: Vec<(&'static str, Option<Game>)>,
        starts_game: Vec<Game>,
    }

    impl Fake {
        fn new() -> Fake {
            Fake { switch_remote: true, switch_known: true, alive: true, proc_alive: true, ..Default::default() }
        }
    }

    fn sess(phase: GameflowPhase, id: Option<u64>, q: Option<i64>) -> Option<Session> {
        Some(Session { phase, game_id: id, queue_id: q, game_mode: None })
    }

    impl Host for Fake {
        fn gate(&mut self) -> Gate {
            self.gate_set.unwrap_or(Gate::ALL_ON)
        }
        fn fortnite_poll(&mut self, want: bool) -> FnPoll {
            self.fn_wants.push(want);
            FnPoll { pid: self.fn_pid, actions: std::mem::take(&mut self.fn_actions), synced: self.fn_synced.take() }
        }
        fn status(&mut self, s: &StatusInfo) {
            if self.statuses.last() != Some(&(s.state, s.game)) {
                self.statuses.push((s.state, s.game));
            }
        }
        fn game_starting(&mut self) {
            self.game_starts += 1;
        }
        fn queue_wanted(&self, q: Option<i64>) -> bool {
            !q.map_or(false, |q| self.off_queues.contains(&q))
        }
        fn trim_loading_screen(&self) -> bool {
            !self.trim_off
        }
        fn now(&self) -> f64 {
            self.t
        }
        fn wall(&self) -> (String, f64) {
            ("2026-11-30 14-05".into(), 1_800_000_000.0 + self.t)
        }
        fn game_pid(&mut self) -> Option<u32> {
            self.pid
        }
        fn client_open(&mut self) -> bool {
            self.client
        }
        fn gameflow_phase(&mut self) -> Option<GameflowPhase> {
            self.calls.push("phase".into());
            self.phase.clone()
        }
        fn session(&mut self) -> Option<Session> {
            self.calls.push("session".into());
            self.session.clone()
        }
        fn game_time(&mut self) -> Option<f64> {
            self.game_time
        }
        fn events(&mut self) -> Vec<LiveEvent> {
            std::mem::take(&mut self.events)
        }
        fn champion(&mut self) -> Option<String> {
            self.calls.push("champion".into());
            self.champs.pop_front().flatten()
        }
        fn switch_fresh(&mut self) -> bool {
            self.fresh_calls += 1;
            self.switch_known = self.switch_remote;
            self.switch_known
        }
        fn switch_on(&self) -> bool {
            self.switch_known
        }
        fn start_recording(&mut self, info: &StartInfo) -> Result<PathBuf, String> {
            self.calls.push(format!("start {}", info.pid));
            self.starts_game.push(info.game);
            if self.start_fails {
                return Err("no NVENC".into());
            }
            self.starts.push(info.seg);
            let seg = if info.seg > 1 { format!("-{}", info.seg) } else { String::new() };
            Ok(PathBuf::from(format!("rec/{}{seg}.mp4.part", info.started)))
        }
        fn rec_state(&mut self) -> SessState {
            self.states.pop_front().unwrap_or(SessState::Running)
        }
        fn game_alive(&mut self, _pid: u32) -> bool {
            self.proc_alive
        }
        fn note_game(&mut self, running: bool) {
            self.noted.push(running);
        }
        fn discard_part(&mut self, job: &PendingJob) {
            self.discarded.push(job.part.clone());
        }
        fn alert_clear(&mut self, key: &str) {
            self.cleared.push(key.to_string());
        }
        fn rec_seconds(&self) -> f64 {
            self.rec_s
        }
        fn stop_recording(&mut self) -> Result<(), String> {
            self.calls.push("stop".into());
            self.stops += 1;
            Ok(())
        }
        fn save_job(&mut self, job: &PendingJob) {
            self.jobs.push(job.clone());
        }
        fn queue_finalise(&mut self, job: &PendingJob) {
            self.finalised.push(job.clone());
        }
        fn marks_begin(&mut self) {
            self.marks = Some(Vec::new());
        }
        fn marks_snapshot(&self) -> Vec<f64> {
            self.marks.clone().unwrap_or_default()
        }
        fn marks_end(&mut self) -> Vec<f64> {
            self.marks.take().unwrap_or_default()
        }
        fn fps_start(&mut self, pid: u32, game_id: Option<u64>, _q: Option<i64>) {
            self.calls.push(format!("fps_start {pid} {game_id:?}"));
        }
        fn fps_event(&mut self, ev: &str) {
            self.calls.push(format!("fps_event {ev}"));
        }
        fn alert(&mut self, key: &str, text: &str) {
            self.alerts.push(format!("{key}: {text}"));
        }
        fn log(&mut self, msg: &str) {
            self.log.push(msg.to_string());
        }
        fn publish(&mut self, phase: Phase) {
            self.published.push(phase);
        }
        fn background(&self) -> Option<Phase> {
            self.bg
        }
        fn rec_alive(&self) -> bool {
            self.alive
        }
    }

    impl Fake {
        /// the game is over: the window is gone and so is the process
        fn end_game(&mut self) {
            self.pid = None;
            self.proc_alive = false;
        }
    }

    fn step(s: &mut Supervisor, h: &mut Fake, dt: f64) {
        h.t += dt;
        s.tick(h);
    }

    /// Window appears, live session, clock reaches 20 s.
    fn start_game(s: &mut Supervisor, h: &mut Fake) {
        h.client = true;
        h.pid = Some(100);
        h.session = sess(GameflowPhase::InProgress, Some(77), Some(420));
        step(s, h, 1.0);
        assert!(s.recording(), "{:?}", h.log);
        step(s, h, 0.1); // the session reports Running
        assert!(h.calls.iter().any(|c| c == "fps_event rec_start"), "{:?}", h.calls);
    }

    /// Like start_game, but leaves the session as the Fake's `states` say.
    fn start_game_no_wait(s: &mut Supervisor, h: &mut Fake) {
        h.client = true;
        h.pid = Some(100);
        h.session = sess(GameflowPhase::InProgress, Some(77), Some(420));
        step(s, h, 1.0);
        assert!(s.recording(), "{:?}", h.log);
    }

    #[test]
    fn full_game_lifecycle() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        assert_eq!(h.fresh_calls, 1, "fresh switch check at game start");
        assert!(h.calls.iter().any(|c| c == "fps_start 100 Some(77)"));
        assert!(h.calls.iter().any(|c| c == "fps_event rec_start"));
        assert!(h.log.iter().any(|l| l == "recording game 77 (queue 420, pid 100)"));
        // loading screen: gameTime 5 is not trusted
        h.game_time = Some(5.0);
        h.rec_s = 10.0;
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.jobs.last().unwrap().job.offset, None);
        // clock running: 0:00 was 20 s of game time before rec_s 45
        h.game_time = Some(21.0);
        h.rec_s = 46.0;
        h.champs = VecDeque::from(vec![None, Some("Nidalee".into())]);
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.jobs.last().unwrap().job.offset, Some(25.0));
        assert_eq!(h.jobs.last().unwrap().job.champ, None, "first lookup found nothing");
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.calls.iter().filter(|c| *c == "champion").count(), 1, "retry waits CHAMP_RETRY_S");
        for _ in 0..5 {
            step(&mut s, &mut h, 1.0);
        }
        assert_eq!(h.jobs.last().unwrap().job.champ.as_deref(), Some("Nidalee"));
        // marks are saved with the job
        h.marks.as_mut().unwrap().push(63.4);
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.jobs.last().unwrap().job.marks, vec![63.4]);
        // GameEnd, then the 4 s grace
        h.events = vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 900.0 }];
        step(&mut s, &mut h, 1.0);
        assert!(s.recording(), "grace");
        step(&mut s, &mut h, 3.0);
        assert!(s.recording(), "still in the grace");
        step(&mut s, &mut h, 1.5);
        assert!(!s.recording());
        let f = h.finalised.last().unwrap();
        assert!(f.stopped);
        assert_eq!(f.job.queue, Some(420));
        assert_eq!(f.job.game_id, Some(77));
        assert_eq!(f.job.champ.as_deref(), Some("Nidalee"));
        assert_eq!(f.job.marks, vec![63.4]);
        assert!(f.job.src.ends_with("2026-11-30 14-05.mp4"));
        assert_eq!(f.part, "rec/2026-11-30 14-05.mp4.part");
        assert!(h.calls.iter().any(|c| c == "fps_event rec_stop"));
        assert_eq!(h.published.last(), Some(&Phase::Idle));
    }

    #[test]
    fn champion_retried_until_found_even_late() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.game_time = Some(30.0);
        h.rec_s = 60.0;
        step(&mut s, &mut h, 1.0);
        // 100 s of None, then found
        for _ in 0..20 {
            h.champs.push_back(None);
            step(&mut s, &mut h, 5.0);
        }
        h.champs.push_back(Some("Talon".into()));
        step(&mut s, &mut h, 5.0);
        assert_eq!(h.jobs.last().unwrap().job.champ.as_deref(), Some("Talon"));
        let n = h.calls.iter().filter(|c| *c == "champion").count();
        step(&mut s, &mut h, 20.0);
        assert_eq!(h.calls.iter().filter(|c| *c == "champion").count(), n, "no more lookups once found");
    }

    #[test]
    fn switched_off_remotely_at_game_start_is_not_recorded() {
        // the periodic check still believes "on", the fresh GET says off (review #1)
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.switch_remote = false;
        h.client = true;
        h.pid = Some(5);
        h.session = sess(GameflowPhase::InProgress, Some(42), Some(420));
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert!(h.log.iter().any(|l| l == "game 42: recorder is switched off on Regimen, not recording"), "{:?}", h.log);
        assert!(!h.calls.iter().any(|c| c.starts_with("start")));
        assert!(h.calls.iter().any(|c| c == "fps_start 5 Some(42)"), "the FPS log still follows the game");
    }

    #[test]
    fn switch_off_mid_game_stops_and_keeps_the_part() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.switch_known = false;
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert!(h.log.iter().any(|l| l.starts_with("switched off on Regimen mid-game")));
        assert_eq!(h.finalised.len(), 1);
        assert_eq!(h.finalised[0].reason, "switched off");
    }

    #[test]
    fn process_exit_stops() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.end_game();
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert_eq!(h.finalised[0].reason, "game process exited");
    }

    #[test]
    fn game_end_then_window_gone_stops_before_the_grace_ends() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.events = vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 900.0 }];
        step(&mut s, &mut h, 1.0);
        h.end_game();
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert_eq!(h.finalised[0].reason, "game process exited before the end grace");
    }

    #[test]
    fn quit_mid_recording_stops_and_finalises_once() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        s.shutdown(&mut h, "quit");
        assert!(!s.recording());
        assert_eq!(h.finalised.len(), 1);
        assert_eq!(h.finalised[0].reason, "quit");
        s.shutdown(&mut h, "quit");
        assert_eq!(h.finalised.len(), 1, "second quit does nothing");
    }

    #[test]
    fn a_session_that_dies_is_finalised_and_a_new_one_started_while_the_game_runs() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.game_time = Some(25.0); // the clock is running: segment 1 knows where 0:00 is
        h.rec_s = 30.0;
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.jobs.last().unwrap().job.offset, Some(5.0));
        h.alive = false;
        step(&mut s, &mut h, 1.0);
        assert!(s.recording(), "the game goes on: the recording is restarted, not given up");
        assert_eq!(h.finalised[0].job.offset, Some(5.0));
        assert_eq!(h.finalised.len(), 1);
        assert_eq!(h.finalised[0].reason, "session ended");
        assert_eq!(h.finalised[0].part, "rec/2026-11-30 14-05.mp4.part");
        h.alive = true;
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.starts, vec![1], "not before the 2 s pause");
        step(&mut s, &mut h, 2.0);
        assert_eq!(h.starts, vec![1, 2]);
        step(&mut s, &mut h, 0.5);
        // the second segment is its own job: no offset (0:00 lies in the first file), its own part
        h.game_time = Some(40.0);
        h.events = vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 900.0 }];
        step(&mut s, &mut h, 1.0);
        step(&mut s, &mut h, 5.0);
        assert!(!s.recording());
        assert_eq!(h.finalised.len(), 2);
        assert_eq!(h.finalised[1].part, "rec/2026-11-30 14-05-2.mp4.part");
        assert_eq!(h.finalised[1].job.offset, None);
        assert!(h.alerts.is_empty(), "{:?}", h.alerts);
    }

    #[test]
    fn start_failures_are_retried_with_backoff_and_alert_only_when_they_persist() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.start_fails = true;
        h.client = true;
        h.pid = Some(9);
        h.session = sess(GameflowPhase::InProgress, Some(1), Some(420));
        step(&mut s, &mut h, 1.0); // try 1 fails at once (Err from start_recording)
        assert!(s.recording(), "the game is not given up");
        assert!(h.alerts.is_empty());
        step(&mut s, &mut h, 2.0);
        assert_eq!(h.calls.iter().filter(|c| c.starts_with("start")).count(), 1, "backoff 3 s");
        step(&mut s, &mut h, 1.5); // try 2
        assert_eq!(h.calls.iter().filter(|c| c.starts_with("start")).count(), 2);
        step(&mut s, &mut h, 9.0);
        assert_eq!(h.calls.iter().filter(|c| c.starts_with("start")).count(), 2, "backoff 10 s");
        step(&mut s, &mut h, 1.5); // try 3 fails: now it needs Jason
        assert_eq!(h.alerts.len(), 1);
        assert!(h.alerts[0].starts_with("record-start:"));
        step(&mut s, &mut h, 31.0); // try 4, no second alert
        assert_eq!(h.alerts.len(), 1);
        // the fault goes away: the next try records, and the alert is cleared
        h.start_fails = false;
        step(&mut s, &mut h, 31.0);
        step(&mut s, &mut h, 0.1);
        assert!(h.cleared.contains(&"record-start".to_string()), "{:?}", h.cleared);
        assert!(h.cleared.contains(&"record-stop".to_string()));
        h.end_game();
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.finalised.len(), 1, "a recording that finally ran is finalised");
    }

    #[test]
    fn a_start_that_reports_failed_later_is_retried_too() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.states = VecDeque::from(vec![SessState::Starting, SessState::Failed("NVENC busy".into())]);
        start_game_no_wait(&mut s, &mut h);
        step(&mut s, &mut h, 1.0); // Starting
        step(&mut s, &mut h, 1.0); // Failed
        assert!(h.log.iter().any(|l| l.contains("recording failed to start (try 1") && l.contains("NVENC busy")), "{:?}", h.log);
        assert_eq!(h.discarded.len(), 1, "the failed part is deleted");
        step(&mut s, &mut h, 3.5);
        assert_eq!(h.starts.len(), 2);
        step(&mut s, &mut h, 0.5);
        assert!(h.alerts.is_empty());
        h.end_game();
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.finalised.len(), 1);
    }

    #[test]
    fn the_game_ending_while_a_start_is_pending_discards_it_and_finalises_nothing() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.states = VecDeque::from(vec![SessState::Starting, SessState::Starting, SessState::Starting]);
        start_game_no_wait(&mut s, &mut h);
        h.end_game();
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert!(h.finalised.is_empty());
        assert_eq!(h.discarded, vec!["rec/2026-11-30 14-05.mp4.part".to_string()]);
        assert_eq!(h.stops, 0, "no session to stop");
    }

    #[test]
    fn a_window_that_disappears_with_the_process_alive_keeps_recording() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.pid = None; // League's window is gone (alt-tab glitch, resolution change) but League.exe lives
        for _ in 0..20 {
            step(&mut s, &mut h, 1.0);
        }
        assert!(s.recording(), "{:?}", h.log);
        assert!(h.finalised.is_empty());
        // a game end still stops it
        h.events = vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 900.0 }];
        step(&mut s, &mut h, 1.0);
        h.end_game();
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert_eq!(h.finalised.len(), 1);
    }

    #[test]
    fn a_window_that_comes_back_gets_a_new_capture() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.pid = None;
        step(&mut s, &mut h, 1.0);
        step(&mut s, &mut h, 1.5);
        h.pid = Some(100); // the same process shows a window again
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.finalised.len(), 1, "the old capture is bound to the old window");
        assert_eq!(h.finalised[0].reason, "window came back");
        step(&mut s, &mut h, 3.0);
        assert_eq!(h.starts, vec![1, 2]);
        assert!(s.recording());
    }

    #[test]
    fn a_quick_window_flicker_is_ignored() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.pid = None;
        step(&mut s, &mut h, 0.5);
        h.pid = Some(100);
        step(&mut s, &mut h, 0.5);
        assert!(h.finalised.is_empty());
        assert_eq!(h.starts, vec![1]);
    }

    #[test]
    fn the_supervisor_reports_whether_a_game_runs_every_tick() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.noted, vec![false]);
        h.client = true;
        h.pid = Some(3);
        h.session = sess(GameflowPhase::Lobby, None, None);
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.noted.last(), Some(&true));
        h.end_game();
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.noted.last(), Some(&false));
    }

    #[test]
    fn settings_are_read_when_a_game_starts_and_decide_queue_and_trim() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.off_queues = vec![450];
        h.client = true;
        h.pid = Some(100);
        h.session = sess(GameflowPhase::InProgress, Some(5), Some(450));
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.game_starts, 1, "once per game, not per tick");
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.game_starts, 1);
        assert!(!s.recording(), "ARAM is turned off");
        assert!(h.log.iter().any(|l| l.contains("queue 450") && l.contains("turned off in the settings")), "{:?}", h.log);
        assert!(h.starts.is_empty() && h.calls.iter().any(|c| c == "fps_start 100 Some(5)"), "the FPS log still follows the game");
        // the game ends, a ranked one starts with trimming off
        h.pid = None;
        h.proc_alive = false;
        step(&mut s, &mut h, 1.0);
        h.proc_alive = true;
        h.trim_off = true;
        h.pid = Some(200);
        h.session = sess(GameflowPhase::InProgress, Some(6), Some(420));
        step(&mut s, &mut h, 1.0);
        assert!(s.recording(), "{:?}", h.log);
        assert_eq!(h.game_starts, 2);
        assert!(!h.jobs.last().unwrap().trim);
    }

    #[test]
    fn replay_is_not_recorded() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.client = true;
        h.pid = Some(9);
        h.session = sess(GameflowPhase::Lobby, None, None);
        for _ in 0..16 {
            step(&mut s, &mut h, 1.0);
        }
        assert!(!s.recording());
        assert!(h.log.iter().any(|l| l.contains("replay/spectate, not recording")), "{:?}", h.log);
    }

    #[test]
    fn champ_select_session_is_cached_while_the_client_is_watched() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.client = true;
        h.phase = Some(GameflowPhase::ChampSelect);
        h.session = sess(GameflowPhase::ChampSelect, Some(0), Some(420));
        step(&mut s, &mut h, 1.0);
        // the client closes for the game; the game window appears; no session answer
        h.client = false;
        h.phase = None;
        h.session = None;
        h.pid = Some(3);
        step(&mut s, &mut h, 60.0);
        assert!(s.recording(), "cached champ-select session used: {:?}", h.log);
        assert_eq!(h.finalised.len(), 0);
        assert_eq!(h.jobs.last().unwrap().job.queue, Some(420));
    }

    #[test]
    fn watching_is_cheap_when_idle() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.client = true;
        h.phase = Some(GameflowPhase::Lobby);
        for _ in 0..30 {
            step(&mut s, &mut h, 1.0);
        }
        let phases = h.calls.iter().filter(|c| *c == "phase").count();
        assert!((9..=11).contains(&phases), "one phase call per 3 s, got {phases}");
        assert_eq!(h.calls.iter().filter(|c| *c == "session").count(), 0);
        // no client at all: nothing is asked
        h.client = false;
        let before = h.calls.len();
        for _ in 0..10 {
            step(&mut s, &mut h, 1.0);
        }
        assert_eq!(h.calls.len(), before);
    }

    #[test]
    fn published_phase_follows_client_recording_background() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.published.last(), Some(&Phase::Idle));
        h.client = true;
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.published.last(), Some(&Phase::Client));
        h.bg = Some(Phase::PostGame);
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.published.last(), Some(&Phase::PostGame));
        assert_eq!(Phase::PostGame.regimen_state(), "idle");
        assert_eq!(Phase::Finalising.regimen_state(), "idle");
        assert_eq!(Phase::Client.regimen_state(), "client");
        assert_eq!(Phase::Recording.regimen_state(), "recording");
    }

    #[test]
    fn startup_switched_off_skips_without_fresh_on() {
        // the off file said off and the fresh GET still says off
        let mut s = Supervisor::new(false);
        let mut h = Fake::new();
        h.switch_known = false;
        h.switch_remote = false;
        h.client = true;
        h.pid = Some(2);
        h.session = sess(GameflowPhase::InProgress, Some(8), Some(420));
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
    }

    #[test]
    fn marks_rules_match_recorder_py() {
        let mut m = None;
        assert_eq!(add_mark(&mut m, Some(50.0)), MarkOutcome::NoGame);
        let mut m = Some(vec![]);
        assert_eq!(add_mark(&mut m, None), MarkOutcome::ClockNotStarted);
        assert_eq!(add_mark(&mut m, Some(0.0)), MarkOutcome::ClockNotStarted);
        assert_eq!(add_mark(&mut m, Some(61.04)), MarkOutcome::Added(61.0));
        assert_eq!(add_mark(&mut m, Some(63.9)), MarkOutcome::TooSoon);
        assert_eq!(add_mark(&mut m, Some(64.0)), MarkOutcome::Added(64.0));
        assert_eq!(m, Some(vec![61.0, 64.0]));
    }

    #[test]
    fn job_paths() {
        let p = Path::new("G:\\x\\.recording\\2026-11-30 14-05.mp4.part");
        assert_eq!(job_path(p), PathBuf::from("G:\\x\\.recording\\2026-11-30 14-05.job.json"));
        assert_eq!(final_of(p), PathBuf::from("G:\\x\\.recording\\2026-11-30 14-05.mp4"));
    }

    #[test]
    fn pending_job_round_trips() {
        let h = Fake::new();
        let _ = h;
        let pj = PendingJob {
            part: "a.mp4.part".into(),
            job: Job {
                src: "a.mp4".into(), game_id: Some(1), queue: Some(420), champ: Some("Rengar".into()), offset: Some(20.1),
                started: "2026-11-30 14-05".into(), started_ts: Some(1.5), marks: vec![1.0], cut_s: None, original: None, tries: None,
                id_lookup_done: None,
                game: None,
                deaths: Vec::new(),
                fn_anchor: None, extra: Default::default(),
            },
            stopped: true,
            reason: "game end".into(),
            trim: true,
        };
        let text = serde_json::to_string(&pj).unwrap();
        assert_eq!(serde_json::from_str::<PendingJob>(&text).unwrap(), pj);
        // a file written before the game ended has no stopped/reason
        let old: PendingJob = serde_json::from_str(r#"{"part":"a.part","job":{"src":"a","started":"x"}}"#).unwrap();
        assert!(!old.stopped);
    }

    // ------------------------------------------------------------ on/off switch and Fortnite

    fn gate(enabled: bool, league: bool, fortnite: bool) -> Option<Gate> {
        Some(Gate { enabled, league, fortnite })
    }

    fn league_window(h: &mut Fake, pid: u32) {
        h.client = true;
        h.pid = Some(pid);
        h.session = sess(GameflowPhase::InProgress, Some(77), Some(420));
    }

    fn fortnite_running(h: &mut Fake) {
        h.fn_pid = Some(300);
    }

    /// A Fortnite match starts: the log line arrives, the session reports Running.
    fn start_match(s: &mut Supervisor, h: &mut Fake) {
        fortnite_running(h);
        h.fn_actions = vec![FnAction::MatchStart];
        step(s, h, 1.0);
        assert!(s.recording(), "{:?}", h.log);
        step(s, h, 0.1);
    }

    #[test]
    fn league_switched_off_while_idle_does_not_start_and_back_on_records_the_next_game() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.gate_set = gate(false, true, true);
        league_window(&mut h, 100);
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert!(h.starts.is_empty() && h.finalised.is_empty());
        assert!(h.log.iter().any(|l| l.contains("recording is switched off in settings")), "{:?}", h.log);
        // the next game, with the switch on again
        h.end_game();
        step(&mut s, &mut h, 1.0);
        h.gate_set = gate(true, true, true);
        h.proc_alive = true;
        league_window(&mut h, 101);
        step(&mut s, &mut h, 1.0);
        assert!(s.recording(), "{:?}", h.log);
    }

    #[test]
    fn league_game_switched_off_mid_game_stops_and_finalises_once() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.game_time = Some(30.0);
        h.rec_s = 60.0;
        step(&mut s, &mut h, 1.0);
        h.gate_set = gate(true, false, true); // League off
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert_eq!(h.finalised.len(), 1, "saved");
        assert!(h.finalised[0].stopped && h.finalised[0].reason == "switched off in settings");
        assert!(h.log.iter().any(|l| l == "recording stopped: switched off in settings"));
        for _ in 0..5 {
            step(&mut s, &mut h, 1.0);
        }
        assert_eq!((h.finalised.len(), h.stops), (1, 1), "once");
        // the detector's later GameEnd does not stop or save again, and switching back on mid-game does not restart it
        h.gate_set = gate(true, true, true);
        h.events = vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 900.0 }];
        for _ in 0..8 {
            step(&mut s, &mut h, 1.0);
        }
        assert_eq!((h.finalised.len(), h.stops, s.recording()), (1, 1, false));
    }

    #[test]
    fn master_switch_off_stops_either_game_and_shows_off_in_the_status() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_match(&mut s, &mut h);
        assert_eq!(h.statuses.last(), Some(&("recording", Some(Game::Fortnite))));
        h.gate_set = gate(false, true, true);
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert_eq!(h.finalised.len(), 1);
        assert_eq!(h.statuses.last(), Some(&("off", None)));
        assert_eq!(h.fn_wants.last(), Some(&false), "nothing is watched while off");
        // no new match starts while off, even with the log announcing one
        h.fn_actions = vec![FnAction::MatchStart];
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        h.gate_set = gate(true, true, true);
        assert_eq!(h.statuses.iter().filter(|(st, _)| *st == "recording").count(), 1);
    }

    #[test]
    fn fortnite_match_is_recorded_with_deaths_a_10_s_tail_and_no_league_lookups() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_match(&mut s, &mut h);
        assert_eq!(h.starts_game, vec![Game::Fortnite]);
        assert_eq!(h.statuses.last(), Some(&("recording", Some(Game::Fortnite))));
        let pj = h.jobs.last().unwrap();
        assert_eq!((pj.job.game.as_deref(), pj.job.queue, pj.job.champ.as_deref(), pj.job.started_ts), (Some("fortnite"), Some(0), Some("Fortnite"), None));
        // a death 2 s before this read (the log line's time is 2 s old): 100 s recorded -> second 98
        h.rec_s = 100.0;
        h.fn_actions = vec![FnAction::Death { at_unix: Some(1_800_000_000.0 + h.t - 2.0) }];
        step(&mut s, &mut h, 1.0);
        h.rec_s = 101.0;
        let wall = 1_800_000_000.0 + h.t;
        let _ = wall;
        assert_eq!(h.jobs.last().unwrap().job.deaths.len(), 1);
        let d = h.jobs.last().unwrap().job.deaths[0];
        assert!((d - 98.0).abs() < 1.1, "{d}");
        // the end line: recording goes on 10 s, then stops
        h.fn_actions = vec![FnAction::MatchEnd { tail_s: 10.0, why: "match ended" }];
        step(&mut s, &mut h, 1.0);
        for _ in 0..8 {
            step(&mut s, &mut h, 1.0);
            assert!(s.recording(), "tail");
        }
        step(&mut s, &mut h, 2.5);
        assert!(!s.recording());
        let f = &h.finalised[0];
        assert!(f.stopped && f.job.deaths.len() == 1 && f.job.game.as_deref() == Some("fortnite"));
        assert!(f.part.ends_with("-fortnite-test.mp4.part") || f.part.starts_with("rec/2026-11-30 14-05"), "{}", f.part);
        // none of League's lookups or hand-offs ran
        for bad in ["champion", "session", "phase"] {
            assert!(!h.calls.iter().any(|c| c == bad), "{bad}: {:?}", h.calls);
        }
        assert!(!h.calls.iter().any(|c| c.starts_with("fps_")), "{:?}", h.calls);
        assert_eq!(h.fresh_calls, 0, "no Regimen check");
        assert_eq!(h.statuses.last(), Some(&("idle", None)));
        // the PC counts as "a game is running" for background work while the match is on
        assert!(h.noted.iter().any(|&n| n));
        assert_eq!(h.noted.last(), Some(&false), "post-game work may run once the match is over");
    }

    #[test]
    fn the_replay_anchor_is_saved_into_the_job_while_the_match_runs() {
        assert_eq!(local_offset_s("2026-12-07 20-57", 1_796_695_070.0 + 30.0), -18000, "20:57 local at 01:57:50 UTC is UTC-5");
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        fortnite_running(&mut h);
        h.fn_actions = vec![FnAction::Account("ab".repeat(16)), FnAction::MatchStart];
        step(&mut s, &mut h, 1.0);
        assert!(s.recording());
        step(&mut s, &mut h, 0.1);
        h.fn_actions = vec![FnAction::ReplayStart { at_unix: 1_796_695_070.7 }];
        step(&mut s, &mut h, 1.0);
        let a = h.jobs.last().unwrap().job.fn_anchor.clone().unwrap();
        assert_eq!((a.replay_utc, a.account.as_deref()), (1_796_695_070.7, Some("abababababababababababababababab")));
        // a recording that began after the replay line was logged still gets it
        h.fn_actions = vec![FnAction::MatchEnd { tail_s: 0.0, why: "x" }];
        step(&mut s, &mut h, 1.0);
        let mut s2 = Supervisor::new(true);
        let mut h2 = Fake::new();
        fortnite_running(&mut h2);
        h2.fn_synced = Some(true);
        h2.fn_actions = vec![FnAction::Account("cd".repeat(16)), FnAction::ReplayStart { at_unix: 5.0 }];
        step(&mut s2, &mut h2, 1.0);
        assert!(s2.recording());
        assert_eq!(h2.jobs.last().unwrap().job.fn_anchor.as_ref().map(|a| a.replay_utc), Some(5.0));
    }

    #[test]
    fn a_new_match_ends_the_old_file_and_starts_another() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_match(&mut s, &mut h);
        h.fn_actions = vec![FnAction::MatchStart];
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.finalised.len(), 1);
        assert!(s.recording(), "the second match records");
        assert_eq!(h.starts_game.len(), 2);
    }

    #[test]
    fn fortnite_closing_or_leaving_for_the_lobby_stops_at_once() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_match(&mut s, &mut h);
        h.fn_actions = vec![FnAction::MatchEnd { tail_s: 0.0, why: "back in the lobby" }];
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert_eq!(h.finalised.len(), 1);
        // process gone mid-match
        start_match(&mut s, &mut h);
        h.fn_pid = None;
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert_eq!(h.finalised.len(), 2);
        assert!(h.finalised[1].reason.contains("process exited"));
    }

    #[test]
    fn a_log_read_while_fortnite_already_runs_records_from_now_when_a_match_is_on() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        fortnite_running(&mut h);
        h.fn_synced = Some(false);
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording(), "in the lobby: nothing to record");
        h.fn_synced = Some(true);
        step(&mut s, &mut h, 1.0);
        assert!(s.recording(), "mid-match: records from now on (not back-dated)");
    }

    #[test]
    fn only_one_game_records_whichever_started_first() {
        // League first: a Fortnite match is logged and skipped
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        fortnite_running(&mut h);
        h.fn_actions = vec![FnAction::MatchStart];
        step(&mut s, &mut h, 1.0);
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.starts_game, vec![Game::League]);
        assert!(h.log.iter().any(|l| l.contains("Fortnite match began while League is being recorded")), "{:?}", h.log);
        // Fortnite first: a League game is logged and skipped
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_match(&mut s, &mut h);
        league_window(&mut h, 100);
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.starts_game, vec![Game::Fortnite]);
        assert!(h.log.iter().any(|l| l.contains("fortnite is being recorded, not recording this one")), "{:?}", h.log);
    }

    #[test]
    fn a_skipped_league_game_cannot_stop_or_edit_the_fortnite_recording() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_match(&mut s, &mut h);
        league_window(&mut h, 100);
        step(&mut s, &mut h, 1.0);
        assert!(s.recording() && h.starts_game == vec![Game::Fortnite]);
        // the League game's own events: clock, GameEnd, the process dying
        h.game_time = Some(30.0);
        h.rec_s = 60.0;
        h.events = vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 900.0 }];
        for _ in 0..8 {
            step(&mut s, &mut h, 1.0);
        }
        h.end_game();
        for _ in 0..4 {
            step(&mut s, &mut h, 1.0);
        }
        assert!(s.recording(), "Fortnite keeps recording: {:?}", h.log);
        assert_eq!(h.finalised.len(), 0);
        let pj = h.jobs.last().unwrap();
        assert_eq!((pj.job.offset, pj.job.champ.clone()), (None, Some("Fortnite".into())), "no League clock or champion landed on it");
    }

    #[test]
    fn a_league_game_switched_off_mid_game_cannot_cut_the_fortnite_match_that_follows() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        start_game(&mut s, &mut h);
        h.gate_set = gate(false, true, true); // master off: League stops
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.finalised.len(), 1);
        h.gate_set = gate(true, true, true);
        start_match(&mut s, &mut h);
        // the League game ends while the Fortnite match records
        h.events = vec![LiveEvent { id: 1, name: "GameEnd".into(), time: 900.0 }];
        h.end_game();
        for _ in 0..8 {
            step(&mut s, &mut h, 1.0);
        }
        assert!(s.recording(), "{:?}", h.log);
        assert_eq!(h.finalised.len(), 1, "only the League recording was saved");
    }

    #[test]
    fn fortnite_off_leaves_league_alone_and_marks_are_per_game() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        h.gate_set = gate(true, true, false);
        fortnite_running(&mut h);
        h.fn_actions = vec![FnAction::MatchStart];
        step(&mut s, &mut h, 1.0);
        assert!(!s.recording());
        assert_eq!(h.fn_wants.last(), Some(&false));
        start_game(&mut s, &mut h);
        assert_eq!(h.starts_game, vec![Game::League]);
        // Fortnite is switched on mid League game and a match begins: League keeps recording
        h.gate_set = gate(true, true, true);
        h.fn_actions = vec![FnAction::MatchStart];
        step(&mut s, &mut h, 1.0);
        assert_eq!(h.starts_game, vec![Game::League]);
    }

    #[test]
    fn status_goes_idle_recording_finishing_idle() {
        let mut s = Supervisor::new(true);
        let mut h = Fake::new();
        step(&mut s, &mut h, 1.0);
        start_match(&mut s, &mut h);
        h.fn_actions = vec![FnAction::MatchEnd { tail_s: 0.0, why: "back in the lobby" }];
        h.bg = Some(Phase::Finalising);
        step(&mut s, &mut h, 1.0);
        h.bg = None;
        step(&mut s, &mut h, 1.0);
        let words: Vec<&str> = h.statuses.iter().map(|(w, _)| *w).collect();
        assert_eq!(words, vec!["idle", "recording", "finishing", "idle"], "{:?}", h.statuses);
        assert_eq!(h.statuses[2].1, Some(Game::Fortnite), "finishing names the game that was recorded");
    }
}
