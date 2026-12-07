//! Integration tests: mux a libx264 Annex-B fixture (B-frames), check with ffprobe/ffmpeg, truncate + recover.
use rift_mux::*;
use std::path::{Path, PathBuf};
use std::process::Command;

const FRAME: i64 = 1500; // 90 kHz / 60

struct Au {
    annexb: Vec<u8>,
}

fn load() -> (Vec<Au>, Vec<i64>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let raw = std::fs::read(dir.join("test.h264")).unwrap();
    let pts: Vec<i64> = std::fs::read_to_string(dir.join("test.pts"))
        .unwrap()
        .lines()
        .map(|l| l.trim().parse::<i64>().unwrap() / 256)
        .collect();
    // split into access units at AUD NALs (type 9)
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
    let aus: Vec<Au> = starts.windows(2).map(|w| Au { annexb: raw[w[0]..w[1]].to_vec() }).collect();
    assert_eq!(aus.len(), pts.len(), "AU count vs pts count");
    (aus, pts)
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rift-mux-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn config(aus: &[Au]) -> TrackConfig {
    let (sps, pps) = annexb::param_sets(&aus[0].annexb);
    TrackConfig {
        name: "Video".into(),
        priming: 0,
        timescale: 90000,
        kind: TrackKind::Video(VideoConfig {
            width: 640,
            height: 360,
            sps: sps[0].clone(),
            pps: pps[0].clone(),
            colr: Some(Colr { primaries: 6, transfer: 6, matrix: 6, full_range: false }),
        }),
    }
}

fn mux_all(path: &Path, aus: &[Au], pts: &[i64], finish: bool) -> Option<PathBuf> {
    let mut m = Muxer::create_with_meta(path, &[config(aus)], "{\"qpc0_100ns\":12345}").unwrap();
    for (n, au) in aus.iter().enumerate() {
        m.write(
            0,
            Packet {
                pts: pts[n] * FRAME,
                dts: n as i64 * FRAME,
                duration: FRAME as u32,
                keyframe: annexb::has_idr(&au.annexb),
                data: annexb::to_avcc(&au.annexb),
            },
        )
        .unwrap();
    }
    if finish {
        Some(m.finish().unwrap())
    } else {
        None // dropped without finish = crash (pending fragment lost)
    }
}

fn have(tool: &str) -> bool {
    Command::new(tool).arg("-version").output().is_ok()
}

fn run(cmd: &str, args: &[&str]) -> String {
    let o = Command::new(cmd).args(args).output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn decode_clean(p: &Path) -> String {
    run("ffmpeg", &["-v", "error", "-i", p.to_str().unwrap(), "-f", "null", "-"])
}

fn nb_frames_decoded(p: &Path) -> usize {
    run("ffprobe", &["-v", "error", "-count_frames", "-select_streams", "v", "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0", p.to_str().unwrap()])
        .trim()
        .parse()
        .unwrap()
}

fn top_boxes(p: &Path) -> Vec<(String, u64, u64)> {
    let b = std::fs::read(p).unwrap();
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= b.len() {
        let mut size = u32::from_be_bytes(b[pos..pos + 4].try_into().unwrap()) as u64;
        let t = String::from_utf8_lossy(&b[pos + 4..pos + 8]).to_string();
        if size == 1 {
            size = u64::from_be_bytes(b[pos + 8..pos + 16].try_into().unwrap());
        }
        out.push((t, pos as u64, size));
        pos += size as usize;
    }
    out
}

#[test]
fn mux_probe_decode() {
    let (aus, pts) = load();
    let d = tmpdir("probe");
    let part = d.join("a.mp4.part");
    let out = mux_all(&part, &aus, &pts, true).unwrap();
    assert!(!part.exists() && out.exists());
    let boxes = top_boxes(&out);
    let order: Vec<&str> = boxes.iter().map(|b| b.0.as_str()).collect();
    println!("box order: {order:?}");
    assert_eq!(order, ["ftyp", "moov", "mdat"], "faststart: moov before mdat");
    if !have("ffprobe") || !have("ffmpeg") {
        eprintln!("ffprobe/ffmpeg missing: skipping the external checks");
        return;
    }
    let line = run("ffprobe", &["-v", "error", "-show_entries", "stream=codec_name,profile,width,height,r_frame_rate,color_space,color_transfer,color_primaries,color_range,nb_frames", "-of", "compact", out.to_str().unwrap()]);
    println!("ffprobe: {}", line.trim());
    assert!(line.contains("codec_name=h264") && line.contains("width=640") && line.contains("height=360"));
    assert!(line.contains("r_frame_rate=60/1"), "{line}");
    assert!(line.contains("color_space=smpte170m") && line.contains("color_range=tv"), "{line}");
    assert!(line.contains("nb_frames=240"), "{line}");
    let dec = decode_clean(&out);
    println!("ffmpeg decode output (must be empty): {dec:?}");
    assert!(dec.trim().is_empty(), "{dec}");
    // presentation timestamps strictly increasing
    let t = run("ffprobe", &["-v", "error", "-show_frames", "-select_streams", "v", "-show_entries", "frame=pts_time", "-of", "csv=p=0", out.to_str().unwrap()]);
    let v: Vec<f64> = t.lines().map(|l| l.trim().parse().unwrap()).collect();
    assert_eq!(v.len(), 240);
    assert!(v.windows(2).all(|w| w[1] > w[0]), "pts not strictly increasing");
    assert!((v[0] - 0.0).abs() < 1e-9);
    println!("pts_time first {} last {} (strictly increasing, 240 frames)", v[0], v[v.len() - 1]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn recover_truncated() {
    let (aus, pts) = load();
    let d = tmpdir("recover");
    let part = d.join("c.mp4.part");
    mux_all(&part, &aus, &pts, false);
    let boxes = top_boxes(&part);
    let moofs: Vec<_> = boxes.iter().filter(|b| b.0 == "moof").cloned().collect();
    let mdats: Vec<_> = boxes.iter().filter(|b| b.0 == "mdat").cloned().collect();
    assert!(moofs.len() >= 3, "need >= 3 fragments, got {}", moofs.len());
    let end_of = |i: usize| mdats[i].1 + mdats[i].2;
    // (label, truncation offset, complete fragments expected)
    let cases: Vec<(&str, u64, usize)> = vec![
        ("inside moof #2", moofs[1].1 + 20, 1),
        ("inside mdat #2 (start)", mdats[1].1 + 9, 1),
        ("inside mdat #3 (middle)", mdats[2].1 + mdats[2].2 / 2, 2),
        ("exactly at boundary after #2", end_of(1), 2),
        ("3 bytes into moof #3 header", end_of(1) + 3, 2),
        ("one byte short of the end", end_of(moofs.len() - 1) - 1, moofs.len() - 1),
        ("whole file", end_of(moofs.len() - 1), moofs.len()),
    ];
    let ext = have("ffmpeg") && have("ffprobe");
    for (i, (label, off, frags)) in cases.iter().enumerate() {
        let p = d.join(format!("t{i}.mp4.part"));
        let bytes = std::fs::read(&part).unwrap();
        std::fs::write(&p, &bytes[..*off as usize]).unwrap();
        let out = recover(&p).unwrap();
        assert!(out.exists() && !p.exists());
        let mut line = format!("recover {label:<32} cut at {off:>7}: ");
        if ext {
            let dec = decode_clean(&out);
            assert!(dec.trim().is_empty(), "{label}: decode errors: {dec}");
            let n = nb_frames_decoded(&out);
            line += &format!("{n} frames, decode clean");
            // every fragment here is one 60-frame GOP
            assert_eq!(n, frags * 60, "{label}");
        }
        println!("{line}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn start_at_starts_at_the_next_keyframe() {
    let (aus, pts) = load();
    let d = tmpdir("trim");
    let part = d.join("t.mp4.part");
    let mut m = Muxer::create(&part, &[config(&aus)]).unwrap();
    m.start_at = Some(1.5);
    for (n, au) in aus.iter().enumerate() {
        m.write(0, Packet { pts: pts[n] * FRAME, dts: n as i64 * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(&au.annexb), data: annexb::to_avcc(&au.annexb) }).unwrap();
    }
    let out = m.finish().unwrap();
    if have("ffmpeg") && have("ffprobe") {
        let dec = decode_clean(&out);
        assert!(dec.trim().is_empty(), "{dec}");
        let n = nb_frames_decoded(&out);
        println!("start_at 1.5 s kept {n} frames (first fragment starting at or after it is 2.0 s => 120)");
        assert_eq!(n, 120);
        let t = run("ffprobe", &["-v", "error", "-show_entries", "format=start_time", "-of", "csv=p=0", out.to_str().unwrap()]);
        assert!(t.trim().parse::<f64>().unwrap().abs() < 0.001, "start_time {t}");
    }
    let _ = std::fs::remove_dir_all(&d);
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

fn av_mux(path: &Path, finish: bool) -> Option<PathBuf> {
    let (aus, pts) = load();
    let aac = adts_frames(&std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test.aac")).unwrap());
    let asc = [0x11u8, 0x90]; // AAC-LC 48 kHz stereo
    let tracks = vec![
        config(&aus),
        TrackConfig {
            name: "Mix".into(),
            priming: 1024,
            timescale: 48000,
            kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &asc, 160000) }),
        },
        TrackConfig {
            name: "Game".into(),
            priming: 1024,
            timescale: 48000,
            kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &asc, 160000) }),
        },
    ];
    let mut m = Muxer::create(path, &tracks).unwrap();
    let mut ai = 0usize;
    for (n, au) in aus.iter().enumerate() {
        // audio up to this video frame's time
        while ai < aac.len() && (ai as i64 * 1024) * 90000 / 48000 <= n as i64 * FRAME {
            for t in [1usize, 2] {
                m.write(t, Packet { pts: ai as i64 * 1024 - 1024, dts: ai as i64 * 1024, duration: 1024, keyframe: true, data: aac[ai].clone() }).unwrap();
            }
            ai += 1;
        }
        m.write(0, Packet { pts: pts[n] * FRAME, dts: n as i64 * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(&au.annexb), data: annexb::to_avcc(&au.annexb) }).unwrap();
    }
    if finish {
        Some(m.finish().unwrap())
    } else {
        None
    }
}

#[test]
fn audio_tracks_final_and_recover() {
    if !have("ffprobe") || !have("ffmpeg") {
        return;
    }
    let d = tmpdir("av");
    let out = av_mux(&d.join("a.mp4.part"), true).unwrap();
    let p = run("ffprobe", &["-v", "error", "-show_entries", "stream=codec_name,codec_type,sample_rate,channels,start_time,duration:stream_tags=handler_name", "-of", "compact", out.to_str().unwrap()]);
    println!("{}", p.trim());
    assert!(p.contains("codec_name=aac") && p.contains("handler_name=Mix") && p.contains("handler_name=Game"), "{p}");
    let dec = run("ffmpeg", &["-v", "error", "-i", out.to_str().unwrap(), "-map", "0", "-f", "null", "-"]);
    assert!(dec.trim().is_empty(), "{dec}");
    // recover: kill after the last complete fragment
    let part = d.join("b.mp4.part");
    av_mux(&part, false);
    let bytes = std::fs::read(&part).unwrap();
    let cut = bytes.len() - 5000;
    let cp = d.join("c.mp4.part");
    std::fs::write(&cp, &bytes[..cut]).unwrap();
    let r = recover(&cp).unwrap();
    let dec = run("ffmpeg", &["-v", "error", "-i", r.to_str().unwrap(), "-map", "0", "-f", "null", "-"]);
    assert!(dec.trim().is_empty(), "{dec}");
    let p = run("ffprobe", &["-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "compact", r.to_str().unwrap()]);
    println!("recovered: {}", p.trim().replace('\n', " "));
    let _ = std::fs::remove_dir_all(&d);
}

/// (flags, alternate_group) of every tkhd inside the moov of `p` (the .part's init segment or a final file).
fn tkhds(p: &Path) -> Vec<(u32, u16)> {
    let b = std::fs::read(p).unwrap();
    let (_, off, size) = top_boxes(p).into_iter().find(|(t, _, _)| t == "moov").unwrap();
    let moov = &b[off as usize..(off + size) as usize];
    let mut out = Vec::new();
    for i in 4..moov.len().saturating_sub(40) {
        if &moov[i..i + 4] == b"tkhd" {
            let flags = u32::from_be_bytes(moov[i + 4..i + 8].try_into().unwrap()) & 0x00FF_FFFF;
            out.push((flags, u16::from_be_bytes(moov[i + 4 + 34..i + 4 + 36].try_into().unwrap())));
        }
    }
    out
}

#[test]
fn only_the_first_audio_track_is_enabled_and_all_audio_is_one_alternate_group() {
    let (aus, pts) = load();
    let d = tmpdir("tkhd");
    let asc = [0x11u8, 0x90];
    let mut tracks = vec![config(&aus)];
    for n in ["Mix", "Game", "Spotify", "Discord"] {
        tracks.push(TrackConfig { name: n.into(), priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &asc, 160000) }) });
    }
    let part = d.join("m.mp4.part");
    let mut m = Muxer::create(&part, &tracks).unwrap();
    for (n, au) in aus.iter().enumerate().take(130) {
        m.write(0, Packet { pts: pts[n] * FRAME, dts: n as i64 * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(&au.annexb), data: annexb::to_avcc(&au.annexb) }).unwrap();
    }
    for t in 1..=4 {
        m.write(t, Packet { pts: -1024, dts: 0, duration: 1024, keyframe: true, data: vec![0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c] }).unwrap();
    }
    // the .part's init segment, as left on disk
    let want = vec![(3, 0), (3, 1), (2, 1), (2, 1), (2, 1)];
    let out = m.finish().unwrap();
    assert_eq!(tkhds(&out), want, "final file");
    // an unfinished .part keeps the same flags
    let part2 = d.join("n.mp4.part");
    let mut m2 = Muxer::create(&part2, &tracks).unwrap();
    for (n, au) in aus.iter().enumerate().take(5) {
        m2.write(0, Packet { pts: pts[n] * FRAME, dts: n as i64 * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(&au.annexb), data: annexb::to_avcc(&au.annexb) }).unwrap();
    }
    assert_eq!(tkhds(&part2), want, ".part init segment");
    drop(m2);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn recover_garbage_tail_and_existing_mp4() {
    let (aus, pts) = load();
    let d = tmpdir("robust");
    let part = d.join("g.mp4.part");
    mux_all(&part, &aus, &pts, false);
    let good = std::fs::read(&part).unwrap();
    // (6) a bogus moof (valid box header, garbage payload) followed by junk after the last good fragment
    let mut bad = good.clone();
    bad.extend_from_slice(&40u32.to_be_bytes());
    bad.extend_from_slice(b"moof");
    bad.extend_from_slice(&[0xAB; 32]);
    bad.extend_from_slice(&16u32.to_be_bytes());
    bad.extend_from_slice(b"mdat");
    bad.extend_from_slice(&[0u8; 8]);
    let p2 = d.join("h.mp4.part");
    std::fs::write(&p2, &bad).unwrap();
    let out = recover(&p2).expect("garbage moof must be treated as the tail");
    assert!(out.exists() && !p2.exists());
    if have("ffmpeg") {
        assert!(decode_clean(&out).trim().is_empty());
    }
    // (7) recover() with a complete .mp4 already there keeps it and removes the .part; stale .tmp is cleaned
    let before = std::fs::read(&out).unwrap();
    let p3 = d.join("h.mp4.part");
    std::fs::write(&p3, &good[..good.len() - 100]).unwrap();
    std::fs::write(d.join("h.mp4.tmp"), b"stale").unwrap();
    let again = recover(&p3).unwrap();
    assert_eq!(again, out);
    assert_eq!(std::fs::read(&out).unwrap(), before, "existing complete mp4 must not be overwritten");
    assert!(!p3.exists() && !d.join("h.mp4.tmp").exists());
    // the cut of a file finalised earlier is unknown (None), not 0
    std::fs::write(&p3, &good[..good.len() - 100]).unwrap();
    let (again2, cut_unknown) = rift_mux::recover_cut(&p3, Some(1.0)).unwrap();
    assert_eq!(again2, out);
    assert_eq!(cut_unknown, None);
    assert!(!p3.exists());
    // (5) dropping a Muxer without finish leaves a recoverable .part (pending fragment flushed)
    let p4 = d.join("i.mp4.part");
    {
        let mut m = Muxer::create(&p4, &[config(&aus)]).unwrap();
        for (n, au) in aus.iter().take(100).enumerate() {
            m.write(0, Packet { pts: pts[n] * FRAME, dts: n as i64 * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(&au.annexb), data: annexb::to_avcc(&au.annexb) }).unwrap();
        }
    } // dropped here
    let r = recover(&p4).unwrap();
    if have("ffmpeg") && have("ffprobe") {
        assert!(decode_clean(&r).trim().is_empty());
        assert_eq!(nb_frames_decoded(&r), 100, "the pending fragment must have been flushed on drop");
    }
    let _ = std::fs::remove_dir_all(&d);
}

fn write_all_frames(path: &Path, aus: &[Au], pts: &[i64]) {
    let mut m = Muxer::create(path, &[config(aus)]).unwrap();
    for (n, au) in aus.iter().enumerate() {
        m.write(0, Packet { pts: pts[n] * FRAME, dts: n as i64 * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(&au.annexb), data: annexb::to_avcc(&au.annexb) }).unwrap();
    }
    // dropped without finish: a recoverable .part
}

#[test]
fn recover_cut_reports_where_the_kept_video_starts() {
    let (aus, pts) = load();
    let d = tmpdir("cut");
    let part = d.join("c.mp4.part");
    write_all_frames(&part, &aus, &pts);
    // (a) start_at inside a fragment: the kept video starts at the NEXT fragment (a keyframe)
    let (out, cut) = rift_mux::recover_cut(&part, Some(1.5)).unwrap();
    let cut = cut.unwrap();
    assert!(out.exists() && !part.exists());
    assert!((cut - 2.0).abs() < 0.02, "the 1.0-2.0 s fragment holds 1.5 s, so the cut is the next one: cut {cut}");
    // untrimmed: starts at 0
    let part2 = d.join("u.mp4.part");
    write_all_frames(&part2, &aus, &pts);
    let (_, cut0) = rift_mux::recover_cut(&part2, None).unwrap();
    let cut0 = cut0.unwrap();
    assert_eq!(cut0, 0.0);
    // a start_at before the first fragment boundary starts at the first boundary
    let part3 = d.join("e.mp4.part");
    write_all_frames(&part3, &aus, &pts);
    let (_, cut3) = rift_mux::recover_cut(&part3, Some(0.4)).unwrap();
    let cut3 = cut3.unwrap();
    assert!((cut3 - 1.0).abs() < 0.02, "cut {cut3}");
    // (b) start_at exactly on a fragment start keeps that fragment
    let part4 = d.join("x.mp4.part");
    write_all_frames(&part4, &aus, &pts);
    let (_, cut4) = rift_mux::recover_cut(&part4, Some(1.0)).unwrap();
    let cut4 = cut4.unwrap();
    assert!((cut4 - 1.0).abs() < 0.02, "cut {cut4}");
    // (c) start_at beyond the last fragment start: fallback keeps the last fragment (never an empty file)
    let part5 = d.join("f.mp4.part");
    write_all_frames(&part5, &aus, &pts);
    let (out5, cut5) = rift_mux::recover_cut(&part5, Some(3.5)).unwrap();
    let cut5 = cut5.unwrap();
    assert!(cut5 > 0.0 && cut5 <= 3.5, "fallback cut {cut5}");
    assert!(out5.exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn trim_sanity_check_is_recorder_pys() {
    use rift_mux::trim_plausible;
    assert!(trim_plausible(100.0, 80.0, 20.0));
    assert!(trim_plausible(100.0, 76.0, 20.0), "5 s of slack");
    assert!(!trim_plausible(100.0, 70.0, 20.0));
    assert!(!trim_plausible(100.0, 0.0, 120.0), "an empty cut is never believed");
    assert!(trim_plausible(10.0, 1.0, 100.0), "start_at beyond the end keeps the last fragment");
}

#[test]
fn empty_and_header_only_parts_do_not_panic() {
    let (aus, _) = load();
    let d = tmpdir("empty");
    // 0 bytes: not a recording
    let zero = d.join("z.mp4.part");
    std::fs::write(&zero, b"").unwrap();
    assert!(rift_mux::fragment_count(&zero).is_err());
    assert!(rift_mux::recover(&zero).is_err());
    // junk
    let junk = d.join("j.mp4.part");
    std::fs::write(&junk, b"not an mp4 at all, just text").unwrap();
    assert!(rift_mux::fragment_count(&junk).is_err());
    // header only (the session died right after the muxer was created): zero fragments, no panic
    let head = d.join("h.mp4.part");
    drop(Muxer::create(&head, &[config(&aus)]).unwrap());
    assert_eq!(rift_mux::fragment_count(&head).unwrap(), 0);
    let r = rift_mux::recover_cut(&head, Some(3.0));
    println!("header-only recover: {r:?}");
    let _ = std::fs::remove_dir_all(&d);
}
