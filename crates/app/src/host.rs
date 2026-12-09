//! The real `Host`: recording session, files, switch, FPS log, alerts, tray, around an `Inputs` source.
use crate::alert::Alerter;
use crate::applog;
use crate::config::AppConfig;
use crate::finalise;
use crate::fps::Fps;
use crate::inputs::Inputs;
use crate::fortnite_watch::FortniteWatch;
use crate::live::SettingsWatch;
use crate::logic::{job_path, FnPoll, Game, Gate, Host, PendingJob, Phase, SessState, StartInfo, StatusInfo};
use crate::record::{SessionHandle, SessionOpts};
use crate::shared::{status_line, Shared};
use crate::switch::SwitchCtl;
use crate::tray;
use rift_league::lcu::{GameflowPhase, Session};
use rift_league::live::LiveEvent;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Instant;

/// A recording session that is being started on its own thread (the start can take seconds, and up to 90 s when the
/// machine is stuck; the supervisor's tick must never wait for it).
struct Pending {
    rx: Receiver<Result<SessionHandle, String>>,
    abort: Arc<AtomicBool>,
    part: PathBuf,
}

pub struct RealHost {
    pub cfg: AppConfig,
    pub sh: Arc<Shared>,
    pub inputs: Box<dyn Inputs>,
    pub switch: SwitchCtl,
    pub fin_tx: Sender<PathBuf>,
    pub fps: Option<Fps>,
    pub alerter: Arc<Alerter>,
    pub session: Option<SessionHandle>,
    pending: Option<Pending>,
    pub t0: Instant,
    settings_watch: SettingsWatch,
    fn_watch: FortniteWatch,
    status: StatusWriter,
    /// the game of the recording that is being started / runs (its tick 0 is shared for the marks)
    cur_game: Game,
    last_gate: Option<Gate>,
}

/// status.json: rewritten when the state changes and at least every `REWRITE_S` s (the contract says every 30 s at most).
struct StatusWriter {
    last: Option<(&'static str, Option<Game>, Gate)>,
    since_ms: u64,
    written: Option<Instant>,
}

const REWRITE_S: u64 = 15;

fn now_ms() -> u64 {
    (crate::clock::unix_now() * 1000.0) as u64
}

impl RealHost {
    pub fn new(cfg: AppConfig, sh: Arc<Shared>, inputs: Box<dyn Inputs>, switch: SwitchCtl, fin_tx: Sender<PathBuf>, fps: Option<Fps>, alerter: Arc<Alerter>) -> RealHost {
        let settings_watch = SettingsWatch::new(&cfg.settings_file);
        let fn_watch = FortniteWatch::new(
            &cfg.fortnite_log,
            Box::new(|| crate::inputs::find_process_pid(rift_audio::FORTNITE_EXE)),
            Box::new(crate::inputs::process_alive),
            Box::new(crate::inputs::process_start_unix),
        );
        RealHost {
            cfg,
            sh,
            inputs,
            switch,
            fin_tx,
            fps,
            alerter,
            session: None,
            pending: None,
            t0: Instant::now(),
            settings_watch,
            fn_watch,
            status: StatusWriter { last: None, since_ms: 0, written: None },
            cur_game: Game::League,
            last_gate: None,
        }
    }
}

impl Host for RealHost {
    fn gate(&mut self) -> Gate {
        // one stat per call; the file is parsed only when its modified time or size changed
        let cur = || crate::live::get().map_or(Gate::ALL_ON, |a| a.gate());
        let g = if self.settings_watch.changed() {
            match crate::live::refresh_live_keys(&self.cfg) {
                crate::live::Refresh::Applied(g) => g,
                crate::live::Refresh::RetryLater => {
                    self.settings_watch.retry(); // a read that failed must not be the last look
                    cur()
                }
                crate::live::Refresh::Unusable => cur(),
            }
        } else {
            cur()
        };
        if let Some(a) = crate::live::get() {
            self.sh.auto_update.store(a.s.updates.auto, Ordering::SeqCst);
        }
        if self.last_gate != Some(g) {
            self.last_gate = Some(g);
            self.sh.enabled.store(g.enabled, Ordering::SeqCst);
            self.sh.league_on.store(g.league, Ordering::SeqCst);
            self.sh.fortnite_on.store(g.fortnite, Ordering::SeqCst);
            tray::poke(&self.sh);
        }
        g
    }
    fn fortnite_poll(&mut self, want: bool) -> FnPoll {
        let p = self.fn_watch.poll(want);
        self.sh.fortnite_up.store(p.pid.is_some(), Ordering::SeqCst);
        p
    }
    fn status(&mut self, s: &StatusInfo) {
        let key = (s.state, s.game, s.gate);
        let changed = self.status.last != Some(key);
        let due = self.status.written.map_or(true, |w| w.elapsed().as_secs() >= REWRITE_S);
        if !changed && !due {
            return;
        }
        let now = now_ms();
        if changed {
            self.status.since_ms = now;
        }
        self.status.last = Some(key);
        let st = rift_core::status::Status {
            v: 1,
            pid: std::process::id(),
            updated: now,
            state: s.state.to_string(),
            game: s.game.map(|g| g.name().to_string()),
            since: self.status.since_ms,
            enabled: s.gate.enabled,
            games: rift_core::status::StatusGames { league: s.gate.league, fortnite: s.gate.fortnite },
            fortnite_found: self.cfg.fortnite_log.parent().map_or(false, |p| p.is_dir()),
        };
        match rift_core::status::write(&self.cfg.status_file, &st) {
            Ok(()) => self.status.written = Some(Instant::now()),
            Err(e) => {
                applog::warn(&format!("status.json not written: {e}"));
                self.status.written = Some(Instant::now()); // try again in REWRITE_S, not every tick
            }
        }
    }
    fn game_starting(&mut self) {
        // a new game: read the settings file again (a recording in progress never sees a change)
        let a = crate::live::reload(&self.cfg);
        self.alerter.set_command(&a.s.integrations.alert_command);
        tray::rehotkey(&self.sh);
    }
    fn queue_wanted(&self, queue: Option<i64>) -> bool {
        crate::live::get().map_or(true, |a| a.queue_wanted(queue))
    }
    fn trim_loading_screen(&self) -> bool {
        crate::live::get().map_or(true, |a| a.s.recording.trim_loading_screen)
    }
    fn now(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }
    fn wall(&self) -> (String, f64) {
        (crate::clock::started_text(crate::clock::local()), crate::clock::unix_now())
    }
    fn game_pid(&mut self) -> Option<u32> {
        self.inputs.game_pid()
    }
    fn game_alive(&mut self, pid: u32) -> bool {
        self.inputs.game_alive(pid)
    }
    fn note_game(&mut self, running: bool) {
        self.sh.game_running.store(running, Ordering::SeqCst);
        // from now on startup recovery knows whether a game runs (review #6)
        self.sh.game_checked.store(true, Ordering::SeqCst);
    }
    fn client_open(&mut self) -> bool {
        self.inputs.client_open()
    }
    fn gameflow_phase(&mut self) -> Option<GameflowPhase> {
        self.inputs.gameflow_phase()
    }
    fn session(&mut self) -> Option<Session> {
        self.inputs.session()
    }
    fn game_time(&mut self) -> Option<f64> {
        self.inputs.game_time()
    }
    fn events(&mut self) -> Vec<LiveEvent> {
        self.inputs.events()
    }
    fn champion(&mut self) -> Option<String> {
        self.inputs.champion()
    }
    fn switch_fresh(&mut self) -> bool {
        self.switch.check()
    }
    fn switch_on(&self) -> bool {
        self.sh.switch_on.load(Ordering::SeqCst)
    }
    fn start_recording(&mut self, info: &StartInfo) -> Result<PathBuf, String> {
        let dir = finalise::recording_dir(&crate::live::paths(&self.cfg.paths));
        std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        let seg = if info.seg > 1 { format!("-{}", info.seg) } else { String::new() };
        let part = dir.join(format!("{}-{}{seg}.mp4.part", info.started, info.pid));
        let live = crate::live::get();
        let fortnite = info.game == Game::Fortnite;
        self.cur_game = info.game;
        let opts = SessionOpts {
            class: if fortnite { "UnrealWindow".to_string() } else { self.cfg.window_class.clone() },
            window_pid: fortnite.then_some(info.pid),
            fortnite,
            part: part.clone(),
            audio: !self.cfg.no_audio,
            self_loopback: self.cfg.simulate.is_some(),
            secs_csv: crate::workers::capture_csv(&self.cfg.paths.state, &part),
            live: live.clone(),
            cursor: live.as_ref().map_or(true, |a| a.cursor()),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let abort = Arc::new(AtomicBool::new(false));
        let ab = abort.clone();
        let p2 = part.clone();
        std::thread::Builder::new()
            .name("rec-start".into())
            .spawn(move || {
                let r = SessionHandle::start(opts);
                if ab.load(Ordering::SeqCst) {
                    // the game ended (or Quit) while this was starting: nothing is wanted any more
                    if let Ok(h) = r {
                        let _ = h.stop();
                    }
                    let _ = std::fs::remove_file(&p2);
                    let _ = std::fs::remove_file(job_path(&p2));
                    let _ = tx.send(Err("aborted".into()));
                } else {
                    let _ = tx.send(r);
                }
            })
            .map_err(|e| format!("spawn start thread: {e}"))?;
        self.pending = Some(Pending { rx, abort, part: part.clone() });
        Ok(part)
    }
    fn rec_state(&mut self) -> SessState {
        if let Some(p) = &self.pending {
            return match p.rx.try_recv() {
                Ok(Ok(h)) => {
                    if self.cur_game == Game::Fortnite {
                        // marks in a Fortnite recording count from tick 0
                        self.sh.fortnite_t0.store(h.t0_qpc(), Ordering::SeqCst);
                    }
                    self.session = Some(h);
                    self.pending = None;
                    SessState::Running
                }
                Ok(Err(e)) => {
                    self.pending = None;
                    SessState::Failed(e)
                }
                Err(TryRecvError::Empty) => SessState::Starting,
                Err(TryRecvError::Disconnected) => {
                    self.pending = None;
                    SessState::Failed("the start thread ended without a result".into())
                }
            };
        }
        if self.session.is_some() {
            SessState::Running
        } else {
            SessState::Failed("no session".into())
        }
    }
    fn discard_part(&mut self, job: &PendingJob) {
        if job.part.is_empty() {
            return;
        }
        let part = PathBuf::from(&job.part);
        if let Some(p) = &self.pending {
            if p.part == part {
                p.abort.store(true, Ordering::SeqCst); // the start thread deletes what it made
                self.pending = None;
                return;
            }
        }
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(job_path(&part));
    }
    fn alert_clear(&mut self, key: &str) {
        self.alerter.clear(key);
    }
    fn rec_start_unix(&self) -> Option<f64> {
        let t0 = self.session.as_ref()?.t0_qpc();
        (t0 != 0).then(|| crate::clock::unix_now() - (rift_capture::qpc_100ns() - t0) as f64 / 1e7)
    }
    fn rec_seconds(&self) -> f64 {
        self.session.as_ref().map_or(0.0, |s| s.media_seconds())
    }
    fn stop_recording(&mut self) -> Result<(), String> {
        self.sh.fortnite_t0.store(0, Ordering::SeqCst);
        match self.session.take() {
            Some(s) => s.stop().map(|summary| applog::info(&format!("recording summary: {summary}"))),
            None => Err("no recording session".into()),
        }
    }
    fn rec_alive(&self) -> bool {
        self.session.as_ref().map_or(true, |s| !s.is_finished())
    }
    fn save_job(&mut self, job: &PendingJob) {
        if let Err(e) = finalise::write_job(&job_path(std::path::Path::new(&job.part)), job) {
            applog::warn(&format!("job file not written: {e}"));
        }
    }
    fn queue_finalise(&mut self, job: &PendingJob) {
        self.sh.finalising.fetch_add(1, Ordering::SeqCst);
        if self.fin_tx.send(job_path(std::path::Path::new(&job.part))).is_err() {
            self.sh.finalising.fetch_sub(1, Ordering::SeqCst);
            applog::error("finaliser is gone; the job file stays for the next start");
        }
    }
    fn marks_begin(&mut self) {
        *self.sh.marks.lock().unwrap_or_else(|e| e.into_inner()) = Some(Vec::new());
    }
    fn marks_snapshot(&self) -> Vec<f64> {
        self.sh.marks.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
    }
    fn marks_end(&mut self) -> Vec<f64> {
        self.sh.marks.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default()
    }
    fn fps_start(&mut self, pid: u32, game_id: Option<u64>, queue: Option<i64>) {
        let on = self.sh.switch_on.load(Ordering::SeqCst);
        // settings integrations.fpsLog (off by default: it needs an external logger and its scheduled task)
        if !crate::live::get().map_or(false, |a| a.s.integrations.fps_log) {
            if let Some(f) = &mut self.fps {
                f.forget();
            }
            return;
        }
        if let Some(f) = &mut self.fps {
            f.start(pid, game_id, queue, on);
        }
    }
    fn fps_event(&mut self, ev: &str) {
        if let Some(f) = &mut self.fps {
            f.event(ev);
        }
    }
    fn alert(&mut self, key: &str, text: &str) {
        applog::error(&format!("ALERT {key}: {text}"));
        self.alerter.raise(key, text);
    }
    fn log(&mut self, msg: &str) {
        applog::info(msg);
    }
    fn publish(&mut self, phase: Phase) {
        self.sh.set_phase(phase);
        self.sh.set_status(status_line(phase, self.sh.switch_on.load(Ordering::SeqCst), self.cfg.test_mode(), &crate::shared::off_detail(&self.sh)));
        tray::poke(&self.sh);
    }
    fn background(&self) -> Option<Phase> {
        self.sh.background()
    }
}
