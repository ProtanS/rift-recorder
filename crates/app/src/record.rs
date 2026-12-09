//! WGC -> D3D11 -> NVENC -> fMP4, 60 Hz CFR loop, as a recording session the app starts and stops (`SessionHandle`)
//! and as the `record` console command (`run`). Capture is opened at ONE place (`open_capture`) so the capture route
//! can change without touching the loop.
use rift_capture::*;
use rift_encode::{Encoder, EncoderSettings, NvEnc};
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
}

const FPS: i64 = 60; // the `record` command; sessions take video.fps from the settings

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[(((v.len() - 1) as f64) * p).round() as usize]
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
    held: VecDeque<Packet>,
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
    fn release(&mut self, mux: &mut Muxer, all: bool) -> Result<(), String> {
        while let Some(v) = self.held.front() {
            let need = v.dts * 48000 / 90000;
            if !all && self.held.len() < 150 && self.audio_end.iter().any(|&e| e < need) {
                break;
            }
            let v = self.held.pop_front().unwrap();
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
    let ctl = Ctl {
        stop: Arc::new(AtomicBool::new(false)),
        t0: Arc::new(AtomicI64::new(0)),
        total: Some((o.seconds * FPS as f64).round() as i64),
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
    let so = SessionOpts { class, window_pid, fortnite, part: PathBuf::from(format!("{}.part", o.out)), audio: o.audio, self_loopback: o.testsrc, secs_csv: None, live: None, cursor: !o.no_cursor };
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
    let o = Opts { class: class.clone(), testsrc: so.self_loopback, seconds: 0.0, out: out.to_string(), audio: so.audio, no_cursor: !so.cursor, exe: None };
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
        kind: TrackKind::Video(VideoConfig {
            width: cap.width,
            height: cap.height,
            sps: cfg.sps.clone(),
            pps: cfg.pps.clone(),
            colr: Some(Colr { primaries: 6, transfer: 6, matrix: 6, full_range: false }),
        }),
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
    let wall = Instant::now();
    let cpu0 = proc_stats().0; // the process has a life before this recording: report only this session's CPU
    let (mut cpu_prev, mut wall_prev) = (proc_stats().0, Instant::now());
    let mut late_ticks = 0u64;
    let mut sysrel: Vec<(i64, i64)> = Vec::new(); // per tick: SystemRelativeTime of the newest captured frame, ms from tick 0
    let mut peak_ws = 0u64;
    let (mut i, mut secs_done, mut dropped_ticks, mut skips) = (0i64, 0i64, 0u64, 0u64);
    let (mut sec_late, mut sec_dropped, mut sec_ticks) = (0u64, 0u64, 0u64);
    let mut rate_hist: Vec<f64> = Vec::new(); // frames captured in each recording second (for the step detector)
    let mut last_step: Option<(usize, f64)> = None;
    let mut hist_secs = 0i64; // recording seconds already in rate_hist
    let mut secs_csv = so.secs_csv.as_ref().and_then(|p| {
        use std::io::Write;
        let mut f = std::io::BufWriter::new(std::fs::File::create(p).ok()?);
        writeln!(f, "unix_ms,t,ticks,captured,repeats,late,dropped").ok()?;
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
        if now > target + 10_000 {
            late_ticks += 1; // more than 1 ms behind schedule
            sec_late += 1;
        }
        sec_ticks += 1;
        timer.sleep_until_100ns(target);
        let seq = cap.shared.seq.load(Ordering::Acquire);
        if seq == last_seq {
            repeats += 1;
            sec_repeats += 1;
        }
        last_seq = seq;
        if ctl.verbose {
            sysrel.push((i, (cap.shared.qpc.load(Ordering::Relaxed) - t0) / 1000)); // 100 ns -> 0.1 ms units
        }
        let t = Instant::now();
        let pk = enc.encode(&cap.latest, i * frame_ticks)?;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        sec_ms.push(ms);
        all_ms.push(ms);
        for p in pk {
            let data = annexb::to_avcc(&p.annexb);
            sec_bytes += data.len() as u64;
            bytes_total += data.len() as u64;
            pipe.held.push_back(Packet { pts: p.pts, dts: p.dts, duration: frame_ticks as u32, keyframe: p.keyframe, data });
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
            if ctl.verbose || secs_done % 30 == 0 {
            ctl.say(format!(
                "{{\"t\":{},\"captured_last_s\":{},\"repeats_last_s\":{sec_repeats},\"bytes_last_s\":{sec_bytes},\"enc_ms_p50\":{:.2},\"enc_ms_p99\":{:.2},\"cpu_pct_of_one_core\":{:.1},\"ws_mb\":{:.1}}}",
                secs_done,
                seq - sec_seq0,
                pct(&mut sec_ms, 0.5),
                pct(&mut sec_ms, 0.99),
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
                let _ = writeln!(f, "{unix_ms},{secs_done},{sec_ticks},{},{sec_repeats},{sec_late},{sec_dropped}", seq - sec_seq0);
                let _ = f.flush(); // one line a second: kept even if the process dies
            }
            sec_late = 0;
            sec_dropped = 0;
            sec_ticks = 0;
            sec_ms.clear();
            sec_repeats = 0;
            sec_bytes = 0;
            sec_seq0 = seq;
        }
        i += 1;
    }
    for p in enc.flush()? {
        let data = annexb::to_avcc(&p.annexb);
        bytes_total += data.len() as u64;
        pipe.held.push_back(Packet { pts: p.pts, dts: p.dts, duration: frame_ticks as u32, keyframe: p.keyframe, data });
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
    let summary = format!(
        "{{\"event\":\"summary\",\"file\":\"{}\",\"requested\":\"{}\",\"file_bytes\":{size},\"ticks\":{i},\"wall_s\":{:.2},\"captured_total\":{captured_total},\"repeats\":{repeats},\"late_ticks_over_1ms\":{late_ticks},\"capture_resizes\":{resizes},\"resize_log\":{resize_json},\"dropped_ticks\":{dropped_ticks},\"pacing_skips\":{skips},\"video_bytes\":{bytes_total},\"avg_mbps\":{:.2},\"enc_ms_p50\":{:.2},\"enc_ms_p99\":{:.2},\"enc_ms_max\":{:.2},\"cpu_s_total\":{:.2},\"avg_cpu_pct_of_one_core\":{:.1},\"peak_ws_mb\":{:.1},\"audio\":{audio_json},\"audio_sources\":{sources_json}}}",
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
