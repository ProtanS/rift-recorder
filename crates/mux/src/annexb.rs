//! Annex-B (start-code) H.264 helpers: NAL splitting, SPS/PPS extraction, conversion to length-prefixed AVCC samples.

/// Split an Annex-B buffer into NAL units (start codes and trailing zero bytes removed).
pub fn split_nals(d: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new(); // index of first byte after a 00 00 01
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut e = if k + 1 < starts.len() { starts[k + 1] - 3 } else { d.len() };
        while e > s && d[e - 1] == 0 {
            e -= 1;
        }
        if e > s {
            out.push(&d[s..e]);
        }
    }
    out
}

pub fn nal_type(n: &[u8]) -> u8 {
    n[0] & 0x1f
}

/// (SPS list, PPS list) found in an Annex-B buffer.
pub fn param_sets(d: &[u8]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let (mut sps, mut pps) = (Vec::new(), Vec::new());
    for n in split_nals(d) {
        match nal_type(n) {
            7 => sps.push(n.to_vec()),
            8 => pps.push(n.to_vec()),
            _ => {}
        }
    }
    (sps, pps)
}

/// True if the buffer holds an IDR slice (NAL type 5).
pub fn has_idr(d: &[u8]) -> bool {
    split_nals(d).iter().any(|n| nal_type(n) == 5)
}

/// Annex-B access unit -> AVCC sample: 4-byte big-endian lengths; SPS (7), PPS (8) and AUD (9) are dropped
/// (SPS/PPS live in avcC).
pub fn to_avcc(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len());
    for n in split_nals(d) {
        if matches!(nal_type(n), 7 | 8 | 9) {
            continue;
        }
        out.extend_from_slice(&(n.len() as u32).to_be_bytes());
        out.extend_from_slice(n);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_and_convert() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9, 9, 0];
        let n = split_nals(&d);
        assert_eq!(n.len(), 3);
        assert_eq!(n[0], &[0x67, 1, 2]);
        assert_eq!(n[2], &[0x65, 9, 9]);
        assert_eq!(to_avcc(&d), vec![0, 0, 0, 3, 0x65, 9, 9]);
        assert!(has_idr(&d));
    }
}
