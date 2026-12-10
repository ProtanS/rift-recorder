//! Writes a recording whose video changes size in the middle (1440p -> 1080p -> 1440p), from real encoder output.
//!
//!   switchdemo OUT.mp4 [--mode a|a-inband|b|c] [--aac FILE.aac] SEG:WxH [SEG:WxH ...]
//!
//! SEG = path prefix of `SEG.h264` (Annex-B, IDR first, e.g. ffmpeg `-c copy -bsf:v h264_mp4toannexb -f h264`) and
//! `SEG.pkts` (`ffprobe -select_streams v -show_entries packet=pts,dts -of csv=p=0`: one `pts,dts` line per access unit
//! in decode order, 256 units per frame at 60 fps). Segments are joined back to back.
//! Modes (the representations compared in the dynamic-quality proof): `a` = second avc1 sample entry through
//! `Muxer::switch_video` (the one the recorder uses); `a-inband` = the same with SPS/PPS also kept in the samples;
//! `b` = one avc1 entry, new SPS/PPS only in-band before the IDR; `c` = like b with the entry renamed avc3.
use rift_mux::*;
use std::path::Path;

const FRAME: i64 = 1500; // 90 kHz / 60

struct Au {
    annexb: Vec<u8>,
    pts: i64, // frames
}

fn split_aus(raw: &[u8]) -> Vec<Vec<u8>> {
    // an access unit starts at the first AUD/SPS/PPS/SEI/slice after a slice of the previous one (single slice per frame)
    let mut starts = Vec::new();
    let (mut i, mut have_slice) = (0usize, false);
    while i + 4 < raw.len() {
        if raw[i] == 0 && raw[i + 1] == 0 && raw[i + 2] == 1 {
            let t = raw[i + 3] & 0x1f;
            let slice = matches!(t, 1 | 5);
            let first_mb0 = slice && raw[i + 4] & 0x80 != 0;
            let begins = matches!(t, 6 | 7 | 8 | 9) || first_mb0;
            if begins && have_slice {
                starts.push(if i > 0 && raw[i - 1] == 0 { i - 1 } else { i });
                have_slice = false;
            }
            if slice {
                have_slice = true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut v = vec![0];
    v.extend(starts);
    v.push(raw.len());
    v.windows(2).map(|w| raw[w[0]..w[1]].to_vec()).collect()
}

/// Length-prefixed sample keeping SPS/PPS (types 7, 8) in-band; AUDs dropped.
fn to_avcc_inband(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for n in annexb::split_nals(d) {
        if annexb::nal_type(n) == 9 {
            continue;
        }
        out.extend_from_slice(&(n.len() as u32).to_be_bytes());
        out.extend_from_slice(n);
    }
    out
}

fn adts_frames(raw: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 7 <= raw.len() {
        let len = (((raw[p + 3] & 3) as usize) << 11) | ((raw[p + 4] as usize) << 3) | (raw[p + 5] as usize >> 5);
        let hdr = if raw[p + 1] & 1 == 0 { 9 } else { 7 };
        out.push(raw[p + hdr..p + len].to_vec());
        p += len;
    }
    out
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut mode = "a".to_string();
    let mut aac: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--mode" || args[i] == "--aac" {
            let v = args.remove(i + 1);
            if args.remove(i) == "--mode" {
                mode = v;
            } else {
                aac = Some(v);
            }
        } else {
            i += 1;
        }
    }
    let out = args[0].clone();
    let part = format!("{out}.part");
    let mut segs: Vec<(Vec<Au>, u32, u32)> = Vec::new();
    for s in &args[1..] {
        let (prefix, wh) = s.rsplit_once(':').expect("SEG:WxH");
        let (w, h) = wh.split_once('x').expect("WxH");
        let aus = split_aus(&std::fs::read(format!("{prefix}.h264")).unwrap());
        let pkts = std::fs::read_to_string(format!("{prefix}.pkts")).unwrap();
        let pts: Vec<i64> = pkts.lines().filter(|l| !l.trim().is_empty()).map(|l| l.split(',').next().unwrap().trim().parse::<i64>().unwrap() / 256).collect();
        assert_eq!(aus.len(), pts.len(), "{prefix}: access units vs packets");
        segs.push((aus.into_iter().zip(pts).map(|(annexb, pts)| Au { annexb, pts }).collect(), w.parse().unwrap(), h.parse().unwrap()));
    }
    let cfg_of = |aus: &[Au], w: u32, h: u32| {
        let (sps, pps) = annexb::param_sets(&aus[0].annexb);
        VideoConfig { width: w, height: h, sps: sps[0].clone(), pps: pps[0].clone(), colr: Some(Colr { primaries: 1, transfer: 1, matrix: 1, full_range: false }) }
    };
    let mut tracks = vec![TrackConfig { name: "Video".into(), priming: 0, timescale: 90000, kind: TrackKind::Video(cfg_of(&segs[0].0, segs[0].1, segs[0].2)) }];
    let frames_audio = aac.as_ref().map(|p| adts_frames(&std::fs::read(p).unwrap()));
    if frames_audio.is_some() {
        tracks.push(TrackConfig { name: "Mix".into(), priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &[0x11, 0x90], 160000) }) });
    }
    let _ = std::fs::remove_file(&part);
    let mut m = Muxer::create(Path::new(&part), &tracks).unwrap();
    let (mut n, mut ai) = (0i64, 0usize);
    for (si, (aus, w, h)) in segs.iter().enumerate() {
        if si > 0 && (mode == "a" || mode == "a-inband") {
            m.switch_video(&cfg_of(aus, *w, *h)).unwrap();
        }
        let base = n;
        for au in aus {
            if let Some(fr) = &frames_audio {
                while (ai as i64 * 1024) * 90000 / 48000 <= n * FRAME {
                    m.write(1, Packet { pts: ai as i64 * 1024 - 1024, dts: ai as i64 * 1024, duration: 1024, keyframe: true, data: fr[ai % fr.len()].clone() }).unwrap();
                    ai += 1;
                }
            }
            let data = if mode == "a" { annexb::to_avcc(&au.annexb) } else { to_avcc_inband(&au.annexb) };
            m.write(0, Packet { pts: (base + au.pts) * FRAME, dts: n * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(&au.annexb), data }).unwrap();
            n += 1;
        }
    }
    let fin = m.finish().unwrap();
    if mode == "c" {
        // avc1 -> avc3: parameter sets are always in-band
        let mut b = std::fs::read(&fin).unwrap();
        let mut k = 0;
        for p in 64..b.len() - 4 {
            if &b[p..p + 4] == b"avc1" {
                b[p + 3] = b'3';
                k += 1;
            }
        }
        assert_eq!(k, 1);
        std::fs::write(&fin, b).unwrap();
    }
    println!("{} frames -> {} ({} bytes), mode {mode}", n, fin.display(), std::fs::metadata(&fin).unwrap().len());
}
