//! Clips: Jason cuts a range out of a recording into `<home>\Clips\<YYYY-MM-DD HH-MM> <Champion|Fortnite> <name>.mp4`
//! (a faststart stream copy, see `rift_mux::clip`) with a sidecar `<same stem>.json`. This module is the naming, the
//! sidecar, the listing, the delete and the one-cut-at-a-time rule; the routes are in server.rs.
use crate::library::Entry;
use crate::util::{iso_utc, local_utc_offset_minutes, now_secs, write_atomic};
use rift_core::config::{CLIPS_DIR_NAME, DEFAULT_CHAMP_NAME};
use rift_mux::clip::{self, AudioPick, ClipInfo};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

/// Longest title in a file name, characters.
pub const MAX_TITLE_CHARS: usize = 80;

#[derive(Debug, PartialEq)]
pub enum ClipError {
    /// 400: a message for the user
    Bad(String),
    /// 409: a cut is already running
    Busy,
    /// 404
    NotFound,
    /// 500
    Io(String),
}

pub fn clips_dir(home: &Path) -> PathBuf {
    home.join(CLIPS_DIR_NAME)
}

/// "mix" | "all" | a track number (also as a numeric string).
pub fn parse_audio(v: Option<&Value>) -> Result<AudioPick, String> {
    let bad = || "audio must be \"mix\", \"all\" or a track number (1 or more)".to_string();
    match v {
        None | Some(Value::Null) => Ok(AudioPick::Mix),
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "mix" => Ok(AudioPick::Mix),
            "all" => Ok(AudioPick::All),
            t => t.parse::<usize>().ok().filter(|n| *n >= 1).map(AudioPick::Track).ok_or_else(bad),
        },
        Some(Value::Number(n)) => n.as_u64().filter(|n| *n >= 1 && *n < 1000).map(|n| AudioPick::Track(n as usize)).ok_or_else(bad),
        _ => Err(bad()),
    }
}

pub fn audio_json(a: AudioPick) -> Value {
    match a {
        AudioPick::Mix => json!("mix"),
        AudioPick::All => json!("all"),
        AudioPick::Track(n) => json!(n),
    }
}

/// Windows-invalid characters `<>:"/\|?*` and control characters removed, trimmed, at most 80 characters (and no
/// trailing dot or space, which Windows drops). May be empty.
pub fn sanitize_title(raw: &str) -> String {
    let kept: String = raw.chars().filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')).collect();
    let cut: String = kept.trim().chars().take(MAX_TITLE_CHARS).collect();
    cut.trim_end_matches(|c: char| c == '.' || c.is_whitespace()).trim_start().to_string()
}

/// "clip 0-30" for a 30 s clip, "clip 1-15" for 75 s.
pub fn default_title(secs: f64) -> String {
    let s = secs.round().max(0.0) as u64;
    format!("clip {}-{:02}", s / 60, s % 60)
}

/// "2026-12-08 20-14" from a recorder file name "2026-12-08 20-14 Rengar (NA1_1)".
fn stamp_from_stem(stem: &str) -> Option<String> {
    let mut w = stem.split_whitespace();
    let (d, t) = (w.next()?, w.next()?);
    let ok_d = d.len() == 10 && d.char_indices().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() });
    let ok_t = t.len() >= 5 && t.as_bytes()[2] == b'-' && t.chars().take(5).enumerate().all(|(i, c)| i == 2 || c.is_ascii_digit());
    (ok_d && ok_t).then(|| format!("{d} {}", &t[..5]))
}

fn stamp_from_secs(secs: i64) -> String {
    let local = secs + local_utc_offset_minutes().unwrap_or(0) as i64 * 60;
    let iso = iso_utc(local); // YYYY-MM-DDTHH:MM:SSZ
    format!("{} {}-{}", &iso[0..10], &iso[11..13], &iso[14..16])
}

/// The file stem for a clip of `e`: "<game's date and time> <Champion|Fortnite> <title>". The date is the game's (the
/// recorder's own file-name prefix, so a clip sorts next to its game); a source with another name uses its file time.
pub fn stem_for(e: &Entry, title: &str, secs: f64) -> String {
    let stamp = e.abs.file_stem().and_then(|s| s.to_str()).and_then(stamp_from_stem).unwrap_or_else(|| stamp_from_secs(if e.modified > 0 { e.modified } else { now_secs() }));
    let who = if e.game() == "fortnite" {
        "Fortnite".to_string()
    } else {
        let c = e.champion().map(|c| sanitize_title(&c)).filter(|c| !c.is_empty());
        c.unwrap_or_else(|| DEFAULT_CHAMP_NAME.to_string())
    };
    let t = match sanitize_title(title) {
        t if t.is_empty() => default_title(secs),
        t => t,
    };
    format!("{stamp} {who} {t}")
}

/// `stem`, else "stem (2)", "stem (3)"...: the first one with neither an .mp4 nor a .json in `dir`. Nothing is overwritten.
pub fn unique_stem(dir: &Path, stem: &str) -> String {
    let free = |s: &str| !dir.join(format!("{s}.mp4")).exists() && !dir.join(format!("{s}.json")).exists();
    if free(stem) {
        return stem.to_string();
    }
    (2..).map(|n| format!("{stem} ({n})")).find(|s| free(s)).expect("endless range")
}

/// A bare file name inside Clips\ that we may touch: ends in .mp4, no path separators or `..`, no Windows-invalid
/// characters (also rules out `x.mp4:stream`), not a dot-file, not a reserved device name.
pub fn valid_name(name: &str) -> bool {
    if name.len() < 5 || name.len() > 255 || !name.to_ascii_lowercase().ends_with(".mp4") || name.starts_with('.') || name.ends_with(' ') {
        return false;
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')) {
        return false;
    }
    let stem = &name[..name.len() - 4];
    if stem.trim().is_empty() || stem.ends_with('.') {
        return false;
    }
    let up = stem.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL") || ((up.starts_with("COM") || up.starts_with("LPT")) && up.len() == 4 && up.as_bytes()[3].is_ascii_digit());
    !reserved
}

/// The file of clip `name` (must exist as a regular file inside Clips\), or why not.
pub fn path_for(home: &Path, name: &str) -> Result<PathBuf, ClipError> {
    if !valid_name(name) {
        return Err(ClipError::Bad("not a clip file name (a plain name ending in .mp4)".into()));
    }
    let p = clips_dir(home).join(name);
    match fs::symlink_metadata(&p) {
        Ok(m) if m.is_file() => Ok(p),
        _ => Err(ClipError::NotFound),
    }
}

/// Only one cut runs at a time per recordings folder.
static CUTTING: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

pub struct CutGuard(PathBuf);

impl CutGuard {
    pub fn try_new(home: &Path) -> Option<CutGuard> {
        let mut g = CUTTING.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashSet::new).insert(home.to_path_buf()).then(|| CutGuard(home.to_path_buf()))
    }
}

impl Drop for CutGuard {
    fn drop(&mut self) {
        if let Some(s) = CUTTING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            s.remove(&self.0);
        }
    }
}

fn map_cut_err(e: std::io::Error) -> ClipError {
    match e.kind() {
        std::io::ErrorKind::InvalidInput => ClipError::Bad(e.to_string()),
        std::io::ErrorKind::Unsupported => ClipError::Io("that recording is not finished yet (it has no complete index), try again after the game is processed".into()),
        _ => ClipError::Io(e.to_string()),
    }
}

/// What a cut would give (size, real start, keyframe, audio tracks), without reading any video data.
pub fn estimate(e: &Entry, start: f64, end: f64, audio: AudioPick) -> Result<ClipInfo, ClipError> {
    clip::estimate_info(&e.abs, start, end, audio).map_err(map_cut_err)
}

/// Cut, write the sidecar, log; returns the clip object. `log` gets one line per save.
pub fn save(home: &Path, e: &Entry, start: f64, end: f64, audio: AudioPick, title: &str, log: &dyn Fn(&str)) -> Result<Value, ClipError> {
    let _g = CutGuard::try_new(home).ok_or(ClipError::Busy)?;
    let dir = clips_dir(home);
    fs::create_dir_all(&dir).map_err(|er| ClipError::Io(format!("could not create {}: {er}", dir.display())))?;
    if let Ok(rd) = fs::read_dir(&dir) {
        // a cut that was killed halfway leaves only a .clip-tmp (never a clip): ours, and nothing else is cutting now
        for f in rd.flatten() {
            if f.file_name().to_string_lossy().ends_with(".clip-tmp") {
                let _ = fs::remove_file(f.path());
            }
        }
    }
    let stem = unique_stem(&dir, &stem_for(e, title, end - start));
    let dst = dir.join(format!("{stem}.mp4"));
    let t = Instant::now();
    let info = match clip::cut(&e.abs, &dst, start, end, audio) {
        Ok(i) => i,
        Err(er) => {
            if !matches!(er.kind(), std::io::ErrorKind::InvalidInput) {
                log(&format!("clip: cut of {} {start:.2}-{end:.2} s failed: {er}", e.id));
            }
            return Err(map_cut_err(er));
        }
    };
    let clean_title = title.trim().chars().filter(|c| !c.is_control()).take(200).collect::<String>();
    let sidecar = json!({
        "source": e.id, "sourceFile": e.rel, "start": round3(info.start), "end": round3(info.end), "audio": audio_json(audio),
        "created": now_secs(), "title": if clean_title.is_empty() { stem.split_once(' ').and_then(|(_, r)| r.split_once(' ')).map_or(stem.clone(), |(_, r)| r.to_string()) } else { clean_title },
        "game": e.game(), "champion": e.champion(), "videoStart": round3(info.video_start), "tracks": info.tracks,
    });
    if let Err(er) = write_atomic(&dst.with_extension("json"), serde_json::to_string_pretty(&sidecar).unwrap_or_default().as_bytes()) {
        log(&format!("clip: saved {stem}.mp4 but the sidecar failed: {er}"));
    }
    log(&format!(
        "clip: saved \"{stem}.mp4\" from {} {:.2}-{:.2} s (keyframe {:.2}), audio {}, tracks {:?}, {} bytes in {} ms",
        e.id, info.start, info.end, info.video_start, audio_json(audio), info.tracks, info.bytes, t.elapsed().as_millis()
    ));
    Ok(clip_json(&dst))
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// The clip object: `{name, title, bytes, seconds, created, source, game, champion}` for an .mp4 in Clips\.
pub fn clip_json(mp4: &Path) -> Value {
    let name = mp4.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
    let stem = mp4.file_stem().and_then(|n| n.to_str()).unwrap_or("").to_string();
    let md = fs::metadata(mp4).ok();
    let side: Option<Value> = fs::read_to_string(mp4.with_extension("json")).ok().and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok());
    let s = |k: &str| side.as_ref().and_then(|v| v.get(k)).and_then(Value::as_str).map(str::to_string);
    let f = |k: &str| side.as_ref().and_then(|v| v.get(k)).and_then(Value::as_f64);
    let mtime = md.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    let seconds = match (f("start"), f("end")) {
        (Some(a), Some(b)) if b > a => b - a,
        _ => rift_mux::demux::duration_secs(mp4).unwrap_or(0.0),
    };
    let game = s("game").unwrap_or_else(|| if stem.split_whitespace().nth(2) == Some("Fortnite") { "fortnite".into() } else { "league".into() });
    json!({
        "name": name,
        "title": s("title").unwrap_or(stem),
        "bytes": md.map_or(0, |m| m.len()),
        "seconds": round3(seconds),
        "created": f("created").map(|c| c as i64).unwrap_or(mtime),
        "source": s("source"),
        "game": game,
        "champion": s("champion"),
    })
}

/// Every clip in Clips\ (*.mp4 only), newest first.
pub fn list(home: &Path) -> Vec<Value> {
    let Ok(rd) = fs::read_dir(clips_dir(home)) else { return Vec::new() };
    let mut v: Vec<Value> = rd
        .flatten()
        .filter(|e| e.metadata().map_or(false, |m| m.is_file()))
        .filter(|e| e.file_name().to_str().map_or(false, valid_name))
        .map(|e| clip_json(&e.path()))
        .collect();
    v.sort_by(|a, b| b["created"].as_i64().cmp(&a["created"].as_i64()).then_with(|| a["name"].as_str().cmp(&b["name"].as_str())));
    v
}

/// Delete the clip and its sidecar. Only a bare, valid name inside Clips\.
pub fn delete(home: &Path, name: &str, log: &dyn Fn(&str)) -> Result<(), ClipError> {
    let p = path_for(home, name)?;
    fs::remove_file(&p).map_err(|e| ClipError::Io(format!("could not delete {name}: {e}")))?;
    let _ = fs::remove_file(p.with_extension("json"));
    log(&format!("clip: deleted \"{name}\""));
    Ok(())
}

/// A small real recording for tests: 4 s of 60 fps H.264 with B-frames and a keyframe every second (the mux crate's
/// fixture), `n_audio` AAC tracks (Mix first) and `silent` constant-size (silent) ones. Same layout as the recorder's files.
#[cfg(test)]
pub mod testkit {
    use rift_mux::*;
    use std::path::{Path, PathBuf};

    pub fn make_recording(path: &Path, n_audio: usize, silent: usize) -> PathBuf {
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mux/tests/fixtures");
        let raw = std::fs::read(fx.join("test.h264")).unwrap();
        let pts: Vec<i64> = std::fs::read_to_string(fx.join("test.pts")).unwrap().lines().map(|l| l.trim().parse::<i64>().unwrap() / 256).collect();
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
        let adts = std::fs::read(fx.join("test.aac")).unwrap();
        let (mut aac, mut p) = (Vec::new(), 0);
        while p + 7 <= adts.len() {
            let len = (((adts[p + 3] & 3) as usize) << 11) | ((adts[p + 4] as usize) << 3) | (adts[p + 5] as usize >> 5);
            let hdr = if adts[p + 1] & 1 == 0 { 9 } else { 7 };
            aac.push(adts[p + hdr..p + len].to_vec());
            p += len;
        }
        let (sps, pps) = annexb::param_sets(aus[0]);
        let mut tracks = vec![TrackConfig { name: "Video".into(), priming: 0, timescale: 90000, kind: TrackKind::Video(VideoConfig { width: 640, height: 360, sps: sps[0].clone(), pps: pps[0].clone(), colr: None }) }];
        for k in 0..n_audio + silent {
            let name = if k == 0 { "Mix".to_string() } else { format!("A{k}") };
            tracks.push(TrackConfig { name, priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &[0x11, 0x90], 160000) }) });
        }
        let part = PathBuf::from(format!("{}.part", path.display()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut m = Muxer::create(&part, &tracks).unwrap();
        let mut ai = 0usize;
        for (n, au) in aus.iter().enumerate() {
            while ai < aac.len() && (ai as i64 * 1024) * 90000 / 48000 <= n as i64 * 1500 {
                for k in 0..n_audio + silent {
                    let data = if k < n_audio { aac[(ai + 7 * k) % aac.len()].clone() } else { vec![0x55; 426 + ai % 2] };
                    m.write(1 + k, Packet { pts: ai as i64 * 1024 - 1024, dts: ai as i64 * 1024, duration: 1024, keyframe: true, data }).unwrap();
                }
                ai += 1;
            }
            m.write(0, Packet { pts: pts[n] * 1500, dts: n as i64 * 1500, duration: 1500, keyframe: annexb::has_idr(au), data: annexb::to_avcc(au) }).unwrap();
        }
        m.finish().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rift-clips-test-{}-{}-{name}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn entry(home: &Path, rel: &str, champ: Option<&str>, game: Option<&str>) -> Entry {
        let abs = home.join(rel);
        let mut sc = serde_json::Map::new();
        if let Some(c) = champ {
            sc.insert("champion".into(), json!(c));
        }
        if let Some(g) = game {
            sc.insert("game".into(), json!(g));
        }
        Entry { id: "NA1_1".into(), match_id: Some("NA1_1".into()), abs, rel: rel.into(), folder: "Talon".into(), size: 1, modified: 1_700_000_000, sidecar: Some(Value::Object(sc)) }
    }

    #[test]
    fn titles_are_sanitised() {
        assert_eq!(sanitize_title(r#"  a<b>c:d"e/f\g|h?i*j  "#), "abcdefghij");
        assert_eq!(sanitize_title("tab\there\nnewline\u{7}bell"), "tabherenewlinebell");
        assert_eq!(sanitize_title("trailing dots...  "), "trailing dots");
        assert_eq!(sanitize_title("   "), "");
        assert_eq!(sanitize_title("?*").len(), 0);
        let long = "x".repeat(200);
        assert_eq!(sanitize_title(&long).chars().count(), 80);
        assert_eq!(sanitize_title(&format!("{}....", "y".repeat(79))), "y".repeat(79), "cut, then no trailing dot");
        assert_eq!(sanitize_title("Pentakill \u{1F525} mid"), "Pentakill \u{1F525} mid");
        assert_eq!(default_title(30.0), "clip 0-30");
        assert_eq!(default_title(75.4), "clip 1-15");
        assert_eq!(default_title(600.0), "clip 10-00");
    }

    #[test]
    fn stems_use_the_games_date_champion_and_title() {
        let h = Path::new("/h");
        let e = entry(h, "Talon/2026-12-08 20-14 Talon (NA1_1).mp4", Some("Talon"), None);
        assert_eq!(stem_for(&e, "flash: *outplay*", 30.0), "2026-12-08 20-14 Talon flash outplay");
        assert_eq!(stem_for(&e, "  ", 75.0), "2026-12-08 20-14 Talon clip 1-15", "empty title");
        assert_eq!(stem_for(&e, "?*", 30.0), "2026-12-08 20-14 Talon clip 0-30", "all characters removed -> empty");
        let f = entry(h, "Fortnite/2026-12-08 22-05 Fortnite.mp4", None, Some("fortnite"));
        assert_eq!(stem_for(&f, "win", 10.0), "2026-12-08 22-05 Fortnite win");
        let k = entry(h, "Kept/odd name.mp4", Some("Nunu & Willump"), None);
        let s = stem_for(&k, "x", 10.0);
        assert!(s.ends_with(" Nunu & Willump x") && s.len() == 16 + " Nunu & Willump x".len(), "{s}: unparsable name -> the file's time");
        let u = entry(h, "Unranked/2026-12-08 20-14 (NA1_9).mp4", None, None);
        assert_eq!(stem_for(&u, "x", 10.0), "2026-12-08 20-14 League x", "no champion");
    }

    #[test]
    fn a_taken_name_gets_2_3_never_overwritten() {
        let d = tmp("unique");
        assert_eq!(unique_stem(&d, "a b"), "a b");
        fs::write(d.join("a b.mp4"), "1").unwrap();
        assert_eq!(unique_stem(&d, "a b"), "a b (2)");
        fs::write(d.join("a b (2).mp4"), "1").unwrap();
        fs::write(d.join("a b (3).json"), "{}").unwrap(); // a stray sidecar counts as taken too
        assert_eq!(unique_stem(&d, "a b"), "a b (4)");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn only_plain_mp4_names_are_valid() {
        for ok in ["a.mp4", "2026-12-08 20-14 Talon clip 0-30.mp4", "x (2).MP4", "Nunu & Willump.mp4", "a.b.mp4", "COM10.mp4", "CONSOLE.mp4"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", ".mp4", "x.json", "x.mp4.exe", "..\\x.mp4", "../x.mp4", "a/b.mp4", "a\\b.mp4", "..", "x.mp4:s", "C:x.mp4", "a?.mp4", "x.mp4 ", "a..mp4", ".hidden.mp4", "CON.mp4", "nul.mp4", "Aux.mp4", "com1.mp4", "LPT9.mp4", "con.txt.mp4", "a\0.mp4", "tab\t.mp4", "x.mp4\\"] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn delete_refuses_anything_but_a_bare_mp4_in_clips() {
        let h = tmp("del");
        let c = clips_dir(&h);
        fs::create_dir_all(&c).unwrap();
        fs::write(c.join("x.mp4"), "v").unwrap();
        fs::write(c.join("x.json"), "{}").unwrap();
        fs::write(h.join("x.mp4"), "game").unwrap(); // same name one level up: "..\x.mp4"
        fs::write(c.join("note.txt"), "t").unwrap();
        let log = |_: &str| {};
        for bad in ["..\\x.mp4", "../x.mp4", "..", "a/../x.mp4", "note.txt", "x.json", "", "x.mp4\\..\\x.mp4", "C:\\x.mp4"] {
            assert!(matches!(delete(&h, bad, &log), Err(ClipError::Bad(_))), "{bad:?}");
        }
        assert_eq!(delete(&h, "nothere.mp4", &log), Err(ClipError::NotFound));
        assert!(h.join("x.mp4").exists() && c.join("x.mp4").exists() && c.join("note.txt").exists());
        delete(&h, "x.mp4", &log).unwrap();
        assert!(!c.join("x.mp4").exists() && !c.join("x.json").exists(), "clip and sidecar are gone");
        assert!(h.join("x.mp4").exists(), "the game one level up is untouched");
        // a directory named like a clip is not a file: refused
        fs::create_dir_all(c.join("dir.mp4")).unwrap();
        assert_eq!(delete(&h, "dir.mp4", &log), Err(ClipError::NotFound));
        assert!(c.join("dir.mp4").exists());
        let _ = fs::remove_dir_all(h);
    }

    #[test]
    fn one_cut_at_a_time_per_folder() {
        let a = tmp("busy-a");
        let b = tmp("busy-b");
        let g = CutGuard::try_new(&a).unwrap();
        assert!(CutGuard::try_new(&a).is_none(), "second cut in the same folder");
        let _other = CutGuard::try_new(&b).expect("another folder is independent");
        drop(g);
        assert!(CutGuard::try_new(&a).is_some(), "free again after the first one ends");
        let _ = fs::remove_dir_all(a);
        let _ = fs::remove_dir_all(b);
    }

    #[test]
    fn listing_is_newest_first_and_reads_the_sidecar() {
        let h = tmp("list");
        let c = clips_dir(&h);
        assert!(list(&h).is_empty(), "no Clips folder yet");
        fs::create_dir_all(&c).unwrap();
        fs::write(c.join("2026-12-08 20-14 Talon old.mp4"), "12345").unwrap();
        fs::write(c.join("2026-12-08 20-14 Talon old.json"), r#"{"source":"NA1_1","start":10.0,"end":40.5,"audio":"mix","created":1000,"title":"old one","game":"league","champion":"Talon"}"#).unwrap();
        fs::write(c.join("2026-12-08 22-05 Fortnite new.mp4"), "123").unwrap();
        fs::write(c.join("2026-12-08 22-05 Fortnite new.json"), r#"{"source":"fn","start":0,"end":12,"created":2000,"title":"new","game":"fortnite"}"#).unwrap();
        fs::write(c.join("loose.mp4"), "1").unwrap(); // a file someone dropped in: no sidecar
        fs::write(c.join("half.mp4.clip-tmp"), "x").unwrap();
        fs::write(c.join("readme.txt"), "x").unwrap();
        let v = list(&h);
        assert_eq!(v.len(), 3);
        // the loose file has no sidecar: its time is the file's (just now), so it is the newest
        assert_eq!(v[0]["name"], "loose.mp4");
        assert_eq!(v[0]["title"], "loose");
        assert!(v[0]["source"].is_null() && v[0]["champion"].is_null());
        assert_eq!(v[1]["name"], "2026-12-08 22-05 Fortnite new.mp4");
        assert_eq!((v[1]["game"].clone(), v[1]["seconds"].clone(), v[1]["bytes"].clone()), (json!("fortnite"), json!(12.0), json!(3)));
        assert_eq!(v[2]["title"], "old one");
        assert_eq!((v[2]["champion"].clone(), v[2]["source"].clone(), v[2]["seconds"].clone()), (json!("Talon"), json!("NA1_1"), json!(30.5)));
        let _ = fs::remove_dir_all(h);
    }

    #[test]
    fn audio_parameter_forms() {
        assert_eq!(parse_audio(None), Ok(AudioPick::Mix));
        assert_eq!(parse_audio(Some(&json!("mix"))), Ok(AudioPick::Mix));
        assert_eq!(parse_audio(Some(&json!("ALL"))), Ok(AudioPick::All));
        assert_eq!(parse_audio(Some(&json!(2))), Ok(AudioPick::Track(2)));
        assert_eq!(parse_audio(Some(&json!("3"))), Ok(AudioPick::Track(3)));
        for bad in [json!(0), json!(-1), json!(1.5), json!("x"), json!(true), json!([1]), json!("0")] {
            assert!(parse_audio(Some(&bad)).is_err(), "{bad}");
        }
    }
}
