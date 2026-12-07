//! AudioCapture: supervisor thread (finds apps, attaches/detaches capture threads), the capture threads, and one
//! mixer/encoder thread that renders every track from the shared timeline on a ~10 ms cadence.
use crate::capture::{self, SourceShared, Status, Target};
use crate::encoder::{self, AacEncoder, PRIMING};
use crate::finder::{Finder, ProcHandle};
use crate::mix::{add_into, soft_clip_all, to_i16, Meter};
use crate::qpc;
use crate::timeline::{lk, qpc_to_samples, SourceBuf};
use crate::*;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The mixer renders up to "now - MARGIN": capture packets arrive up to ~20-30 ms after the audio happened.
const MARGIN_FRAMES: i64 = 4_800; // 100 ms
const MAX_CHUNK: i64 = 4_800;
const RETRY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum TrackKind {
    Mix,
    Source(usize),
}

struct TrackSpec {
    track: u8,
    name: String,
    kind: TrackKind,
}

struct Shared {
    start_qpc: u64,
    stop_capture: AtomicBool,
    /// Sample index the mixer must render up to and then finish; i64::MAX while running.
    stop_pos: AtomicI64,
    /// QPC after which the last capture packets before `stop_pos` have arrived and the mixer may finish.
    stop_ready_qpc: AtomicU64,
    sources: Vec<Arc<SourceShared>>,
    tracks: Mutex<Vec<TrackStats>>,
    /// per source: (frames, sum_sq, peak) as rendered by the mixer
    levels: Mutex<Vec<Meter>>,
    finder: Mutex<(u64, u64, u64)>,
}

pub struct AudioCapture {
    rx: Receiver<AacPacket>,
    configs: Vec<AudioTrackConfig>,
    shared: Arc<Shared>,
    mixer: Option<JoinHandle<()>>,
    supervisor: Option<JoinHandle<()>>,
}

impl AudioCapture {
    /// Start capturing. Fails (Err with the HRESULT text) if the AAC encoder cannot be created.
    pub fn start(cfg: AudioConfig) -> Result<AudioCapture, String> {
        let mut specs = vec![TrackSpec { track: 1, name: "mix".into(), kind: TrackKind::Mix }];
        let mut srcs = Vec::new();
        for (i, s) in cfg.sources.iter().enumerate() {
            if let Some(t) = s.track {
                if t == 1 || specs.iter().any(|x| x.track == t) {
                    return Err(format!("track {t} used twice (track 1 is the mix)"));
                }
                specs.push(TrackSpec { track: t, name: s.name.clone(), kind: TrackKind::Source(i) });
            }
            srcs.push(Arc::new(SourceShared {
                cfg: s.clone(),
                buf: Mutex::new(SourceBuf::new()),
                status: Mutex::new(Status::default()),
            }));
        }
        specs.sort_by_key(|s| s.track);
        let shared = Arc::new(Shared {
            start_qpc: cfg.start_qpc,
            stop_capture: AtomicBool::new(false),
            stop_pos: AtomicI64::new(i64::MAX),
            stop_ready_qpc: AtomicU64::new(0),
            tracks: Mutex::new(specs.iter().map(|s| TrackStats { track: s.track, name: s.name.clone(), ..Default::default() }).collect()),
            levels: Mutex::new(vec![Meter::default(); srcs.len()]),
            sources: srcs,
            finder: Mutex::new((0, 0, 0)),
        });
        let (tx, rx) = channel::<AacPacket>();
        let (ready_tx, ready_rx) = channel::<Result<Vec<AudioTrackConfig>, String>>();
        let sh = shared.clone();
        let mixer = std::thread::Builder::new()
            .name("audio-mixer".into())
            .spawn(move || mixer_main(sh, specs, tx, ready_tx))
            .map_err(|e| format!("spawn mixer: {e}"))?;
        let configs = ready_rx.recv_timeout(Duration::from_secs(15)).map_err(|e| format!("mixer start: {e}"))??;
        let sh = shared.clone();
        let supervisor = std::thread::Builder::new()
            .name("audio-supervisor".into())
            .spawn(move || supervisor_main(sh))
            .map_err(|e| format!("spawn supervisor: {e}"))?;
        Ok(AudioCapture { rx, configs, shared, mixer: Some(mixer), supervisor: Some(supervisor) })
    }

    /// Next AAC packet (any track, in time order per track); blocks. None once the encoder thread is gone.
    pub fn recv(&self) -> Option<AacPacket> {
        self.rx.recv().ok()
    }

    pub fn try_recv(&self) -> Option<AacPacket> {
        self.rx.try_recv().ok()
    }

    pub fn recv_timeout(&self, d: Duration) -> Option<AacPacket> {
        self.rx.recv_timeout(d).ok()
    }

    pub fn track_configs(&self) -> Vec<AudioTrackConfig> {
        self.configs.clone()
    }

    /// Live counters (cumulative); `tail` is empty.
    pub fn stats(&self) -> AudioStats {
        let tracks = lk(&self.shared.tracks).clone();
        let levels = lk(&self.shared.levels).clone();
        let f = *lk(&self.shared.finder);
        let sources = self
            .shared
            .sources
            .iter()
            .zip(levels)
            .map(|(s, l)| {
                let st = lk(&s.status).clone();
                SourceStats {
                    name: s.cfg.name.clone(),
                    track: s.cfg.track,
                    attached: st.attached,
                    pid: st.pid,
                    parent_pid: st.parent_pid,
                    exe: st.exe,
                    attach_count: st.attach_count,
                    device: st.device,
                    last_error: st.last_error,
                    capture_packets: st.capture_packets,
                    lag_first_ms: st.lag_first_ms,
                    lag_last_ms: st.lag_last_ms,
                    timeline: lk(&s.buf).stats.clone(),
                    frames: l.frames,
                    sum_sq: l.sum_sq,
                    peak: l.peak,
                }
            })
            .collect();
        AudioStats { tracks, sources, scans: f.0, scan_us_total: f.1, scan_us_max: f.2, tail: Vec::new(), priming: PRIMING }
    }

    /// Stop at "now": renders to this instant, flushes the encoders, joins every thread and returns the final stats,
    /// including the `tail` of packets that were not received yet.
    pub fn stop(self) -> AudioStats {
        let now = qpc::now_100ns();
        self.stop_at(now)
    }

    /// Like `stop`, but the timeline ends at `end_qpc` (100 ns QPC units): use the video's last frame time so every
    /// track ends together. Waits (up to a few seconds) if `end_qpc` is still in the future.
    pub fn stop_at(mut self, end_qpc: u64) -> AudioStats {
        let stop_pos = qpc_to_samples(end_qpc, self.shared.start_qpc);
        // the mixer finishes once the last capture packets (up to ~30 ms late) had time to arrive, and never renders
        // past stop_pos before that
        self.shared.stop_ready_qpc.store(end_qpc + 1_500_000, Ordering::SeqCst);
        self.shared.stop_pos.store(stop_pos, Ordering::SeqCst);
        if let Some(m) = self.mixer.take() {
            let _ = m.join();
        }
        self.shared.stop_capture.store(true, Ordering::SeqCst);
        if let Some(s) = self.supervisor.take() {
            let _ = s.join();
        }
        let mut st = self.stats();
        st.tail = self.rx.try_iter().collect();
        st
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        // Not stopped properly: shut the threads down without flushing.
        if self.mixer.is_some() || self.supervisor.is_some() {
            self.shared.stop_pos.store(0, Ordering::SeqCst);
            self.shared.stop_capture.store(true, Ordering::SeqCst);
            if let Some(m) = self.mixer.take() {
                let _ = m.join();
            }
            if let Some(s) = self.supervisor.take() {
                let _ = s.join();
            }
        }
    }
}

// ------------------------------------------------------------------ mixer / encoder thread

struct TrackRt {
    spec: TrackSpec,
    enc: AacEncoder,
    packets: i64,
    meter: Meter,
}

fn mixer_main(shared: Arc<Shared>, specs: Vec<TrackSpec>, tx: Sender<AacPacket>, ready: Sender<Result<Vec<AudioTrackConfig>, String>>) {
    if let Err(e) = encoder::mf_startup() {
        let _ = ready.send(Err(e));
        return;
    }
    let mut rts: Vec<TrackRt> = Vec::new();
    let mut configs = Vec::new();
    for spec in specs {
        match AacEncoder::new(BITRATE) {
            Ok(enc) => {
                configs.push(AudioTrackConfig {
                    track: spec.track,
                    name: spec.name.clone(),
                    sample_rate: SAMPLE_RATE,
                    channels: CHANNELS,
                    asc: enc.asc.clone(),
                    bitrate: BITRATE,
                    priming: PRIMING,
                });
                rts.push(TrackRt { spec, enc, packets: 0, meter: Meter::default() });
            }
            Err(e) => {
                let _ = ready.send(Err(format!("encoder for track {}: {e}", spec.track)));
                return;
            }
        }
    }
    let _ = ready.send(Ok(configs));

    let nsrc = shared.sources.len();
    let mut levels = vec![Meter::default(); nsrc];
    let mut produced: i64 = 0;
    let mut pcm: Vec<i16> = Vec::new();
    let emit = |rt: &mut TrackRt, frames: Vec<Vec<u8>>, tx: &Sender<AacPacket>| {
        for data in frames {
            let pts = rt.packets * AAC_FRAME - PRIMING as i64;
            rt.packets += 1;
            let _ = tx.send(AacPacket { track: rt.spec.track, pts, data });
        }
    };
    let publish = |rts: &Vec<TrackRt>, levels: &Vec<Meter>| {
        let mut t = lk(&shared.tracks);
        for (o, rt) in t.iter_mut().zip(rts.iter()) {
            o.aac_packets = rt.packets as u64;
            o.pcm_frames = rt.meter.frames;
            o.sum_sq = rt.meter.sum_sq;
            o.peak = rt.meter.peak;
        }
        *lk(&shared.levels) = levels.clone();
    };

    // Encoder preroll: the Microsoft encoder drops about the first 450 input samples (a fade-in), so every track starts
    // with PRIMING samples of silence. Packet k then has pts k*1024 - PRIMING and real sample n decodes at n + PRIMING.
    {
        let zeros = vec![0i16; PRIMING as usize * 2];
        for rt in rts.iter_mut() {
            match rt.enc.encode(&zeros) {
                Ok(f) => emit(rt, f, &tx),
                Err(e) => eprintln!("audio: track {} preroll failed: {e}", rt.spec.track),
            }
        }
    }
    loop {
        let stop = shared.stop_pos.load(Ordering::SeqCst);
        let now_pos = qpc_to_samples(qpc::now_100ns(), shared.start_qpc) - MARGIN_FRAMES;
        // end on a whole AAC frame (rounded down, at most 21 ms early) so no padding is needed
        let end_pos = stop / AAC_FRAME * AAC_FRAME;
        let finishing = stop != i64::MAX && (stop == 0 || qpc::now_100ns() >= shared.stop_ready_qpc.load(Ordering::SeqCst));
        let target = if finishing { end_pos } else if stop != i64::MAX { now_pos.min(end_pos) } else { now_pos };
        while produced < target {
            let n = (target - produced).min(MAX_CHUNK) as usize;
            // each source's continuous stream for this chunk
            let mut per: Vec<Vec<f32>> = Vec::with_capacity(nsrc);
            for (i, s) in shared.sources.iter().enumerate() {
                let mut v = lk(&s.buf).take(n);
                soft_clip_all(&mut v);
                levels[i].add(&v);
                per.push(v);
            }
            let mut mix = vec![0.0f32; n * 2];
            for (i, s) in shared.sources.iter().enumerate() {
                if s.cfg.in_mix {
                    add_into(&mut mix, &per[i]);
                }
            }
            soft_clip_all(&mut mix);
            for rt in rts.iter_mut() {
                let data: &[f32] = match rt.spec.kind {
                    TrackKind::Mix => &mix,
                    TrackKind::Source(i) => &per[i],
                };
                rt.meter.add(data);
                to_i16(data, &mut pcm);
                match rt.enc.encode(&pcm) {
                    Ok(f) => emit(rt, f, &tx),
                    Err(e) => eprintln!("audio: track {} encode failed: {e}", rt.spec.track),
                }
            }
            produced += n as i64;
        }
        if finishing {
            // pad to a whole number of AAC frames with silence, then drain
            let pad = ((AAC_FRAME - produced % AAC_FRAME) % AAC_FRAME) as usize;
            if stop > 0 {
                let zeros = vec![0i16; pad * 2];
                for rt in rts.iter_mut() {
                    if pad > 0 {
                        if let Ok(f) = rt.enc.encode(&zeros) {
                            emit(rt, f, &tx);
                        }
                    }
                    match rt.enc.finish() {
                        Ok(f) => emit(rt, f, &tx),
                        Err(e) => eprintln!("audio: track {} flush failed: {e}", rt.spec.track),
                    }
                }
            }
            publish(&rts, &levels);
            break;
        }
        publish(&rts, &levels);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(rts);
    encoder::mf_shutdown();
}

// ------------------------------------------------------------------ supervisor thread

struct Run {
    handle: JoinHandle<Result<(), String>>,
    stop: Arc<AtomicBool>,
    proc: Option<ProcHandle>,
}

struct Slot {
    src: Arc<SourceShared>,
    run: Option<Run>,
    next_try: Instant,
}

fn supervisor_main(shared: Arc<Shared>) {
    let _ = wasapi::initialize_mta();
    let mut finder = Finder::default();
    let mut slots: Vec<Slot> =
        shared.sources.iter().map(|s| Slot { src: s.clone(), run: None, next_try: Instant::now() }).collect();
    let need_windows = shared.sources.iter().any(|s| matches!(s.cfg.kind, SourceKind::App { window_scan: true, .. }));
    let mut tick: u64 = 0;
    while !shared.stop_capture.load(Ordering::Relaxed) {
        // League-style window class check every tick (1 s); session/window scans every 5th tick (~5 s).
        if tick % 5 == 0 && slots.iter().any(|s| matches!(s.src.cfg.kind, SourceKind::App { .. })) {
            finder.scan(need_windows);
            // process tree roots: only when a slot is unattached, or an attached app's pid lost its sessions
            let need_parents = slots.iter().any(|s| match &s.src.cfg.kind {
                SourceKind::App { exe, window_scan, .. } => {
                    s.run.is_none() || {
                        let bound = lk(&s.src.status).pid;
                        finder.has_sessions(exe) && !finder.roots(exe, *window_scan).contains(&bound)
                    }
                }
                _ => false,
            });
            if need_parents {
                finder.load_parents();
                // re-attach: bound pid is no longer a root of any session of that exe, but another root exists
                for slot in slots.iter_mut() {
                    if let (SourceKind::App { exe, window_scan, .. }, Some(run)) = (&slot.src.cfg.kind, slot.run.as_ref()) {
                        let roots = finder.roots(exe, *window_scan);
                        let bound = lk(&slot.src.status).pid;
                        if finder.has_sessions(exe) && !roots.is_empty() && !roots.contains(&bound) {
                            eprintln!("audio: {} pid {bound} lost its sessions, re-attaching to {:?}", slot.src.cfg.name, roots);
                            run.stop.store(true, Ordering::SeqCst);
                        }
                    }
                }
            }
            *lk(&shared.finder) = (finder.scans, finder.scan_us_total, finder.scan_us_max);
        }
        for slot in slots.iter_mut() {
            // reap a finished or dead capture
            if let Some(run) = slot.run.as_mut() {
                let dead = run.proc.as_ref().map_or(false, |p| p.exited()) || run.stop.load(Ordering::Relaxed);
                if dead {
                    run.stop.store(true, Ordering::SeqCst);
                }
                if dead || run.handle.is_finished() {
                    let run = slot.run.take().unwrap();
                    match run.handle.join() {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => lk(&slot.src.status).last_error = e,
                        Err(_) => {
                            eprintln!("audio: capture thread of {} panicked; that source is silent until it re-attaches", slot.src.cfg.name);
                            lk(&slot.src.status).last_error = "capture thread panicked".into()
                        }
                    }
                    lk(&slot.src.status).attached = false;
                    slot.next_try = Instant::now() + if dead { Duration::from_secs(1) } else { RETRY };
                }
            }
            if slot.run.is_some() || Instant::now() < slot.next_try {
                continue;
            }
            let (target, exe_name) = match &slot.src.cfg.kind {
                SourceKind::Mic => (Some(Target::Mic), String::new()),
                SourceKind::SelfLoopback => (Some(Target::Pid(std::process::id())), "self".to_string()),
                SourceKind::App { exe, window_class, window_scan, process_scan } => {
                    let pid = window_class
                        .as_deref()
                        .and_then(|c| finder.find_class(c, exe))
                        .or_else(|| finder.find(exe, *window_scan))
                        .or_else(|| if *process_scan { finder.find_process(exe) } else { None });
                    (pid.map(Target::Pid), exe.clone())
                }
            };
            let Some(target) = target else { continue };
            let proc = match target {
                Target::Pid(pid) if !matches!(slot.src.cfg.kind, SourceKind::SelfLoopback) => match ProcHandle::open(pid) {
                    Some(p) if !p.exited() => Some(p),
                    _ => continue, // stale pid from the last scan
                },
                _ => None,
            };
            {
                let mut st = lk(&slot.src.status);
                st.pid = if let Target::Pid(p) = target { p } else { 0 };
                st.parent_pid = finder.parent_of(st.pid).unwrap_or(0);
                st.exe = exe_name;
            }
            let stop = Arc::new(AtomicBool::new(false));
            let (s2, st2, start) = (slot.src.clone(), stop.clone(), shared.start_qpc);
            match std::thread::Builder::new()
                .name(format!("audio-cap-{}", slot.src.cfg.name))
                .spawn(move || capture::run(target, start, s2, st2))
            {
                Ok(handle) => slot.run = Some(Run { handle, stop, proc }),
                Err(e) => {
                    lk(&slot.src.status).last_error = format!("spawn: {e}");
                    slot.next_try = Instant::now() + RETRY;
                }
            }
        }
        tick += 1;
        for _ in 0..10 {
            if shared.stop_capture.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    for slot in slots.iter_mut() {
        if let Some(run) = slot.run.take() {
            run.stop.store(true, Ordering::SeqCst);
            let _ = run.handle.join();
        }
    }
}
