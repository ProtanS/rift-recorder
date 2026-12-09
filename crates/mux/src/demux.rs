//! Read finished progressive MP4 files without FFmpeg: count audio tracks, cut one audio track out as a standalone
//! M4A (a bit-exact copy of its packets) and read the movie duration. Pure Rust, streams the samples (recordings
//! are 1-4 GB; only the moov and the sample tables are held in memory).
//!
//! Works on: files finalised by this crate (moov before mdat), OBS-era files (moov at the end), 64-bit box sizes
//! (`size == 1`), `co64`. Fragmented MP4 (a `moof` box or `mvex` in the moov, i.e. our unfinished `.part`) is
//! `ErrorKind::Unsupported` so the caller can fall back to ffmpeg. Bad or truncated input is `Err`, never a panic.
use crate::boxes::*;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// A moov bigger than this is not a recording (a 4 h recording has a few MB).
const MAX_MOOV: u64 = 512 << 20;

fn unsupported(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, msg.to_string())
}

/// The moov payload of `path` and whether the file is fragmented.
pub(crate) fn read_moov(f: &mut File) -> io::Result<(Vec<u8>, bool)> {
    let len = f.metadata()?.len();
    let (mut pos, mut moov, mut moof) = (0u64, None, false);
    while pos + 8 <= len {
        let mut h = [0u8; 16];
        f.seek(SeekFrom::Start(pos))?;
        f.read_exact(&mut h[..8])?;
        let mut size = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        let typ: [u8; 4] = h[4..8].try_into().unwrap();
        let mut hdr = 8u64;
        if size == 1 {
            f.read_exact(&mut h[8..16]).map_err(|_| err("truncated large box header"))?;
            size = u64::from_be_bytes(h[8..16].try_into().unwrap());
            hdr = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < hdr {
            return Err(err("bad box size"));
        }
        match &typ {
            b"moov" if moov.is_none() => {
                if size > MAX_MOOV {
                    return Err(err("moov too large"));
                }
                if pos + size > len {
                    return Err(err("truncated moov"));
                }
                let mut b = vec![0u8; (size - hdr) as usize];
                f.read_exact(&mut b)?;
                moov = Some(b);
            }
            b"moof" => moof = true,
            _ => {}
        }
        pos = pos.saturating_add(size);
    }
    let moov = moov.ok_or_else(|| err("no moov box (not a finished MP4)"))?;
    let frag = moof || find(&children(&moov)?, b"mvex").is_some();
    Ok((moov, frag))
}

struct Audio<'a> {
    id: u32,
    tkhd: &'a [u8],
    edts: Option<&'a [u8]>,
    mdhd: &'a [u8],
    hdlr: &'a [u8],
    minf: Vec<BoxRef<'a>>,
}

fn audio_traks<'a>(moov: &'a [BoxRef<'a>]) -> io::Result<Vec<Audio<'a>>> {
    let mut out = Vec::new();
    for t in moov.iter().filter(|b| &b.typ == b"trak") {
        let kids = children(t.payload)?;
        let mdia = children(find(&kids, b"mdia").ok_or_else(|| err("trak without mdia"))?.payload)?;
        let hdlr = find(&mdia, b"hdlr").ok_or_else(|| err("trak without hdlr"))?.payload;
        if hdlr.len() < 12 || &hdlr[8..12] != b"soun" {
            continue;
        }
        let tkhd = find(&kids, b"tkhd").ok_or_else(|| err("trak without tkhd"))?.payload;
        let id_off = if tkhd.first() == Some(&1) { 20 } else { 12 };
        let id = tkhd.get(id_off..id_off + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap())).ok_or_else(|| err("short tkhd"))?;
        out.push(Audio {
            id,
            tkhd,
            edts: find(&kids, b"edts").map(|b| b.payload),
            mdhd: find(&mdia, b"mdhd").ok_or_else(|| err("trak without mdhd"))?.payload,
            hdlr,
            minf: children(find(&mdia, b"minf").ok_or_else(|| err("trak without minf"))?.payload)?,
        });
    }
    Ok(out)
}

/// Number of audio tracks (`hdlr` = `soun`), in file order.
pub fn audio_track_count(path: &Path) -> io::Result<usize> {
    let (moov, frag) = read_moov(&mut File::open(path)?)?;
    if frag {
        return Err(unsupported("fragmented MP4"));
    }
    Ok(audio_traks(&children(&moov)?)?.len())
}

/// Movie duration in seconds from the mvhd (None if the file does not say).
pub fn duration_secs(path: &Path) -> Option<f64> {
    let (moov, _) = read_moov(&mut File::open(path).ok()?).ok()?;
    let kids = children(&moov).ok()?;
    let mv = find(&kids, b"mvhd")?.payload;
    let (ts, dur) = match *mv.first()? {
        0 if mv.len() >= 20 => (u32::from_be_bytes(mv[12..16].try_into().ok()?) as u64, u32::from_be_bytes(mv[16..20].try_into().ok()?) as u64),
        1 if mv.len() >= 32 => (u32::from_be_bytes(mv[20..24].try_into().ok()?) as u64, u64::from_be_bytes(mv[24..32].try_into().ok()?)),
        _ => return None,
    };
    if ts == 0 || dur == 0 || dur == u32::MAX as u64 || dur == u64::MAX {
        return None;
    }
    Some(dur as f64 / ts as f64)
}

/// (offset in the source, length) of every chunk of the track's sample tables.
fn chunk_map(stbl: &[BoxRef], file_len: u64) -> io::Result<Vec<(u64, u64)>> {
    let need = |t: &[u8; 4]| find(stbl, t).map(|b| b.payload).ok_or_else(|| err(format!("no {} box", String::from_utf8_lossy(t))));
    // stsz
    let mut r = Rd::new(need(b"stsz")?);
    r.skip(4)?;
    let fixed = r.u32()? as u64;
    let count = r.u32()? as usize;
    let sizes: Vec<u64> = if fixed != 0 {
        Vec::new()
    } else {
        if r.rest().len() / 4 < count {
            return Err(err("stsz shorter than its count"));
        }
        (0..count).map(|_| r.u32().map(|v| v as u64)).collect::<io::Result<_>>()?
    };
    if count == 0 {
        return Err(unsupported("no samples in the sample tables (fragmented?)"));
    }
    // stco / co64
    let (co, wide) = match find(stbl, b"stco") {
        Some(b) => (b.payload, false),
        None => (need(b"co64")?, true),
    };
    let mut r = Rd::new(co);
    r.skip(4)?;
    let n_chunks = r.u32()? as usize;
    if r.rest().len() / if wide { 8 } else { 4 } < n_chunks {
        return Err(err("chunk offset table shorter than its count"));
    }
    let offs: Vec<u64> = (0..n_chunks).map(|_| if wide { r.u64() } else { r.u32().map(|v| v as u64) }).collect::<io::Result<_>>()?;
    // stsc
    let mut r = Rd::new(need(b"stsc")?);
    r.skip(4)?;
    let n = r.u32()? as usize;
    if r.rest().len() / 12 < n || n == 0 {
        return Err(err("bad stsc"));
    }
    let stsc: Vec<(u32, u32)> = (0..n).map(|_| Ok((r.u32()?, { let s = r.u32()?; r.u32()?; s }))).collect::<io::Result<_>>()?;
    if stsc[0].0 != 1 || stsc.windows(2).any(|w| w[1].0 <= w[0].0) {
        return Err(err("bad stsc order"));
    }
    // walk the chunks
    let (mut si, mut e) = (0usize, 0usize);
    let mut out = Vec::with_capacity(n_chunks);
    for (i, off) in offs.iter().enumerate() {
        while e + 1 < stsc.len() && stsc[e + 1].0 as usize <= i + 1 {
            e += 1;
        }
        let per = stsc[e].1 as usize;
        if per == 0 || si + per > count {
            return Err(err("stsc/stsz disagree"));
        }
        let bytes: u64 = if fixed != 0 { fixed * per as u64 } else { sizes[si..si + per].iter().sum() };
        si += per;
        match off.checked_add(bytes) {
            Some(end) if end <= file_len => {}
            _ => return Err(err("sample data runs past the end of the file (truncated)")),
        }
        out.push((*off, bytes));
    }
    if si != count {
        return Err(err("stsc/stsz disagree"));
    }
    Ok(out)
}

fn stco_box(rel: &[u64], base: u64, wide: bool) -> Vec<u8> {
    let mut w = W::default();
    w.u32(rel.len() as u32);
    for r in rel {
        if wide {
            w.u64(base + r);
        } else {
            w.u32((base + r) as u32);
        }
    }
    fbx(if wide { b"co64" } else { b"stco" }, 0, 0, &[&w.0])
}

/// Write audio track `n` (1-based among the audio tracks) of `src` to `dest` as a progressive M4A: `ftyp`, `moov`
/// (faststart), `mdat`. The packets are copied bit for bit; the track keeps its tkhd/mdhd/hdlr/stsd/stts/stsz/edts.
/// On error `dest` may be left half-written (the caller writes to a `.part` and renames).
pub fn extract_audio_track(src: &Path, n: usize, dest: &Path) -> io::Result<()> {
    let mut f = File::open(src)?;
    let file_len = f.metadata()?.len();
    let (moov_b, frag) = read_moov(&mut f)?;
    if frag {
        return Err(unsupported("fragmented MP4"));
    }
    let moov = children(&moov_b)?;
    let tracks = audio_traks(&moov)?;
    let t = n.checked_sub(1).and_then(|i| tracks.get(i)).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("no audio track {n} (the file has {})", tracks.len())))?;
    let stbl = children(find(&t.minf, b"stbl").ok_or_else(|| err("trak without stbl"))?.payload)?;
    let chunks = chunk_map(&stbl, file_len)?;
    let total: u64 = chunks.iter().map(|c| c.1).sum();
    let mut rel = Vec::with_capacity(chunks.len());
    let mut c = 0u64;
    for (_, l) in &chunks {
        rel.push(c);
        c += l;
    }

    // tkhd: enabled + in movie, no alternate group (it is the only track now); duration for the mvhd
    let mut tkhd = t.tkhd.to_vec();
    let (alt, dur_off, wide_dur) = if tkhd[0] == 1 { (46, 28, true) } else { (34, 20, false) };
    if tkhd.len() < alt + 2 || tkhd.len() < dur_off + if wide_dur { 8 } else { 4 } {
        return Err(err("short tkhd"));
    }
    tkhd[1..4].copy_from_slice(&[0, 0, 3]);
    tkhd[alt..alt + 2].copy_from_slice(&[0, 0]);
    let tk_dur: u64 = if wide_dur { u64::from_be_bytes(tkhd[dur_off..dur_off + 8].try_into().unwrap()) } else { u32::from_be_bytes(tkhd[dur_off..dur_off + 4].try_into().unwrap()) as u64 };
    // mvhd: the source's, with this track's duration and next_track_ID
    let mut mvhd = find(&moov, b"mvhd").ok_or_else(|| err("no mvhd"))?.payload.to_vec();
    let (mdur, min) = if mvhd.first() == Some(&1) { (24, 112) } else { (16, 100) };
    if mvhd.len() < min {
        return Err(err("short mvhd"));
    }
    if tk_dur > 0 {
        if mdur == 24 {
            mvhd[24..32].copy_from_slice(&tk_dur.to_be_bytes());
        } else {
            mvhd[16..20].copy_from_slice(&(tk_dur.min(u32::MAX as u64) as u32).to_be_bytes());
        }
    }
    let l = mvhd.len();
    mvhd[l - 4..].copy_from_slice(&t.id.saturating_add(1).to_be_bytes());

    // the mdia, with the chunk offsets rebuilt for the new layout
    let build = |wide: bool, base: u64| -> Vec<u8> {
        let mut st: Vec<Vec<u8>> = Vec::new();
        for b in &stbl {
            if &b.typ == b"stco" || &b.typ == b"co64" {
                st.push(stco_box(&rel, base, wide));
            } else {
                st.push(bx(&b.typ, &[b.payload]));
            }
        }
        let stbl_b = bx(b"stbl", &st.iter().map(|v| v.as_slice()).collect::<Vec<_>>());
        let minf: Vec<Vec<u8>> = t.minf.iter().map(|b| if &b.typ == b"stbl" { stbl_b.clone() } else { bx(&b.typ, &[b.payload]) }).collect();
        let minf_b = bx(b"minf", &minf.iter().map(|v| v.as_slice()).collect::<Vec<_>>());
        let mdia = bx(b"mdia", &[&bx(b"mdhd", &[t.mdhd]), &bx(b"hdlr", &[t.hdlr]), &minf_b]);
        let edts = t.edts.map(|e| bx(b"edts", &[e])).unwrap_or_default();
        let trak = bx(b"trak", &[&bx(b"tkhd", &[&tkhd]), &edts, &mdia]);
        bx(b"moov", &[&bx(b"mvhd", &[&mvhd]), &trak])
    };
    let mut ftyp = W::default();
    ftyp.bytes(b"M4A ").u32(512).bytes(b"M4A ").bytes(b"mp42").bytes(b"isom");
    let ftyp = bx(b"ftyp", &[&ftyp.0]);
    let big_hdr = total + 8 > u32::MAX as u64;
    let mdat_hdr = if big_hdr { 16u64 } else { 8 };
    let mut wide = false;
    let moov_out = loop {
        let m = build(wide, 0);
        let base = ftyp.len() as u64 + m.len() as u64 + mdat_hdr;
        if !wide && base + total > u32::MAX as u64 {
            wide = true;
            continue;
        }
        break build(wide, base);
    };

    let mut w = BufWriter::with_capacity(1 << 20, File::create(dest)?);
    w.write_all(&ftyp)?;
    w.write_all(&moov_out)?;
    if big_hdr {
        w.write_all(&1u32.to_be_bytes())?;
        w.write_all(b"mdat")?;
        w.write_all(&(total + 16).to_be_bytes())?;
    } else {
        w.write_all(&((total + 8) as u32).to_be_bytes())?;
        w.write_all(b"mdat")?;
    }
    let mut buf = vec![0u8; 1 << 20];
    for (off, len) in chunks {
        f.seek(SeekFrom::Start(off))?;
        let mut left = len;
        while left > 0 {
            let k = left.min(buf.len() as u64) as usize;
            f.read_exact(&mut buf[..k]).map_err(|_| err("source file shorter than its sample tables say"))?;
            w.write_all(&buf[..k])?;
            left -= k as u64;
        }
    }
    w.flush()?;
    w.get_ref().sync_all()
}

/// Fewer packets than this (about 1 s) say nothing about a track.
const MIN_PACKETS_FOR_SILENCE: u64 = 50;

/// Silence rule, calibrated on real recordings (see the docs): the recorder's AAC encoder runs at a constant bitrate, and
/// a track with no signal at all (its noise floor, max volume -91 dB) comes out as packets of 426 or 427 bytes, every
/// one of them. Any real sound, even a -84 dB blip of 3 packets, makes some packets a different size. So a track is
/// silent only when every packet has (almost) the same size. A false "has sound" is harmless, a false "silent" is not.
fn sizes_silent(count: u64, min: u32, max: u32) -> bool {
    count >= MIN_PACKETS_FOR_SILENCE && max - min <= 1
}

/// Per audio track in file order: true = the track has sound, false = silent for the whole recording (see
/// `sizes_silent`). Decided from the moov's sample-size table alone (milliseconds, no decoding, no sample data read).
/// Fragmented files are Unsupported; any other trouble is an Err (callers treat that as "has sound").
pub fn audio_track_activity(path: &Path) -> io::Result<Vec<bool>> {
    let (moov_b, frag) = read_moov(&mut File::open(path)?)?;
    if frag {
        return Err(unsupported("fragmented MP4"));
    }
    let moov = children(&moov_b)?;
    let mut out = Vec::new();
    for t in audio_traks(&moov)? {
        let stbl = children(find(&t.minf, b"stbl").ok_or_else(|| err("trak without stbl"))?.payload)?;
        let mut r = Rd::new(find(&stbl, b"stsz").ok_or_else(|| err("no stsz box"))?.payload);
        r.skip(4)?;
        let fixed = r.u32()?;
        let count = r.u32()? as u64;
        if fixed != 0 {
            out.push(!sizes_silent(count, fixed, fixed));
            continue;
        }
        if ((r.rest().len() / 4) as u64) < count {
            return Err(err("stsz shorter than its count"));
        }
        let (mut min, mut max) = (u32::MAX, 0u32);
        for _ in 0..count {
            let v = r.u32()?;
            min = min.min(v);
            max = max.max(v);
        }
        out.push(!sizes_silent(count, min.min(max), max));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use std::path::PathBuf;
    use std::process::Command;

    const FRAME: i64 = 1500;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rift-demux-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn have(tool: &str) -> bool {
        Command::new(tool).arg("-version").output().is_ok()
    }

    fn run(cmd: &str, args: &[&str]) -> String {
        let o = Command::new(cmd).args(args).output().unwrap();
        assert!(o.status.success(), "{cmd} {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    fn adts_frames(raw: &[u8]) -> Vec<Vec<u8>> {
        let (mut out, mut p) = (Vec::new(), 0);
        while p + 7 <= raw.len() {
            let len = (((raw[p + 3] & 3) as usize) << 11) | ((raw[p + 4] as usize) << 3) | (raw[p + 5] as usize >> 5);
            let hdr = if raw[p + 1] & 1 == 0 { 9 } else { 7 };
            out.push(raw[p + hdr..p + len].to_vec());
            p += len;
        }
        out
    }

    /// 1 video + `n_audio` audio tracks; track k carries the AAC frames rotated by 7k so tracks differ.
    fn build(path: &Path, n_audio: usize, finish: bool) -> Option<PathBuf> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let raw = std::fs::read(dir.join("test.h264")).unwrap();
        let pts: Vec<i64> = std::fs::read_to_string(dir.join("test.pts")).unwrap().lines().map(|l| l.trim().parse::<i64>().unwrap() / 256).collect();
        let mut starts = Vec::new();
        let mut i = 0;
        while i + 4 < raw.len() {
            if raw[i] == 0 && raw[i + 1] == 0 && raw[i + 2] == 1 && raw[i + 3] & 0x1f == 9 {
                starts.push(if i > 0 && raw[i - 1] == 0 { i - 1 } else { i });
                i += 4;
            } else {
                i += 1;
            }
        }
        starts.push(raw.len());
        let aus: Vec<&[u8]> = starts.windows(2).map(|w| &raw[w[0]..w[1]]).collect();
        let aac = adts_frames(&std::fs::read(dir.join("test.aac")).unwrap());
        let (sps, pps) = annexb::param_sets(aus[0]);
        let mut tracks = vec![TrackConfig {
            name: "Video".into(),
            priming: 0,
            timescale: 90000,
            kind: TrackKind::Video(VideoConfig { width: 640, height: 360, sps: sps[0].clone(), pps: pps[0].clone(), colr: None }),
        }];
        for k in 0..n_audio {
            tracks.push(TrackConfig { name: format!("A{k}"), priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &[0x11, 0x90], 160000) }) });
        }
        let mut m = Muxer::create(path, &tracks).unwrap();
        let mut ai = 0usize;
        for (n, au) in aus.iter().enumerate() {
            while ai < aac.len() && (ai as i64 * 1024) * 90000 / 48000 <= n as i64 * FRAME {
                for k in 0..n_audio {
                    let data = aac[(ai + 7 * k) % aac.len()].clone();
                    m.write(1 + k, Packet { pts: ai as i64 * 1024 - 1024, dts: ai as i64 * 1024, duration: 1024, keyframe: true, data }).unwrap();
                }
                ai += 1;
            }
            m.write(0, Packet { pts: pts[n] * FRAME, dts: n as i64 * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(au), data: annexb::to_avcc(au) }).unwrap();
        }
        if finish {
            Some(m.finish().unwrap())
        } else {
            None
        }
    }

    fn framemd5(p: &Path, map: Option<&str>) -> String {
        let mut a = vec!["-v", "error", "-copyts", "-i", p.to_str().unwrap()]; // -copyts: compare container timestamps, not the CLI's per-file start_time shift
        if let Some(m) = map {
            a.extend(["-map", m]);
        }
        a.extend(["-c", "copy", "-f", "framemd5", "-"]);
        // drop the header comments (they hold the file name)
        run("ffmpeg", &a).lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n")
    }

    fn check_all(src: &Path, count: usize, d: &Path) {
        assert_eq!(audio_track_count(src).unwrap(), count);
        for k in 1..=count {
            let out = d.join(format!("t{k}.m4a"));
            extract_audio_track(src, k, &out).unwrap();
            let want = framemd5(src, Some(&format!("0:a:{}", k - 1)));
            assert!(!want.is_empty());
            assert_eq!(framemd5(&out, None), want, "track {k}: packets/timestamps differ");
            let pr = run("ffprobe", &["-v", "error", "-show_entries", "stream=codec_name,codec_type", "-of", "csv=p=0", out.to_str().unwrap()]);
            assert_eq!(pr.trim(), "aac,audio", "track {k}");
            // moov before mdat
            let b = std::fs::read(&out).unwrap();
            let pos = |t: &[u8]| b.windows(4).position(|w| w == t).unwrap();
            assert!(pos(b"ftyp") < pos(b"moov") && pos(b"moov") < pos(b"mdat"));
            assert_eq!(&b[8..12], b"M4A ");
            println!("track {k}: {} bytes, framemd5 identical ({} lines)", b.len(), want.lines().count());
        }
        assert!(extract_audio_track(src, 0, &d.join("x.m4a")).is_err());
        assert!(extract_audio_track(src, count + 1, &d.join("x.m4a")).is_err());
    }

    #[test]
    fn extracts_every_audio_track_bit_exact() {
        if !have("ffmpeg") {
            eprintln!("ffmpeg missing: skipping");
            return;
        }
        let d = tmpdir("final");
        let src = build(&d.join("a.mp4.part"), 4, true).unwrap();
        check_all(&src, 4, &d);
        let want = run("ffprobe", &["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", src.to_str().unwrap()]).trim().parse::<f64>().unwrap();
        let got = duration_secs(&src).unwrap();
        println!("duration mvhd {got} ffprobe {want}");
        assert!((got - want).abs() < 0.1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn moov_at_the_end_and_64bit_box() {
        if !have("ffmpeg") {
            return;
        }
        let d = tmpdir("tail");
        let src = build(&d.join("a.mp4.part"), 4, true).unwrap();
        let end = d.join("end.mp4");
        run("ffmpeg", &["-v", "error", "-y", "-i", src.to_str().unwrap(), "-map", "0", "-c", "copy", end.to_str().unwrap()]);
        let b = std::fs::read(&end).unwrap();
        let pos = |t: &[u8]| b.windows(4).position(|w| w == t).unwrap();
        assert!(pos(b"mdat") < pos(b"moov"), "ffmpeg did not put moov last");
        // a trailing free box with a 64-bit size
        let mut big = b.clone();
        big.extend_from_slice(&1u32.to_be_bytes());
        big.extend_from_slice(b"free");
        big.extend_from_slice(&24u64.to_be_bytes());
        big.extend_from_slice(&[0u8; 8]);
        let bigp = d.join("big.mp4");
        std::fs::write(&bigp, &big).unwrap();
        let ex = d.join("ex");
        std::fs::create_dir_all(&ex).unwrap();
        check_all(&end, 4, &ex);
        check_all(&bigp, 4, &ex);
        assert!(duration_secs(&end).unwrap() > 1.0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fragmented_part_is_unsupported() {
        let d = tmpdir("frag");
        let part = d.join("f.mp4.part");
        build(&part, 2, false); // dropped: .part with fragments
        assert_eq!(audio_track_count(&part).unwrap_err().kind(), io::ErrorKind::Unsupported);
        assert_eq!(extract_audio_track(&part, 1, &d.join("o.m4a")).unwrap_err().kind(), io::ErrorKind::Unsupported);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn truncated_and_garbage_input_errors_without_panic() {
        let d = tmpdir("trunc");
        let src = build(&d.join("a.mp4.part"), 2, true).unwrap();
        let b = std::fs::read(&src).unwrap();
        let t = d.join("t.mp4");
        let o = d.join("o.m4a");
        // moov first: cutting inside the sample data is caught by the chunk check
        std::fs::write(&t, &b[..b.len() / 2]).unwrap();
        assert!(extract_audio_track(&t, 1, &o).is_err());
        let mdat_at = b.windows(4).position(|w| w == b"mdat").unwrap();
        // many cut points, none may panic or hang; a cut inside the moov always errors (a cut after this track's last chunk may still succeed)
        for cut in (0..b.len()).step_by(997).chain([0, 1, 7, 8, 15, 16, 40]) {
            std::fs::write(&t, &b[..cut]).unwrap();
            let _ = audio_track_count(&t);
            let _ = duration_secs(&t);
            let r = extract_audio_track(&t, 1, &o);
            if cut < mdat_at + 8 {
                assert!(r.is_err(), "cut {cut} inside the header/moov must fail");
            }
        }
        // garbage bytes
        std::fs::write(&t, vec![0xA5u8; 5000]).unwrap();
        assert!(audio_track_count(&t).is_err() && extract_audio_track(&t, 1, &o).is_err());
        std::fs::write(&t, b"").unwrap();
        assert!(audio_track_count(&t).is_err());
        assert!(audio_track_count(&d.join("missing.mp4")).is_err());
        // corrupted box sizes inside the moov (flip bytes through the first 2 KB)
        for i in (0..2000.min(b.len())).step_by(3) {
            let mut c = b.clone();
            c[i] ^= 0xFF;
            std::fs::write(&t, &c).unwrap();
            let _ = audio_track_count(&t);
            let _ = extract_audio_track(&t, 2, &o);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn chunk_map_handles_fixed_sizes_co64_and_bad_tables() {
        let stsz = fbx(b"stsz", 0, 0, &[&100u32.to_be_bytes(), &6u32.to_be_bytes()]);
        let mut w = W::default();
        w.u32(2).u32(1).u32(4).u32(1).u32(2).u32(2).u32(1); // chunks 1: 4 samples, from chunk 2: 2 samples
        let stsc = fbx(b"stsc", 0, 0, &[&w.0]);
        let co = fbx(b"co64", 0, 0, &[&2u32.to_be_bytes(), &8u64.to_be_bytes(), &5000u64.to_be_bytes()]);
        let mk = |a: &[Vec<u8>]| {
            let all: Vec<u8> = a.concat();
            all
        };
        let raw = mk(&[stsz.clone(), stsc.clone(), co.clone()]);
        let kids = children(&raw).unwrap();
        assert_eq!(chunk_map(&kids, 6000).unwrap(), vec![(8, 400), (5000, 200)]);
        assert!(chunk_map(&kids, 5100).is_err(), "past the end of the file");
        let w1 = stco_box(&[0, 400], 1 << 33, true);
        assert_eq!(&w1[4..8], b"co64");
        let w2 = stco_box(&[0, 400], 100, false);
        assert_eq!(&w2[4..8], b"stco");
        // sample count 0 (fragmented-style tables)
        let empty = fbx(b"stsz", 0, 0, &[&0u32.to_be_bytes(), &0u32.to_be_bytes()]);
        let raw = mk(&[empty, stsc, co]);
        let kids = children(&raw).unwrap();
        assert_eq!(chunk_map(&kids, 6000).unwrap_err().kind(), io::ErrorKind::Unsupported);
    }

    /// Manual check on real recordings (run with `-- --ignored --nocapture`): reads `<temp>/rr-demux-job.txt` (line 1 =
    /// source MP4, line 2 = output folder), extracts every audio track there and prints the time of each.
    #[test]
    #[ignore]
    fn real_file_extract_all_tracks() {
        let Ok(job) = std::fs::read_to_string(std::env::temp_dir().join("rr-demux-job.txt")) else { return };
        let mut l = job.lines();
        let (src, out) = (PathBuf::from(l.next().unwrap().trim()), PathBuf::from(l.next().unwrap().trim()));
        std::fs::create_dir_all(&out).unwrap();
        let t = std::time::Instant::now();
        let n = audio_track_count(&src).unwrap();
        println!("REAL count {n} in {:.3} s, duration {:?}", t.elapsed().as_secs_f64(), duration_secs(&src));
        for k in 1..=n {
            let t = std::time::Instant::now();
            extract_audio_track(&src, k, &out.join(format!("t{k}.m4a"))).unwrap();
            println!("REAL track {k} extracted in {:.2} s", t.elapsed().as_secs_f64());
        }
    }

    #[test]
    fn silent_rule_on_calibrated_sizes() {
        assert!(sizes_silent(100_000, 426, 427)); // the recorder's noise floor
        assert!(sizes_silent(100, 6, 6));
        assert!(!sizes_silent(100_000, 426, 429)); // one bigger packet = sound
        assert!(!sizes_silent(100_000, 10, 573)); // real, measured: max volume -6 dB
        assert!(!sizes_silent(3, 427, 427)); // too short to say
    }

    /// A track of constant-size packets is silent, one with a short beep (some packets of other sizes) is not.
    #[test]
    fn activity_marks_silent_and_beeping_tracks() {
        let d = tmpdir("activity");
        let asc = [0x11u8, 0x90];
        let tr = |n: &str| TrackConfig { name: n.into(), priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &asc, 160000) }) };
        let part = d.join("s.mp4.part");
        let mut m = Muxer::create(&part, &[tr("Mix"), tr("Silent"), tr("Beep"), tr("Tiny")]).unwrap();
        for i in 0..400i64 {
            let sz = |t: usize| match t {
                0 => 300 + (i as usize * 37) % 200,
                1 => 426 + (i as usize % 2),
                2 if (200..204).contains(&i) => 500 + i as usize % 7,
                2 => 426 + (i as usize % 2),
                _ => 6,
            };
            for t in 0..4 {
                m.write(t, Packet { pts: i * 1024 - 1024, dts: i * 1024, duration: 1024, keyframe: true, data: vec![t as u8; sz(t)] }).unwrap();
            }
        }
        let f = m.finish().unwrap();
        assert_eq!(audio_track_activity(&f).unwrap(), vec![true, false, true, false]);
        // fragmented / garbage: Err, never a verdict
        let part2 = d.join("p.mp4.part");
        let mut m = Muxer::create(&part2, &[tr("Mix")]).unwrap();
        for i in 0..200i64 {
            m.write(0, Packet { pts: i * 1024 - 1024, dts: i * 1024, duration: 1024, keyframe: true, data: vec![1; 100] }).unwrap();
        }
        drop(m);
        assert_eq!(audio_track_activity(&part2).unwrap_err().kind(), io::ErrorKind::Unsupported);
        std::fs::write(d.join("g.mp4"), vec![7u8; 300]).unwrap();
        assert!(audio_track_activity(&d.join("g.mp4")).is_err());
        let b = std::fs::read(&f).unwrap();
        for cut in (0..b.len()).step_by(499) {
            std::fs::write(d.join("c.mp4"), &b[..cut]).unwrap();
            let _ = audio_track_activity(&d.join("c.mp4"));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Manual check (`-- --ignored --nocapture`): `<temp>/rr-demux-job.txt` line 1 = MP4; prints the verdict per track.
    #[test]
    #[ignore]
    fn real_file_activity() {
        let Ok(job) = std::fs::read_to_string(std::env::temp_dir().join("rr-demux-job.txt")) else { return };
        let src = PathBuf::from(job.lines().next().unwrap().trim());
        let t = std::time::Instant::now();
        let a = audio_track_activity(&src).unwrap();
        println!("REAL activity {a:?} in {:.4} s", t.elapsed().as_secs_f64());
    }
}
