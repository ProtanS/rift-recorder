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
    /// Decode time: decode index * frame duration, so the first dts is 0.
    pub dts: i64,
    pub keyframe: bool,
    pub annexb: Vec<u8>,
}

/// SPS/PPS (no start codes) and the coded size.
#[derive(Clone, Debug)]
pub struct CodecConfig {
    pub width: u32,
    pub height: u32,
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
}
