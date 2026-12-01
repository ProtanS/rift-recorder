//! Platform-free timeline logic: maps packet QPC positions onto one 48 kHz sample timeline, fills gaps with
//! silence, trims late/overlapping data and re-aligns small clock drift. One `SourceBuf` per audio source.
use std::collections::VecDeque;

pub const RATE: i64 = 48_000;
pub const TICKS_PER_SEC: i64 = 10_000_000;
/// A hole at least this long (50 ms) is "a gap" (source not playing / not attached): filled at once.
pub const GAP_FRAMES: i64 = 2_400;
/// An offset of at least this much (10 ms) that persists is "drift" and gets corrected.
pub const DRIFT_FRAMES: i64 = 480;
/// A drift offset must show on this many consecutive packets (about 30 ms) before it is corrected,
/// so one jittery timestamp does not cause an insert followed by a drop.
pub const DRIFT_CONFIRM: u32 = 3;
/// A stamp more than this far (10 s) from the write position is a discontinuity: re-anchor, never allocate for it.
pub const MAX_JUMP_FRAMES: i64 = 480_000;

/// Lock that survives a poisoned mutex (a panicked capture thread must not take the other tracks down).
pub fn lk<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sample index (48 kHz, from `start_qpc`) of a QPC position in 100 ns units; negative before the start.
pub fn qpc_to_samples(qpc: u64, start_qpc: u64) -> i64 {
    let d = qpc as i128 - start_qpc as i128;
    let n = d * RATE as i128;
    let t = TICKS_PER_SEC as i128;
    (if n >= 0 { (n + t / 2) / t } else { -((-n + t / 2) / t) }) as i64
}

/// Duration of `samples` frames in 100 ns units.
pub fn samples_to_ticks(samples: i64) -> i64 {
    (samples as i128 * TICKS_PER_SEC as i128 / RATE as i128) as i64
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimelineStats {
    pub packets: u64,
    /// Silence before the first packet ever received (not a gap or a drift).
    pub leading_frames: u64,
    pub frames_in: u64,
    /// Holes of at least GAP_FRAMES filled with silence.
    pub gap_events: u64,
    pub gap_frames: u64,
    /// Drift corrections applied (insert or drop of < GAP_FRAMES after DRIFT_CONFIRM packets).
    pub drift_corrections: u64,
    /// Net frames inserted (+) / dropped (-) by drift corrections: the measured clock drift in frames.
    pub drift_net_frames: i64,
    /// Frames of a packet that arrived after the mixer had already passed their time.
    pub late_trim_frames: u64,
    /// Frames dropped because the packet overlapped data already buffered by more than GAP_FRAMES.
    pub overlap_drop_frames: u64,
    /// Largest |expected start - actual write position| seen, in frames.
    pub max_abs_diff: i64,
    /// Timestamp discontinuities (> MAX_JUMP_FRAMES) handled by re-anchoring.
    pub reanchors: u64,
}

pub struct SourceBuf {
    /// Absolute sample index of the next frame the mixer will read.
    read_pos: i64,
    /// Interleaved stereo f32, starting at `read_pos`.
    buf: VecDeque<f32>,
    pending: u32,
    pending_diff: i64,
    /// Frames still to drop from upcoming packets (a drift correction larger than one packet).
    owed_drop: i64,
    /// Added to every incoming start after a re-anchor.
    offset: i64,
    pub stats: TimelineStats,
}

impl Default for SourceBuf {
    fn default() -> Self {
        Self::new()
    }
}

impl SourceBuf {
    pub fn new() -> Self {
        SourceBuf { read_pos: 0, buf: VecDeque::new(), pending: 0, pending_diff: 0, owed_drop: 0, offset: 0, stats: TimelineStats::default() }
    }

    pub fn read_pos(&self) -> i64 {
        self.read_pos
    }

    pub fn buffered_frames(&self) -> usize {
        self.buf.len() / 2
    }

    /// Absolute sample index where the next appended frame would land.
    pub fn write_pos(&self) -> i64 {
        self.read_pos + self.buffered_frames() as i64
    }

    fn push_silence(&mut self, frames: i64) {
        self.buf.extend(std::iter::repeat(0.0).take(frames as usize * 2));
    }

    /// Repeat the last buffered frame (a hold) so a few-sample correction is not a hard click.
    fn push_hold(&mut self, frames: i64) {
        let (l, r) = if self.buf.len() >= 2 { (self.buf[self.buf.len() - 2], self.buf[self.buf.len() - 1]) } else { (0.0, 0.0) };
        for _ in 0..frames {
            self.buf.push_back(l);
            self.buf.push_back(r);
        }
    }

    /// Add one capture packet: `start` = its first frame's sample index on the shared timeline
    /// (from `qpc_to_samples`), `data` interleaved stereo f32.
    pub fn push(&mut self, start: i64, data: &[f32]) {
        let frames = (data.len() / 2) as i64;
        self.stats.packets += 1;
        self.stats.frames_in += frames as u64;
        let (mut start, mut data) = (start - self.offset, &data[..(frames as usize) * 2]);
        let jump = start - self.write_pos();
        if jump.abs() > MAX_JUMP_FRAMES {
            // bogus or discontinuous stamp: continue from the write position instead of allocating/dropping for ever
            eprintln!("audio: timestamp jump of {:.1} s on a source, re-anchoring", jump as f64 / 48000.0);
            self.offset += jump;
            start -= jump;
            self.stats.reanchors += 1;
            self.pending = 0;
        }
        // The mixer already consumed this time span (also covers packets before the timeline start).
        if start < self.read_pos {
            let cut = (self.read_pos - start).min(frames);
            self.stats.late_trim_frames += cut as u64;
            data = &data[(cut as usize) * 2..];
            start += cut;
        }
        if self.owed_drop > 0 {
            let cut = self.owed_drop.min((data.len() / 2) as i64);
            self.owed_drop -= cut;
            data = &data[(cut as usize) * 2..];
            start += cut;
        }
        if data.is_empty() {
            return;
        }
        let frames = (data.len() / 2) as i64;
        let diff = start - self.write_pos();
        if self.stats.packets == 1 && diff > 0 {
            // the very first packet: everything before it is just silence (source attached after the timeline began)
            self.push_silence(diff);
            self.stats.leading_frames = diff as u64;
            self.buf.extend(data.iter().copied());
            return;
        }
        self.stats.max_abs_diff = self.stats.max_abs_diff.max(diff.abs());
        if diff >= GAP_FRAMES {
            self.push_silence(diff);
            self.stats.gap_events += 1;
            self.stats.gap_frames += diff as u64;
            self.pending = 0;
        } else if diff <= -GAP_FRAMES {
            let cut = (-diff).min(frames);
            self.stats.overlap_drop_frames += cut as u64;
            data = &data[(cut as usize) * 2..];
            self.pending = 0;
        } else if diff.abs() >= DRIFT_FRAMES {
            if self.pending > 0 && (diff > 0) == (self.pending_diff > 0) {
                self.pending += 1;
                // keep the smaller magnitude: correct only what every confirming packet agrees on
                if diff.abs() < self.pending_diff.abs() {
                    self.pending_diff = diff;
                }
            } else {
                self.pending = 1;
                self.pending_diff = diff;
            }
            if self.pending >= DRIFT_CONFIRM {
                let c = self.pending_diff;
                if c > 0 {
                    self.push_hold(c);
                } else {
                    let cut = (-c).min(frames);
                    self.owed_drop += -c - cut;
                    data = &data[(cut as usize) * 2..];
                }
                self.stats.drift_corrections += 1;
                self.stats.drift_net_frames += c;
                self.pending = 0;
            }
        } else {
            self.pending = 0;
        }
        self.buf.extend(data.iter().copied());
    }

    /// The mixer's read: exactly `n` frames starting at the read position; missing frames are silence.
    pub fn take(&mut self, n: usize) -> Vec<f32> {
        let have = self.buffered_frames().min(n);
        let mut out: Vec<f32> = self.buf.drain(..have * 2).collect();
        out.resize(n * 2, 0.0);
        self.read_pos += n as i64;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize, v: f32) -> Vec<f32> {
        vec![v; n * 2]
    }

    #[test]
    fn qpc_mapping() {
        assert_eq!(qpc_to_samples(10_000_000, 0), 48_000);
        assert_eq!(qpc_to_samples(5_000_000, 10_000_000), -24_000);
        assert_eq!(qpc_to_samples(1_000_000 + 100_000_000, 100_000_000), 4_800);
        assert_eq!(samples_to_ticks(48_000), 10_000_000);
    }

    #[test]
    fn first_packet_offset_is_leading_silence_not_drift() {
        let mut b = SourceBuf::new();
        b.push(2200, &ramp(480, 0.5)); // 46 ms after the timeline start
        for i in 1..6 {
            b.push(2200 + i * 480, &ramp(480, 0.5));
        }
        assert_eq!(b.stats.leading_frames, 2200);
        assert_eq!(b.stats.drift_corrections, 0);
        assert_eq!(b.stats.gap_events, 0);
        assert_eq!(b.write_pos(), 2200 + 6 * 480);
    }

    #[test]
    fn far_future_stamp_reanchors_without_allocating() {
        let mut b = SourceBuf::new();
        b.push(0, &ramp(480, 0.5));
        b.push(480 + 48_000 * 3_600, &ramp(480, 0.5)); // one hour ahead
        assert_eq!(b.stats.reanchors, 1);
        assert_eq!(b.buffered_frames(), 960);
        // later packets with the same shifted clock continue contiguously
        b.push(960 + 48_000 * 3_600, &ramp(480, 0.5));
        assert_eq!(b.buffered_frames(), 1440);
        assert_eq!(b.stats.gap_events, 0);
        b.push(-48_000 * 3_600, &ramp(480, 0.5)); // far in the past
        assert_eq!(b.stats.reanchors, 2);
    }

    #[test]
    fn poisoned_source_buffer_does_not_stop_others() {
        use std::sync::{Arc, Mutex};
        let m = Arc::new(Mutex::new(SourceBuf::new()));
        let m2 = m.clone();
        let r = std::thread::spawn(move || {
            let mut g = m2.lock().unwrap();
            g.push(0, &ramp(480, 0.25));
            panic!("injected capture-thread panic");
        })
        .join();
        assert!(r.is_err());
        assert!(m.is_poisoned());
        // the mixer's read still works and returns the data (or silence), never a panic
        let out = lk(&m).take(480);
        assert_eq!(out.len(), 960);
        lk(&m).push(480, &ramp(480, 0.5));
        assert_eq!(lk(&m).buffered_frames(), 480);
    }

    #[test]
    fn contiguous_packets_pass_unchanged() {
        let mut b = SourceBuf::new();
        for i in 0..10 {
            b.push(i * 480, &ramp(480, 0.5));
        }
        assert_eq!(b.buffered_frames(), 4800);
        let o = b.take(4800);
        assert!(o.iter().all(|&x| x == 0.5));
        assert_eq!(b.stats.gap_events, 0);
        assert_eq!(b.stats.drift_corrections, 0);
    }

    #[test]
    fn gap_is_filled_with_silence() {
        let mut b = SourceBuf::new();
        b.push(0, &ramp(480, 1.0));
        b.push(480 + 4800, &ramp(480, 1.0)); // 100 ms hole
        assert_eq!(b.stats.gap_events, 1);
        assert_eq!(b.stats.gap_frames, 4800);
        let o = b.take(480 + 4800 + 480);
        assert_eq!(o.len(), (480 + 4800 + 480) * 2);
        assert!(o[..960].iter().all(|&x| x == 1.0));
        assert!(o[960..960 + 9600].iter().all(|&x| x == 0.0));
        assert!(o[960 + 9600..].iter().all(|&x| x == 1.0));
    }

    #[test]
    fn absent_source_is_silence_and_late_packet_is_trimmed() {
        let mut b = SourceBuf::new();
        let o = b.take(1000); // mixer ran ahead with no data
        assert!(o.iter().all(|&x| x == 0.0));
        assert_eq!(b.read_pos(), 1000);
        // a packet for frames 900..1380 shows up late: 100 frames already gone
        b.push(900, &ramp(480, 0.25));
        assert_eq!(b.stats.late_trim_frames, 100);
        assert_eq!(b.buffered_frames(), 380);
        assert_eq!(b.write_pos(), 1380);
        // a packet wholly in the past is dropped
        b.push(0, &ramp(480, 0.9));
        assert_eq!(b.buffered_frames(), 380);
    }

    #[test]
    fn jitter_is_ignored() {
        let mut b = SourceBuf::new();
        b.push(0, &ramp(480, 0.1));
        b.push(480 + 600, &ramp(480, 0.1)); // one late-stamped packet
        b.push(960, &ramp(480, 0.1)); // back on the timeline
        b.push(1440, &ramp(480, 0.1));
        assert_eq!(b.stats.drift_corrections, 0);
        assert_eq!(b.stats.gap_events, 0);
    }

    #[test]
    fn slow_device_clock_inserts_once() {
        // every packet is stamped 600 frames after where the buffer ends (device clock slower than QPC)
        let mut b = SourceBuf::new();
        b.push(0, &ramp(480, 0.1));
        let mut t = 480 + 600;
        for _ in 0..3 {
            b.push(t, &ramp(480, 0.1));
            t += 480;
        }
        assert_eq!(b.stats.drift_corrections, 1);
        assert_eq!(b.stats.drift_net_frames, 600);
        assert_eq!(b.write_pos(), t); // aligned with the timeline again
        b.push(t, &ramp(480, 0.1));
        assert_eq!(b.stats.drift_corrections, 1);
    }

    #[test]
    fn fast_device_clock_drops_once() {
        let mut b = SourceBuf::new();
        b.push(3000, &ramp(2400, 0.1)); // 62 ms gap from 0 filled, write_pos 5400
        b.take(3000);
        for _ in 0..3 {
            let wp = b.write_pos();
            b.push(wp - 600, &ramp(480, 0.2)); // stamped 600 frames before the buffer end
        }
        assert_eq!(b.stats.drift_corrections, 1);
        assert_eq!(b.stats.drift_net_frames, -600);
        // 600 > one 480-frame packet: the last 120 are owed to the next packet
        let wp = b.write_pos();
        b.push(wp - 120, &ramp(480, 0.2));
        assert_eq!(b.write_pos(), wp + 360);
    }

    #[test]
    fn big_overlap_is_dropped_at_once() {
        let mut b = SourceBuf::new();
        b.push(10_000, &ramp(480, 0.1));
        let wp = b.write_pos();
        b.push(wp - 3000, &ramp(480, 0.1)); // timestamp jumped back 62 ms
        assert_eq!(b.stats.overlap_drop_frames, 480);
        assert_eq!(b.write_pos(), wp);
    }
}
