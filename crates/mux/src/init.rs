//! ftyp / moov construction (used both for the fragmented init segment and the final progressive moov) and moov parsing.
use crate::boxes::*;
use crate::{TrackConfig, TrackKind, VideoConfig};
use std::io;

/// What the moov needs to know about a track, independent of how the track was configured.
/// Parsed back from the `.part` moov when finalising or recovering.
#[derive(Clone, Debug)]
pub struct TrackInit {
    pub id: u32,
    pub timescale: u32,
    pub video: bool,
    pub width: u32,
    pub height: u32,
    /// hdlr name (shown by players as the track name): Mix, Game, ...
    pub name: String,
    /// Encoder delay in samples that the edit list skips (audio), else 0.
    pub priming: u32,
    /// Complete sample entry boxes (avc1 / mp4a ...), the children of stsd. Audio has one; video has one more after
    /// every `Muxer::switch_video` (sample_description_index = position + 1).
    pub stsd_entries: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub size: u32,
    pub dur: u32,
    pub cts: i32,
    pub key: bool,
}

/// Per-track data for the final progressive moov.
pub struct TrackTables {
    pub samples: Vec<Sample>,
    /// (first sample index, sample count, offset of the chunk inside the mdat payload, sample_description_index)
    pub chunks: Vec<(u32, u32, u64, u32)>,
    /// Track start relative to the movie start, in the track's timescale (positive = starts late).
    pub start_rel: i64,
    /// Samples the edit list skips at the start (encoder delay), 0 if none.
    pub priming: i64,
}

pub struct Final<'a> {
    pub tables: &'a [TrackTables],
    /// Absolute file offset of the mdat payload.
    pub mdat_payload_off: u64,
    pub co64: bool,
}

pub fn ftyp(final_file: bool) -> Vec<u8> {
    let mut w = W::default();
    w.bytes(b"isom");
    w.u32(if final_file { 512 } else { 0 });
    if final_file {
        w.bytes(b"isom").bytes(b"iso2").bytes(b"avc1").bytes(b"mp41");
    } else {
        w.bytes(b"isom").bytes(b"iso6").bytes(b"avc1").bytes(b"mp41");
    }
    bx(b"ftyp", &[&w.0])
}

fn avcc(v: &VideoConfig) -> Vec<u8> {
    let mut w = W::default();
    w.u8(1).u8(v.sps[1]).u8(v.sps[2]).u8(v.sps[3]);
    w.u8(0xFF); // 6 reserved bits + lengthSizeMinusOne = 3
    w.u8(0xE1); // 3 reserved + numOfSequenceParameterSets = 1
    w.u16(v.sps.len() as u16).bytes(&v.sps);
    w.u8(1).u16(v.pps.len() as u16).bytes(&v.pps);
    if matches!(v.sps[1], 100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135) {
        // chroma_format 4:2:0, bit depths 8 (our encoder never produces anything else)
        w.u8(0xFC | 1).u8(0xF8).u8(0xF8).u8(0);
    }
    bx(b"avcC", &[&w.0])
}

pub fn avc1_entry(v: &VideoConfig) -> Vec<u8> {
    let mut w = W::default();
    w.zeros(6).u16(1); // reserved, data_reference_index
    w.u16(0).u16(0).zeros(12); // pre_defined, reserved, pre_defined[3]
    w.u16(v.width as u16).u16(v.height as u16);
    w.u32(0x0048_0000).u32(0x0048_0000).u32(0); // 72 dpi, reserved
    w.u16(1); // frame_count
    w.zeros(32); // compressorname
    w.u16(0x0018).u16(0xFFFF); // depth, pre_defined
    let mut parts = vec![avcc(v)];
    if let Some(c) = &v.colr {
        let mut cw = W::default();
        cw.bytes(b"nclx").u16(c.primaries).u16(c.transfer).u16(c.matrix).u8(if c.full_range { 0x80 } else { 0 });
        parts.push(bx(b"colr", &[&cw.0]));
    }
    let mut all: Vec<&[u8]> = vec![&w.0];
    for p in &parts {
        all.push(p);
    }
    bx(b"avc1", &all)
}

/// Private box that carries a new sample entry through the .part (a fragmented file's moov cannot grow): written right
/// before the first fragment that uses it. Payload: track id, sample_description_index (1-based), the entry box.
/// `parse_part` collects it; the finished MP4 has the entry in its stsd, so players never see this box.
pub fn rrsd(track_id: u32, index: u32, entry: &[u8]) -> Vec<u8> {
    bx(b"rrsd", &[&track_id.to_be_bytes(), &index.to_be_bytes(), entry])
}

/// (width, height) stored in a visual sample entry (avc1 / avc3).
pub fn entry_size(entry: &[u8]) -> Option<(u32, u32)> {
    // size+type 8, reserved 6, data_ref 2, pre_defined 2, reserved 2, pre_defined 12 -> width at 32
    let w = u16::from_be_bytes(entry.get(32..34)?.try_into().ok()?) as u32;
    let h = u16::from_be_bytes(entry.get(34..36)?.try_into().ok()?) as u32;
    Some((w, h))
}

/// mp4a sample entry with esds (AAC-LC): `asc` is the AudioSpecificConfig.
pub fn aac_entry(channels: u16, sample_rate: u32, asc: &[u8], bitrate: u32) -> Vec<u8> {
    let dsi = [&[0x05u8, asc.len() as u8][..], asc].concat();
    let dcd_len = 13 + dsi.len();
    let mut dcd = W::default();
    dcd.u8(0x04).u8(dcd_len as u8).u8(0x40).u8(0x15).bytes(&[0, 0x30, 0x00]).u32(bitrate * 2).u32(bitrate).bytes(&dsi);
    let sl = [0x06u8, 1, 2];
    let es_len = 3 + dcd.0.len() + sl.len();
    let mut es = W::default();
    es.u8(0x03).u8(es_len as u8).u16(0).u8(0).bytes(&dcd.0).bytes(&sl);
    let esds = fbx(b"esds", 0, 0, &[&es.0]);
    let mut w = W::default();
    w.zeros(6).u16(1).zeros(8).u16(channels).u16(16).u16(0).u16(0).u32(sample_rate << 16);
    bx(b"mp4a", &[&w.0, &esds])
}

pub fn inits_from_config(tracks: &[TrackConfig]) -> Vec<TrackInit> {
    tracks
        .iter()
        .enumerate()
        .map(|(i, t)| match &t.kind {
            TrackKind::Video(v) => TrackInit {
                id: i as u32 + 1,
                timescale: t.timescale,
                video: true,
                width: v.width,
                height: v.height,
                name: t.name.clone(),
                priming: t.priming,
                stsd_entries: vec![avc1_entry(v)],
            },
            TrackKind::Audio(a) => TrackInit {
                id: i as u32 + 1,
                timescale: t.timescale,
                video: false,
                width: 0,
                height: 0,
                name: t.name.clone(),
                priming: t.priming,
                stsd_entries: vec![a.sample_entry.clone()],
            },
        })
        .collect()
}

const MATRIX: [u32; 9] = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000];
const MOVIE_TS: u64 = 1000;

fn to_movie(ticks: i64, ts: u32) -> u64 {
    (ticks.max(0) as u128 * MOVIE_TS as u128 / ts as u128) as u64
}

fn stbl(t: &TrackInit, tab: Option<(&TrackTables, u64, bool)>) -> Vec<u8> {
    let count = (t.stsd_entries.len() as u32).to_be_bytes();
    let mut stsd_parts: Vec<&[u8]> = vec![&count];
    stsd_parts.extend(t.stsd_entries.iter().map(|e| e.as_slice()));
    let stsd = fbx(b"stsd", 0, 0, &stsd_parts);
    let (stts, ctts, stss, stsc, stsz, stco) = match tab {
        None => {
            let z = 0u32.to_be_bytes();
            (
                fbx(b"stts", 0, 0, &[&z]),
                Vec::new(),
                Vec::new(),
                fbx(b"stsc", 0, 0, &[&z]),
                fbx(b"stsz", 0, 0, &[&z, &z]),
                fbx(b"stco", 0, 0, &[&z]),
            )
        }
        Some((tab, mdat_off, co64)) => {
            // stts: run-length of durations
            let mut runs: Vec<(u32, u32)> = Vec::new();
            for s in &tab.samples {
                match runs.last_mut() {
                    Some(r) if r.1 == s.dur => r.0 += 1,
                    _ => runs.push((1, s.dur)),
                }
            }
            let mut w = W::default();
            w.u32(runs.len() as u32);
            for r in &runs {
                w.u32(r.0).u32(r.1);
            }
            let stts = fbx(b"stts", 0, 0, &[&w.0]);
            // ctts v1 (signed offsets) only when needed
            let ctts = if tab.samples.iter().any(|s| s.cts != 0) {
                let mut runs: Vec<(u32, i32)> = Vec::new();
                for s in &tab.samples {
                    match runs.last_mut() {
                        Some(r) if r.1 == s.cts => r.0 += 1,
                        _ => runs.push((1, s.cts)),
                    }
                }
                let mut w = W::default();
                w.u32(runs.len() as u32);
                for r in &runs {
                    w.u32(r.0).i32(r.1);
                }
                fbx(b"ctts", 1, 0, &[&w.0])
            } else {
                Vec::new()
            };
            let stss = if t.video && tab.samples.iter().any(|s| !s.key) {
                let mut w = W::default();
                let keys: Vec<u32> =
                    tab.samples.iter().enumerate().filter(|(_, s)| s.key).map(|(i, _)| i as u32 + 1).collect();
                w.u32(keys.len() as u32);
                for k in keys {
                    w.u32(k);
                }
                fbx(b"stss", 0, 0, &[&w.0])
            } else {
                Vec::new()
            };
            // stsc: one chunk per (fragment, track) run; compress equal consecutive runs
            let mut ents: Vec<(u32, u32, u32)> = Vec::new(); // (first_chunk, samples_per_chunk, sample_description_index)
            for (ci, c) in tab.chunks.iter().enumerate() {
                if ents.last().map_or(true, |e| (e.1, e.2) != (c.1, c.3)) {
                    ents.push((ci as u32 + 1, c.1, c.3));
                }
            }
            let mut w = W::default();
            w.u32(ents.len() as u32);
            for e in &ents {
                w.u32(e.0).u32(e.1).u32(e.2);
            }
            let stsc = fbx(b"stsc", 0, 0, &[&w.0]);
            let mut w = W::default();
            w.u32(0).u32(tab.samples.len() as u32);
            for s in &tab.samples {
                w.u32(s.size);
            }
            let stsz = fbx(b"stsz", 0, 0, &[&w.0]);
            let mut w = W::default();
            w.u32(tab.chunks.len() as u32);
            for c in &tab.chunks {
                if co64 {
                    w.u64(mdat_off + c.2);
                } else {
                    w.u32((mdat_off + c.2) as u32);
                }
            }
            let stco = fbx(if co64 { b"co64" } else { b"stco" }, 0, 0, &[&w.0]);
            (stts, ctts, stss, stsc, stsz, stco)
        }
    };
    bx(b"stbl", &[&stsd, &stts, &ctts, &stss, &stsc, &stsz, &stco])
}

/// tkhd flags: 1 enabled, 2 in movie. Video and the first audio track (the mix) are enabled; the other audio tracks are
/// only in the movie, so players pick one audio track by default (ffprobe disposition default=1 on exactly one).
fn tkhd_flags(t: &TrackInit, first_audio: bool) -> u32 {
    if t.video || first_audio {
        3
    } else {
        2
    }
}

/// `first_audio`: this is the first audio track of the file. All audio tracks share alternate_group 1 (one plays at a time).
fn trak(t: &TrackInit, first_audio: bool, tab: Option<(&TrackTables, u64, bool)>) -> Vec<u8> {
    let (dur_media, start_rel, priming) = match tab {
        Some((tb, _, _)) => (tb.samples.iter().map(|s| s.dur as i64).sum::<i64>(), tb.start_rel, tb.priming),
        None => (0, 0, t.priming as i64),
    };
    let skip = priming + (-start_rel).max(0);
    let lead = start_rel.max(0);
    // edit list: empty edit for a late start, skip for the encoder delay / an early start
    let mut elst = Vec::new();
    if lead > 0 || skip > 0 {
        let mut w = W::default();
        if lead > 0 {
            w.u32(2).u32(to_movie(lead, t.timescale) as u32).i32(-1).u16(1).u16(0);
        } else {
            w.u32(1);
        }
        w.u32(to_movie(dur_media - skip, t.timescale) as u32).u32(skip as u32).u16(1).u16(0);
        elst = bx(b"edts", &[&fbx(b"elst", 0, 0, &[&w.0])]);
    }
    let track_end = to_movie(dur_media - skip + lead, t.timescale);
    let mut w = W::default();
    w.u32(0).u32(0).u32(t.id).u32(0).u32(track_end as u32).zeros(8);
    // layer 0, alternate_group (audio 1, video 0), volume, reserved
    w.u16(0).u16(if t.video { 0 } else { 1 }).u16(if t.video { 0 } else { 0x0100 }).u16(0);
    for m in MATRIX {
        w.u32(m);
    }
    w.u32(t.width << 16).u32(t.height << 16);
    let tkhd = fbx(b"tkhd", 0, tkhd_flags(t, first_audio), &[&w.0]);

    let mut w = W::default();
    w.u32(0).u32(0).u32(t.timescale).u32(dur_media.max(0) as u32).u16(0x55C4).u16(0);
    let mdhd = fbx(b"mdhd", 0, 0, &[&w.0]);
    let mut w = W::default();
    w.u32(0).bytes(if t.video { b"vide" } else { b"soun" }).zeros(12);
    w.bytes(t.name.as_bytes()).u8(0);
    let hdlr = fbx(b"hdlr", 0, 0, &[&w.0]);
    let mhd = if t.video {
        fbx(b"vmhd", 0, 1, &[&[0u8; 8]])
    } else {
        fbx(b"smhd", 0, 0, &[&[0u8; 4]])
    };
    let url = fbx(b"url ", 0, 1, &[]);
    let dref = fbx(b"dref", 0, 0, &[&1u32.to_be_bytes(), &url]);
    let dinf = bx(b"dinf", &[&dref]);
    let minf = bx(b"minf", &[&mhd, &dinf, &stbl(t, tab)]);
    let mdia = bx(b"mdia", &[&mdhd, &hdlr, &minf]);
    bx(b"trak", &[&tkhd, &elst, &mdia])
}

/// Build the moov. `udta` is a complete udta box (or empty). With `fin` the sample tables are filled in and the
/// fragment `mvex` is left out (progressive file).
pub fn build_moov(inits: &[TrackInit], udta: &[u8], fin: Option<&Final>) -> Vec<u8> {
    let movie_dur = match fin {
        Some(f) => f
            .tables
            .iter()
            .zip(inits)
            .map(|(tb, t)| {
                let d: i64 = tb.samples.iter().map(|s| s.dur as i64).sum();
                to_movie(d - tb.priming - (-tb.start_rel).max(0) + tb.start_rel.max(0), t.timescale)
            })
            .max()
            .unwrap_or(0),
        None => 0,
    };
    let mut w = W::default();
    w.u32(0).u32(0).u32(MOVIE_TS as u32).u32(movie_dur as u32).u32(0x0001_0000).u16(0x0100).zeros(10);
    for m in MATRIX {
        w.u32(m);
    }
    w.zeros(24).u32(inits.len() as u32 + 1);
    let mvhd = fbx(b"mvhd", 0, 0, &[&w.0]);
    let mut parts: Vec<Vec<u8>> = vec![mvhd];
    let first_audio = inits.iter().position(|t| !t.video);
    for (i, t) in inits.iter().enumerate() {
        let tab = fin.map(|f| (&f.tables[i], f.mdat_payload_off, f.co64));
        parts.push(trak(t, first_audio == Some(i), tab));
    }
    if fin.is_none() {
        let mut trexes = Vec::new();
        for t in inits {
            let mut w = W::default();
            w.u32(t.id).u32(1).u32(0).u32(0).u32(0);
            trexes.push(fbx(b"trex", 0, 0, &[&w.0]));
        }
        let refs: Vec<&[u8]> = trexes.iter().map(|v| v.as_slice()).collect();
        parts.push(bx(b"mvex", &refs));
    }
    parts.push(udta.to_vec());
    let refs: Vec<&[u8]> = parts.iter().map(|v| v.as_slice()).collect();
    bx(b"moov", &refs)
}

/// udta box carrying one JSON text box ('rrjs').
pub fn udta_json(json: &str) -> Vec<u8> {
    if json.is_empty() {
        return Vec::new();
    }
    bx(b"udta", &[&bx(b"rrjs", &[json.as_bytes()])])
}

/// Parse a moov payload back into track inits and the udta box (complete, or empty).
pub fn parse_moov(payload: &[u8]) -> io::Result<(Vec<TrackInit>, Vec<u8>)> {
    let kids = children(payload)?;
    let mut inits = Vec::new();
    let mut udta = Vec::new();
    for k in &kids {
        if &k.typ == b"udta" {
            udta = bx(b"udta", &[k.payload]);
        }
        if &k.typ != b"trak" {
            continue;
        }
        let tk = children(k.payload)?;
        let tkhd = find(&tk, b"tkhd").ok_or_else(|| err("no tkhd"))?;
        let mut r = Rd::new(tkhd.payload);
        r.skip(4 + 8)?; // version/flags, creation, modification
        let id = r.u32()?;
        r.skip(4 + 4 + 8 + 8 + 36)?; // reserved, duration, reserved, layer/alt/vol/res, matrix
        let (w, h) = (r.u32()? >> 16, r.u32()? >> 16);
        let mdia = children(find(&tk, b"mdia").ok_or_else(|| err("no mdia"))?.payload)?;
        let mdhd = find(&mdia, b"mdhd").ok_or_else(|| err("no mdhd"))?;
        let mut r = Rd::new(mdhd.payload);
        r.skip(4 + 8)?;
        let timescale = r.u32()?;
        let hdlr = find(&mdia, b"hdlr").ok_or_else(|| err("no hdlr"))?;
        let video = hdlr.payload.get(8..12) == Some(b"vide");
        let name = hdlr.payload.get(24..).map(|b| String::from_utf8_lossy(b.split(|&c| c == 0).next().unwrap_or(&[])).into_owned()).unwrap_or_default();
        // priming = media_time of the first real (non-empty) edit
        let mut priming = 0u32;
        if let Some(edts) = find(&tk, b"edts") {
            if let Some(el) = find(&children(edts.payload)?, b"elst") {
                let mut r = Rd::new(el.payload);
                r.skip(4)?;
                let n = r.u32()?;
                for _ in 0..n {
                    let (_d, mt) = (r.u32()?, r.i32()?);
                    r.skip(4)?;
                    if mt >= 0 {
                        priming = mt as u32;
                        break;
                    }
                }
            }
        }
        let minf = children(find(&mdia, b"minf").ok_or_else(|| err("no minf"))?.payload)?;
        let stbl = children(find(&minf, b"stbl").ok_or_else(|| err("no stbl"))?.payload)?;
        let stsd = find(&stbl, b"stsd").ok_or_else(|| err("no stsd"))?;
        let entries = children(stsd.payload.get(8..).ok_or_else(|| err("short stsd"))?)?;
        if entries.is_empty() {
            return Err(err("empty stsd"));
        }
        let stsd_entries = entries.iter().map(|e| bx(&e.typ, &[e.payload])).collect();
        inits.push(TrackInit { id, timescale, video, width: w, height: h, name, priming, stsd_entries });
    }
    Ok((inits, udta))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A >4 GiB layout cannot be produced in a unit test, so check the table writer: with co64 the offsets are 64-bit.
    #[test]
    fn co64_offsets_past_4gib() {
        let init = TrackInit { id: 1, timescale: 90000, video: true, width: 2, height: 2, name: "v".into(), priming: 0, stsd_entries: vec![bx(b"avc1", &[&[0u8; 78]])] };
        let tab = TrackTables {
            samples: vec![Sample { size: 10, dur: 1500, cts: 0, key: true }],
            chunks: vec![(0, 1, 0, 1)],
            start_rel: 0,
            priming: 0,
        };
        let big = 5u64 << 30;
        let moov = build_moov(std::slice::from_ref(&init), &[], Some(&Final { tables: std::slice::from_ref(&tab), mdat_payload_off: big, co64: true }));
        let pos = moov.windows(4).position(|w| w == b"co64").expect("co64 box");
        let off = u64::from_be_bytes(moov[pos + 4 + 4 + 4..pos + 4 + 4 + 4 + 8].try_into().unwrap());
        assert_eq!(off, big);
        assert!(!moov.windows(4).any(|w| w == b"stco"));
    }

    /// Returns (flags, alternate_group) of every trak's tkhd in a moov box.
    fn tkhds(moov: &[u8]) -> Vec<(u32, u16)> {
        let kids = children(&moov[8..]).unwrap();
        kids.iter()
            .filter(|k| &k.typ == b"trak")
            .map(|k| {
                let tk = children(k.payload).unwrap();
                let p = find(&tk, b"tkhd").unwrap().payload;
                // version 0: ver+flags 4, creation 4, modification 4, id 4, reserved 4, duration 4, reserved 8, layer 2, alt group 2
                (u32::from_be_bytes(p[0..4].try_into().unwrap()) & 0x00FF_FFFF, u16::from_be_bytes(p[34..36].try_into().unwrap()))
            })
            .collect()
    }

    /// Only the first audio track (the mix) is enabled; every audio track is in alternate group 1; video unchanged.
    /// The init segment (.part) and the final moov come from the same `trak`, so both are checked.
    #[test]
    fn tkhd_flags_and_alternate_group() {
        let mk = |id: u32, video: bool| TrackInit { id, timescale: if video { 90000 } else { 48000 }, video, width: if video { 2 } else { 0 }, height: if video { 2 } else { 0 }, name: "t".into(), priming: 0, stsd_entries: vec![bx(if video { b"avc1" } else { b"mp4a" }, &[&[0u8; 78]])] };
        let inits: Vec<TrackInit> = (1..=5).map(|i| mk(i, i == 1)).collect();
        let want = vec![(3, 0), (3, 1), (2, 1), (2, 1), (2, 1)];
        assert_eq!(tkhds(&build_moov(&inits, &[], None)), want, "fragmented init (.part)");
        let tab = TrackTables { samples: vec![Sample { size: 10, dur: 1500, cts: 0, key: true }], chunks: vec![(0, 1, 0, 1)], start_rel: 0, priming: 0 };
        let tables: Vec<TrackTables> = (0..5).map(|_| TrackTables { samples: tab.samples.clone(), chunks: tab.chunks.clone(), start_rel: 0, priming: 0 }).collect();
        assert_eq!(tkhds(&build_moov(&inits, &[], Some(&Final { tables: &tables, mdat_payload_off: 100, co64: false }))), want, "final moov");
    }
}
