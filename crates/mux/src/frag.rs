//! moof+mdat fragment writer and parser.
use crate::boxes::*;
use crate::init::{parse_moov, Sample, TrackInit};
use crate::Packet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

const FLAGS_KEY: u32 = 0x0200_0000; // depends on no other sample, is sync
const FLAGS_NONKEY: u32 = 0x0101_0000; // depends on others, non-sync

/// One moof + mdat covering the pending packets of every track that has any. `sd` = the sample_description_index of
/// each track's packets (1 = the first sample entry; written into the tfhd only when it is not 1).
pub fn build_fragment(seq: u32, inits: &[TrackInit], pending: &[Vec<Packet>], sd: &[u32]) -> Vec<u8> {
    let build_moof = |base: u32| -> Vec<u8> {
        let mfhd = fbx(b"mfhd", 0, 0, &[&seq.to_be_bytes()]);
        let mut parts = vec![mfhd];
        let mut off = base;
        for (i, pk) in pending.iter().enumerate() {
            if pk.is_empty() {
                continue;
            }
            // tfhd: default-base-is-moof (0x020000), track id, sample-description-index (0x2) after a size switch
            let tfhd = if sd[i] > 1 {
                fbx(b"tfhd", 0, 0x02_0002, &[&inits[i].id.to_be_bytes(), &sd[i].to_be_bytes()])
            } else {
                fbx(b"tfhd", 0, 0x02_0000, &[&inits[i].id.to_be_bytes()])
            };
            let tfdt = fbx(b"tfdt", 1, 0, &[&(pk[0].dts.max(0) as u64).to_be_bytes()]);
            let mut w = W::default();
            w.u32(pk.len() as u32).u32(off);
            for p in pk {
                w.u32(p.duration).u32(p.data.len() as u32);
                w.u32(if p.keyframe { FLAGS_KEY } else { FLAGS_NONKEY });
                w.i32((p.pts - p.dts) as i32);
                off += p.data.len() as u32;
            }
            // trun v1: data-offset 0x1, duration 0x100, size 0x200, flags 0x400, composition offset 0x800
            let trun = fbx(b"trun", 1, 0x0F01, &[&w.0]);
            parts.push(bx(b"traf", &[&tfhd, &tfdt, &trun]));
        }
        let refs: Vec<&[u8]> = parts.iter().map(|v| v.as_slice()).collect();
        bx(b"moof", &refs)
    };
    let moof_len = build_moof(0).len() as u32;
    let moof = build_moof(moof_len + 8);
    let payload: usize = pending.iter().flatten().map(|p| p.data.len()).sum();
    let mut out = Vec::with_capacity(moof.len() + 8 + payload);
    out.extend_from_slice(&moof);
    out.extend_from_slice(&((payload + 8) as u32).to_be_bytes());
    out.extend_from_slice(b"mdat");
    for p in pending.iter().flatten() {
        out.extend_from_slice(&p.data);
    }
    out
}

pub struct Traf {
    pub track: usize,
    pub base_dts: i64,
    pub samples: Vec<Sample>,
    /// Absolute file offset of this traf's first sample.
    pub data_off: u64,
    /// sample_description_index of every sample of this traf (1 = the first sample entry).
    pub sd: u32,
}
pub struct Frag {
    pub trafs: Vec<Traf>,
}
pub struct Parsed {
    pub inits: Vec<TrackInit>,
    pub udta: Vec<u8>,
    pub frags: Vec<Frag>,
    /// End of the last complete moof+mdat (or of the moov when there is none).
    pub good_end: u64,
    pub file_len: u64,
}

fn parse_moof(payload: &[u8], moof_off: u64, inits: &[TrackInit]) -> io::Result<Frag> {
    let mut trafs = Vec::new();
    for k in children(payload)? {
        if &k.typ != b"traf" {
            continue;
        }
        let tk = children(k.payload)?;
        let tfhd = find(&tk, b"tfhd").ok_or_else(|| err("no tfhd"))?;
        let mut r = Rd::new(tfhd.payload);
        let tf_flags = r.u32()? & 0xFF_FFFF;
        let id = r.u32()?;
        if tf_flags & 0x1 != 0 {
            r.skip(8)?;
        }
        let sd = if tf_flags & 0x2 != 0 { r.u32()?.max(1) } else { 1 };
        let track = inits.iter().position(|t| t.id == id).ok_or_else(|| err("unknown track in moof"))?;
        let tfdt = find(&tk, b"tfdt").ok_or_else(|| err("no tfdt"))?;
        let mut r = Rd::new(tfdt.payload);
        let v = r.u32()? >> 24;
        let base_dts = if v == 1 { r.u64()? as i64 } else { r.u32()? as i64 };
        let trun = find(&tk, b"trun").ok_or_else(|| err("no trun"))?;
        let mut r = Rd::new(trun.payload);
        let vf = r.u32()?;
        let (ver, fl) = (vf >> 24, vf & 0xFF_FFFF);
        let n = r.u32()?;
        let data_off = if fl & 0x1 != 0 { r.i32()? as i64 } else { 0 };
        if fl & 0x4 != 0 {
            r.skip(4)?;
        }
        let mut samples = Vec::with_capacity((n as usize).min(r.b.len().saturating_sub(r.p) / 4 + 1)); // untrusted count
        for _ in 0..n {
            let dur = if fl & 0x100 != 0 { r.u32()? } else { 0 };
            let size = if fl & 0x200 != 0 { r.u32()? } else { 0 };
            let sf = if fl & 0x400 != 0 { r.u32()? } else { FLAGS_KEY };
            let cts = if fl & 0x800 != 0 { if ver == 1 { r.i32()? } else { r.u32()? as i32 } } else { 0 };
            samples.push(Sample { size, dur, cts, key: sf & 0x1_0000 == 0 });
        }
        if sd as usize > inits[track].stsd_entries.len() {
            return Err(err("fragment uses a sample entry the file does not have"));
        }
        trafs.push(Traf { track, base_dts, samples, data_off: (moof_off as i64 + data_off) as u64, sd });
    }
    Ok(Frag { trafs })
}

/// Read a .part file: init segment and every complete moof+mdat; an incomplete tail is ignored.
pub fn parse_part(path: &Path) -> io::Result<Parsed> {
    let mut f = File::open(path)?;
    let file_len = f.metadata()?.len();
    let mut pos = 0u64;
    let mut inits = Vec::new();
    let mut udta = Vec::new();
    let mut frags = Vec::new();
    let mut good_end = 0u64;
    let mut have_moov = false;
    // sample entries from `rrsd` boxes, applied once the fragment that follows them is complete
    let mut staged: Vec<(usize, u32, Vec<u8>)> = Vec::new();
    loop {
        if pos + 8 > file_len {
            break;
        }
        f.seek(SeekFrom::Start(pos))?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8])?;
        let mut size = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        let typ: [u8; 4] = h[4..8].try_into().unwrap();
        let mut hdr = 8u64;
        if size == 1 {
            if pos + 16 > file_len {
                break;
            }
            f.read_exact(&mut h[8..16])?;
            size = u64::from_be_bytes(h[8..16].try_into().unwrap());
            hdr = 16;
        }
        if size < hdr || pos + size > file_len {
            break; // incomplete box
        }
        match &typ {
            b"moov" => {
                let mut b = vec![0u8; (size - hdr) as usize];
                f.read_exact(&mut b)?;
                let (i, u) = parse_moov(&b)?;
                inits = i;
                udta = u;
                have_moov = true;
                good_end = pos + size;
            }
            b"rrsd" => {
                let mut b = vec![0u8; (size - hdr) as usize];
                f.read_exact(&mut b)?;
                let mut r = Rd::new(&b);
                let (id, idx) = (r.u32()?, r.u32()?);
                if let Some(t) = inits.iter().position(|t| t.id == id) {
                    staged.push((t, idx, b[8..].to_vec()));
                }
            }
            b"moof" => {
                if !have_moov {
                    return Err(err("moof before moov"));
                }
                let mut b = vec![0u8; (size - hdr) as usize];
                f.read_exact(&mut b)?;
                // the mdat must follow completely
                let mpos = pos + size;
                if mpos + 8 > file_len {
                    break;
                }
                f.seek(SeekFrom::Start(mpos))?;
                let mut mh = [0u8; 8];
                f.read_exact(&mut mh)?;
                let msize = u32::from_be_bytes(mh[..4].try_into().unwrap()) as u64;
                if &mh[4..8] != b"mdat" || msize < 8 || mpos + msize > file_len {
                    break;
                }
                // entries announced since the last fragment (a size switch): entry n+1 is appended to a track holding n
                for (t, idx, e) in staged.drain(..) {
                    if idx as usize == inits[t].stsd_entries.len() + 1 {
                        inits[t].stsd_entries.push(e);
                    }
                }
                match parse_moof(&b, pos, &inits) {
                    Ok(fr) => frags.push(fr),
                    Err(_) => break, // unparsable moof = treat as the tail, keep everything before it
                }
                good_end = mpos + msize;
                pos = good_end;
                continue;
            }
            _ => {
                if !have_moov {
                    good_end = pos + size; // ftyp etc.
                }
            }
        }
        pos += size;
    }
    if !have_moov {
        return Err(err("no complete moov in file"));
    }
    Ok(Parsed { inits, udta, frags, good_end, file_len })
}
