//! Turn a .part (fragmented) file into a normal progressive MP4; crash recovery.
use crate::boxes::*;
use crate::frag::{parse_part, Parsed};
use crate::init::{build_moov, ftyp, Final, TrackTables};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

fn final_path(part: &Path) -> PathBuf {
    let s = part.to_string_lossy();
    match s.strip_suffix(".part") {
        Some(base) => PathBuf::from(base),
        None => PathBuf::from(format!("{s}.recovered.mp4")),
    }
}

/// Truncate a crashed .part after its last complete moof+mdat, then finalise it. Returns the final MP4 path.
pub fn recover(part: &Path) -> io::Result<PathBuf> {
    recover_with(part, None)
}

/// `recover`, cutting the loading screen: fragments wholly before `start_at` seconds are dropped (see `finalize_part`).
pub fn recover_with(part: &Path, start_at: Option<f64>) -> io::Result<PathBuf> {
    recover_cut(part, start_at).map(|(p, _)| p)
}

/// `recover_with`, also returning where the kept video starts, in seconds of recording time (0 for an untrimmed file;
/// the first keyframe at or after `start_at` for a trimmed one, which can be up to one fragment AFTER it; None when an
/// existing finished MP4 was kept: that file's cut is unknown, so it is not 0).
pub fn recover_cut(part: &Path, start_at: Option<f64>) -> io::Result<(PathBuf, Option<f64>)> {
    let out = final_path(part);
    let _ = fs::remove_file(format!("{}.tmp", out.to_string_lossy())); // stale half-written copy
    if is_complete_mp4(&out) {
        // finalising already finished (crash between rename and removing the .part): keep the good file
        if let Err(e) = fs::remove_file(part) {
            eprintln!("warning: could not remove {}: {e}", part.display());
        }
        return Ok((out, None));
    }
    let parsed = parse_part(part)?;
    if parsed.good_end < parsed.file_len {
        OpenOptions::new().write(true).open(part)?.set_len(parsed.good_end)?;
    }
    finalize_part_cut(part, start_at).map(|(p, c)| (p, Some(c)))
}

/// Number of complete fragments in a .part (0 for a header-only file); Err if the file is not a recording at all
/// (empty, truncated inside the header).
pub fn fragment_count(part: &Path) -> io::Result<usize> {
    Ok(parse_part(part)?.frags.len())
}

/// `start_at` (seconds): keep the fragments from the first one that starts at or after it. Every fragment starts with a
/// video keyframe (the muxer cuts only at keyframes, one per ~1 s), so the file begins on a keyframe and never shows
/// the loading screen; it loses under 1 s of the game's start (program review 1, F1; the earlier rule, review item 14,
/// kept the fragment that CONTAINS `start_at`, so frame 0 was up to 1 s of loading screen). Only when no fragment
/// starts at or after `start_at` (it lies past the last fragment start) is the fragment containing it kept.
pub fn finalize_part(part: &Path, start_at: Option<f64>) -> io::Result<PathBuf> {
    finalize_part_cut(part, start_at).map(|(p, _)| p)
}

/// recorder.py process() line 615: the cut is only believed if it is at least `full - start_at - 5` s long.
pub fn trim_plausible(full_s: f64, kept_s: f64, start_at_s: f64) -> bool {
    kept_s > 0.0 && kept_s >= full_s - start_at_s - 5.0
}

fn lead_seconds(frags: &[crate::frag::Frag], lead: usize, timescale: u32) -> f64 {
    let ticks: u64 = frags.iter().flat_map(|f| f.trafs.iter()).filter(|t| t.track == lead).flat_map(|t| t.samples.iter()).map(|s| s.dur as u64).sum();
    ticks as f64 / timescale.max(1) as f64
}

pub fn finalize_part_cut(part: &Path, start_at: Option<f64>) -> io::Result<(PathBuf, f64)> {
    let parsed = parse_part(part)?;
    let out = final_path(part);
    let cut = write_final(part, &out, &parsed, start_at)?;
    // the .mp4 is complete and synced: failing to delete the .part is only a warning
    if let Err(e) = fs::remove_file(part) {
        eprintln!("warning: could not remove {}: {e}", part.display());
    }
    Ok((out, cut))
}

/// Returns the recording time where the kept video starts, in seconds.
fn write_final(part: &Path, out: &Path, parsed: &Parsed, start_at: Option<f64>) -> io::Result<f64> {
    let lead = parsed.inits.iter().position(|t| t.video).unwrap_or(0);
    let mut inits_owned = parsed.inits.clone();
    let inits = &mut inits_owned;
    // choose the first kept fragment
    let mut first = 0usize;
    if let Some(t) = start_at {
        let want = (t * inits[lead].timescale as f64) as i64;
        let starts_at = |f: &crate::frag::Frag, ok: &dyn Fn(i64) -> bool| f.trafs.iter().any(|tr| tr.track == lead && ok(tr.base_dts));
        first = match parsed.frags.iter().position(|f| starts_at(f, &|d| d >= want)) {
            Some(i) => i,
            // Fallback: start_at is past the last fragment start. Dropping every fragment would leave an empty file, so
            // keep the old behaviour (the last fragment, which contains start_at or ends before it).
            None => parsed.frags.len().saturating_sub(1),
        };
        // sanity (recorder.py "trim check failed"): a cut that dropped implausibly much is not believed
        let ts = inits[lead].timescale;
        let full = lead_seconds(&parsed.frags, lead, ts);
        let kept_s = lead_seconds(&parsed.frags[first.min(parsed.frags.len())..], lead, ts);
        if !trim_plausible(full, kept_s, t) {
            eprintln!("warning: trim check failed (full {full:.1} s, kept {kept_s:.1} s, start_at {t:.1} s): keeping the untrimmed recording");
            first = 0;
        }
    }
    let kept = &parsed.frags[first.min(parsed.frags.len())..];
    // sample entries: keep only the ones the kept fragments use (a start_at trim can drop a whole size), renumbered from 1
    // in order of first use, so entry 1 is what the first kept sample needs (players start their decoder from it); the
    // track header shows its size
    let mut remap: Vec<Vec<u32>> = inits.iter().map(|t| (0..=t.stsd_entries.len() as u32).collect()).collect();
    for (ti, t) in inits.iter_mut().enumerate() {
        let mut used: Vec<u32> = Vec::new();
        for tr in kept.iter().flat_map(|f| f.trafs.iter()).filter(|tr| tr.track == ti) {
            if !used.contains(&tr.sd) {
                used.push(tr.sd);
            }
        }
        if used.is_empty() || t.stsd_entries.len() <= 1 {
            continue;
        }
        remap[ti] = vec![0; t.stsd_entries.len() + 1];
        for (n, &u) in used.iter().enumerate() {
            remap[ti][u as usize] = n as u32 + 1;
        }
        t.stsd_entries = used.iter().map(|&u| t.stsd_entries[u as usize - 1].clone()).collect();
        if t.video {
            if let Some((w, h)) = crate::init::entry_size(&t.stsd_entries[0]) {
                t.width = w;
                t.height = h;
            }
        }
    }
    let inits: &[crate::init::TrackInit] = inits;
    // movie start = first lead dts in the kept fragments (0 for an untrimmed file)
    let base_lead = kept
        .iter()
        .flat_map(|f| f.trafs.iter())
        .find(|t| t.track == lead)
        .map(|t| t.base_dts)
        .unwrap_or(0);
    let base_s = base_lead as f64 / inits[lead].timescale as f64;

    let mut tables: Vec<TrackTables> = inits
        .iter()
        .map(|_| TrackTables { samples: Vec::new(), chunks: Vec::new(), start_rel: 0, priming: 0 })
        .collect();
    let mut segs: Vec<(u64, u64)> = Vec::new(); // (source offset, length) in output order
    let mut cursor = 0u64;
    let mut seen = vec![false; inits.len()];
    for f in kept {
        for tr in &f.trafs {
            let tb = &mut tables[tr.track];
            if !seen[tr.track] {
                seen[tr.track] = true;
                let ts = inits[tr.track].timescale as f64;
                tb.start_rel = (tr.base_dts as f64 - base_s * ts).round() as i64;
                // the encoder delay only applies at the real start of the track (not after a start_at trim)
                tb.priming = if first == 0 { inits[tr.track].priming as i64 } else { 0 };
            }
            let len: u64 = tr.samples.iter().map(|s| s.size as u64).sum();
            tb.chunks.push((tb.samples.len() as u32, tr.samples.len() as u32, cursor, remap[tr.track][tr.sd as usize]));
            tb.samples.extend_from_slice(&tr.samples);
            segs.push((tr.data_off, len));
            cursor += len;
        }
    }
    let ftyp_b = ftyp(true);
    let big_hdr = cursor + 8 > u32::MAX as u64;
    let mdat_hdr: u64 = if big_hdr { 16 } else { 8 };
    let mut co64 = false;
    let moov = loop {
        let guess = build_moov(inits, &parsed.udta, Some(&Final { tables: &tables, mdat_payload_off: 0, co64 }));
        let payload_off = ftyp_b.len() as u64 + guess.len() as u64 + mdat_hdr;
        if !co64 && payload_off + cursor > u32::MAX as u64 {
            co64 = true;
            continue;
        }
        break build_moov(inits, &parsed.udta, Some(&Final { tables: &tables, mdat_payload_off: payload_off, co64 }));
    };

    let tmp = PathBuf::from(format!("{}.tmp", out.to_string_lossy()));
    let mut w = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
    w.write_all(&ftyp_b)?;
    w.write_all(&moov)?;
    if big_hdr {
        w.write_all(&1u32.to_be_bytes())?;
        w.write_all(b"mdat")?;
        w.write_all(&(cursor + 16).to_be_bytes())?;
    } else {
        w.write_all(&((cursor + 8) as u32).to_be_bytes())?;
        w.write_all(b"mdat")?;
    }
    let mut src = File::open(part)?;
    let mut buf = vec![0u8; 1 << 20];
    for (off, len) in segs {
        src.seek(SeekFrom::Start(off))?;
        let mut left = len;
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            src.read_exact(&mut buf[..n]).map_err(|_| err("part file shorter than its moof says"))?;
            w.write_all(&buf[..n])?;
            left -= n as u64;
        }
    }
    w.flush()?;
    w.get_ref().sync_all()?;
    drop(w);
    fs::rename(&tmp, out)?;
    Ok(base_s)
}

/// ftyp, moov, mdat present and the boxes cover the file exactly (what `write_final` produces).
fn is_complete_mp4(p: &Path) -> bool {
    let Ok(mut f) = File::open(p) else { return false };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return false };
    let (mut pos, mut seen) = (0u64, Vec::new());
    while pos + 8 <= len {
        let mut h = [0u8; 16];
        if f.seek(SeekFrom::Start(pos)).is_err() || f.read_exact(&mut h[..8]).is_err() {
            return false;
        }
        let mut size = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        if size == 1 {
            if f.read_exact(&mut h[8..16]).is_err() {
                return false;
            }
            size = u64::from_be_bytes(h[8..16].try_into().unwrap());
        }
        if size < 8 {
            return false;
        }
        seen.push([h[4], h[5], h[6], h[7]]);
        pos += size;
    }
    pos == len && seen == [*b"ftyp", *b"moov", *b"mdat"]
}
