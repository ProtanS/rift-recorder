//! WGC -> D3D11 -> NVENC -> fMP4, 60 Hz CFR loop, as a recording session the app starts and stops (`SessionHandle`)
//! and as the `record` console command (`run`). Capture is opened at ONE place (`open_capture`) so the capture route
//! can change without touching the loop.
use rift_capture::*;
use rift_encode::{CodecConfig, EncTimes, EncodedPacket, Encoder, EncoderSettings, NvEnc, Preset};
use crate::live::dynamic::{self, Move, Step, SwitchGate};
use rift_audio::{AacPacket, AudioCapture, AudioConfig, SourceConfig, SourceKind};
use rift_mux::{aac_sample_entry, annexb, AudioConfig as MuxAudio, Colr, Muxer, Packet, TrackConfig, TrackKind, VideoConfig};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Instant;

pub struct Opts {
    pub class: String,
    pub testsrc: bool,
    pub seconds: f64,
    pub out: String,
    pub audio: bool,
    /// `--no-cursor`: leave the mouse cursor out (a game takes `video.captureCursor` from the settings)
    pub no_cursor: bool,
    /// `--exe NAME.exe`: capture the main window of that running process (not by class); FortniteClient-Win64-Shipping.exe
    /// also gets Fortnite's audio tracks
    pub exe: Option<String>,
    /// `--settings FILE`: use this settings file instead of the built-in defaults (tests; never Jason's settings.json)
    pub settings: Option<String>,
}

const FPS: i64 = 60; // the `record` command; sessions take video.fps from the settings

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[(((v.len() - 1) as f64) * p).round() as usize]
}

/// The step ladder's change from level `from` to level `to`: one `NvEnc::reconfigure` (one IDR) for what differs. The
/// resolution step is a size change of the encoder (`full` = the capture size, `low` = the resolution step's size); the
/// textures fed to `encode` follow `enc.size()` (see `session`), and the muxer is switched by `Pipe` when the first packet of
/// the new size is written, so nothing here touches the muxer.
fn apply_level(enc: &mut NvEnc, d: &rift_core::settings::Dynamic, plan: &dynamic::Plan, fps: i64, from: usize, to: usize, full: (u32, u32), low: (u32, u32)) -> Result<(), String> {
    let (fast, small, slow) = (|l| plan.has(l, Step::Preset), |l| plan.has(l, Step::Resolution), |l| plan.has(l, Step::Framerate));
    let preset = (fast(from) != fast(to)).then(|| if fast(to) { Preset::parse(&d.fast_preset).unwrap_or(Preset::P2) } else { Preset::P5 });
    let size = (small(from) != small(to)).then(|| if small(to) { low } else { full });
    let fps_hint = (slow(from) != slow(to)).then(|| if slow(to) { d.low_fps as u32 } else { fps as u32 });
    if preset.is_none() && size.is_none() && fps_hint.is_none() {
        return Ok(());
    }
    enc.reconfigure(preset, size, fps_hint)
}

fn video_config(c: &CodecConfig) -> VideoConfig {
    VideoConfig { width: c.width, height: c.height, sps: c.sps.clone(), pps: c.pps.clone(), colr: Some(Colr { primaries: 6, transfer: 6, matrix: 6, full_range: false }) }
}

/// The settings a `record --settings FILE` run uses: the file checked value by value like a game start does.
fn load_test_settings(path: &str) -> Result<Arc<crate::live::Applied>, String> {
    let raw = rift_core::settings::read(std::path::Path::new(path)).map_err(|e| format!("--settings {path}: {e:?}"))?;
    // a stand-in profile folder (the temp dir): the real one's settings.json is never read or touched by a test run
    let tmp = std::env::temp_dir();
    let cfg = crate::config::AppConfig::parse(&["tray".to_string(), "--test-root".to_string(), tmp.join("rift-record-test").display().to_string()], &tmp)?;
    let (a, notes) = crate::live::Applied::build(raw, &cfg, &|_| true);
    for n in notes {
        eprintln!("settings: {n}");
    }
    Ok(Arc::new(a))
}

/// CPU seconds this recording used: the process total now minus the total at its start (never negative).
fn cpu_session_s(now: f64, at_start: f64) -> f64 {
    (now - at_start).max(0.0)
}

fn jpath(p: &std::path::Path) -> String {
    p.display().to_string().replace('\\', "\\\\")
}

/// A string as a JSON string body (no quotes): backslash, quote and control characters escaped.
fn jstr(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            c if (c as u32) < 0x20 => o.push(' '),
            c => o.push(c),
        }
    }
    o
}

/// Muxes audio at once and holds video back until every audio track has reached that video time, so each fragment
/// (and a crash-truncated file) has audio as far as it has video.
struct Pipe {
    /// video packets waiting for audio, each with the encoder configuration generation it was coded under
    held: VecDeque<(Packet, u32)>,
    /// the video configuration of every generation seen so far (index = `EncodedPacket::config_gen`)
    cfgs: Vec<VideoConfig>,
    /// decides, per written packet, whether `switch_video` comes first (live::dynamic::SwitchGate has the rules and tests)
    gate: SwitchGate,
    audio_end: Vec<i64>, // per audio track (mux index - 1): end of the newest packet in 48 kHz samples, dts domain
    prime: Vec<i64>,
    track_to_idx: Vec<(u8, usize)>,
    audio_packets: Vec<u64>,
}
impl Pipe {
    fn audio(&mut self, mux: &mut Muxer, p: AacPacket) -> Result<(), String> {
        let Some(&(_, mi)) = self.track_to_idx.iter().find(|(t, _)| *t == p.track) else { return Ok(()) };
        let dts = p.pts + self.prime[mi - 1];
        self.audio_end[mi - 1] = self.audio_end[mi - 1].max(dts + 1024);
        self.audio_packets[mi - 1] += 1;
        mux.write(mi, Packet { pts: p.pts, dts, duration: 1024, keyframe: true, data: p.data }).map_err(|e| format!("mux audio: {e}"))
    }
    /// Queue an encoded packet (AVCC-converted); returns its size. The first packet of a new generation also records that
    /// generation's configuration (the encoder knows it by now: it was stamped when the packet left the output thread).
    fn push(&mut self, enc: &NvEnc, p: EncodedPacket, frame_ticks: i64) -> Result<u64, String> {
        while self.cfgs.len() <= p.config_gen as usize {
            let g = self.cfgs.len() as u32;
            self.cfgs.push(video_config(enc.config_of(g).ok_or_else(|| format!("no configuration for generation {g}"))?));
        }
        let data = annexb::to_avcc(&p.annexb);
        let n = data.len() as u64;
        self.held.push_back((Packet { pts: p.pts, dts: p.dts, duration: frame_ticks as u32, keyframe: p.keyframe, data }, p.config_gen));
        Ok(n)
    }
    fn release(&mut self, mux: &mut Muxer, all: bool) -> Result<(), String> {
        while let Some((v, _)) = self.held.front() {
            let need = v.dts * 48000 / 90000;
            if !all && self.held.len() < 150 && self.audio_end.iter().any(|&e| e < need) {
                break;
            }
            let (v, gen) = self.held.pop_front().unwrap();
            // packets of the old size were all written before this one (decode order), so the switch goes right here
            if let Some(to) = self.gate.before_write(gen, v.keyframe)? {
                mux.switch_video(&self.cfgs[to as usize]).map_err(|e| format!("mux switch_video: {e}"))?;
            }
            mux.write(0, v).map_err(|e| format!("mux write: {e}"))?;
        }
        Ok(())
    }
}

/// What a recording session needs.
pub struct SessionOpts {
    pub class: String,
    /// capture the main window of this process instead of finding one by class (Fortnite: "UnrealWindow" is shared)
    pub window_pid: Option<u32>,
    /// Fortnite's audio tracks (Mix, Game, Spotify, Discord) instead of League's
    pub fortnite: bool,
    /// the `.mp4.part` file; the session leaves it there (flushed and synced) for the finaliser
    pub part: PathBuf,
    pub audio: bool,
    /// add the test window's own sound as track 5 (testsrc runs only)
    pub self_loopback: bool,
    /// per-second capture log (CSV: unix_ms,t,ticks,captured,repeats,late,dropped), to line up with the FPS log's
    /// PresentMon CSV of the same game (job A, 2026-11-30); None = none
    pub secs_csv: Option<PathBuf>,
    /// the settings in force for this game (video, audio); None = the built-in defaults (the `record` command)
    pub live: Option<Arc<crate::live::Applied>>,
    /// draw the mouse cursor (from `video.captureCursor`; read once at recording start)
    pub cursor: bool,
    /// the game is in progress: the dynamic-quality starvation rule counts only then (live::dynamic::judging_starvation).
    /// The `record` command and Fortnite start true; League's host sets it when the game clock starts (Host::game_clock_started).
    pub in_game: Arc<AtomicBool>,
}

/// The one place capture is opened (an experiment on WGC frame pacing may change the route here).
fn open_capture(dev: &windows::Win32::Graphics::Direct3D11::ID3D11Device, dctx: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext, hwnd: windows::Win32::Foundation::HWND, cursor: bool) -> Result<Capture, String> {
    Capture::start_with(dev, dctx, hwnd, cursor)
}

struct Ctl {
    stop: Arc<AtomicBool>,
    /// QPC (100 ns) of tick 0, 0 until the session is running
    t0: Arc<AtomicI64>,
    /// stop after this many ticks (the `record` command); None = until `stop`
    total: Option<i64>,
    /// write the final MP4 (the `record` command); false = leave the .part for the finaliser
    finish: bool,
    /// per-second lines and the sysrel side log (the `record` command); false = a line every 30 s
    verbose: bool,
    ready: Option<Sender<Result<(), String>>>,
    ready_sent: AtomicBool,
}

impl Ctl {
    fn say(&self, line: String) {
        if self.verbose {
            println!("{line}");
        } else {
            crate::applog::info(&format!("session: {line}"));
        }
    }
    fn note(&self, line: String) {
        if self.verbose {
            eprintln!("{line}");
        } else {
            crate::applog::info(&format!("session: {line}"));
        }
    }
    fn ready(&self, r: Result<(), String>) {
        if !self.ready_sent.swap(true, Ordering::SeqCst) {
            if let Some(tx) = &self.ready {
                let _ = tx.send(r);
            }
        }
    }
}

pub fn run(o: Opts) -> Result<(), String> {
    let mut class = o.class.clone();
    if o.testsrc {
        class = crate::testsrc::CLASS.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let secs = o.seconds + 8.0;
        std::thread::spawn(move || {
            if let Err(e) = crate::testsrc::run_window(secs, Some(tx), o.audio) {
                eprintln!("testsrc: {e}");
            }
        });
        rx.recv_timeout(std::time::Duration::from_secs(5)).map_err(|_| "testsrc window did not start")?;
    }
    let live = match &o.settings {
        Some(p) => Some(load_test_settings(p)?),
        None => None,
    };
    let rec_fps = live.as_ref().map_or(FPS, |a| a.fps());
    let ctl = Ctl {
        stop: Arc::new(AtomicBool::new(false)),
        t0: Arc::new(AtomicI64::new(0)),
        total: Some((o.seconds * rec_fps as f64).round() as i64),
        finish: true,
        verbose: true,
        ready: None,
        ready_sent: AtomicBool::new(false),
    };
    let (mut window_pid, mut fortnite) = (None, false);
    if let Some(exe) = &o.exe {
        let pid = crate::inputs::find_process_pid(exe).ok_or_else(|| format!("no running process {exe}"))?;
        window_pid = Some(pid);
        fortnite = exe.eq_ignore_ascii_case(rift_audio::FORTNITE_EXE);
    }
    let so = SessionOpts { class, window_pid, fortnite, part: PathBuf::from(format!("{}.part", o.out)), audio: o.audio, self_loopback: o.testsrc, secs_csv: None, live, cursor: !o.no_cursor, in_game: Arc::new(AtomicBool::new(true)) };
    session(&so, &ctl, &o.out).map(|_| ())
}

/// A running recording session on its own thread.
pub struct SessionHandle {
    stop: Arc<AtomicBool>,
    t0: Arc<AtomicI64>,
    join: Option<std::thread::JoinHandle<Result<String, String>>>,
}

impl SessionHandle {
    /// Returns once capture, encoder, audio and the muxer are up (or why not).
    pub fn start(so: SessionOpts) -> Result<SessionHandle, String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctl = Ctl {
            stop: Arc::new(AtomicBool::new(false)),
            t0: Arc::new(AtomicI64::new(0)),
            total: None,
            finish: false,
            verbose: false,
            ready: Some(tx),
            ready_sent: AtomicBool::new(false),
        };
        let (stop, t0) = (ctl.stop.clone(), ctl.t0.clone());
        let join = std::thread::Builder::new()
            .name("recording".into())
            .spawn(move || {
                let out = so.part.to_string_lossy().trim_end_matches(".part").to_string();
                let r = session(&so, &ctl, &out);
                if let Err(e) = &r {
                    ctl.ready(Err(e.clone()));
                }
                r
            })
            .map_err(|e| format!("spawn recording thread: {e}"))?;
        match rx.recv_timeout(std::time::Duration::from_secs(90)) {
            Ok(Ok(())) => Ok(SessionHandle { stop, t0, join: Some(join) }),
            Ok(Err(e)) => {
                let _ = join.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                Err("the recording did not start within 90 s".into())
            }
        }
    }

    /// QPC (100 ns) of the recording's tick 0 (what media time counts from); 0 until the session has set it.
    pub fn t0_qpc(&self) -> i64 {
        self.t0.load(Ordering::Relaxed)
    }

    /// Media time recorded so far, in seconds (negative start-up time counts as 0).
    pub fn media_seconds(&self) -> f64 {
        let t0 = self.t0.load(Ordering::Relaxed);
        if t0 == 0 {
            return 0.0;
        }
        ((qpc_100ns() - t0) as f64 / 1e7).max(0.0)
    }

    pub fn is_finished(&self) -> bool {
        self.join.as_ref().map_or(true, |j| j.is_finished())
    }

    /// Stop, flush and sync the .part; returns the session's summary line.
    pub fn stop(mut self) -> Result<String, String> {
        self.stop.store(true, Ordering::SeqCst);
        match self.join.take() {
            Some(j) => j.join().map_err(|_| "the recording thread panicked".to_string())?,
            None => Err("no session".into()),
        }
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn session(so: &SessionOpts, ctl: &Ctl, out: &str) -> Result<String, String> {
    let class = so.class.clone();
    let fps: i64 = so.live.as_ref().map_or(FPS, |a| a.fps());
    let frame_ticks: i64 = 90_000 / fps; // 90 kHz ticks per frame
    let o = Opts { class: class.clone(), testsrc: so.self_loopback, seconds: 0.0, out: out.to_string(), audio: so.audio, no_cursor: !so.cursor, exe: None, settings: None };
    let hwnd = match so.window_pid {
        Some(pid) => rift_capture::find_window_of_pid(pid).ok_or_else(|| format!("window of process {pid}: NOT FOUND"))?,
        None => find_window_by_class(&class).ok_or_else(|| format!("window class {class}: NOT FOUND"))?,
    };
    // a minimised window is 0x0 or tiny: wait (bounded) for a real size instead of starting NVENC at 2x2
    let t_size = Instant::now();
    loop {
        let (w, h) = window_item_size(hwnd)?;
        if w >= 64 && h >= 64 {
            ctl.note(format!("window item size {w}x{h}"));
            break;
        }
        if ctl.stop.load(Ordering::Relaxed) {
            return Err("stopped before the window had a size".into());
        }
        if t_size.elapsed().as_secs() >= 30 {
            return Err(format!("window item size stayed {w}x{h} for 30 s (minimised?)"));
        }
        if t_size.elapsed().as_millis() % 5000 < 500 {
            ctl.note(format!("waiting for a real window size, now {w}x{h}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    ctl.note("step: create_device".into());
    let (dev, dctx) = create_device()?;
    ctl.note("step: open_capture".into());
    let cap = open_capture(&dev, &dctx, hwnd, so.cursor)?;
    match so.window_pid {
        Some(pid) => ctl.note(format!("capturing the window of process {pid}: encoder size {}x{}", cap.width, cap.height)),
        None => ctl.note(format!("capturing class {class}: encoder size {}x{}", cap.width, cap.height)),
    }
    // bounded wait for the first frame so tick 0 is real content
    let t_wait = Instant::now();
    while cap.shared.seq.load(Ordering::Acquire) == 0 {
        if ctl.stop.load(Ordering::Relaxed) {
            return Err("stopped before the first frame".into());
        }
        if t_wait.elapsed().as_secs() >= 8 {
            return Err("no frame from the capture within 8 s (window minimised or hidden?)".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    ctl.note("step: NvEnc::new".into());
    let mut enc = NvEnc::new(&dev, match &so.live {
        Some(a) => {
            let v = &a.s.video;
            EncoderSettings::with(cap.width, cap.height, v.fps as u32, v.cq as u8, v.max_mbps as u32, v.keyframe_seconds as u32)
        }
        None => EncoderSettings::recorder(cap.width, cap.height),
    })?;
    let cfg = enc.codec_config().clone();
    // Dynamic quality: the ladder this recording may take
    let dcfg = so.live.as_ref().map(|a| a.s.video.dynamic.clone()).unwrap_or_default();
    let full = (cap.width, cap.height);
    let low = dynamic::low_size(cap.width, cap.height, dcfg.low_height.max(2) as u32);
    let mut plan = dynamic::plan(&dcfg, fps, cap.height, true);
    // The resolution step's pieces are made now, not when the recorder is already overloaded: the scaler (video processor +
    // one low-size texture) and the encoder's input pool of the low size (8 BGRA textures: 66 MB at 1920x1080). The capture
    // texture `cap.latest` keeps the capture size for the whole recording (a window resize is cropped / black-filled inside
    // it, see rift_capture), so the scaler's source never changes and a resize needs no handling here. If either piece
    // cannot be made, the ladder is planned again without the step.
    let mut scaler: Option<Scaler> = None;
    if plan.steps.contains(&Step::Resolution) {
        let made = Scaler::new(&dev, &dctx, cap.width, cap.height, low.0, low.1).and_then(|sc| enc.prepare_size(low.0, low.1).map(|_| sc));
        match made {
            Ok(sc) => scaler = Some(sc),
            Err(e) => {
                ctl.note(format!("dynamic: resolution step unavailable ({e}); the ladder goes without it"));
                plan = dynamic::plan(&dcfg, fps, cap.height, false);
                plan.notes.push(format!("resolution step failed to set up: {e}"));
            }
        }
    }
    let mut ladder = dynamic::Ladder::new(plan.steps.len(), dcfg.trigger_seconds, dcfg.recover_seconds, if dcfg.enabled { dcfg.force_level } else { None });
    // test-only: video.dynamic.injectOverload = [from_s, to_s] counts those recording seconds as overloaded (any other number
    // of the second stays real); lets a test walk the ladder down and up without a second GPU load
    let inject: Option<(i64, i64)> = dcfg.extra.get("injectOverload").and_then(|v| {
        let a = v.as_array()?;
        Some((a.first()?.as_i64()?, a.get(1)?.as_i64()?))
    });
    let (mut preset_changes, mut dyn_failed) = (0u32, false);
    ctl.note(format!(
        "dynamic: {}; steps [{}]; trigger {} s, recover {} s; fast preset {}, low fps {}, low size {}x{}{}{}",
        if dcfg.enabled { "on" } else { "off" },
        plan.steps.iter().map(|s| s.name()).collect::<Vec<_>>().join(", "),
        dcfg.trigger_seconds,
        dcfg.recover_seconds,
        dcfg.fast_preset,
        dcfg.low_fps,
        low.0,
        low.1,
        if plan.notes.is_empty() { String::new() } else { format!("; {}", plan.notes.join("; ")) },
        match dcfg.force_level {
            Some(l) if dcfg.enabled => format!("; FORCED level {l}"),
            _ => String::new(),
        }
    ));
    if ladder.level != 0 {
        let to = ladder.level;
        let t = Instant::now();
        match apply_level(&mut enc, &dcfg, &plan, fps, 0, to, full, low) {
            Ok(()) => {
                preset_changes += 1;
                ctl.note(format!("dynamic: forced {} in {:.1} ms", plan.describe_size(to, &dcfg, Some(low)), t.elapsed().as_secs_f64() * 1000.0));
            }
            Err(e) => {
                ctl.note(format!("dynamic: forced level {to} failed ({e}): staying at level 0"));
                ladder = dynamic::Ladder::new(0, dcfg.trigger_seconds, dcfg.recover_seconds, None);
                dyn_failed = true;
            }
        }
    }
    let out_path = PathBuf::from(&o.out);
    let part = so.part.clone();
    let timer = HiResTimer::new()?;
    // tick 0 lies 1.5 s ahead so audio start-up (encoders, device scans) finishes before the first tick
    let t0 = qpc_100ns() + 15_000_000;
    ctl.t0.store(t0, Ordering::SeqCst);
    let first_frame_qpc = cap.shared.qpc.load(Ordering::Relaxed);
    ctl.note("step: audio start".into());
    let audio_t = Instant::now();
    let mut wanted: Vec<(String, String)> = Vec::new(); // (source name, exe it looks for) for the never-attached lines
    let mut audio_watch = crate::diag::AudioWatch::default();
    let audio = if o.audio {
        let mut ac = match (&so.live, so.fortnite) {
            (Some(a), true) => a.audio_fortnite(t0 as u64),
            (Some(a), false) => a.audio(t0 as u64),
            (None, true) => AudioConfig::fortnite_with(t0 as u64, "Spotify.exe", "Discord.exe", true),
            (None, false) => AudioConfig::standard(t0 as u64),
        };
        if o.testsrc {
            ac.sources.push(SourceConfig { name: "self".into(), kind: SourceKind::SelfLoopback, track: Some(6), in_mix: true });
        }
        wanted = ac
            .sources
            .iter()
            .map(|c| {
                (
                    c.name.clone(),
                    match &c.kind {
                        SourceKind::App { exe, process_scan: true, .. } => format!("no {exe} process"),
                        SourceKind::App { exe, .. } => format!("no audio session from {exe}"),
                        _ => String::new(),
                    },
                )
            })
            .collect();
        Some(AudioCapture::start(ac)?)
    } else {
        None
    };
    let audio_start_ms = audio_t.elapsed().as_secs_f64() * 1000.0;
    let acfg = audio.as_ref().map(|a| a.track_configs()).unwrap_or_default();
    let meta = format!(
        "{{\"qpc0_100ns\":{t0},\"qpc_freq\":{},\"fps\":{fps},\"timescale\":90000,\"first_frame_qpc_100ns\":{first_frame_qpc},\"width\":{},\"height\":{},\"window_class\":\"{}\",\"audio_tracks\":[{}]}}",
        qpc_freq(),
        cap.width,
        cap.height,
        class,
        acfg.iter().map(|a| format!("{{\"track\":{},\"name\":\"{}\",\"priming\":{}}}", a.track, a.name, a.priming)).collect::<Vec<_>>().join(",")
    );
    let mut tracks = vec![TrackConfig {
        name: "Video".into(),
        priming: 0,
        timescale: 90000,
        kind: TrackKind::Video(video_config(&cfg)),
    }];
    for a in &acfg {
        let mut name = a.name.clone();
        if let Some(c) = name.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        tracks.push(TrackConfig {
            name,
            priming: a.priming,
            timescale: a.sample_rate,
            kind: TrackKind::Audio(MuxAudio { sample_entry: aac_sample_entry(a.channels, a.sample_rate, &a.asc, a.bitrate) }),
        });
    }
    ctl.note("step: mux create".into());
    let mut mux = Muxer::create_with_meta(&part, &tracks, &meta).map_err(|e| format!("mux create: {e}"))?;
    let mut pipe = Pipe {
        held: VecDeque::new(),
        cfgs: vec![video_config(&cfg)],
        gate: SwitchGate::default(),
        audio_end: vec![0; acfg.len()],
        prime: acfg.iter().map(|a| a.priming as i64).collect(),
        track_to_idx: acfg.iter().enumerate().map(|(i, a)| (a.track, i + 1)).collect(),
        audio_packets: vec![0; acfg.len()],
    };
    ctl.say(format!(
        "{{\"event\":\"start\",\"qpc0_100ns\":{t0},\"width\":{},\"height\":{},\"part\":\"{}\",\"nvenc_api\":\"{}.{}\",\"average_bitrate_used\":{},\"item_size\":\"{}x{}\",\"min_update_interval_ok\":{},\"audio_start_ms\":{audio_start_ms:.0},\"audio_tracks\":{}}}",
        cap.width,
        cap.height,
        jpath(&part),
        enc.nvenc_version.0,
        enc.nvenc_version.1,
        enc.average_bitrate_used,
        cap.item_size.0,
        cap.item_size.1,
        cap.min_update_interval_ok,
        acfg.len()
    ));
    ctl.ready(Ok(()));

    let total = ctl.total.unwrap_or(i64::MAX);
    let mut last_seq = cap.shared.seq.load(Ordering::Acquire);
    let (mut repeats, mut bytes_total) = (0u64, 0u64);
    let (mut sec_repeats, mut sec_bytes, mut sec_seq0) = (0u64, 0u64, last_seq);
    let (mut sec_ms, mut all_ms) = (Vec::<f64>::new(), Vec::<f64>::new());
    // where encode() spends its time (wait for a slot, CopyResource, nvEncMapInputResource, nvEncEncodePicture): this second
    // (for p50/max) and the whole recording (sum/max)
    let mut sec_parts: [Vec<f64>; 4] = Default::default();
    let (mut tot_parts, mut max_parts) = ([0f64; 4], [0f64; 4]);
    let parts_of = |t: &EncTimes| [t.wait, t.copy, t.map, t.encode];
    let wall = Instant::now();
    let cpu0 = proc_stats().0; // the process has a life before this recording: report only this session's CPU
    let (mut cpu_prev, mut wall_prev) = (proc_stats().0, Instant::now());
    let mut late_ticks = 0u64;
    let mut sysrel: Vec<(i64, i64)> = Vec::new(); // per tick: SystemRelativeTime of the newest captured frame, ms from tick 0
    let mut peak_ws = 0u64;
    let (mut i, mut secs_done, mut dropped_ticks, mut skips) = (0i64, 0i64, 0u64, 0u64);
    let mut encoded_ticks = 0u64;
    let (mut sec_late, mut sec_dropped, mut sec_ticks) = (0u64, 0u64, 0u64);
    let mut rate_hist: Vec<f64> = Vec::new(); // frames captured in each recording second (for the step detector)
    let mut last_step: Option<(usize, f64)> = None;
    let mut hist_secs = 0i64; // recording seconds already in rate_hist
    let mut hist_secs_dyn = 0i64; // recording seconds already judged by the dynamic ladder
    let mut secs_csv = so.secs_csv.as_ref().and_then(|p| {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(std::fs::File::create(p).ok()?);
        writeln!(f, "unix_ms,t,ticks,captured,repeats,late,dropped,encoded,level,in_game,enc_p50_ms,wait_avg_ms,wait_max_ms,copy_avg_ms,copy_max_ms,map_avg_ms,map_max_ms,encpic_avg_ms,encpic_max_ms").ok()?;
        Some(f)
    });
    while i < total && !ctl.stop.load(Ordering::Relaxed) {
        let target = t0 + i * 10_000_000 / fps;
        let now = qpc_100ns();
        if now > target + 1_000_000 {
            // more than 100 ms behind (stall): skip ahead to the current tick instead of firing back-to-back on a stale
            // frame. PTS jumps over the skipped ticks; they are counted.
            let cur = ((now - t0) * fps / 10_000_000).min(total);
            dropped_ticks += (cur - i) as u64;
            sec_dropped += (cur - i) as u64;
            skips += 1;
            ctl.note(format!("pacing: {} ms behind at tick {i}: skipping {} ticks", (now - target) / 10_000, cur - i));
            i = cur;
            continue;
        }
        // Dynamic quality, framerate step: encode only the ticks that spread `lowFps` evenly over `fps` (every 2nd at 60 -> 30)
        let framerate_step = plan.has(ladder.level, Step::Framerate);
        let encode_now = dynamic::encode_tick(i, fps, dcfg.low_fps, framerate_step);
        if encode_now {
            if now > target + 10_000 {
                late_ticks += 1; // more than 1 ms behind schedule
                sec_late += 1;
            }
            sec_ticks += 1;
        }
        timer.sleep_until_100ns(target);
        let seq = cap.shared.seq.load(Ordering::Acquire);
        if encode_now {
            if seq == last_seq {
                repeats += 1;
                sec_repeats += 1;
            }
            last_seq = seq;
            if ctl.verbose {
                sysrel.push((i, (cap.shared.qpc.load(Ordering::Relaxed) - t0) / 1000)); // 100 ns -> 0.1 ms units
            }
            let t = Instant::now();
            // the encoder takes textures of its current size: the capture texture, or the scaler's output while it is at the
            // low size. Decided by what the encoder says it is at (not by the ladder level), so they cannot disagree.
            if let Some(sc) = scaler.as_mut().filter(|_| enc.size() != full) {
                // scale into the scaler's texture; on failure go back to the capture size and stop the ladder
                if let Err(e) = sc.scale(&cap.latest).map(|_| ()) {
                    ctl.note(format!("dynamic: scaling failed at t={secs_done} s ({e}): back to {}x{}, the ladder stops here for this recording", full.0, full.1));
                    enc.reconfigure(None, Some(full), None)?;
                    dyn_failed = true;
                }
            }
            let pk = match scaler.as_ref().filter(|sc| enc.size() == sc.dst) {
                Some(sc) => enc.encode(sc.output(), i * frame_ticks)?,
                None => enc.encode(&cap.latest, i * frame_ticks)?,
            };
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            sec_ms.push(ms);
            all_ms.push(ms);
            encoded_ticks += 1;
            for (k, v) in parts_of(&enc.last).into_iter().enumerate() {
                sec_parts[k].push(v);
                tot_parts[k] += v;
                max_parts[k] = max_parts[k].max(v);
            }
            for p in pk {
                let n = pipe.push(&enc, p, frame_ticks)?;
                sec_bytes += n;
                bytes_total += n;
            }
            for l in enc.take_notes() {
                ctl.note(l);
            }
        }
        if let Some(a) = &audio {
            while let Some(p) = a.try_recv() {
                pipe.audio(&mut mux, p)?;
            }
        }
        pipe.release(&mut mux, audio.is_none())?;
        if (i + 1) / fps > secs_done {
            secs_done = (i + 1) / fps;
            let (cpu_now, ws_now) = proc_stats();
            // is the starvation clause judged this second (game clock started, or the 180 s fallback); logged per second
            let sec_in_game = dynamic::judging_starvation(so.in_game.load(Ordering::Relaxed), secs_done);
            let (enc_p50, enc_p99) = (pct(&mut sec_ms, 0.5), pct(&mut sec_ms, 0.99));
            let part_p50: Vec<f64> = sec_parts.iter_mut().map(|v| pct(v, 0.5)).collect();
            let part_max: Vec<f64> = sec_parts.iter_mut().map(|v| pct(v, 1.0)).collect();
            let part_avg: Vec<f64> = sec_parts.iter().map(|v| if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }).collect();
            if ctl.verbose || secs_done % 30 == 0 {
            ctl.say(format!(
                "{{\"t\":{},\"level\":{},\"in_game\":{},\"enc_size\":\"{}x{}\",\"captured_last_s\":{},\"encoded_last_s\":{},\"repeats_last_s\":{sec_repeats},\"bytes_last_s\":{sec_bytes},\"enc_ms_p50\":{:.2},\"enc_ms_p99\":{:.2},\"enc_wait_ms_p50\":{:.2},\"enc_wait_ms_max\":{:.2},\"enc_copy_ms_p50\":{:.2},\"enc_copy_ms_max\":{:.2},\"enc_map_ms_p50\":{:.2},\"enc_map_ms_max\":{:.2},\"enc_pic_ms_p50\":{:.2},\"enc_pic_ms_max\":{:.2},\"cpu_pct_of_one_core\":{:.1},\"ws_mb\":{:.1}}}",
                secs_done,
                ladder.level,
                sec_in_game,
                enc.size().0,
                enc.size().1,
                seq - sec_seq0,
                sec_ms.len(),
                enc_p50,
                enc_p99,
                part_p50[0], part_max[0], part_p50[1], part_max[1], part_p50[2], part_max[2], part_p50[3], part_max[3],
                (cpu_now - cpu_prev) / wall_prev.elapsed().as_secs_f64() * 100.0,
                ws_now as f64 / 1048576.0
            ));
            }
            // a step in the capture rate (the real game: 140 -> 112 frames/s at 7:07, no line said so)
            // after a pacing skip one pass covers several seconds: one entry per second covered, at the mean rate
            let covered = (secs_done - hist_secs).max(1);
            hist_secs = secs_done;
            for _ in 0..covered {
                rate_hist.push((seq - sec_seq0) as f64 / covered as f64);
            }
            if let Some((old, new)) = crate::diag::rate_step(&rate_hist, last_step) {
                last_step = Some((rate_hist.len(), new));
                ctl.note(format!("capture rate stepped from {old:.0} to {new:.0} frames/s ({:+.0} %) at recording t={secs_done} s (mean of the last 20 s against the normal level: the median of the recording so far)", (new - old) / old * 100.0));
            }
            // audio sources: one line per attach / distinct attach error (polled every 2 s; the poll is cheap)
            if secs_done % 2 == 0 {
                if let Some(a) = &audio {
                    for l in audio_watch.poll(&a.stats().sources) {
                        ctl.note(l);
                    }
                }
            }
            cpu_prev = cpu_now;
            wall_prev = Instant::now();
            peak_ws = peak_ws.max(ws_now);
            if let Some(f) = secs_csv.as_mut() {
                use std::io::Write;
                let unix_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                let _ = writeln!(
                    f,
                    "{unix_ms},{secs_done},{sec_ticks},{},{sec_repeats},{sec_late},{sec_dropped},{},{},{},{enc_p50:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2}",
                    seq - sec_seq0,
                    sec_ms.len(),
                    ladder.level,
                    sec_in_game as u8,
                    part_avg[0], part_max[0], part_avg[1], part_max[1], part_avg[2], part_max[2], part_avg[3], part_max[3]
                );
                let _ = f.flush(); // one line a second: kept even if the process dies
            }
            // Dynamic quality: judge this recording second (rule: live::dynamic::overload_reasons) and step the ladder
            if dcfg.enabled && !dyn_failed {
                let out_fps = if plan.has(ladder.level, Step::Framerate) { dcfg.low_fps } else { fps };
                let mut reasons = dynamic::overload_reasons(&dynamic::Second { fps: out_fps, dropped: sec_dropped, late: sec_late, enc_p50_ms: enc_p50, captured: seq - sec_seq0, repeats: sec_repeats, in_game: sec_in_game });
                if let Some((a, b)) = inject {
                    if (a..b).contains(&secs_done) {
                        reasons.push("injected overload (test)".into());
                    }
                }
                let covered = (secs_done - hist_secs_dyn).max(1);
                hist_secs_dyn = secs_done;
                if let Some(mv) = ladder.on_second(&reasons, covered) {
                    let (from, to) = (ladder.level, if mv == Move::Down { ladder.level + 1 } else { ladder.level - 1 });
                    let t = Instant::now();
                    match apply_level(&mut enc, &dcfg, &plan, fps, from, to, full, low) {
                        Ok(()) => {
                            let took = t.elapsed().as_secs_f64() * 1000.0;
                            let (why, n) = match mv {
                                Move::Down => (format!("after {} s overloaded: {} (this second: {} dropped, {} late, enc p50 {enc_p50:.1} ms, {} captured, {} repeats)", dcfg.trigger_seconds, reasons.join("; "), sec_dropped, sec_late, seq - sec_seq0, sec_repeats), "down"),
                                Move::Up => (format!("after {} s healthy (this second: enc p50 {enc_p50:.1} ms, {} captured, {} repeats)", ladder.recover_needed(), seq - sec_seq0, sec_repeats), "up"),
                            };
                            ctl.note(format!("dynamic: {n} at t={secs_done} s: {}, {} ({took:.1} ms to switch)", plan.describe_size(to, &dcfg, Some(low)), why));
                            ladder.confirm(mv, why);
                            preset_changes += 1;
                        }
                        Err(e) => {
                            ctl.note(format!("dynamic: step {:?} from {} FAILED at t={secs_done} s ({e}): the ladder stops here for this recording", mv, plan.describe_size(from, &dcfg, Some(low))));
                            ladder.cancel();
                            dyn_failed = true;
                        }
                    }
                }
            }
            sec_late = 0;
            sec_dropped = 0;
            sec_ticks = 0;
            sec_ms.clear();
            for v in sec_parts.iter_mut() {
                v.clear();
            }
            sec_repeats = 0;
            sec_bytes = 0;
            sec_seq0 = seq;
        }
        i += 1;
    }
    for p in enc.flush()? {
        bytes_total += pipe.push(&enc, p, frame_ticks)?;
    }
    let mut audio_json = String::from("[]");
    let mut sources_json = String::from("[]");
    if let Some(a) = audio {
        // both streams end at the end of the last video frame
        let end_qpc = t0 + i * 10_000_000 / fps;
        let st = a.stop_at(end_qpc as u64);
        for l in audio_watch.poll_final(&st.sources).into_iter().chain(crate::diag::never_attached(&st.sources, &wanted)) {
            ctl.note(l);
        }
        // attach status per source; a track's own line carries its source's status so a silent track and a failed attach differ
        // (`attached` itself is false for everybody once the threads are joined, so it is not printed)
        let status = |sc: &rift_audio::SourceStats| format!("\"ever_attached\":{},\"attach_count\":{},\"attached_at_last_poll\":{},\"last_error\":\"{}\"", sc.attach_count > 0, sc.attach_count, audio_watch.attached_at_last_poll(&sc.name).map_or("null".to_string(), |b| b.to_string()), jstr(&sc.last_error));
        sources_json = format!(
            "[{}]",
            st.sources.iter().map(|sc| format!("{{\"name\":\"{}\",\"track\":{},\"pid\":{},\"exe\":\"{}\",\"device\":\"{}\",{}}}", jstr(&sc.name), sc.track.map_or("null".to_string(), |t| t.to_string()), sc.pid, jstr(&sc.exe), jstr(&sc.device), status(sc))).collect::<Vec<_>>().join(",")
        );
        for p in st.tail {
            pipe.audio(&mut mux, p)?;
        }
        audio_json = format!(
            "[{}]",
            st.tracks
                .iter()
                .map(|t| {
                    let rms = if t.pcm_frames > 0 { 10.0 * (t.sum_sq / (t.pcm_frames as f64 * 2.0)).max(1e-12).log10() } else { -120.0 };
                    // the source feeding this track alone (the Mix, track 1, has none: it is the sum of all)
                    let src = st.sources.iter().find(|sc| sc.track == Some(t.track)).map_or("\"ever_attached\":null".to_string(), |sc| status(sc));
                    format!(
                        "{{\"track\":{},\"name\":\"{}\",\"aac_packets\":{},\"rms_dbfs\":{:.1},\"peak\":{:.3},{src}}}",
                        t.track, t.name, t.aac_packets, rms, t.peak
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        );
    }
    pipe.release(&mut mux, true)?;
    let resizes = cap.shared.resizes.load(Ordering::Relaxed);
    let captured_total = cap.shared.seq.load(Ordering::Relaxed);
    let resize_json = format!(
        "[{}]",
        cap.shared.resize_log.lock().map(|l| l.iter().map(|(q, w, h)| format!("[{:.1},{w},{h}]", (q - t0) as f64 / 1e7)).collect::<Vec<_>>().join(",")).unwrap_or_default()
    );
    cap.stop();
    // side log for A/V checks: tick index, newest frame's SystemRelativeTime (0.1 ms units from tick 0)
    if ctl.verbose {
        let _ = std::fs::write(format!("{}.sysrel.csv", o.out), sysrel.iter().map(|(i, v)| format!("{i},{v}\n")).collect::<String>());
    }
    let finished = if ctl.finish {
        mux.finish().map_err(|e| format!("mux finish: {e}"))?
    } else {
        drop(mux); // Drop writes the last fragment and syncs: the .part is complete and recoverable
        part.clone()
    };
    let size = std::fs::metadata(&finished).map(|m| m.len()).unwrap_or(0);
    let secs_done_total = (i as f64 / fps as f64).max(1e-9);
    let cpu_session = cpu_session_s(proc_stats().0, cpu0);
    let changes_json = format!(
        "[{}]",
        ladder.changes.iter().map(|c| format!("{{\"t\":{},\"from\":{},\"to\":{},\"why\":\"{}\"}}", c.t, c.from, c.to, jstr(&c.why))).collect::<Vec<_>>().join(",")
    );
    let dyn_json = format!(
        "\"dynamic_enabled\":{},\"dynamic_steps\":[{}],\"dynamic_final_level\":{},\"dynamic_changes\":{changes_json},\"seconds_per_level\":[{}],\"reconfigures\":{preset_changes},\"encode_size_final\":\"{}x{}\",\"video_configs\":{},\"encoded_ticks\":{encoded_ticks}",
        dcfg.enabled,
        plan.steps.iter().map(|s| format!("\"{}\"", s.name())).collect::<Vec<_>>().join(","),
        ladder.level,
        ladder.seconds_per_level.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(","),
        enc.size().0,
        enc.size().1,
        pipe.cfgs.len()
    );
    let n_enc = encoded_ticks.max(1) as f64;
    let parts_json = format!(
        "\"enc_parts_ms_avg\":{{\"wait\":{:.3},\"copy\":{:.3},\"map\":{:.3},\"pic\":{:.3}}},\"enc_parts_ms_max\":{{\"wait\":{:.2},\"copy\":{:.2},\"map\":{:.2},\"pic\":{:.2}}}",
        tot_parts[0] / n_enc, tot_parts[1] / n_enc, tot_parts[2] / n_enc, tot_parts[3] / n_enc, max_parts[0], max_parts[1], max_parts[2], max_parts[3]
    );
    let summary = format!(
        "{{\"event\":\"summary\",\"file\":\"{}\",\"requested\":\"{}\",\"file_bytes\":{size},\"ticks\":{i},\"wall_s\":{:.2},\"captured_total\":{captured_total},\"repeats\":{repeats},\"late_ticks_over_1ms\":{late_ticks},\"capture_resizes\":{resizes},\"resize_log\":{resize_json},\"dropped_ticks\":{dropped_ticks},\"pacing_skips\":{skips},\"video_bytes\":{bytes_total},\"avg_mbps\":{:.2},\"enc_ms_p50\":{:.2},\"enc_ms_p99\":{:.2},\"enc_ms_max\":{:.2},{parts_json},{dyn_json},\"cpu_s_total\":{:.2},\"avg_cpu_pct_of_one_core\":{:.1},\"peak_ws_mb\":{:.1},\"audio\":{audio_json},\"audio_sources\":{sources_json}}}",
        jpath(&finished),
        jpath(&out_path),
        wall.elapsed().as_secs_f64(),
        bytes_total as f64 * 8.0 / secs_done_total / 1e6,
        pct(&mut all_ms, 0.5),
        pct(&mut all_ms, 0.99),
        pct(&mut all_ms, 1.0),
        cpu_session,
        cpu_session / wall.elapsed().as_secs_f64().max(1e-9) * 100.0,
        peak_ws as f64 / 1048576.0
    );
    ctl.say(summary.clone());
    Ok(summary)
}

#[cfg(test)]
mod cpu_tests {
    use super::cpu_session_s;

    #[test]
    fn session_cpu_excludes_what_the_process_used_before() {
        // a process that already used 900 s, 10 s more during a 100 s recording: 10 %, not 910 %
        assert!((cpu_session_s(910.0, 900.0) - 10.0).abs() < 1e-9);
        assert_eq!(cpu_session_s(5.0, 9.0), 0.0);
    }
}
