//! Pure decisions behind two recorder log lines (program review 1, F3): audio source attach/fail/never-attached, and a
//! step in the per-second capture rate. No Windows dependency, so they are unit tested.
use rift_audio::SourceStats;
use std::collections::HashMap;

/// Watches the audio sources' status (polled every couple of seconds) and says what is worth a log line: each attach,
/// and each distinct error once (never one line per retry tick). An error before the first attach is "attach failed",
/// one after it is "lost".
#[derive(Default)]
pub struct AudioWatch {
    /// per source name: (attach_count already logged, last_error already logged, `attached` at the last live poll)
    seen: HashMap<String, (u32, String, bool)>,
}

impl AudioWatch {
    pub fn poll(&mut self, sources: &[SourceStats]) -> Vec<String> {
        self.poll_inner(sources, true)
    }

    /// The poll at stop: the capture threads are joined by then (`attached` is false for everybody), so it does not
    /// overwrite what the live polls saw.
    pub fn poll_final(&mut self, sources: &[SourceStats]) -> Vec<String> {
        self.poll_inner(sources, false)
    }

    /// `attached` as the last live poll saw it (None: never polled).
    pub fn attached_at_last_poll(&self, name: &str) -> Option<bool> {
        self.seen.get(name).map(|e| e.2)
    }

    fn poll_inner(&mut self, sources: &[SourceStats], live: bool) -> Vec<String> {
        let mut out = Vec::new();
        for s in sources {
            let e = self.seen.entry(s.name.clone()).or_default();
            if live {
                e.2 = s.attached;
            }
            if s.attach_count > e.0 {
                e.0 = s.attach_count;
                e.1.clear(); // a new attach: an error that comes back later is news again
                let what = if s.pid != 0 { format!("pid {} {}", s.pid, s.exe) } else if s.device.is_empty() { s.exe.clone() } else { s.device.clone() };
                let again = if s.attach_count > 1 { format!(" (attach #{})", s.attach_count) } else { String::new() };
                out.push(format!("audio: {} attached {}{again}", s.name, what.trim()));
            }
            if !s.last_error.is_empty() && s.last_error != e.1 {
                e.1 = s.last_error.clone();
                let what = if s.attach_count > 0 { "lost" } else { "attach failed" };
                out.push(format!("audio: {} {what}: {}", s.name, s.last_error));
            }
        }
        out
    }
}

/// At stop: one line per source that never attached. `wanted` = (source name, what was missing, e.g. "no audio session
/// from X.exe" or "no X.exe process"; "" for the mic).
pub fn never_attached(sources: &[SourceStats], wanted: &[(String, String)]) -> Vec<String> {
    sources
        .iter()
        .filter(|s| s.attach_count == 0)
        .map(|s| {
            let why = if !s.last_error.is_empty() {
                s.last_error.clone()
            } else {
                match wanted.iter().find(|(n, _)| *n == s.name).map(|(_, e)| e.as_str()) {
                    Some(missing) if !missing.is_empty() => missing.to_string(),
                    _ => "no capture device opened".to_string(),
                }
            };
            format!("audio: {} never attached ({why})", s.name)
        })
        .collect()
}

/// `hist[t]` = frames per second the capture delivered in recording second t. Some((old, new)) only for a SUSTAINED
/// step: every one of the last 20 values lies on the same side of the reference by more than 8 % and their mean by
/// more than 15 % (a 140 -> 112 step in a real game scatters +-10 % per second). The reference is the level the
/// previous report named (`last` = (hist.len(), new level)), else the NORMAL level: the median of the whole recording
/// so far, from second 45 on (loading screen) up to the 20 s being judged, at least 30 s of it. A 2-5 s dip never
/// counts, and neither does a return to the normal level: program review 2 found "68 -> 111" fired when League
/// was unfocused (~70 frames/s) for 9 s inside the old 20 s baseline and then came back. After a report, a level
/// within 15 % of the normal level is such a recovery and stays quiet.
pub fn rate_step(hist: &[f64], last: Option<(usize, f64)>) -> Option<(f64, f64)> {
    const SKIP: usize = 45;
    const HOLD: usize = 20;
    let n = hist.len();
    if n < SKIP + 30 + HOLD {
        return None;
    }
    let mut w: Vec<f64> = hist[SKIP..n - HOLD].to_vec();
    w.sort_by(|a, b| a.total_cmp(b));
    let normal = (w[(w.len() - 1) / 2] + w[w.len() / 2]) / 2.0;
    let base = last.map_or(normal, |(_, level)| level);
    if base < 5.0 {
        return None;
    }
    let recent = &hist[n - HOLD..];
    let mean = recent.iter().sum::<f64>() / HOLD as f64;
    // every second on the same side by more than 8 % (real seconds scatter by +-10 %), and the mean by more than 15 %
    let lo = recent.iter().all(|&v| v < base * 0.92) && mean < base * 0.85;
    let hi = recent.iter().all(|&v| v > base * 1.08) && mean > base * 1.15;
    if !(lo || hi) || (last.is_some() && (mean - normal).abs() <= normal * 0.15) {
        return None;
    }
    Some((base, mean))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(name: &str, attach_count: u32, pid: u32, exe: &str, err: &str) -> SourceStats {
        SourceStats { name: name.into(), attach_count, pid, exe: exe.into(), last_error: err.into(), attached: attach_count > 0, ..Default::default() }
    }

    #[test]
    fn audio_watch_logs_each_attach_and_each_error_once() {
        let mut w = AudioWatch::default();
        assert!(w.poll(&[src("spotify", 0, 0, "", "")]).is_empty());
        let l = w.poll(&[src("spotify", 1, 7656, "Spotify.exe", "")]);
        assert_eq!(l, vec!["audio: spotify attached pid 7656 Spotify.exe"]);
        assert!(w.poll(&[src("spotify", 1, 7656, "Spotify.exe", "")]).is_empty(), "no repeat");
        // a failing source: the same error on every retry tick is one line
        let bad = src("discord", 0, 0, "", "activate: access denied");
        assert_eq!(w.poll(&[bad.clone()]), vec!["audio: discord attach failed: activate: access denied"]);
        assert!(w.poll(&[bad.clone()]).is_empty());
        let other = src("discord", 0, 0, "", "spawn: out of threads");
        assert_eq!(w.poll(&[other]).len(), 1, "a different error is a new line");
        // an error after a successful attach is "lost", and comes back as news after a re-attach
        assert_eq!(w.poll(&[src("spotify", 1, 7656, "Spotify.exe", "stream ended")]), vec!["audio: spotify lost: stream ended"]);
        assert!(w.poll(&[src("spotify", 1, 7656, "Spotify.exe", "stream ended")]).is_empty());
        let l = w.poll(&[src("spotify", 2, 8000, "Spotify.exe", "")]);
        assert_eq!(l, vec!["audio: spotify attached pid 8000 Spotify.exe (attach #2)"]);
        assert_eq!(w.poll(&[src("spotify", 2, 8000, "Spotify.exe", "stream ended")]), vec!["audio: spotify lost: stream ended"]);
        // attached again later
        assert_eq!(w.poll(&[src("spotify", 3, 8001, "Spotify.exe", "")]), vec!["audio: spotify attached pid 8001 Spotify.exe (attach #3)"]);
    }

    #[test]
    fn audio_watch_covers_the_league_voice_source() {
        let mut w = AudioWatch::default();
        let l = w.poll(&[src("Voice + client", 1, 24620, "RiotClientServices.exe", "")]);
        assert_eq!(l, vec!["audio: Voice + client attached pid 24620 RiotClientServices.exe"]);
        let wanted = vec![("Voice + client".to_string(), "no RiotClientServices.exe process".to_string())];
        assert_eq!(
            never_attached(&[src("Voice + client", 0, 0, "", "")], &wanted),
            vec!["audio: Voice + client never attached (no RiotClientServices.exe process)"]
        );
    }

    #[test]
    fn never_attached_names_the_reason() {
        let wanted = vec![("discord".to_string(), "no audio session from Discord.exe".to_string()), ("mic".to_string(), String::new())];
        let l = never_attached(&[src("discord", 0, 0, "", ""), src("mic", 0, 0, "", ""), src("game", 1, 1, "x", ""), src("spotify", 0, 0, "", "boom")], &wanted);
        assert_eq!(
            l,
            vec!["audio: discord never attached (no audio session from Discord.exe)", "audio: mic never attached (no capture device opened)", "audio: spotify never attached (boom)"]
        );
    }

    /// The real game: ~140 frames/s until t=431, 121 and 108 at 432/433, then about 112 to the end.
    fn real_shape(noise: &mut u64) -> Vec<f64> {
        let mut h = vec![40.0; 30]; // loading screen
        for t in 30..1660usize {
            let base = if t < 432 { 140.0 } else if t == 432 { 121.0 } else if t == 433 { 108.0 } else { 112.0 };
            h.push(base + rnd(noise) * 12.0);
        }
        h
    }
    fn rnd(s: &mut u64) -> f64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*s >> 33) as f64 / (1u64 << 31) as f64) - 0.5 // -0.5 .. 0.5
    }

    fn scan(h: &[f64]) -> Vec<(usize, f64, f64)> {
        let (mut last, mut found) = (None, Vec::new());
        for n in 1..=h.len() {
            if let Some((o, nw)) = rate_step(&h[..n], last) {
                found.push((n, o, nw));
                last = Some((n, nw));
            }
        }
        found
    }

    #[test]
    fn the_140_to_112_step_gives_exactly_one_line() {
        for seed in [1u64, 7, 99] {
            let h = real_shape(&mut { seed });
            let f = scan(&h);
            assert_eq!(f.len(), 1, "seed {seed}: {f:?}");
            let (n, old, new) = f[0];
            assert!((440..=470).contains(&n), "reported at t={n} (20 s after the step)");
            assert!((old - 140.0).abs() < 4.0 && (new - 112.0).abs() < 6.0, "{old} -> {new}");
        }
    }

    #[test]
    fn a_noisy_flat_series_gives_none() {
        let mut s = 5u64;
        let h: Vec<f64> = (0..3000).map(|t| if t < 30 { 40.0 } else { 140.0 + rnd(&mut s) * 30.0 }).collect();
        assert!(scan(&h).is_empty());
    }

    #[test]
    fn short_dips_give_none() {
        for run in [2usize, 3, 5] {
            let mut h = vec![140.0; 300];
            for v in &mut h[200..200 + run] {
                *v = 0.0;
            }
            assert!(scan(&h).is_empty(), "{run} s of 0 frames");
        }
    }

    #[test]
    fn a_dip_after_the_step_adds_no_second_line() {
        let mut h = real_shape(&mut { 3 });
        for v in &mut h[450..453] {
            *v = 0.0;
        }
        assert_eq!(scan(&h).len(), 1, "{:?}", scan(&h));
    }

    #[test]
    fn a_60_fps_loading_screen_until_36_s_gives_none() {
        let h: Vec<f64> = (0..200).map(|t| if t < 36 { 60.0 } else { 140.0 }).collect();
        assert!(scan(&h).is_empty());
    }

    #[test]
    fn a_second_real_step_soon_after_the_first_is_still_reported() {
        let h: Vec<f64> = (0..400).map(|t| if t < 100 { 140.0 } else if t < 130 { 112.0 } else { 80.0 }).collect();
        assert_eq!(scan(&h).len(), 2, "{:?}", scan(&h));
    }

    #[test]
    fn an_unfocused_dip_in_the_baseline_and_the_recovery_give_none() {
        // the ARAM game of 2026-12-02 22:41 (NA1_5690833073), captured frames per recording second t=0..129: loading
        // screen ~140, then ~110 in the game with League unfocused (~68) at t=30-34 and t=47-54; the old rule fired
        // "68 -> 111 at t=65"
        let h: Vec<f64> = [
            1, 3, 32, 88, 137, 145, 141, 129, 117, 140, 141, 141, 138, 142, 140, 144, 135, 136, 140, 135, 129, 134, 138, 130, 140, 134, 139, 119, 114, 117, 67, 70, 69, 91, 114,
            111, 111, 115, 110, 107, 116, 107, 108, 106, 105, 115, 113, 82, 67, 67, 69, 68, 68, 68, 72, 116, 113, 105, 110, 113, 112, 106, 112, 110, 109, 107, 96, 80, 110, 105, 107,
            108, 113, 104, 110, 111, 108, 110, 110, 107, 110, 115, 109, 110, 109, 105, 113, 110, 99, 109, 113, 117, 112, 108, 109, 108, 106, 108, 107, 107, 111, 105, 110, 108, 112,
            110, 113, 108, 111, 106, 109, 111, 106, 113, 110, 108, 113, 112, 110, 110, 110, 110, 114, 107, 108, 110, 110, 111, 112, 108,
        ]
        .iter()
        .map(|&v| v as f64)
        .collect();
        assert!(scan(&h).is_empty(), "{:?}", scan(&h));
    }

    #[test]
    fn a_long_unfocused_stretch_and_the_return_to_normal_stay_quiet_after_a_report() {
        // 140 -> 112 is reported once; later 40 s at 60 (unfocused) is a real drop (reported), the return to 112 is not
        let h: Vec<f64> = (0..600).map(|t| if t < 100 { 140.0 } else if t < 300 { 112.0 } else if t < 340 { 60.0 } else { 112.0 }).collect();
        let f = scan(&h);
        assert_eq!(f.len(), 2, "{f:?}");
        assert!(f[1].2 < 70.0, "the second line is the drop, not the recovery: {f:?}");
    }
}
