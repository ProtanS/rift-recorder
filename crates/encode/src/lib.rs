//! rift-encode: NVENC H.264 encoder over our own thin FFI (see docs rift-recorder.html#crates).
pub mod ffi;
#[cfg(windows)]
mod nvenc;
#[cfg(windows)]
pub use nvenc::*;

/// One encoded access unit in Annex-B form, in decode order.
#[derive(Clone, Debug)]
pub struct EncodedPacket {
    /// Display time in 90 kHz ticks (what was passed to `encode`).
    pub pts: i64,
    /// Decode time: the display time of the n-th submitted picture for the n-th packet out (decode index * frame duration
    /// when no picture was skipped), so the first dts is 0 and pts - dts stays within the B-frame delay.
    pub dts: i64,
    pub keyframe: bool,
    pub annexb: Vec<u8>,
    /// Which sequence configuration this packet belongs to: 0 at the start, +1 for every reconfigure that changed the coded
    /// size (and so the SPS/PPS). `NvEnc::config_of(config_gen)` is its SPS/PPS and size. Packets come out in decode order and
    /// the generation never decreases; the first packet of a new generation is an IDR. The muxer must `switch_video` to the
    /// new configuration before it writes that packet (record.rs does it through `live::dynamic::SwitchGate`).
    pub config_gen: u32,
}

/// SPS/PPS (no start codes) and the coded size.
#[derive(Clone, Debug)]
pub struct CodecConfig {
    pub width: u32,
    pub height: u32,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}

/// NVENC preset P1 (fastest) .. P7 (slowest, best quality). The recorder runs P5; the "preset" step of Dynamic quality
/// drops to a faster one (settings video.dynamic.fastPreset).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    P7,
}

impl Preset {
    /// "p1".."p7" (any case)
    pub fn parse(s: &str) -> Option<Preset> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "p1" => Preset::P1,
            "p2" => Preset::P2,
            "p3" => Preset::P3,
            "p4" => Preset::P4,
            "p5" => Preset::P5,
            "p6" => Preset::P6,
            "p7" => Preset::P7,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Preset::P1 => "p1",
            Preset::P2 => "p2",
            Preset::P3 => "p3",
            Preset::P4 => "p4",
            Preset::P5 => "p5",
            Preset::P6 => "p6",
            Preset::P7 => "p7",
        }
    }

    pub fn guid(self) -> ffi::Guid {
        match self {
            Preset::P1 => ffi::PRESET_P1_GUID,
            Preset::P2 => ffi::PRESET_P2_GUID,
            Preset::P3 => ffi::PRESET_P3_GUID,
            Preset::P4 => ffi::PRESET_P4_GUID,
            Preset::P5 => ffi::PRESET_P5_GUID,
            Preset::P6 => ffi::PRESET_P6_GUID,
            Preset::P7 => ffi::PRESET_P7_GUID,
        }
    }
}

/// Where the wall time of the last `encode` call went, in milliseconds (instrumentation for the per-second log: under
/// GPU contention (Discord Go Live, 2026-12-09) it shows which of the four stalls).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EncTimes {
    /// waiting for a free input slot (the output thread gives one back once its picture is locked and unmapped)
    pub wait: f64,
    /// ID3D11DeviceContext::CopyResource into the slot (CPU time to queue it; blocks when the GPU queue is full)
    pub copy: f64,
    /// nvEncMapInputResource
    pub map: f64,
    /// nvEncEncodePicture
    pub encode: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_parse_and_have_distinct_guids() {
        let all = [Preset::P1, Preset::P2, Preset::P3, Preset::P4, Preset::P5, Preset::P6, Preset::P7];
        for (i, p) in all.iter().enumerate() {
            assert_eq!(Preset::parse(p.name()), Some(*p));
            assert_eq!(Preset::parse(&p.name().to_uppercase()), Some(*p));
            for q in &all[i + 1..] {
                assert_ne!(p.guid().data1, q.guid().data1);
            }
        }
        assert_eq!(Preset::P5.guid().data1, 0x21c6e6b4);
        assert_eq!(Preset::parse("p8"), None);
        assert_eq!(Preset::parse(""), None);
    }
}
