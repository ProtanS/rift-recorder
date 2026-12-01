//! Platform-free mixing: sum, soft clip, f32 -> 16-bit PCM, level meter.

/// Soft clip with a knee at 0.75: identity below it, then a tanh shoulder that approaches (never passes) 1.0.
/// Memoryless, so no attack/release and no added latency; it only acts when the sum would be louder than -2.5 dBFS.
pub fn soft_clip(x: f32) -> f32 {
    const K: f32 = 0.75;
    let a = x.abs();
    if a <= K {
        x
    } else {
        let y = K + (1.0 - K) * ((a - K) / (1.0 - K)).tanh();
        y.copysign(x)
    }
}

/// acc += src (same length).
pub fn add_into(acc: &mut [f32], src: &[f32]) {
    for (a, s) in acc.iter_mut().zip(src) {
        *a += *s;
    }
}

pub fn soft_clip_all(x: &mut [f32]) {
    for v in x.iter_mut() {
        *v = soft_clip(*v);
    }
}

/// f32 [-1, 1] to i16 with rounding and clamping (NaN becomes 0).
pub fn to_i16(x: &[f32], out: &mut Vec<i16>) {
    out.clear();
    out.extend(x.iter().map(|&v| {
        if v.is_nan() {
            0
        } else {
            (v * 32767.0).round().clamp(-32768.0, 32767.0) as i16
        }
    }));
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Meter {
    pub frames: u64,
    pub sum_sq: f64,
    pub peak: f32,
}

impl Meter {
    /// `x` interleaved stereo.
    pub fn add(&mut self, x: &[f32]) {
        self.frames += (x.len() / 2) as u64;
        for &v in x {
            self.sum_sq += (v as f64) * (v as f64);
            self.peak = self.peak.max(v.abs());
        }
    }
}

/// RMS in dBFS over `frames` stereo frames with total square sum `sum_sq` (-120 for silence).
pub fn rms_dbfs(sum_sq: f64, frames: u64) -> f64 {
    if frames == 0 {
        return -120.0;
    }
    (10.0 * (sum_sq / (frames as f64 * 2.0)).max(1e-12).log10()).max(-120.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn below_knee_is_identity() {
        for x in [-0.75f32, -0.3, 0.0, 0.2, 0.75] {
            assert_eq!(soft_clip(x), x);
        }
    }

    #[test]
    fn sum_never_wraps() {
        // four full-scale sources summed: 4.0 must come out <= 1.0 and keep the sign
        let mut acc = vec![0.0f32; 4];
        for _ in 0..4 {
            add_into(&mut acc, &[1.0, -1.0, 0.5, -0.5]);
        }
        soft_clip_all(&mut acc);
        assert!(acc[0] > 0.99 && acc[0] <= 1.0);
        assert!(acc[1] < -0.99 && acc[1] >= -1.0);
        let mut pcm = Vec::new();
        to_i16(&[acc[0], acc[1], 100.0, -100.0, f32::NAN], &mut pcm);
        assert_eq!(pcm[2], 32767);
        assert_eq!(pcm[3], -32768);
        assert_eq!(pcm[4], 0);
        assert!(pcm[0] > 32000 && pcm[1] < -32000, "no sign flip / wrap: {pcm:?}");
    }

    #[test]
    fn soft_clip_is_monotonic_and_bounded() {
        let mut prev = -2.0f32;
        let mut x = -8.0f32;
        while x <= 8.0 {
            let y = soft_clip(x);
            assert!(y >= prev && y.abs() <= 1.0);
            prev = y;
            x += 0.01;
        }
    }

    #[test]
    fn meter_of_a_tone_is_minus_20_dbfs() {
        let a = 0.1f32; // -20 dBFS peak
        let x: Vec<f32> = (0..48000).flat_map(|i| {
            let s = a * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48000.0).sin();
            [s, s]
        }).collect();
        let mut m = Meter::default();
        m.add(&x);
        // a sine at -20 dBFS peak has RMS -23.01 dBFS
        assert!((rms_dbfs(m.sum_sq, m.frames) + 23.01).abs() < 0.05);
        assert!((m.peak - 0.1).abs() < 1e-3);
        assert_eq!(rms_dbfs(0.0, 100), -120.0);
    }
}
