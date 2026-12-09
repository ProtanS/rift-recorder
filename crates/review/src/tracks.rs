//! Audio tracks: rift-mux's own MP4 reader counts them and cuts one out into the cache (no FFmpeg needed); ffprobe /
//! ffmpeg -c copy are only the fallback for a file the reader refuses (fragmented, odd layout). ffmpeg is found on PATH
//! like crates/app/src/workers.rs resolve_ff (plus RIFT_FFMPEG_DIR for a shell whose PATH lacks it).
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug)]
pub struct Ff {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

pub fn find_in<I: IntoIterator<Item = PathBuf>>(dirs: I, name: &str, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    dirs.into_iter().map(|d| d.join(name)).find(|p| exists(p))
}

pub fn resolve_ff() -> Ff {
    let exe = if cfg!(windows) { ".exe" } else { "" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("RIFT_FFMPEG_DIR").map(|d| vec![PathBuf::from(d)]).unwrap_or_default();
    if let Some(p) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&p).map(|d| PathBuf::from(d.to_string_lossy().trim_matches('"'))));
    }
    let find = |n: &str| find_in(dirs.clone(), &format!("{n}{exe}"), &|p| p.is_file()).unwrap_or_else(|| PathBuf::from(n));
    Ff { ffmpeg: find("ffmpeg"), ffprobe: find("ffprobe") }
}

/// Track names by position (the OBS/recorder layout): Mix, Game, Spotify, Discord, Voice + client (Riot Client tree: League voice, client sounds, maybe the game; rift-recorder since wave 3).
/// Every entry has `"silent": false`; `track_list_for` fills it in from the file.
pub fn track_list(count: usize) -> Value {
    track_list_with(count, &[])
}

/// `track_list` with `silent[i]` = track i+1 has no sound in the whole recording. Mix (track 1) is never silent.
pub fn track_list_with(count: usize, silent: &[bool]) -> Value {
    const NAMES: [&str; 5] = ["Mix", "Game", "Spotify", "Discord", "Voice + client"];
    Value::Array(
        (1..=count.max(1))
            .map(|n| json!({"n": n, "name": NAMES.get(n - 1).map(|s| s.to_string()).unwrap_or_else(|| format!("Track {n}")), "silent": n > 1 && silent.get(n - 1).copied().unwrap_or(false)}))
            .collect(),
    )
}

/// Silent flag per audio track of `mp4` (rift-mux's sample-size rule: no decoding, milliseconds). Computed once per file
/// (cache keyed by path, size and modified time, so a changed or replaced file is looked at again). Any error = not silent.
pub fn silent_flags(mp4: &Path) -> Vec<bool> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::SystemTime;
    type Key = (PathBuf, u64, Option<SystemTime>);
    static CACHE: OnceLock<Mutex<HashMap<Key, Vec<bool>>>> = OnceLock::new();
    let meta = std::fs::metadata(mp4).ok();
    let key: Key = (mp4.to_path_buf(), meta.as_ref().map_or(0, |m| m.len()), meta.and_then(|m| m.modified().ok()));
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap().get(&key) {
        return v.clone();
    }
    match rift_mux::demux::audio_track_activity(mp4) {
        Ok(active) => {
            let flags: Vec<bool> = active.iter().map(|a| !a).collect();
            cache.lock().unwrap().insert(key, flags.clone());
            flags
        }
        Err(_) => Vec::new(), // not cached: a file still being written may be readable later
    }
}

/// The picker's track list for a game file: `track_list` plus the per-file silent flags.
pub fn track_list_for(count: usize, mp4: &Path) -> Value {
    track_list_with(count, &silent_flags(mp4))
}

pub fn count_lines(ffprobe_stdout: &str) -> usize {
    ffprobe_stdout.lines().filter(|l| !l.trim().is_empty()).count()
}

fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    }
    c
}

fn ffprobe_count(ff: &Ff, mp4: &Path) -> Result<usize, String> {
    let out = command(&ff.ffprobe)
        .args(["-v", "error", "-select_streams", "a", "-show_entries", "stream=index", "-of", "csv=p=0"])
        .arg(mp4)
        .output()
        .map_err(|e| format!("ffprobe ({}): {e}", ff.ffprobe.display()))?;
    if !out.status.success() {
        return Err(format!("ffprobe failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(count_lines(&String::from_utf8_lossy(&out.stdout)))
}

/// Audio stream count and the route that gave it ("mux" or "ffprobe"): our own reader first, ffprobe if it refuses.
pub fn probe_audio_count(ff: &Ff, mp4: &Path) -> Result<(usize, &'static str), String> {
    match rift_mux::demux::audio_track_count(mp4) {
        Ok(n) => Ok((n, "mux")),
        Err(e) => ffprobe_count(ff, mp4).map(|n| (n, "ffprobe")).map_err(|f| format!("mux: {e}; {f}")),
    }
}

pub fn extract_args(mp4: &Path, n: usize, out: &Path) -> Vec<std::ffi::OsString> {
    let mut a: Vec<std::ffi::OsString> = ["-y", "-v", "error", "-i"].iter().map(Into::into).collect();
    a.push(mp4.into());
    a.extend(["-map".into(), format!("0:a:{}", n - 1).into(), "-c".into(), "copy".into(), "-movflags".into(), "+faststart".into(), "-f".into(), "ipod".into()]);
    a.push(out.into());
    a
}

/// Track `n` of `mp4` into `<dest>.part`, then renamed to `dest`. Our own reader first; ffmpeg -i <mp4> -map 0:a:<n-1>
/// -c copy only if it returns an error. Returns the route used ("mux" or "ffmpeg").
pub fn extract(ff: &Ff, mp4: &Path, n: usize, dest: &Path) -> Result<&'static str, String> {
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let part = dest.with_extension("m4a.part");
    let route = match rift_mux::demux::extract_audio_track(mp4, n, &part) {
        Ok(()) => "mux",
        Err(me) => {
            let _ = std::fs::remove_file(&part);
            let out = command(&ff.ffmpeg).args(extract_args(mp4, n, &part)).output().map_err(|e| format!("mux: {me}; ffmpeg ({}): {e}", ff.ffmpeg.display()))?;
            if !out.status.success() {
                let _ = std::fs::remove_file(&part);
                return Err(format!("mux: {me}; ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("")));
            }
            "ffmpeg"
        }
    };
    std::fs::rename(&part, dest).map_err(|e| e.to_string())?;
    Ok(route)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_by_position() {
        let v = track_list(4);
        assert_eq!(v[0], json!({"n": 1, "name": "Mix", "silent": false}));
        assert_eq!(v[3], json!({"n": 4, "name": "Discord", "silent": false}));
        assert_eq!(track_list(6)[4]["name"], "Voice + client");
        assert_eq!(track_list(6)[5]["name"], "Track 6");
        assert_eq!(track_list(0).as_array().unwrap().len(), 1);
    }

    #[test]
    fn silent_flags_reach_the_list_and_mix_never_hides() {
        let v = track_list_with(3, &[true, true, false]);
        assert_eq!(v[0]["silent"], false);
        assert_eq!(v[1]["silent"], true);
        assert_eq!(v[2]["silent"], false);
        assert_eq!(track_list_with(2, &[true]).as_array().unwrap().len(), 2);
        assert_eq!(silent_flags(Path::new("/no/such/file.mp4")), Vec::<bool>::new());
    }

    #[test]
    fn silent_flags_from_a_real_muxed_file_are_cached() {
        use rift_mux::*;
        let d = std::env::temp_dir().join(format!("rift-silent-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let tr = |n: &str| TrackConfig { name: n.into(), priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &[0x11, 0x90], 160000) }) };
        let mut m = Muxer::create(&d.join("a.mp4.part"), &[tr("Mix"), tr("Game")]).unwrap();
        for i in 0..200i64 {
            m.write(0, Packet { pts: i * 1024 - 1024, dts: i * 1024, duration: 1024, keyframe: true, data: vec![1; 300 + (i as usize * 13) % 150] }).unwrap();
            m.write(1, Packet { pts: i * 1024 - 1024, dts: i * 1024, duration: 1024, keyframe: true, data: vec![0; 426 + (i as usize % 2)] }).unwrap();
        }
        let f = m.finish().unwrap();
        assert_eq!(silent_flags(&f), vec![false, true]);
        assert_eq!(silent_flags(&f), vec![false, true]); // second call served from the cache
        let v = track_list_for(2, &f);
        assert_eq!((v[0]["silent"].as_bool(), v[1]["silent"].as_bool()), (Some(false), Some(true)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ffprobe_output_is_counted() {
        assert_eq!(count_lines("1\n2\n3\n4\n"), 4);
        assert_eq!(count_lines("\n"), 0);
    }

    #[test]
    fn extract_command_line() {
        let a: Vec<String> = extract_args(Path::new("in.mp4"), 3, Path::new("o.part")).iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(a.join(" "), "-y -v error -i in.mp4 -map 0:a:2 -c copy -movflags +faststart -f ipod o.part");
    }

    #[test]
    fn finds_first_match() {
        let has = |p: &Path| p == Path::new("/b/ffmpeg");
        assert_eq!(find_in(vec![PathBuf::from("/a"), PathBuf::from("/b")], "ffmpeg", &has), Some(PathBuf::from("/b/ffmpeg")));
        assert_eq!(find_in(vec![PathBuf::from("/a")], "ffmpeg", &has), None);
    }

    fn audio_only(path: &Path, finish: bool) -> Option<PathBuf> {
        use rift_mux::*;
        let tr = |n: &str| TrackConfig { name: n.into(), priming: 1024, timescale: 48000, kind: TrackKind::Audio(AudioConfig { sample_entry: aac_sample_entry(2, 48000, &[0x11, 0x90], 160000) }) };
        let mut m = Muxer::create(path, &[tr("Mix"), tr("Game")]).unwrap();
        for i in 0..120i64 {
            for t in 0..2 {
                m.write(t, Packet { pts: i * 1024 - 1024, dts: i * 1024, duration: 1024, keyframe: true, data: vec![t as u8 + 1; 40 + i as usize] }).unwrap();
            }
        }
        if finish {
            Some(m.finish().unwrap())
        } else {
            None
        }
    }

    #[test]
    fn tracks_work_without_ffmpeg_and_a_fragmented_file_falls_back() {
        let d = std::env::temp_dir().join(format!("rift-tracks-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let none = Ff { ffmpeg: d.join("no-ffmpeg"), ffprobe: d.join("no-ffprobe") };
        let mp4 = audio_only(&d.join("a.mp4.part"), true).unwrap();
        assert_eq!(probe_audio_count(&none, &mp4), Ok((2, "mux")));
        let dest = d.join("tracks").join("2.m4a");
        assert_eq!(extract(&none, &mp4, 2, &dest), Ok("mux"));
        assert!(dest.is_file() && !d.join("tracks").join("2.m4a.part").exists());
        assert_eq!(probe_audio_count(&none, &dest), Ok((1, "mux")));
        // a fragmented .part is refused by the reader; with no ffmpeg the error names both
        let part = d.join("b.mp4.part");
        audio_only(&part, false);
        let e = probe_audio_count(&none, &part).unwrap_err();
        assert!(e.starts_with("mux: ") && e.contains("ffprobe"), "{e}");
        assert!(extract(&none, &part, 1, &d.join("x.m4a")).unwrap_err().contains("ffmpeg"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
