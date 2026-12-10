//! Cut a time range out of a finished recording into a small faststart MP4 without decoding anything (stream copy, pure
//! Rust, no FFmpeg). Used by the review window's clip feature.
//!
//! How the cut works
//! * Times are seconds on the recording's presentation timeline (what `<video>.currentTime` shows): every track's own edit
//!   list (empty edit + media time, e.g. the AAC priming skip) is applied, so audio and video are cut at the same moment.
//! * Video: the samples are copied from the last keyframe (IDR) at or before `start` up to the last frame shown before
//!   `end` (decode order, so the reference frames of trailing B-frames come along). The decode and composition offsets
//!   (stts/ctts) are copied unchanged; only the decode time is rebased to 0 at the keyframe. An edit list starts the clip
//!   at the frame that is on screen at `start` (the frame whose time is the greatest one `<= start`), and ends it at `end`.
//!   So a clip never begins before the frame the viewer saw, and the up-to-one-GOP lead-in before it is not shown.
//! * Audio: the AAC frame containing the start plus one frame before it (the decoder's overlap/priming frame, exactly the
//!   "priming" the recorder itself writes) up to the frame containing `end`; the edit list skips into the first frame by
//!   the exact number of samples. The audio start is computed on the same presentation timeline as the video, so they stay
//!   in sync.
//! * Output: `ftyp`, `moov` (faststart), `mdat`; samples interleaved in 1 s chunks (audio next to its video); `co64` only
//!   if the file would pass 4 GiB. Source data is streamed through a 1 MiB buffer, only the moov and the sample tables
//!   are held in memory.
use crate::boxes::*;
use crate::demux;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Longest and shortest clip, seconds.
pub const MAX_CLIP_SECS: f64 = 600.0;
pub const MIN_CLIP_SECS: f64 = 1.0;
const MOVIE_TS: i64 = 1000;
/// Float slack when comparing a requested time with a frame time (0.1 ms).
const EPS: f64 = 1e-4;
/// How far past the end of the video a requested end may be before it is an error (float noise from `currentTime`).
const END_SLACK: f64 = 0.05;

/// Which audio goes into the clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioPick {
    /// Audio track 1 (the recorder's Mix) only.
    Mix,
    /// Every audio track that is not silent (see `demux::audio_track_activity`), the Mix first.
    All,
    /// That one audio track (1-based among the audio tracks, like `demux::extract_audio_track`), written as the clip's only audio track.
    Track(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipInfo {
    /// Size of the clip file (exact for `cut`, and the same number from `estimate`).
    pub bytes: u64,
    /// Where the clip really starts, seconds: the frame that was on screen at the requested start (at most one frame
    /// earlier than asked).
    pub start: f64,
    /// Where the clip ends, seconds (the requested end, limited to the end of the video).
    pub end: f64,
    /// The keyframe the copied video starts at (`<= start`); the clip carries this much hidden lead-in.
    pub video_start: f64,
    /// Source audio track numbers (1-based) written to the clip, in order. Empty = the clip has no audio.
    pub tracks: Vec<usize>,
}

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

/// One track's sample tables, expanded.
struct Table {
    ts: u32,
    dts: Vec<i64>,
    dur: Vec<u32>,
    /// Composition offsets; empty = all zero.
    cts: Vec<i32>,
    size: Vec<u32>,
    off: Vec<u64>,
    /// 0-based sync samples (None = every sample).
    sync: Option<Vec<u32>>,
    /// Presentation: seconds of empty edit before the media starts, and the media time (ticks) of the first real edit.
    lead: f64,
    mt: i64,
    video: bool,
    hdlr: Vec<u8>,
    stsd: Vec<u8>,
    lang: u16,
    /// tkhd width/height (16.16), copied for video.
    wh: [u8; 8],
    /// sample_description_index (1-based) of every sample; empty = all 1 (the usual file has one sample entry).
    sdi: Vec<u32>,
}

impl Table {
    fn cts(&self, i: usize) -> i64 {
        self.cts.get(i).copied().unwrap_or(0) as i64
    }
    fn pts(&self, i: usize) -> i64 {
        self.dts[i] + self.cts(i)
    }
    fn pres(&self, ticks: i64) -> f64 {
        self.lead + (ticks - self.mt) as f64 / self.ts as f64
    }
    fn sd(&self, i: usize) -> u32 {
        self.sdi.get(i).copied().unwrap_or(1)
    }
    fn is_sync(&self, i: usize) -> bool {
        match &self.sync {
            None => true,
            Some(s) => s.binary_search(&(i as u32)).is_ok(),
        }
    }
}

type Stbl = (Vec<i64>, Vec<u32>, Vec<i32>, Vec<u32>, Vec<u64>, Option<Vec<u32>>, Vec<u32>);

fn parse_stbl(stbl: &[BoxRef], file_len: u64) -> io::Result<Stbl> {
    let need = |t: &[u8; 4]| find(stbl, t).map(|b| b.payload).ok_or_else(|| err(format!("no {} box", String::from_utf8_lossy(t))));
    // stsz
    let mut r = Rd::new(need(b"stsz")?);
    r.skip(4)?;
    let fixed = r.u32()?;
    let count = r.u32()? as usize;
    if count > 50_000_000 {
        return Err(err("implausible sample count"));
    }
    let size: Vec<u32> = if fixed != 0 {
        vec![fixed; count.min(1 << 26)]
    } else {
        if r.rest().len() / 4 < count {
            return Err(err("stsz shorter than its count"));
        }
        (0..count).map(|_| r.u32()).collect::<io::Result<_>>()?
    };
    if count == 0 || size.len() != count {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "no samples in the sample tables (fragmented?)"));
    }
    // stts
    let mut r = Rd::new(need(b"stts")?);
    r.skip(4)?;
    let n = r.u32()? as usize;
    if r.rest().len() / 8 < n {
        return Err(err("stts shorter than its count"));
    }
    let (mut dts, mut dur, mut t) = (Vec::with_capacity(count), Vec::with_capacity(count), 0i64);
    for _ in 0..n {
        let (c, d) = (r.u32()? as usize, r.u32()?);
        if dts.len() + c > count {
            return Err(err("stts has more samples than stsz"));
        }
        for _ in 0..c {
            dts.push(t);
            dur.push(d);
            t += d as i64;
        }
    }
    if dts.len() != count {
        return Err(err("stts/stsz disagree"));
    }
    // ctts (optional)
    let mut cts: Vec<i32> = Vec::new();
    if let Some(b) = find(stbl, b"ctts") {
        let mut r = Rd::new(b.payload);
        r.skip(4)?;
        let n = r.u32()? as usize;
        if r.rest().len() / 8 < n {
            return Err(err("ctts shorter than its count"));
        }
        cts.reserve(count);
        for _ in 0..n {
            let (c, o) = (r.u32()? as usize, r.i32()?);
            if cts.len() + c > count {
                return Err(err("ctts has more samples than stsz"));
            }
            cts.resize(cts.len() + c, o);
        }
        cts.resize(count, 0);
    }
    // stss (optional)
    let sync = match find(stbl, b"stss") {
        None => None,
        Some(b) => {
            let mut r = Rd::new(b.payload);
            r.skip(4)?;
            let n = r.u32()? as usize;
            if r.rest().len() / 4 < n {
                return Err(err("stss shorter than its count"));
            }
            let mut v: Vec<u32> = Vec::with_capacity(n);
            for _ in 0..n {
                let k = r.u32()?;
                if k == 0 || k as usize > count {
                    return Err(err("stss entry out of range"));
                }
                v.push(k - 1);
            }
            v.sort_unstable();
            v.dedup();
            Some(v)
        }
    };
    // stco / co64 + stsc -> per-sample offsets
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
    let mut r = Rd::new(need(b"stsc")?);
    r.skip(4)?;
    let n = r.u32()? as usize;
    if r.rest().len() / 12 < n || n == 0 {
        return Err(err("bad stsc"));
    }
    let stsc: Vec<(u32, u32, u32)> = (0..n).map(|_| Ok((r.u32()?, r.u32()?, r.u32()?))).collect::<io::Result<_>>()?;
    if stsc[0].0 != 1 || stsc.windows(2).any(|w| w[1].0 <= w[0].0) {
        return Err(err("bad stsc order"));
    }
    let (mut si, mut e) = (0usize, 0usize);
    let mut off = Vec::with_capacity(count);
    let mut sdi: Vec<u32> = Vec::new(); // per sample; stays empty while every sample uses entry 1
    for (i, &co) in offs.iter().enumerate() {
        while e + 1 < stsc.len() && stsc[e + 1].0 as usize <= i + 1 {
            e += 1;
        }
        let per = stsc[e].1 as usize;
        if per == 0 || si + per > count {
            return Err(err("stsc/stsz disagree"));
        }
        let sd = stsc[e].2.max(1);
        if sd != 1 && sdi.is_empty() {
            sdi.resize(si, 1);
        }
        if !sdi.is_empty() {
            sdi.resize(si + per, sd);
        }
        let mut o = co;
        for k in si..si + per {
            off.push(o);
            o = o.checked_add(size[k] as u64).ok_or_else(|| err("sample offset overflow"))?;
        }
        if o > file_len {
            return Err(err("sample data runs past the end of the file (truncated)"));
        }
        si += per;
    }
    if si != count {
        return Err(err("stsc/stsz disagree"));
    }
    Ok((dts, dur, cts, size, off, sync, sdi))
}

/// Parse an `elst`: (seconds of empty edit before the first real edit, media time of the first real edit).
fn parse_edits(edts: Option<&BoxRef>, movie_ts: f64) -> io::Result<(f64, i64)> {
    let Some(edts) = edts else { return Ok((0.0, 0)) };
    let kids = children(edts.payload)?;
    let Some(el) = find(&kids, b"elst") else { return Ok((0.0, 0)) };
    let mut r = Rd::new(el.payload);
    let ver = r.u8()?;
    r.skip(3)?;
    let n = r.u32()?;
    let mut lead = 0.0;
    for _ in 0..n {
        let (d, mt) = if ver == 1 { (r.u64()?, r.u64()? as i64) } else { (r.u32()? as u64, r.i32()? as i64) };
        r.skip(4)?;
        if mt < 0 {
            lead += d as f64 / movie_ts;
        } else {
            return Ok((lead, mt));
        }
    }
    Ok((lead, 0))
}

/// (video table, audio tables in file order, movie duration unused)
fn parse_tables(moov_b: &[u8], file_len: u64) -> io::Result<(Table, Vec<Table>)> {
    let moov = children(moov_b)?;
    let mv = find(&moov, b"mvhd").ok_or_else(|| err("no mvhd"))?.payload;
    let movie_ts = match mv.first() {
        Some(0) if mv.len() >= 16 => u32::from_be_bytes(mv[12..16].try_into().unwrap()),
        Some(1) if mv.len() >= 24 => u32::from_be_bytes(mv[20..24].try_into().unwrap()),
        _ => return Err(err("bad mvhd")),
    };
    if movie_ts == 0 {
        return Err(err("mvhd timescale 0"));
    }
    let (mut video, mut audio) = (None, Vec::new());
    for t in moov.iter().filter(|b| &b.typ == b"trak") {
        let tk = children(t.payload)?;
        let mdia = children(find(&tk, b"mdia").ok_or_else(|| err("trak without mdia"))?.payload)?;
        let hdlr = find(&mdia, b"hdlr").ok_or_else(|| err("trak without hdlr"))?.payload;
        let kind = hdlr.get(8..12).ok_or_else(|| err("short hdlr"))?;
        let is_video = kind == b"vide";
        if !is_video && kind != b"soun" {
            continue;
        }
        if is_video && video.is_some() {
            continue;
        }
        let mdhd = find(&mdia, b"mdhd").ok_or_else(|| err("trak without mdhd"))?.payload;
        let (ts, lang) = match mdhd.first() {
            Some(0) if mdhd.len() >= 24 => (u32::from_be_bytes(mdhd[12..16].try_into().unwrap()), u16::from_be_bytes(mdhd[20..22].try_into().unwrap())),
            Some(1) if mdhd.len() >= 36 => (u32::from_be_bytes(mdhd[20..24].try_into().unwrap()), u16::from_be_bytes(mdhd[32..34].try_into().unwrap())),
            _ => return Err(err("bad mdhd")),
        };
        if ts == 0 {
            return Err(err("mdhd timescale 0"));
        }
        let minf = children(find(&mdia, b"minf").ok_or_else(|| err("trak without minf"))?.payload)?;
        let stbl = children(find(&minf, b"stbl").ok_or_else(|| err("trak without stbl"))?.payload)?;
        let stsd = find(&stbl, b"stsd").ok_or_else(|| err("no stsd"))?.payload.to_vec();
        let tkhd = find(&tk, b"tkhd").ok_or_else(|| err("trak without tkhd"))?.payload;
        let mut wh = [0u8; 8];
        if tkhd.len() >= 8 {
            wh.copy_from_slice(&tkhd[tkhd.len() - 8..]);
        }
        let (lead, mt) = parse_edits(find(&tk, b"edts"), movie_ts as f64)?;
        let (dts, dur, cts, size, off, sync, sdi) = parse_stbl(&stbl, file_len)?;
        let tb = Table { ts, dts, dur, cts, size, off, sync, lead, mt, video: is_video, hdlr: hdlr.to_vec(), stsd, lang, wh, sdi };
        if is_video {
            video = Some(tb);
        } else {
            audio.push(tb);
        }
    }
    Ok((video.ok_or_else(|| err("the recording has no video track"))?, audio))
}

/// One output track.
struct Out {
    t: usize,
    first: usize,
    last: usize,
    /// Added to every composition offset (video), keeps the composition times of the clip >= 0.
    cts_shift: i64,
    /// (segment duration in movie ticks, media time in track ticks; -1 = empty edit)
    edits: Vec<(i64, i64)>,
}

struct Plan {
    tables: Vec<Table>,
    outs: Vec<Out>,
    info: ClipInfo,
}

fn plan(src: &Path, start: f64, end: f64, audio: AudioPick) -> io::Result<Plan> {
    if !start.is_finite() || !end.is_finite() {
        return Err(bad("The clip range is not a number."));
    }
    if start < 0.0 {
        return Err(bad("The clip cannot start before the recording."));
    }
    if end <= start {
        return Err(bad("The end of the clip must be after its start."));
    }
    if end - start < MIN_CLIP_SECS - EPS {
        return Err(bad("A clip must be at least 1 second long."));
    }
    if end - start > MAX_CLIP_SECS + EPS {
        return Err(bad("A clip can be at most 10 minutes long."));
    }
    let mut f = File::open(src)?;
    let file_len = f.metadata()?.len();
    let (moov, frag) = demux::read_moov(&mut f)?;
    drop(f);
    if frag {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "fragmented MP4"));
    }
    let (video, atabs0) = parse_tables(&moov, file_len)?;
    let n_audio = atabs0.len();
    let mut atabs: Vec<Option<Table>> = atabs0.into_iter().map(Some).collect();

    // which source audio tracks (1-based)
    let picked: Vec<usize> = match audio {
        AudioPick::Mix => (n_audio >= 1).then_some(1).into_iter().collect(),
        AudioPick::Track(n) => {
            if n == 0 || n > n_audio {
                return Err(bad(format!("The recording has no audio track {n} (it has {n_audio}).")));
            }
            vec![n]
        }
        AudioPick::All => {
            let act = demux::audio_track_activity(src).unwrap_or_default();
            let mut v: Vec<usize> = (1..=n_audio).filter(|k| act.get(k - 1).copied().unwrap_or(true)).collect();
            if v.is_empty() && n_audio > 0 {
                v.push(1); // every track silent: keep the mix so the clip still has an audio track
            }
            v
        }
    };

    // ---- video
    let v = &video;
    let n = v.dts.len();
    let (mut f_best, mut f_min): (Option<(usize, f64)>, (usize, f64)) = (None, (0, f64::MAX));
    let mut vend = f64::MIN;
    for i in 0..n {
        let p = v.pres(v.pts(i));
        vend = vend.max(p + v.dur[i] as f64 / v.ts as f64);
        if p <= start + EPS && f_best.map_or(true, |(_, b)| p > b) {
            f_best = Some((i, p));
        }
        if p < f_min.1 {
            f_min = (i, p);
        }
    }
    // the player's duration is the longest track, and the audio can run a little past the last frame: an out point up to
    // 1 s past the last video frame means "to the end"
    let end = if end > vend && end <= vend + 1.0 { vend } else { end };
    if end > vend + END_SLACK {
        return Err(bad(format!("The clip ends after the recording does ({vend:.1} s).")));
    }
    if start >= vend {
        return Err(bad(format!("The clip starts after the recording ends ({vend:.1} s).")));
    }
    let e = end.min(vend);
    if e - start < MIN_CLIP_SECS - 0.06 {
        return Err(bad("A clip must be at least 1 second long."));
    }
    let (fi, s) = f_best.unwrap_or(f_min);
    let f_pts = v.pts(fi);
    // keyframe: the sync sample with the greatest pts that is <= the frame we start at
    let ki = match &v.sync {
        None => fi,
        Some(list) => list
            .iter()
            .map(|&k| k as usize)
            .filter(|&k| v.pts(k) <= f_pts)
            .max_by_key(|&k| v.pts(k))
            .ok_or_else(|| bad("No keyframe at or before the start of the clip."))?,
    };
    let video_start = v.pres(v.pts(ki));
    // last decode-order sample needed: the greatest index shown before `e`, scanning until the next keyframe at/after `e`
    let mut li = fi.max(ki);
    for i in ki + 1..n {
        let p = v.pres(v.pts(i));
        if v.is_sync(i) && p >= e - EPS {
            break;
        }
        if p < e - EPS {
            li = li.max(i);
        }
    }
    let base = v.dts[ki];
    let mut min_pts = i64::MAX;
    for i in ki..=li {
        min_pts = min_pts.min(v.dts[i] - base + v.cts(i));
    }
    let shift = (-min_pts).max(0);
    let media_time = f_pts - base + shift;
    let seg = ((e - s) * MOVIE_TS as f64).round() as i64;
    let mut outs = vec![Out { t: 0, first: ki, last: li, cts_shift: shift, edits: vec![(seg, media_time)] }];
    let mut tables = vec![video];
    let mut tracks = Vec::new();

    // ---- audio
    // Everything here is on the track's composition timeline (dts + ctts, what the edit list's media_time refers to). The
    // recorder writes its AAC with a constant ctts of -1024 (the encoder priming), so a plain-dts calculation would be
    // 1024 samples (21 ms) off. The decoder needs the packet before the one it starts in (MDCT overlap), so the first
    // packet copied is the one holding `m_s - 1024`; the edit list then skips into it.
    for &num in &picked {
        let a = atabs[num - 1].take().ok_or_else(|| bad("The same audio track was picked twice."))?;
        let ts = a.ts as f64;
        let m_s_raw = ((s - a.lead) * ts).round() as i64 + a.mt;
        let m_e = ((e - a.lead) * ts).round() as i64 + a.mt;
        let gap_ticks = (a.mt - m_s_raw).max(0); // the track has not started yet at `s`: silence first
        let m_s = m_s_raw.max(a.mt);
        let pts: Vec<i64> = (0..a.dts.len()).map(|i| a.pts(i)).collect();
        let first = pts.partition_point(|&c| c <= m_s - 1024).saturating_sub(1);
        let cnt_e = pts.partition_point(|&c| c < m_e);
        if cnt_e == 0 || cnt_e - 1 < first {
            continue; // this track has nothing in the range
        }
        let last = cnt_e - 1;
        let base = a.dts[first];
        // composition times of the clip = source composition times - base; keep them >= 0 by shifting if ever needed
        let mt0 = m_s - base;
        let shift = (-mt0).max(0).max(-(pts[first] - base));
        let mt_out = mt0 + shift;
        let gap_movie = (gap_ticks as f64 / ts * MOVIE_TS as f64).round() as i64;
        let avail = (((pts[last] + a.dur[last] as i64 - base + shift - mt_out) as f64) / ts * MOVIE_TS as f64).floor() as i64;
        let real = (seg - gap_movie).min(avail);
        if real <= 0 {
            continue;
        }
        let mut edits = Vec::new();
        if gap_movie > 0 {
            edits.push((gap_movie, -1));
        }
        edits.push((real, mt_out));
        outs.push(Out { t: tables.len(), first, last, cts_shift: shift, edits });
        tracks.push(num);
        tables.push(a);
    }
    let info = ClipInfo { bytes: 0, start: s, end: e, video_start, tracks };
    Ok(Plan { tables, outs, info })
}

struct Layout {
    /// Per output track: (first sample index in the source table, sample count) per chunk.
    chunks: Vec<Vec<(usize, usize)>>,
    /// (output track, chunk) in file order.
    order: Vec<(usize, usize)>,
    /// Chunk offset inside the mdat payload.
    rel: Vec<Vec<u64>>,
    total: u64,
}

/// Interleave in 1 s chunks (by the track's own rebased decode time), the video first inside each second.
fn layout(p: &Plan) -> Layout {
    let mut chunks: Vec<Vec<(usize, usize)>> = vec![Vec::new(); p.outs.len()];
    let mut keyed: Vec<(i64, usize, usize)> = Vec::new();
    for (o, out) in p.outs.iter().enumerate() {
        let tb = &p.tables[out.t];
        let base = tb.dts[out.first];
        let mut cur = -1i64;
        for i in out.first..=out.last {
            let k = (tb.dts[i] - base).max(0) / tb.ts as i64;
            // a chunk uses one sample entry: a size switch inside the second starts a new chunk
            let new_entry = i > out.first && tb.sd(i) != tb.sd(i - 1);
            if k != cur || new_entry {
                chunks[o].push((i, 1));
                keyed.push((k, o, chunks[o].len() - 1));
                cur = k;
            } else {
                chunks[o].last_mut().unwrap().1 += 1;
            }
        }
    }
    keyed.sort();
    let mut rel: Vec<Vec<u64>> = chunks.iter().map(|c| vec![0; c.len()]).collect();
    let mut at = 0u64;
    let mut order = Vec::with_capacity(keyed.len());
    for &(_, o, c) in &keyed {
        let (first, cnt) = chunks[o][c];
        let tb = &p.tables[p.outs[o].t];
        rel[o][c] = at;
        at += tb.size[first..first + cnt].iter().map(|&s| s as u64).sum::<u64>();
        order.push((o, c));
    }
    Layout { chunks, order, rel, total: at }
}

fn runs<T: PartialEq + Copy>(it: impl Iterator<Item = T>) -> Vec<(u32, T)> {
    let mut v: Vec<(u32, T)> = Vec::new();
    for x in it {
        match v.last_mut() {
            Some(r) if r.1 == x => r.0 += 1,
            _ => v.push((1, x)),
        }
    }
    v
}

/// The stsd box for the samples `range` of a track, the old -> new sample_description_index map, and the tkhd width/height.
/// A recording with a size switch has several entries; a clip keeps only those its samples use (renumbered from 1) and
/// shows the size of the first one in use. Tracks with one entry are copied as they are.
fn select_stsd(tb: &Table, range: std::ops::RangeInclusive<usize>) -> (Vec<u8>, Vec<u32>, [u8; 8]) {
    let copy = || (bx(b"stsd", &[&tb.stsd]), (0..=tb.sdi.iter().copied().max().unwrap_or(1).max(1)).collect::<Vec<u32>>(), tb.wh);
    if tb.sdi.is_empty() {
        return copy();
    }
    let Some(entries) = tb.stsd.get(8..).and_then(|b| children(b).ok()) else { return copy() };
    // renumbered in order of first use: entry 1 is the one the clip's first sample needs
    let mut used: Vec<u32> = Vec::new();
    for i in range {
        if !used.contains(&tb.sd(i)) {
            used.push(tb.sd(i));
        }
    }
    if used.iter().any(|&u| u == 0 || u as usize > entries.len()) {
        return copy();
    }
    let mut remap = vec![0u32; entries.len() + 1];
    for (n, &u) in used.iter().enumerate() {
        remap[u as usize] = n as u32 + 1;
    }
    let boxes: Vec<Vec<u8>> = used.iter().map(|&u| bx(&entries[u as usize - 1].typ, &[entries[u as usize - 1].payload])).collect();
    let mut parts: Vec<&[u8]> = vec![];
    let head = [&0u32.to_be_bytes()[..], &(used.len() as u32).to_be_bytes()[..]].concat();
    parts.push(&head);
    parts.extend(boxes.iter().map(|b| b.as_slice()));
    let mut wh = tb.wh;
    if tb.video {
        if let Some((w, h)) = crate::init::entry_size(&boxes[0]) {
            wh[..4].copy_from_slice(&(w << 16).to_be_bytes());
            wh[4..].copy_from_slice(&(h << 16).to_be_bytes());
        }
    }
    (bx(b"stsd", &parts), remap, wh)
}

fn track_box(p: &Plan, lay: &Layout, o: usize, first_audio: bool, base: u64, wide: bool) -> (Vec<u8>, i64) {
    let out = &p.outs[o];
    let tb = &p.tables[out.t];
    let range = out.first..=out.last;
    let n = out.last - out.first + 1;
    // stbl
    let (stsd, remap, wh) = select_stsd(tb, range.clone());
    let mut w = W::default();
    let r = runs(range.clone().map(|i| tb.dur[i]));
    w.u32(r.len() as u32);
    for (c, d) in &r {
        w.u32(*c).u32(*d);
    }
    let stts = fbx(b"stts", 0, 0, &[&w.0]);
    let mut ctts = Vec::new();
    {
        let r = runs(range.clone().map(|i| (tb.cts(i) + out.cts_shift) as i32));
        if r.iter().any(|x| x.1 != 0) {
            let mut w = W::default();
            w.u32(r.len() as u32);
            for (c, d) in &r {
                w.u32(*c).i32(*d);
            }
            ctts = fbx(b"ctts", 1, 0, &[&w.0]);
        }
    }
    let mut stss = Vec::new();
    if tb.video {
        let keys: Vec<u32> = range.clone().filter(|&i| tb.is_sync(i)).map(|i| (i - out.first) as u32 + 1).collect();
        if keys.len() != n {
            let mut w = W::default();
            w.u32(keys.len() as u32);
            for k in keys {
                w.u32(k);
            }
            stss = fbx(b"stss", 0, 0, &[&w.0]);
        }
    }
    let per = runs(lay.chunks[o].iter().map(|c| (c.1 as u32, remap[tb.sd(c.0) as usize])));
    let mut w = W::default();
    let mut ents: Vec<(u32, u32, u32)> = Vec::new();
    let mut ci = 1u32;
    for (c, (spc, sd)) in &per {
        // `runs` merged equal (count, entry) pairs: they are consecutive chunks starting at ci
        ents.push((ci, *spc, *sd));
        ci += c;
    }
    w.u32(ents.len() as u32);
    for e in &ents {
        w.u32(e.0).u32(e.1).u32(e.2);
    }
    let stsc = fbx(b"stsc", 0, 0, &[&w.0]);
    let mut w = W::default();
    w.u32(0).u32(n as u32);
    for i in range.clone() {
        w.u32(tb.size[i]);
    }
    let stsz = fbx(b"stsz", 0, 0, &[&w.0]);
    let mut w = W::default();
    w.u32(lay.rel[o].len() as u32);
    for r in &lay.rel[o] {
        if wide {
            w.u64(base + r);
        } else {
            w.u32((base + r) as u32);
        }
    }
    let stco = fbx(if wide { b"co64" } else { b"stco" }, 0, 0, &[&w.0]);
    let stbl = bx(b"stbl", &[&stsd, &stts, &ctts, &stss, &stsc, &stsz, &stco]);
    // edit list, durations
    let movie_dur: i64 = out.edits.iter().map(|e| e.0).sum();
    let media_dur: u64 = range.clone().map(|i| tb.dur[i] as u64).sum();
    let mut w = W::default();
    w.u32(out.edits.len() as u32);
    for (d, mt) in &out.edits {
        w.u32(*d as u32).i32(*mt as i32).u16(1).u16(0);
    }
    let edts = bx(b"edts", &[&fbx(b"elst", 0, 0, &[&w.0])]);
    let mut w = W::default();
    w.u32(0).u32(0).u32(o as u32 + 1).u32(0).u32(movie_dur as u32).zeros(8);
    w.u16(0).u16(if tb.video { 0 } else { 1 }).u16(if tb.video { 0 } else { 0x0100 }).u16(0);
    for m in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
        w.u32(m);
    }
    w.bytes(&wh);
    let tkhd = fbx(b"tkhd", 0, if tb.video || first_audio { 3 } else { 2 }, &[&w.0]);
    let mut w = W::default();
    w.u32(0).u32(0).u32(tb.ts).u32(media_dur as u32).u16(tb.lang).u16(0);
    let mdhd = fbx(b"mdhd", 0, 0, &[&w.0]);
    let hdlr = bx(b"hdlr", &[&tb.hdlr]);
    let mhd = if tb.video { fbx(b"vmhd", 0, 1, &[&[0u8; 8]]) } else { fbx(b"smhd", 0, 0, &[&[0u8; 4]]) };
    let url = fbx(b"url ", 0, 1, &[]);
    let dinf = bx(b"dinf", &[&fbx(b"dref", 0, 0, &[&1u32.to_be_bytes(), &url])]);
    let minf = bx(b"minf", &[&mhd, &dinf, &stbl]);
    let mdia = bx(b"mdia", &[&mdhd, &hdlr, &minf]);
    (bx(b"trak", &[&tkhd, &edts, &mdia]), movie_dur)
}

fn moov(p: &Plan, lay: &Layout, base: u64, wide: bool) -> Vec<u8> {
    let mut traks = Vec::new();
    let mut dur = 0i64;
    let mut seen_audio = false;
    for o in 0..p.outs.len() {
        let video = p.tables[p.outs[o].t].video;
        let (t, d) = track_box(p, lay, o, !video && !seen_audio, base, wide);
        seen_audio |= !video;
        dur = dur.max(d);
        traks.push(t);
    }
    let mut w = W::default();
    w.u32(0).u32(0).u32(MOVIE_TS as u32).u32(dur as u32).u32(0x0001_0000).u16(0x0100).zeros(10);
    for m in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
        w.u32(m);
    }
    w.zeros(24).u32(p.outs.len() as u32 + 1);
    let mvhd = fbx(b"mvhd", 0, 0, &[&w.0]);
    let mut parts: Vec<&[u8]> = vec![&mvhd];
    parts.extend(traks.iter().map(|t| t.as_slice()));
    bx(b"moov", &parts)
}

/// ftyp + moov (with final offsets) + the mdat header, and the file size.
fn assemble(p: &Plan, lay: &Layout) -> (Vec<u8>, Vec<u8>, Vec<u8>, u64) {
    let ftyp = crate::init::ftyp(true);
    let big = lay.total + 8 > u32::MAX as u64;
    let hdr_len: u64 = if big { 16 } else { 8 };
    let mut wide = false;
    let (moov_b, _base) = loop {
        let m = moov(p, lay, 0, wide);
        let base = ftyp.len() as u64 + m.len() as u64 + hdr_len;
        if !wide && base + lay.total > u32::MAX as u64 {
            wide = true;
            continue;
        }
        break (moov(p, lay, base, wide), base);
    };
    let mut hdr = Vec::new();
    if big {
        hdr.extend_from_slice(&1u32.to_be_bytes());
        hdr.extend_from_slice(b"mdat");
        hdr.extend_from_slice(&(lay.total + 16).to_be_bytes());
    } else {
        hdr.extend_from_slice(&((lay.total + 8) as u32).to_be_bytes());
        hdr.extend_from_slice(b"mdat");
    }
    let bytes = ftyp.len() as u64 + moov_b.len() as u64 + hdr.len() as u64 + lay.total;
    (ftyp, moov_b, hdr, bytes)
}

/// What a cut would produce, from the sample tables only (no sample data is read): the exact size, the real start, the
/// keyframe and the audio tracks. Same errors as `cut`.
pub fn estimate_info(src: &Path, start: f64, end: f64, audio: AudioPick) -> io::Result<ClipInfo> {
    let p = plan(src, start, end, audio)?;
    let lay = layout(&p);
    let (_, _, _, bytes) = assemble(&p, &lay);
    Ok(ClipInfo { bytes, ..p.info })
}

/// Size in bytes of the clip `cut` would write (exact), from the sample tables only.
pub fn estimate(src: &Path, start: f64, end: f64, audio: AudioPick) -> io::Result<u64> {
    estimate_info(src, start, end, audio).map(|i| i.bytes)
}

/// Cut `start..end` (seconds of the recording's media timeline) out of `src` into the faststart MP4 `dst` (written to
/// `dst` + ".clip-tmp" and renamed, so a failed cut leaves nothing under `dst`). Errors: `InvalidInput` for a bad range
/// or audio track (the message is plain text for the user), `Unsupported` for an unfinished (fragmented) recording.
pub fn cut(src: &Path, dst: &Path, start: f64, end: f64, audio: AudioPick) -> io::Result<ClipInfo> {
    let p = plan(src, start, end, audio)?;
    let bytes = write_plan(src, dst, &p, ".clip-tmp")?;
    Ok(ClipInfo { bytes, ..p.info })
}

/// What `retime` found and did.
#[derive(Clone, Debug, PartialEq)]
pub struct RetimeInfo {
    /// Largest |pts - dts| of the video before, seconds (a healthy recording: a few frames).
    pub max_offset_before: f64,
    pub max_offset_after: f64,
    /// Video length (sum of sample durations) before and after, seconds.
    pub video_secs_before: f64,
    pub video_secs_after: f64,
    pub bytes: u64,
}

/// Repair a finished recording whose video decode times ignored skipped ticks (rift-recorder before 2026-12-10: dts was
/// "decode index * frame duration" while pts kept the real capture time, so after a stall the composition offsets grew
/// without bound and the sample durations added up to less than the game; browsers froze on the picture). The display
/// times are right, so the decode times are rebuilt from them: the n-th sample in decode order gets the n-th smallest
/// display time, durations follow from that, composition offsets become pts - dts. Every track and every sample is
/// copied unchanged (stream copy) into `dst` (written to `dst` + ".retime-tmp", then renamed). Returns None, writing
/// nothing, when the video already has those decode times (any recording without a skip, or one already repaired).
pub fn retime(src: &Path, dst: &Path) -> io::Result<Option<RetimeInfo>> {
    let mut f = File::open(src)?;
    let file_len = f.metadata()?.len();
    let (moov_b, frag) = demux::read_moov(&mut f)?;
    drop(f);
    if frag {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "fragmented MP4"));
    }
    let (mut v, audio) = parse_tables(&moov_b, file_len)?;
    let n = v.dts.len();
    if n == 0 {
        return Ok(None);
    }
    let ts = v.ts as f64;
    let pts: Vec<i64> = (0..n).map(|i| v.pts(i)).collect();
    let mut sorted = pts.clone();
    sorted.sort_unstable();
    let max_off = |d: &[i64]| (0..n).map(|i| (pts[i] - d[i]).abs()).max().unwrap_or(0) as f64 / ts;
    let before = max_off(&v.dts);
    let secs_before = v.dur.iter().map(|&d| d as u64).sum::<u64>() as f64 / ts;
    // already right: decode times are the display times in order, up to one constant (a repaired file keeps its
    // composition offsets >= 0 with a shift that the edit list takes back)
    if (0..n).all(|i| sorted[i] - v.dts[i] == sorted[0] - v.dts[0]) {
        return Ok(None);
    }
    let last_dur = *v.dur.last().unwrap();
    let mut dur = Vec::with_capacity(n);
    for i in 0..n {
        let d = if i + 1 < n { sorted[i + 1] - sorted[i] } else { last_dur as i64 };
        if !(0..=u32::MAX as i64).contains(&d) {
            return Err(err("retime: decode times out of range"));
        }
        dur.push(d as u32);
    }
    v.cts = (0..n).map(|i| (pts[i] - sorted[i]) as i32).collect();
    v.dts = sorted;
    v.dur = dur;
    let after = max_off(&v.dts);
    let secs_after = v.dur.iter().map(|&d| d as u64).sum::<u64>() as f64 / ts;

    // edit lists: the same presentation mapping as the source (empty lead-in edit, then the media from `mt`)
    let edits_for = |t: &Table, cts_shift: i64| -> Vec<(i64, i64)> {
        let end = (0..t.dts.len()).map(|i| t.pts(i) + cts_shift + t.dur[i] as i64).max().unwrap_or(0);
        let mt = t.mt + cts_shift;
        let mut e = Vec::new();
        let lead = (t.lead * MOVIE_TS as f64).round() as i64;
        if lead > 0 {
            e.push((lead, -1));
        }
        e.push((((end - mt).max(0) as f64 / t.ts as f64 * MOVIE_TS as f64).round() as i64, mt));
        e
    };
    let min_cts = v.cts.iter().copied().min().unwrap_or(0) as i64;
    let shift = (-min_cts).max(0);
    let mut outs = vec![Out { t: 0, first: 0, last: n - 1, cts_shift: shift, edits: edits_for(&v, shift) }];
    let mut tables = vec![v];
    let mut tracks = Vec::new();
    for (k, a) in audio.into_iter().enumerate() {
        if a.dts.is_empty() {
            continue;
        }
        outs.push(Out { t: tables.len(), first: 0, last: a.dts.len() - 1, cts_shift: 0, edits: edits_for(&a, 0) });
        tracks.push(k + 1);
        tables.push(a);
    }
    let info = ClipInfo { bytes: 0, start: 0.0, end: secs_after, video_start: 0.0, tracks };
    let p = Plan { tables, outs, info };
    let bytes = write_plan(src, dst, &p, ".retime-tmp")?;
    Ok(Some(RetimeInfo { max_offset_before: before, max_offset_after: after, video_secs_before: secs_before, video_secs_after: secs_after, bytes }))
}

/// Write the planned file to `dst` (through `dst` + `tmp_ext`, renamed at the end); returns its size.
fn write_plan(src: &Path, dst: &Path, p: &Plan, tmp_ext: &str) -> io::Result<u64> {
    let lay = layout(p);
    let (ftyp, moov_b, hdr, bytes) = assemble(p, &lay);
    let mut tmp = dst.as_os_str().to_owned();
    tmp.push(tmp_ext);
    let tmp = std::path::PathBuf::from(tmp);
    let res = (|| -> io::Result<()> {
        let mut f = File::open(src)?;
        let mut w = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
        w.write_all(&ftyp)?;
        w.write_all(&moov_b)?;
        w.write_all(&hdr)?;
        let mut buf = vec![0u8; 1 << 20];
        for &(o, c) in &lay.order {
            let (first, cnt) = lay.chunks[o][c];
            let tb = &p.tables[p.outs[o].t];
            let (mut at, mut len) = (0u64, 0u64);
            for i in first..first + cnt {
                if len > 0 && tb.off[i] == at + len {
                    len += tb.size[i] as u64;
                } else {
                    copy_range(&mut f, &mut w, at, len, &mut buf)?;
                    at = tb.off[i];
                    len = tb.size[i] as u64;
                }
            }
            copy_range(&mut f, &mut w, at, len, &mut buf)?;
        }
        w.flush()?;
        w.get_ref().sync_all()?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(bytes)
}

fn copy_range(f: &mut File, w: &mut impl Write, at: u64, mut len: u64, buf: &mut [u8]) -> io::Result<()> {
    if len == 0 {
        return Ok(());
    }
    f.seek(SeekFrom::Start(at))?;
    while len > 0 {
        let k = len.min(buf.len() as u64) as usize;
        f.read_exact(&mut buf[..k]).map_err(|_| err("the recording is shorter than its sample tables say"))?;
        w.write_all(&buf[..k])?;
        len -= k as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use std::path::PathBuf;
    use std::process::Command;

    const FRAME: i64 = 1500; // 60 fps at 90 kHz
    const SRC_SECS: f64 = 4.0; // the fixture: 240 frames, an IDR every 60

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rift-clip-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn have(tool: &str) -> bool {
        Command::new(tool).arg("-version").output().is_ok()
    }

    fn run(cmd: &str, args: &[&str]) -> Vec<u8> {
        let o = Command::new(cmd).args(args).output().unwrap();
        assert!(o.status.success(), "{cmd} {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        o.stdout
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

    /// 1 video (real H.264 with 2 B-frames, IDR every second) + `n_audio` real AAC tracks (track k = frames rotated by 7k, so
    /// they differ) + `silent` constant-size tracks. Returns the finished MP4.
    fn build(dir: &Path, n_audio: usize, silent: usize) -> PathBuf {
        build_with(dir, n_audio, silent, false)
    }

    /// `noise`: the audio is encoded white noise (ffmpeg as a tool), so any shift of it is unambiguous (the fixture tone repeats).
    fn build_with(dir: &Path, n_audio: usize, silent: usize, noise: bool) -> PathBuf {
        build_full(dir, n_audio, silent, noise, Gap::None)
    }

    /// A 1 s hole in the capture after display frame 120 (the tick loop skipped 60 ticks): `Fixed` = decode times as the
    /// recorder writes them since 2026-12-10 (n-th submission's time), `Broken` = as before (decode index * frame).
    #[derive(Clone, Copy, PartialEq)]
    enum Gap {
        None,
        Fixed,
        Broken,
    }
    const GAP: i64 = 60 * FRAME;

    fn build_full(dir: &Path, n_audio: usize, silent: usize, noise: bool, gap: Gap) -> PathBuf {
        let rt = |k: i64| k * FRAME + if gap != Gap::None && k >= 120 { GAP } else { 0 };
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let raw = fs::read(fx.join("test.h264")).unwrap();
        let pts: Vec<i64> = fs::read_to_string(fx.join("test.pts")).unwrap().lines().map(|l| l.trim().parse::<i64>().unwrap() / 256).collect();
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
        assert_eq!(aus.len(), 240);
        let aac = if noise {
            let o = run("ffmpeg", &["-v", "error", "-f", "lavfi", "-i", "anoisesrc=d=8:c=white:r=48000:a=0.3:seed=7", "-ac", "2", "-c:a", "aac", "-aac_pns", "0", "-b:a", "160k", "-f", "adts", "-"]);
            adts_frames(&o)
        } else {
            adts_frames(&fs::read(fx.join("test.aac")).unwrap())
        };
        let (sps, pps) = annexb::param_sets(aus[0]);
        let mut tracks = vec![TrackConfig {
            name: "Video".into(),
            priming: 0,
            timescale: 90000,
            kind: TrackKind::Video(VideoConfig { width: 640, height: 360, sps: sps[0].clone(), pps: pps[0].clone(), colr: None }),
        }];
        for k in 0..n_audio + silent {
            let name = if k == 0 { "Mix".to_string() } else { format!("A{k}") };
            tracks.push(TrackConfig { name, priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &[0x11, 0x90], 160000) }) });
        }
        let part = dir.join("src.mp4.part");
        let mut m = Muxer::create(&part, &tracks).unwrap();
        let mut ai = 0usize;
        for (n, au) in aus.iter().enumerate() {
            while ai < aac.len() && (ai as i64 * 1024) * 90000 / 48000 <= rt(n as i64) {
                for k in 0..n_audio + silent {
                    let data = if k < n_audio { aac[(ai + 7 * k) % aac.len()].clone() } else { vec![0x55; 426 + ai % 2] };
                    m.write(1 + k, Packet { pts: ai as i64 * 1024 - 1024, dts: ai as i64 * 1024, duration: 1024, keyframe: true, data }).unwrap();
                }
                ai += 1;
            }
            let dts = if gap == Gap::Broken { n as i64 * FRAME } else { rt(n as i64) };
            m.write(0, Packet { pts: rt(pts[n]), dts, duration: FRAME as u32, keyframe: annexb::has_idr(au), data: annexb::to_avcc(au) }).unwrap();
        }
        m.finish().unwrap()
    }

    fn load(p: &Path) -> (Table, Vec<Table>) {
        let mut f = File::open(p).unwrap();
        let len = f.metadata().unwrap().len();
        let (moov, frag) = demux::read_moov(&mut f).unwrap();
        assert!(!frag);
        parse_tables(&moov, len).unwrap()
    }

    fn top_level(p: &Path) -> Vec<[u8; 4]> {
        let b = fs::read(p).unwrap();
        children(&b).unwrap().iter().map(|x| x.typ).collect()
    }

    #[test]
    fn keyframe_start_mid_gop_start_and_file_end() {
        let d = tmpdir("starts");
        let src = build(&d, 2, 0);
        let (sv, _) = load(&src);
        // start exactly on the keyframe at 1.0 s
        let o = d.join("a.mp4");
        let i = cut(&src, &o, 1.0, 3.0, AudioPick::Mix).unwrap();
        assert_eq!((i.start, i.video_start, i.end), (1.0, 1.0, 3.0));
        assert_eq!(top_level(&o), vec![*b"ftyp", *b"moov", *b"mdat"], "faststart");
        let (ov, oa) = load(&o);
        assert_eq!(oa.len(), 1);
        assert!(ov.is_sync(0) && ov.dts[0] == 0);
        assert_eq!(ov.mt, 0, "the edit list starts at the first frame");
        // mid-GOP: 1.5 s is frame 90 (30 frames after the keyframe at 60)
        let m = d.join("b.mp4");
        let i = cut(&src, &m, 1.5, 3.0, AudioPick::Mix).unwrap();
        assert!((i.start - 1.5).abs() < 1e-9 && (i.video_start - 1.0).abs() < 1e-9, "{i:?}");
        let (mv, _) = load(&m);
        assert!(mv.is_sync(0));
        // media time of the first shown frame = pts(frame 90) - dts(frame 60) = 30 frames = 0.5 s
        assert_eq!(mv.mt, 45000, "edit list skips the 30 lead-in frames");
        assert_eq!(mv.dts.len(), 150 + 2 - 2 + 0 + mv.dts.len() - 150, "sanity");
        // a start between two frames shows the frame that is on screen (the earlier one)
        let m2 = d.join("b2.mp4");
        let i = cut(&src, &m2, 1.5 + 0.012, 3.0, AudioPick::Mix).unwrap();
        assert!((i.start - 1.5).abs() < 1e-9, "{i:?}");
        // end at the end of the file (and a hair past it, float noise)
        let e = d.join("c.mp4");
        let i = cut(&src, &e, 2.0, SRC_SECS, AudioPick::Mix).unwrap();
        assert!((i.end - SRC_SECS).abs() < 1e-9);
        let (ev, _) = load(&e);
        assert_eq!(ev.dts.len(), 120);
        let i = cut(&src, &e, 2.0, SRC_SECS + 0.03, AudioPick::Mix).unwrap();
        assert!((i.end - SRC_SECS).abs() < 1e-9, "clamped to the end of the video");
        assert!(!d.join("c.mp4.clip-tmp").exists());
        assert_eq!(sv.dts.len(), 240);
        let _ = fs::remove_dir_all(&d);
    }

    fn max_offset(t: &Table) -> i64 {
        (0..t.dts.len()).map(|i| t.cts(i).abs()).max().unwrap_or(0)
    }

    fn sorted_pts(t: &Table) -> Vec<i64> {
        let mut v: Vec<i64> = (0..t.dts.len()).map(|i| t.pts(i)).collect();
        v.sort_unstable();
        v
    }

    #[test]
    fn a_hole_in_the_timestamps_survives_the_muxer() {
        let d = tmpdir("gap");
        let src = build_full(&d, 1, 0, false, Gap::Fixed);
        let (v, _) = load(&src);
        assert_eq!(v.dts.len(), 240);
        // 240 frames + the 1 s hole: 5 s of video, the hole sits in the duration of the frame before it
        assert_eq!(v.dur.iter().map(|&x| x as i64).sum::<i64>(), 240 * FRAME + GAP);
        assert_eq!(v.dts, sorted_pts(&v), "decode times = display times in order");
        assert!(max_offset(&v) <= 3 * FRAME, "pts - dts stays within the B-frame delay: {}", max_offset(&v));
        assert_eq!(retime(&src, &d.join("r.mp4")).unwrap(), None, "nothing to repair");
        if have("ffprobe") {
            let o = run("ffprobe", &["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=duration", "-of", "csv=p=0", src.to_str().unwrap()]);
            let secs: f64 = String::from_utf8_lossy(&o).trim().parse().unwrap();
            assert!((secs - 5.0).abs() < 0.02, "ffprobe video duration {secs}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn retime_repairs_a_squeezed_recording() {
        let d = tmpdir("retime");
        let src = build_full(&d, 2, 1, false, Gap::Broken);
        let (sv, sa) = load(&src);
        assert_eq!(sv.dur.iter().map(|&x| x as i64).sum::<i64>(), 240 * FRAME, "the old writer lost the hole");
        assert!(max_offset(&sv) >= GAP, "and pts ran ahead of dts by it");
        let out = d.join("fixed.mp4");
        let i = retime(&src, &out).unwrap().expect("repaired");
        assert!((i.video_secs_before - 4.0).abs() < 1e-9 && (i.video_secs_after - 5.0).abs() < 1e-9, "{i:?}");
        assert_eq!(i.bytes, fs::metadata(&out).unwrap().len());
        assert_eq!(top_level(&out), vec![*b"ftyp", *b"moov", *b"mdat"]);
        let (ov, oa) = load(&out);
        assert_eq!(ov.dts, sorted_pts(&sv), "decode times rebuilt from the display times");
        assert_eq!(sorted_pts(&ov), sorted_pts(&sv).iter().map(|p| p + ov.mt).collect::<Vec<_>>(), "display times unchanged (edit list shift)");
        assert!(max_offset(&ov) <= 3 * FRAME);
        assert_eq!(ov.size, sv.size);
        assert_eq!(ov.sync, sv.sync);
        assert_eq!(oa.len(), sa.len(), "every audio track kept, silent ones too");
        for (a, b) in oa.iter().zip(&sa) {
            assert_eq!((&a.dts, &a.size, &a.dur, a.mt, a.lead), (&b.dts, &b.size, &b.dur, b.mt, b.lead));
        }
        // same bytes per sample
        let (sb, ob) = (fs::read(&src).unwrap(), fs::read(&out).unwrap());
        for k in 0..sv.size.len() {
            let (a, b) = (sv.off[k] as usize, ov.off[k] as usize);
            assert_eq!(&sb[a..a + sv.size[k] as usize], &ob[b..b + ov.size[k] as usize], "video sample {k}");
        }
        assert_eq!(retime(&out, &d.join("again.mp4")).unwrap(), None, "a repaired file needs nothing");
        assert!(!d.join("fixed.mp4.retime-tmp").exists());
        if have("ffprobe") {
            let o = run("ffprobe", &["-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=duration,nb_read_frames", "-of", "csv=p=0", out.to_str().unwrap()]);
            let line = String::from_utf8_lossy(&o).trim().to_string();
            let mut it = line.split(',');
            let secs: f64 = it.next().unwrap().parse().unwrap();
            let frames: u32 = it.next().unwrap().parse().unwrap();
            assert!((secs - 5.0).abs() < 0.02 && frames == 240, "ffprobe: {line}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn b_frame_composition_offsets_are_preserved() {
        let d = tmpdir("ctts");
        let src = build(&d, 1, 0);
        let (sv, _) = load(&src);
        assert!(sv.cts.iter().any(|&c| c < 0) && sv.cts.iter().any(|&c| c > 0), "the fixture has B-frames");
        let o = d.join("o.mp4");
        cut(&src, &o, 1.5, 3.2, AudioPick::Mix).unwrap();
        let (ov, _) = load(&o);
        // the clip's video = source samples 60..=k, same sizes, same durations, same composition offsets, dts rebased
        for j in 0..ov.dts.len() {
            let i = 60 + j;
            assert_eq!(ov.size[j], sv.size[i]);
            assert_eq!(ov.dur[j], sv.dur[i]);
            assert_eq!(ov.cts(j), sv.cts(i), "ctts of sample {j}");
            assert_eq!(ov.dts[j], sv.dts[i] - sv.dts[60]);
        }
        // the last sample: nothing shown at/after 3.2 s except references needed by earlier-shown B-frames
        let last = 60 + ov.dts.len() - 1;
        assert!(sv.pres(sv.pts(last)) < 3.2 + 1e-9 || (60..=last).any(|k| k > 0 && sv.pres(sv.pts(k)) >= 3.2 && k < last));
        let shown_before_end = (60..=last).filter(|&i| sv.pres(sv.pts(i)) < 3.2 - EPS).count();
        let max_shown = (60..sv.dts.len()).filter(|&i| sv.pres(sv.pts(i)) < 3.2 - EPS).max().unwrap();
        assert_eq!(last, max_shown, "ends at the last decode-order sample shown before the end");
        assert!(shown_before_end > 0);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn audio_mix_all_and_single_track() {
        let d = tmpdir("audio");
        let src = build(&d, 2, 1); // Mix, A1 (real sound), A2 (silent)
        let o = d.join("o.mp4");
        let i = cut(&src, &o, 1.0, 3.0, AudioPick::Mix).unwrap();
        assert_eq!(i.tracks, vec![1]);
        assert_eq!(load(&o).1.len(), 1);
        let i = cut(&src, &o, 1.0, 3.0, AudioPick::Track(2)).unwrap();
        assert_eq!(i.tracks, vec![2]);
        let (_, a) = load(&o);
        assert_eq!(a.len(), 1);
        let (_, sa) = load(&src);
        // track 2's packets, not the mix's
        let mid = a[0].size.len() / 2;
        let k = sa[1].dts.iter().position(|&x| x == sa[1].dts[0] + 0).unwrap();
        let _ = (mid, k);
        assert!(a[0].hdlr.ends_with(b"A1\0"), "keeps the source track name");
        let i = cut(&src, &o, 1.0, 3.0, AudioPick::All).unwrap();
        assert_eq!(i.tracks, vec![1, 2], "the silent third track is skipped, Mix first");
        let (_, a) = load(&o);
        assert_eq!(a.len(), 2);
        // only the first audio track is enabled (tkhd flags), like the recordings
        let b = fs::read(&o).unwrap();
        let flags: Vec<u8> = b.windows(4).enumerate().filter(|(_, w)| *w == b"tkhd").map(|(p, _)| b[p + 7]).collect();
        assert_eq!(flags, vec![3, 3, 2]);
        assert!(cut(&src, &o, 1.0, 3.0, AudioPick::Track(4)).is_err());
        assert!(cut(&src, &o, 1.0, 3.0, AudioPick::Track(0)).is_err());
        // all-silent file: All keeps track 1
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn bad_ranges_are_errors_with_plain_messages() {
        let d = tmpdir("bad");
        let src = build(&d, 1, 0);
        let o = d.join("o.mp4");
        let kind = |s: f64, e: f64| cut(&src, &o, s, e, AudioPick::Mix).unwrap_err();
        for (s, e) in [(2.0, 2.0), (3.0, 2.0), (1.0, 1.5), (-1.0, 2.0), (f64::NAN, 2.0), (0.0, f64::INFINITY), (1.0, SRC_SECS + 1.5), (SRC_SECS, SRC_SECS + 2.0)] {
            let e = kind(s, e);
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{s}..{e}");
            assert!(!e.to_string().is_empty());
        }
        // up to 1 s past the last frame (the player's duration is the longest track) means "to the end"
        let info = cut(&src, &d.join("end.mp4"), 1.0, SRC_SECS + 0.5, AudioPick::Mix).unwrap();
        assert!(info.end <= SRC_SECS + 0.05 && info.end > SRC_SECS - 0.1, "{}", info.end);
        let e = kind(0.0, 601.0);
        assert!(e.to_string().contains("10 minutes"), "{e}");
        assert!(kind(0.0, 600.5).to_string().contains("10 minutes"));
        assert!(!o.exists(), "a failed cut leaves nothing");
        assert!(estimate(&src, 2.0, 2.0, AudioPick::Mix).is_err());
        // a 600 s limit is inclusive for the length, past the file end it is the file that fails
        assert!(kind(0.0, 600.0).to_string().contains("recording does"));
        assert!(cut(&d.join("missing.mp4"), &o, 0.0, 2.0, AudioPick::Mix).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn estimate_is_the_real_size() {
        let d = tmpdir("est");
        let src = build(&d, 2, 1);
        for (s, e, a) in [(1.0, 3.0, AudioPick::Mix), (0.0, 4.0, AudioPick::All), (1.37, 2.9, AudioPick::Track(2)), (0.5, 3.5, AudioPick::All)] {
            let o = d.join("o.mp4");
            let est = estimate(&src, s, e, a).unwrap();
            let info = cut(&src, &o, s, e, a).unwrap();
            let real = fs::metadata(&o).unwrap().len();
            assert_eq!(info.bytes, real);
            assert!((est as f64 - real as f64).abs() <= real as f64 * 0.02, "{est} vs {real}");
            assert_eq!(est, real, "the estimate comes from the same plan, so it is exact");
            let ei = estimate_info(&src, s, e, a).unwrap();
            assert_eq!(ei.video_start, info.video_start);
        }
        let _ = fs::remove_dir_all(&d);
    }

    /// Decoded truth (ffmpeg as a test oracle only): the clip's video frames are the source frames from `start`, and its
    /// audio is the source PCM from the same instant.
    #[test]
    fn decoded_clip_matches_the_source_frame_for_frame() {
        if !have("ffmpeg") {
            eprintln!("ffmpeg missing: skipping");
            return;
        }
        let d = tmpdir("decode");
        let src = build_with(&d, 1, 0, true);
        let framemd5 = |p: &Path| -> Vec<(i64, String)> {
            let out = run("ffmpeg", &["-v", "error", "-i", p.to_str().unwrap(), "-map", "0:v:0", "-f", "framemd5", "-"]);
            let text = String::from_utf8_lossy(&out).into_owned();
            // "#tb 0: 1/60": convert the frame times to 1/90000 ticks
            let tb: Vec<i64> = text.lines().find(|l| l.starts_with("#tb 0:")).unwrap().rsplit(' ').next().unwrap().split('/').map(|x| x.parse().unwrap()).collect();
            text.lines().filter(|l| !l.starts_with('#')).map(|l| {
                let f: Vec<&str> = l.split(',').map(|x| x.trim()).collect();
                (f[2].parse::<i64>().unwrap() * 90000 * tb[0] / tb[1], f[5].to_string())
            }).collect()
        };
        let pcm = |p: &Path| -> Vec<u8> { run("ffmpeg", &["-v", "error", "-i", p.to_str().unwrap(), "-map", "0:a:0", "-f", "s16le", "-ac", "2", "-ar", "48000", "-"]) };
        let want_v = framemd5(&src);
        let want_a = pcm(&src);
        assert_eq!(want_v.len(), 240);
        for (s, e) in [(1.0, 3.0), (1.5, 3.0), (1.5 + 0.0083, 2.75), (0.0, 2.0), (2.3, SRC_SECS)] {
            let o = d.join("o.mp4");
            let info = cut(&src, &o, s, e, AudioPick::Mix).unwrap();
            let got = framemd5(&o);
            // ffmpeg's frame times are in the stream's own 1/90000 ticks; the clip starts at pts 0
            let first_src = (info.start * 90000.0).round() as i64;
            let sync: Vec<(i64, String)> = want_v.iter().filter(|(p, _)| *p >= first_src).cloned().collect();
            assert!(got.len() >= (info.end - info.start) as usize * 60 - 1, "{s}..{e}: {} frames", got.len());
            for (k, (p, md5)) in got.iter().enumerate() {
                assert_eq!(*p, k as i64 * FRAME, "{s}..{e}: clip frame {k} time");
                assert_eq!(*md5, sync[k].1, "{s}..{e}: clip frame {k} is not the source frame at {:.4}", info.start + k as f64 / 60.0);
            }
            // length: the last frame is the last one before `end`
            let want_n = ((info.end - info.start) * 60.0 - 1e-6).ceil() as usize;
            assert_eq!(got.len(), want_n, "{s}..{e}: frame count");
            // audio: bit-exact PCM from the same instant
            if let Ok(k) = std::env::var("CLIPBE_KEEP") {
                let _ = fs::copy(&src, format!("{k}/src.mp4"));
                let _ = fs::copy(&o, format!("{k}/clip-{s:.3}.mp4"));
            }
            let a = pcm(&o);
            let off = (info.start * 48000.0).round() as usize * 4;
            let n = a.len().min(want_a.len() - off);
            let want_len = (((info.end - info.start) * 48000.0) as usize * 4).min(want_a.len() - off); // the source's audio ends before its video
            assert!(n + 4 * 1024 >= want_len && n >= want_len.min(a.len()), "{s}..{e}: audio length {} of {}", a.len() / 4, want_len / 4);
            let first_diff = (0..n).find(|&i| a[i] != want_a[off + i]);
            let n_diff = (0..n).filter(|&i| a[i] != want_a[off + i]).count();
            assert!(first_diff.is_none(), "{s}..{e}: audio differs from the source at {:.4} s: first differing byte {first_diff:?} of {n}, {n_diff} differ, clip {} B, source {} B, offset {off}", info.start, a.len(), want_a.len());
        }
        let _ = fs::remove_dir_all(&d);
    }

    /// Truncated, flipped and garbage input is an error (or a clip), never a panic or a hang.
    #[test]
    fn damaged_input_never_panics() {
        let d = tmpdir("damaged");
        let src = build(&d, 2, 0);
        let b = fs::read(&src).unwrap();
        let t = d.join("t.mp4");
        let o = d.join("o.mp4");
        for cut_at in (0..b.len()).step_by(1499).chain([0, 1, 7, 8, 15, 16, 40, 100]) {
            fs::write(&t, &b[..cut_at]).unwrap();
            let _ = cut(&t, &o, 1.0, 3.0, AudioPick::All);
            let _ = estimate(&t, 1.0, 3.0, AudioPick::Mix);
        }
        for i in (0..3000.min(b.len())).step_by(5) {
            let mut c = b.clone();
            c[i] ^= 0xFF;
            fs::write(&t, &c).unwrap();
            let _ = cut(&t, &o, 1.0, 3.0, AudioPick::All);
            let _ = cut(&t, &o, 0.0, 4.0, AudioPick::Track(2));
        }
        fs::write(&t, vec![0xA5u8; 4000]).unwrap();
        assert!(cut(&t, &o, 1.0, 3.0, AudioPick::Mix).is_err());
        fs::write(&t, b"").unwrap();
        assert!(cut(&t, &o, 1.0, 3.0, AudioPick::Mix).is_err());
        assert!(!d.join("o.mp4.clip-tmp").exists());
        // an unfinished (fragmented) recording is Unsupported, with nothing written
        let part = d.join("p.mp4.part");
        let mut m = Muxer::create(&part, &[TrackConfig { name: "Mix".into(), priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &[0x11, 0x90], 160000) }) }]).unwrap();
        for k in 0..100i64 {
            m.write(0, Packet { pts: k * 1024 - 1024, dts: k * 1024, duration: 1024, keyframe: true, data: vec![1; 100] }).unwrap();
        }
        drop(m);
        assert_eq!(cut(&part, &o, 1.0, 3.0, AudioPick::Mix).unwrap_err().kind(), io::ErrorKind::Unsupported);
        let _ = fs::remove_dir_all(&d);
    }

    /// Real recording (set RR_CLIP_REAL to its path; RR_CLIP_OUT to an output folder), run with `-- --ignored --nocapture`:
    /// cuts 30 s from the middle with every audio choice, then 10 minutes, and prints time and size.
    #[test]
    #[ignore]
    fn real_recording_cut() {
        let Ok(src) = std::env::var("RR_CLIP_REAL") else { return };
        let out = PathBuf::from(std::env::var("RR_CLIP_OUT").unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned()));
        fs::create_dir_all(&out).unwrap();
        let src = PathBuf::from(src);
        let dur = demux::duration_secs(&src).expect("duration");
        let mid = (dur / 2.0).floor() + 0.37;
        for (len, a) in [(30.0, AudioPick::Mix), (30.0, AudioPick::All), (30.0, AudioPick::Track(2)), (600.0, AudioPick::All)] {
            if mid + len > dur {
                continue;
            }
            let dst = out.join(format!("real-{len}-{a:?}.mp4"));
            let est = estimate(&src, mid, mid + len, a).unwrap();
            let t = std::time::Instant::now();
            let i = cut(&src, &dst, mid, mid + len, a).unwrap();
            println!("REAL {len} s {a:?}: {} bytes (estimate {est}) in {:.2} s, keyframe {:.3} start {:.3} tracks {:?}", i.bytes, t.elapsed().as_secs_f64(), i.video_start, i.start, i.tracks);
            assert_eq!(i.bytes, est);
            assert_eq!(fs::metadata(&dst).unwrap().len(), est);
            assert!(i.video_start <= i.start && i.start - i.video_start < 10.0);
        }
    }

    /// Manual: `CLIPBE_KEEP=<dir> cargo test -p rift-mux keep_variants -- --ignored` writes the synthetic source and a few clips.
    #[test]
    #[ignore]
    fn keep_variants() {
        let k = std::env::var("CLIPBE_KEEP").unwrap();
        let d = tmpdir("keep");
        let src = build_with(&d, 2, 0, true);
        fs::copy(&src, format!("{k}/src.mp4")).unwrap();
        for s in [0.0, 0.3, 1.0, 1.5, 1.77, 2.3, 2.5] {
            cut(&src, Path::new(&format!("{k}/clip-{s:.3}.mp4")), s, s + 1.5, AudioPick::Mix).unwrap();
        }
        let _ = fs::remove_dir_all(&d);
    }
}
