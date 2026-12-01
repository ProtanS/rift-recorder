//! Platform-free AAC helpers: AudioSpecificConfig build/parse and the ADTS wrapper (for checking files only;
//! MP4 wants the raw frames and the ASC in the esds box).

const FREQS: [u32; 13] = [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350];

pub fn freq_index(rate: u32) -> Option<u8> {
    FREQS.iter().position(|&f| f == rate).map(|i| i as u8)
}

/// 2-byte AudioSpecificConfig: audioObjectType(5) samplingFrequencyIndex(4) channelConfiguration(4) + 3 zero bits
/// (frameLengthFlag 0 = 1024, dependsOnCoreCoder 0, extensionFlag 0). AAC-LC 48 kHz stereo = 11 90.
pub fn build_asc(aot: u8, rate: u32, channels: u8) -> Option<Vec<u8>> {
    let fi = freq_index(rate)?;
    let v: u16 = ((aot as u16 & 0x1F) << 11) | ((fi as u16) << 7) | ((channels as u16 & 0xF) << 3);
    Some(vec![(v >> 8) as u8, v as u8])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AscInfo {
    pub aot: u8,
    pub freq_index: u8,
    pub channels: u8,
}

pub fn parse_asc(asc: &[u8]) -> Option<AscInfo> {
    if asc.len() < 2 {
        return None;
    }
    let v = ((asc[0] as u16) << 8) | asc[1] as u16;
    Some(AscInfo { aot: (v >> 11) as u8 & 0x1F, freq_index: (v >> 7) as u8 & 0xF, channels: (v >> 3) as u8 & 0xF })
}

/// 7-byte ADTS header (MPEG-4, no CRC) for one raw frame of `raw_len` bytes.
pub fn adts_header(info: AscInfo, raw_len: usize) -> [u8; 7] {
    let len = raw_len + 7;
    let profile = info.aot.saturating_sub(1) & 3;
    [
        0xFF,
        0xF1,
        (profile << 6) | (info.freq_index << 2) | ((info.channels >> 2) & 1),
        ((info.channels & 3) << 6) | ((len >> 11) & 3) as u8,
        ((len >> 3) & 0xFF) as u8,
        (((len & 7) << 5) | 0x1F) as u8,
        0xFC,
    ]
}

pub fn adts_frame(info: AscInfo, raw: &[u8]) -> Vec<u8> {
    let mut v = adts_header(info, raw.len()).to_vec();
    v.extend_from_slice(raw);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asc_lc_48k_stereo() {
        let asc = build_asc(2, 48000, 2).unwrap();
        assert_eq!(asc, vec![0x11, 0x90]);
        assert_eq!(parse_asc(&asc).unwrap(), AscInfo { aot: 2, freq_index: 3, channels: 2 });
        // the Microsoft doc example for 44.1 kHz stereo ends 12 10
        assert_eq!(build_asc(2, 44100, 2).unwrap(), vec![0x12, 0x10]);
        assert!(build_asc(2, 12345, 2).is_none());
    }

    #[test]
    fn adts_header_bytes() {
        let info = parse_asc(&[0x11, 0x90]).unwrap();
        // well-known prefix FF F1 4C 80 for AAC-LC 48 kHz stereo
        let h = adts_header(info, 300);
        assert_eq!(&h[..4], &[0xFF, 0xF1, 0x4C, 0x80 | ((307 >> 11) & 3) as u8]);
        let len = (((h[3] & 3) as usize) << 11) | ((h[4] as usize) << 3) | (h[5] >> 5) as usize;
        assert_eq!(len, 307);
        assert_eq!(h[5] & 0x1F, 0x1F);
        assert_eq!(h[6], 0xFC);
        assert_eq!(adts_frame(info, &[1, 2, 3]).len(), 10);
    }
}
