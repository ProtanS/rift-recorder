//! audio-probe: captures all rift-audio tracks for N seconds, writes each as ADTS .aac (for checking only) and prints
//! one JSON line per second per track plus a summary.
//!   audio-probe --seconds N --out DIR [--tone] [--click-test FILE]
//! --tone: plays a 1 kHz -20 dBFS tone (100 ms on / 900 ms off) through the default render device in this process and
//!         adds a debug track 6 "self" = process loopback of this process (also summed into the Mix).
//! --click-test FILE: no capture; encodes silence with one click at sample 48000 into FILE (ADTS) to measure the
//!         encoder delay (PRIMING).
#[cfg(not(windows))]
fn main() {
    eprintln!("audio-probe is Windows only");
}

#[cfg(windows)]
fn main() {
    probe::run();
}

#[cfg(windows)]
mod probe {
    use rift_audio::adts::{adts_frame, parse_asc, AscInfo};
    use rift_audio::mix::rms_dbfs;
    use rift_audio::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn arg(name: &str) -> Option<String> {
        let a: Vec<String> = std::env::args().collect();
        a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).cloned()
    }
    fn flag(name: &str) -> bool {
        std::env::args().any(|x| x == name)
    }

    /// (beep index, estimated play time s from start_qpc, buffer-write time s from start_qpc)
    type Schedule = Arc<Mutex<Vec<(u64, f64, f64)>>>;

    fn tone_thread(start_qpc: u64, stop: Arc<AtomicBool>, log: Schedule, underruns: Arc<AtomicU64>) -> Result<(), String> {
        use wasapi::*;
        let w = |s: &str, e: WasapiError| format!("{s}: {e}");
        let _ = initialize_mta();
        let en = DeviceEnumerator::new().map_err(|e| w("enumerator", e))?;
        let dev = en.get_default_device(Direction::Render).map_err(|e| w("default render", e))?;
        eprintln!("tone device: {}", dev.get_friendlyname().unwrap_or_default());
        let mut client = dev.get_iaudioclient().map_err(|e| w("iaudioclient", e))?;
        let fmt = WaveFormat::new(32, 32, SampleType::Float, 48000, 2, None);
        let (def, _min) = client.get_device_period().map_err(|e| w("period", e))?;
        // 5 periods of buffer: a late wake-up of this thread must not underrun (a hole in the test tone)
        let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: def * 5 };
        client.initialize_client(&fmt, Direction::Render, mode, None).map_err(|e| w("init render", e))?;
        let ev = client.set_get_eventhandle().map_err(|e| w("event", e))?;
        let rc = client.get_audiorenderclient().map_err(|e| w("render client", e))?;
        let mut idx: u64 = 0;
        let write = |client: &AudioClient, frames: usize, idx: &mut u64| -> Result<(), String> {
            let padding = client.get_current_padding().unwrap_or(0) as u64;
            if padding == 0 && *idx > 0 {
                underruns.fetch_add(1, Ordering::Relaxed); // the render buffer ran dry: the tone has a hole here
            }
            let now = qpc::now_100ns();
            let mut data = Vec::with_capacity(frames * 8);
            for i in 0..frames as u64 {
                let n = *idx + i;
                let (k, t) = (n / 48000, n % 48000);
                if t == 0 {
                    let write_s = (now as f64 - start_qpc as f64) / 1e7;
                    let play_s = write_s + (padding + i) as f64 / 48000.0;
                    log.lock().unwrap().push((k, play_s, write_s));
                }
                let mut a = 0.0f64;
                if t < 4800 {
                    let env = ((t as f64) / 48.0).min(((4800 - t) as f64) / 48.0).min(1.0); // 1 ms fades
                    a = 0.1 * env * (2.0 * std::f64::consts::PI * 1000.0 * t as f64 / 48000.0).sin();
                }
                let b = (a as f32).to_le_bytes();
                data.extend_from_slice(&b);
                data.extend_from_slice(&b);
            }
            *idx += frames as u64;
            rc.write_to_device(&data, None).map_err(|e| w("write", e))
        };
        let avail = client.get_available_space_in_frames().map_err(|e| w("space", e))? as usize;
        write(&client, avail, &mut idx)?;
        client.start_stream().map_err(|e| w("start render", e))?;
        while !stop.load(Ordering::Relaxed) {
            if ev.wait_for_event(1000).is_err() {
                continue;
            }
            let avail = client.get_available_space_in_frames().map_err(|e| w("space", e))? as usize;
            if avail > 0 {
                write(&client, avail, &mut idx)?;
            }
        }
        let _ = client.stop_stream();
        Ok(())
    }

    fn click_test(path: &str) -> Result<(), String> {
        encoder::mf_startup()?;
        let mut enc = encoder::AacEncoder::new(BITRATE)?;
        let info = parse_asc(&enc.asc).ok_or("bad ASC")?;
        let mut f = std::fs::File::create(path).map_err(|e| e.to_string())?;
        let mut frames = 0usize;
        let mut total = 0usize;
        if flag("--preroll") {
            // 1024 samples of silence first: the encoder drops about the first 450 input samples (fade-in)
            for fr in enc.encode(&vec![0i16; 1024 * 2])? {
                f.write_all(&adts_frame(info, &fr)).map_err(|e| e.to_string())?;
                frames += 1;
            }
        }
        while total < 96000 + 4096 {
            let mut pcm = vec![0i16; 480 * 2];
            for i in 0..480 {
                let n = total + i;
                if flag("--steady") {
                    // 1 kHz sine from sample 0 (checks the first frames for a fade-in)
                    let v = (12000.0 * (2.0 * std::f64::consts::PI * 1000.0 * n as f64 / 48000.0).sin()) as i16;
                    pcm[i * 2] = v;
                    pcm[i * 2 + 1] = v;
                } else if (48000..48004).contains(&n) {
                    pcm[i * 2] = 30000;
                    pcm[i * 2 + 1] = 30000;
                }
            }
            for fr in enc.encode(&pcm)? {
                f.write_all(&adts_frame(info, &fr)).map_err(|e| e.to_string())?;
                frames += 1;
            }
            total += 480;
        }
        for fr in enc.finish()? {
            f.write_all(&adts_frame(info, &fr)).map_err(|e| e.to_string())?;
            frames += 1;
        }
        println!("{}", json!({"click_test": path, "input_samples": total, "click_at_sample": 48000, "aac_frames": frames,
            "asc_hex": hex(&enc.asc)}));
        Ok(())
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    pub fn run() {
        if let Some(p) = arg("--click-test") {
            if let Err(e) = click_test(&p) {
                eprintln!("click-test failed: {e}");
                std::process::exit(1);
            }
            return;
        }
        let seconds: f64 = arg("--seconds").and_then(|s| s.parse().ok()).unwrap_or(20.0);
        let out_dir = arg("--out").unwrap_or_else(|| ".".into());
        let tone = flag("--tone");
        let _ = std::fs::create_dir_all(&out_dir);

        let start_qpc = qpc::now_100ns();
        let mut cfg = AudioConfig::standard(start_qpc);
        if tone {
            cfg.sources.push(SourceConfig { name: "self".into(), kind: SourceKind::SelfLoopback, track: Some(6), in_mix: true });
        }
        if let Some(exe) = arg("--watch-exe") {
            // extra debug source: an app that starts/stops during the run (attach/detach/gap-fill test)
            cfg.sources.push(SourceConfig {
                name: "watch".into(),
                kind: SourceKind::App { exe, window_class: None, window_scan: true, process_scan: false },
                track: Some(7),
                in_mix: false,
            });
        }
        let cap = match AudioCapture::start(cfg) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("start failed: {e}");
                println!("{}", json!({"error": e}));
                std::process::exit(1);
            }
        };
        let configs = cap.track_configs();
        println!("{}", json!({"start_qpc_100ns": start_qpc, "configs": configs.iter().map(|c| json!({"track": c.track, "name": c.name,
            "sample_rate": c.sample_rate, "channels": c.channels, "asc": hex(&c.asc), "bitrate": c.bitrate,
            "priming": c.priming})).collect::<Vec<_>>()}));

        let mut files: HashMap<u8, (std::fs::File, AscInfo)> = HashMap::new();
        for c in &configs {
            let p = format!("{}/track{}-{}.aac", out_dir, c.track, c.name);
            let f = std::fs::File::create(&p).expect("create aac");
            files.insert(c.track, (f, parse_asc(&c.asc).expect("asc")));
        }
        let mut count: HashMap<u8, (u64, i64, i64)> = HashMap::new(); // packets, first pts, last pts
        let mut write_pkt = |p: &AacPacket, files: &mut HashMap<u8, (std::fs::File, AscInfo)>| {
            if let Some((f, info)) = files.get_mut(&p.track) {
                let _ = f.write_all(&adts_frame(*info, &p.data));
            }
            let e = count.entry(p.track).or_insert((0, p.pts, p.pts));
            e.0 += 1;
            e.2 = p.pts;
        };

        let stop_tone = Arc::new(AtomicBool::new(false));
        let schedule: Schedule = Arc::new(Mutex::new(Vec::new()));
        let underruns = Arc::new(AtomicU64::new(0));
        let tone_handle = if tone {
            let (s, l, u) = (stop_tone.clone(), schedule.clone(), underruns.clone());
            Some(std::thread::spawn(move || tone_thread(start_qpc, s, l, u)))
        } else {
            None
        };

        let el = || (qpc::now_100ns().saturating_sub(start_qpc)) as f64 / 1e7; // seconds on the audio timeline
        let mut next = 1u64;
        let mut prev = cap.stats();
        while el() < seconds {
            while let Some(p) = cap.try_recv() {
                write_pkt(&p, &mut files);
            }
            if el() as u64 >= next {
                let cur = cap.stats();
                for (t, p) in cur.tracks.iter().zip(prev.tracks.iter()) {
                    let src = cur.sources.iter().zip(prev.sources.iter()).find(|(s, _)| s.track == Some(t.track));
                    let dframes = t.pcm_frames - p.pcm_frames;
                    let mut j = json!({"t": next, "track": t.track, "name": t.name,
                        "aac_packets": t.aac_packets - p.aac_packets, "samples": dframes,
                        "rms_dbfs": (rms_dbfs(t.sum_sq - p.sum_sq, dframes) * 100.0).round() / 100.0,
                        "peak_so_far": t.peak});
                    if let Some((s, sp)) = src {
                        j["capture_packets"] = json!(s.capture_packets - sp.capture_packets);
                        j["attached"] = json!(s.attached);
                        j["gap_events"] = json!(s.timeline.gap_events);
                        j["gap_ms"] = json!(s.timeline.gap_frames as f64 / 48.0);
                        j["drift_ms"] = json!(s.timeline.drift_net_frames as f64 / 48.0);
                        j["drift_corrections"] = json!(s.timeline.drift_corrections);
                        j["late_trim_ms"] = json!(s.timeline.late_trim_frames as f64 / 48.0);
                    }
                    println!("{j}");
                }
                for (s, sp) in cur.sources.iter().zip(prev.sources.iter()).filter(|(s, _)| s.track.is_none()) {
                    let d = s.frames - sp.frames;
                    println!("{}", json!({"t": next, "source": s.name, "device": s.device, "attached": s.attached,
                        "capture_packets": s.capture_packets - sp.capture_packets,
                        "rms_dbfs": (rms_dbfs(s.sum_sq - sp.sum_sq, d) * 100.0).round() / 100.0, "peak_so_far": s.peak,
                        "gap_events": s.timeline.gap_events, "gap_ms": s.timeline.gap_frames as f64 / 48.0,
                        "drift_ms": s.timeline.drift_net_frames as f64 / 48.0,
                        "drift_corrections": s.timeline.drift_corrections, "last_error": s.last_error}));
                }
                prev = cur;
                next += 1;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let wall = el(); // when the loop ended; the timeline itself ends at exactly `seconds`
        stop_tone.store(true, Ordering::SeqCst);
        let stats = cap.stop_at(start_qpc + (seconds * 1e7) as u64);
        for p in &stats.tail {
            write_pkt(p, &mut files);
        }
        let tone_err = tone_handle.map(|h| h.join().map(|r| r.err()).unwrap_or(Some("tone thread panicked".into()))).flatten();
        drop(files);

        let tracks: Vec<_> = stats
            .tracks
            .iter()
            .map(|t| {
                let (n, first, last) = count.get(&t.track).copied().unwrap_or((0, 0, 0));
                json!({"track": t.track, "name": t.name, "aac_packets": n, "first_pts": first, "last_pts": last,
                    "stream_seconds": n as f64 * 1024.0 / 48000.0,
                    "rms_dbfs_total": (rms_dbfs(t.sum_sq, t.pcm_frames) * 100.0).round() / 100.0, "peak": t.peak})
            })
            .collect();
        let sources: Vec<_> = stats
            .sources
            .iter()
            .map(|s| {
                json!({"name": s.name, "track": s.track, "pid": s.pid, "parent_pid": s.parent_pid, "exe": s.exe, "attach_count": s.attach_count,
                    "device": s.device, "last_error": s.last_error, "capture_packets": s.capture_packets,
                    "lag_first_ms": s.lag_first_ms, "lag_last_ms": s.lag_last_ms,
                    "gap_events": s.timeline.gap_events, "gap_ms": s.timeline.gap_frames as f64 / 48.0,
                    "leading_ms": s.timeline.leading_frames as f64 / 48.0,
                    "drift_net_ms": s.timeline.drift_net_frames as f64 / 48.0,
                    "drift_corrections": s.timeline.drift_corrections,
                    "late_trim_ms": s.timeline.late_trim_frames as f64 / 48.0,
                    "overlap_drop_ms": s.timeline.overlap_drop_frames as f64 / 48.0,
                    "max_abs_diff_ms": s.timeline.max_abs_diff as f64 / 48.0,
                    "frames_in": s.timeline.frames_in, "packets_in": s.timeline.packets})
            })
            .collect();
        let sched: Vec<_> = schedule
            .lock()
            .unwrap()
            .iter()
            .map(|(k, play, write)| json!({"beep": k, "est_play_s": play, "write_s": write}))
            .collect();
        let summary = json!({"summary": {"wall_seconds": wall, "tracks": tracks, "sources": sources,
            "finder": {"scans": stats.scans, "total_us": stats.scan_us_total, "max_us": stats.scan_us_max},
            "tone_schedule": sched, "tone_error": tone_err, "tone_render_underruns": underruns.load(Ordering::Relaxed)}});
        let _ = std::fs::write(format!("{}/summary.json", out_dir), summary.to_string());
        println!("{summary}");
    }
}
