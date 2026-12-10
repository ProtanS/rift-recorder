//! Integration tests: mux a libx264 Annex-B fixture (B-frames), check with ffprobe/ffmpeg, truncate + recover.
use rift_mux::*;
use std::path::{Path, PathBuf};
use std::process::Command;

const FRAME: i64 = 1500; // 90 kHz / 60

struct Au {
    annexb: Vec<u8>,
}

fn load() -> (Vec<Au>, Vec<i64>) {
    load_fix("test")
}

fn load_fix(stem: &str) -> (Vec<Au>, Vec<i64>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let raw = std::fs::read(dir.join(format!("{stem}.h264"))).unwrap();
    let pts: Vec<i64> = std::fs::read_to_string(dir.join(format!("{stem}.pts")))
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

// ---- size switch (dynamic quality): 640x360 (4 s) -> 480x270 (2 s) -> 640x360 (4 s), 600 frames, with a Mix track

fn vcfg(aus: &[Au], w: u32, h: u32) -> VideoConfig {
    match config(aus).kind {
        TrackKind::Video(mut v) => {
            v.width = w;
            v.height = h;
            v
        }
        _ => unreachable!(),
    }
}

/// `squeeze`: the old recorder's timestamps (dts = decode index, pts = real time with a 30-frame hole from frame 100 on).
fn switch_mux(path: &Path, finish: bool, squeeze: bool) -> Option<PathBuf> {
    let (a, apts) = load();
    let (b, bpts) = load_fix("test2");
    let aac = adts_frames(&std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test.aac")).unwrap());
    let tracks = vec![
        config(&a),
        TrackConfig { name: "Mix".into(), priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &[0x11, 0x90], 160000) }) },
    ];
    let mut m = Muxer::create(path, &tracks).unwrap();
    let (mut n, mut ai) = (0i64, 0usize);
    for (si, (aus, pts, w, h)) in [(&a, &apts, 640, 360), (&b, &bpts, 480, 270), (&a, &apts, 640, 360)].into_iter().enumerate() {
        if si > 0 {
            m.switch_video(&vcfg(aus, w, h)).unwrap();
        }
        let base = n;
        for (k, au) in aus.iter().enumerate() {
            while (ai as i64 * 1024) * 90000 / 48000 <= n * FRAME {
                m.write(1, Packet { pts: ai as i64 * 1024 - 1024, dts: ai as i64 * 1024, duration: 1024, keyframe: true, data: aac[ai % aac.len()].clone() }).unwrap();
                ai += 1;
            }
            let hole = if squeeze && n >= 100 { 30 } else { 0 };
            m.write(0, Packet { pts: (base + pts[k] + hole) * FRAME, dts: n * FRAME, duration: FRAME as u32, keyframe: annexb::has_idr(&au.annexb), data: annexb::to_avcc(&au.annexb) }).unwrap();
            n += 1;
        }
    }
    if finish {
        Some(m.finish().unwrap())
    } else {
        None
    }
}

/// Run-length list of the decoded frame sizes in presentation order.
fn frame_sizes(p: &Path) -> Vec<(u32, u32, usize)> {
    let out = run("ffprobe", &["-v", "error", "-select_streams", "v", "-show_entries", "frame=width,height", "-of", "csv=p=0", p.to_str().unwrap()]);
    let mut v: Vec<(u32, u32, usize)> = Vec::new();
    for l in out.lines().filter(|l| l.contains(',')) {
        let (w, h) = l.split_once(',').unwrap();
        let (w, h) = (w.trim().parse().unwrap(), h.trim().parse().unwrap());
        match v.last_mut() {
            Some(r) if (r.0, r.1) == (w, h) => r.2 += 1,
            _ => v.push((w, h, 1)),
        }
    }
    v
}

/// Number of sample entries in each track's stsd of a finished file.
fn stsd_counts(p: &Path) -> Vec<u32> {
    let b = std::fs::read(p).unwrap();
    (0..b.len() - 16).filter(|&i| &b[i..i + 4] == b"stsd").map(|i| u32::from_be_bytes(b[i + 8..i + 12].try_into().unwrap())).collect()
}

fn assert_clean(p: &Path) {
    let d = run("ffmpeg", &["-v", "error", "-i", p.to_str().unwrap(), "-map", "0", "-f", "null", "-"]);
    assert!(d.trim().is_empty(), "decode errors in {}: {d}", p.display());
}

const SWITCHED: [(u32, u32, usize); 3] = [(640, 360, 240), (480, 270, 120), (640, 360, 240)];

#[test]
fn switch_survives_finish() {
    if !have("ffprobe") || !have("ffmpeg") {
        return;
    }
    let d = tmpdir("sw-finish");
    let out = switch_mux(&d.join("a.mp4.part"), true, false).unwrap();
    let order: Vec<String> = top_boxes(&out).into_iter().map(|b| b.0).collect();
    assert_eq!(order, ["ftyp", "moov", "mdat"]);
    assert_eq!(stsd_counts(&out), [2, 1], "two video entries (the return to 640x360 reuses entry 1), one audio");
    assert_clean(&out);
    assert_eq!(frame_sizes(&out), SWITCHED);
    let dur = duration_of(&out);
    assert!((dur - 10.0).abs() < 0.05, "duration {dur}");
    assert!((rift_mux::demux::duration_secs(&out).unwrap() - 10.0).abs() < 0.05);
    // audio extraction ignores the video switch
    assert_eq!(rift_mux::demux::audio_track_count(&out).unwrap(), 1);
    let m4a = d.join("mix.m4a");
    rift_mux::demux::extract_audio_track(&out, 1, &m4a).unwrap();
    assert_clean(&m4a);
    // every IDR carries its SPS/PPS in-band
    let idrs = run("ffprobe", &["-v", "error", "-select_streams", "v", "-show_entries", "packet=flags", "-of", "csv=p=0", out.to_str().unwrap()]);
    assert_eq!(idrs.lines().filter(|l| l.starts_with('K')).count(), 4 + 2 + 4);
    let _ = std::fs::remove_dir_all(&d);
}

fn duration_of(p: &Path) -> f64 {
    run("ffprobe", &["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", p.to_str().unwrap()]).trim().parse().unwrap()
}

#[test]
fn switch_survives_recover() {
    if !have("ffprobe") || !have("ffmpeg") {
        return;
    }
    let d = tmpdir("sw-recover");
    // dropped without finish: the last fragment is flushed, everything is recoverable
    let part = d.join("a.mp4.part");
    switch_mux(&part, false, false);
    let bytes = std::fs::read(&part).unwrap();
    let r = recover(&part).unwrap();
    assert_eq!(stsd_counts(&r), [2, 1]);
    assert_clean(&r);
    assert_eq!(frame_sizes(&r), SWITCHED);
    // cut at the switch: inside the rrsd box, right after it, and inside the fragment that uses it
    let rr = bytes.windows(4).position(|w| w == b"rrsd").unwrap() - 4;
    let rr_len = u32::from_be_bytes(bytes[rr..rr + 4].try_into().unwrap()) as usize;
    for (name, at) in [("in-rrsd", rr + 10), ("after-rrsd", rr + rr_len), ("in-fragment", rr + rr_len + 5000)] {
        let p = d.join(format!("{name}.mp4.part"));
        std::fs::write(&p, &bytes[..at]).unwrap();
        let r = recover(&p).unwrap();
        assert_clean(&r);
        let sizes = frame_sizes(&r);
        assert_eq!(sizes.len(), 1, "{name}: only the 640x360 part before the switch survives: {sizes:?}");
        assert_eq!(stsd_counts(&r), [1, 1], "{name}: the unused entry is not written");
    }
    // cut well after the switch: both sizes, clean
    let p = d.join("late.mp4.part");
    std::fs::write(&p, &bytes[..bytes.len() - 40_000]).unwrap();
    let r = recover(&p).unwrap();
    assert_clean(&r);
    let sizes = frame_sizes(&r);
    assert!(sizes.len() >= 2 && sizes[0].0 == 640 && sizes[1].0 == 480, "{sizes:?}");
    // loading-screen trim that drops the whole first size: entry 1 is the one the first kept sample uses
    let part = d.join("t.mp4.part");
    switch_mux(&part, false, false);
    let (r, cut) = recover_cut(&part, Some(5.0)).unwrap();
    assert!((cut.unwrap() - 5.0).abs() < 0.01);
    assert_clean(&r);
    let sizes = frame_sizes(&r);
    assert_eq!(sizes.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(480, 270), (640, 360)], "{sizes:?}");
    assert_eq!(stsd_counts(&r), [2, 1]);
    let p = run("ffprobe", &["-v", "error", "-select_streams", "v", "-show_entries", "stream=width,height", "-of", "csv=p=0", r.to_str().unwrap()]);
    assert_eq!(p.trim(), "480,270", "the stream starts from the entry of its first sample");
    // a trim that keeps only one size leaves one entry
    let part = d.join("u.mp4.part");
    switch_mux(&part, false, false);
    let (r, _) = recover_cut(&part, Some(4.0)).unwrap();
    assert_eq!(stsd_counts(&r)[0], 2);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn clip_across_a_switch() {
    if !have("ffprobe") || !have("ffmpeg") {
        return;
    }
    let d = tmpdir("sw-clip");
    let out = switch_mux(&d.join("a.mp4.part"), true, false).unwrap();
    let dst = d.join("clip.mp4");
    let info = rift_mux::clip::cut(&out, &dst, 3.2, 7.0, rift_mux::clip::AudioPick::Mix).unwrap();
    println!("{info:?}");
    assert!((info.video_start - 3.0).abs() < 0.02, "{info:?}");
    assert_eq!(stsd_counts(&dst), [2, 1]);
    assert_clean(&dst);
    let sizes = frame_sizes(&dst);
    assert_eq!(sizes.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(640, 360), (480, 270), (640, 360)], "{sizes:?}");
    assert_eq!(sizes[1].2, 120);
    assert!((duration_of(&dst) - 3.8).abs() < 0.1, "{}", duration_of(&dst));
    // estimate is the real size here too
    assert_eq!(rift_mux::clip::estimate(&out, 3.2, 7.0, rift_mux::clip::AudioPick::Mix).unwrap(), std::fs::metadata(&dst).unwrap().len());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn clip_after_a_switch() {
    if !have("ffprobe") || !have("ffmpeg") {
        return;
    }
    let d = tmpdir("sw-clip2");
    let out = switch_mux(&d.join("a.mp4.part"), true, false).unwrap();
    let dst = d.join("clip.mp4");
    rift_mux::clip::cut(&out, &dst, 4.5, 5.8, rift_mux::clip::AudioPick::Mix).unwrap();
    assert_eq!(stsd_counts(&dst), [1, 1], "only the entry the clip uses");
    assert_clean(&dst);
    let sizes = frame_sizes(&dst);
    assert_eq!(sizes.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(480, 270)]);
    let wh = run("ffprobe", &["-v", "error", "-select_streams", "v", "-show_entries", "stream=width,height", "-of", "csv=p=0", dst.to_str().unwrap()]);
    assert_eq!(wh.trim(), "480,270");
    // a clip in the last 640x360 part uses entry 1 again, not the middle entry
    let dst2 = d.join("clip2.mp4");
    rift_mux::clip::cut(&out, &dst2, 8.0, 9.0, rift_mux::clip::AudioPick::Mix).unwrap();
    assert_eq!(stsd_counts(&dst2), [1, 1]);
    assert_eq!(frame_sizes(&dst2).iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), [(640, 360)]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn retime_keeps_entries() {
    if !have("ffprobe") || !have("ffmpeg") {
        return;
    }
    let d = tmpdir("sw-retime");
    let out = switch_mux(&d.join("a.mp4.part"), true, true).unwrap();
    let dst = d.join("fixed.mp4");
    let info = rift_mux::clip::retime(&out, &dst).unwrap().expect("the squeezed file needs repair");
    assert!(info.video_secs_after > info.video_secs_before + 0.4, "{info:?}");
    assert_eq!(stsd_counts(&dst), [2, 1]);
    assert_clean(&dst);
    assert_eq!(frame_sizes(&dst), SWITCHED);
    assert_eq!(rift_mux::clip::retime(&dst, &d.join("again.mp4")).unwrap(), None, "already right");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn switch_rules() {
    let d = tmpdir("sw-rules");
    let (a, apts) = load();
    let (b, _) = load_fix("test2");
    let part = d.join("r.mp4.part");
    let mut m = Muxer::create(&part, &[config(&a)]).unwrap();
    // identical config: nothing to switch
    m.switch_video(&vcfg(&a, 640, 360)).unwrap();
    m.switch_video(&vcfg(&b, 480, 270)).unwrap();
    // the first packet after a switch must be an IDR
    let delta = a.iter().position(|x| !annexb::has_idr(&x.annexb)).unwrap();
    let e = m.write(0, Packet { pts: 0, dts: 0, duration: 1500, keyframe: false, data: annexb::to_avcc(&a[delta].annexb) }).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    let _ = apts;
    drop(m);
    let _ = std::fs::remove_dir_all(&d);
}
