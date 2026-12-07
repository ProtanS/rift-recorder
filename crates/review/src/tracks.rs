//! Audio tracks: ffprobe counts them, ffmpeg -c copy extracts one into the cache. ffmpeg is found on PATH like
//! crates/app/src/workers.rs resolve_ff (plus RIFT_FFMPEG_DIR for a shell whose PATH lacks it).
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
pub fn track_list(count: usize) -> Value {
    const NAMES: [&str; 5] = ["Mix", "Game", "Spotify", "Discord", "Voice + client"];
    Value::Array((1..=count.max(1)).map(|n| json!({"n": n, "name": NAMES.get(n - 1).map(|s| s.to_string()).unwrap_or_else(|| format!("Track {n}"))})).collect())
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

pub fn probe_audio_count(ff: &Ff, mp4: &Path) -> Result<usize, String> {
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

pub fn extract_args(mp4: &Path, n: usize, out: &Path) -> Vec<std::ffi::OsString> {
    let mut a: Vec<std::ffi::OsString> = ["-y", "-v", "error", "-i"].iter().map(Into::into).collect();
    a.push(mp4.into());
    a.extend(["-map".into(), format!("0:a:{}", n - 1).into(), "-c".into(), "copy".into(), "-movflags".into(), "+faststart".into(), "-f".into(), "ipod".into()]);
    a.push(out.into());
    a
}

/// ffmpeg -i <mp4> -map 0:a:<n-1> -c copy into `<dest>.part`, then renamed to `dest`.
pub fn extract(ff: &Ff, mp4: &Path, n: usize, dest: &Path) -> Result<(), String> {
    if let Some(d) = dest.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let part = dest.with_extension("m4a.part");
    let out = command(&ff.ffmpeg).args(extract_args(mp4, n, &part)).output().map_err(|e| format!("ffmpeg ({}): {e}", ff.ffmpeg.display()))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&part);
        return Err(format!("ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr).trim().lines().last().unwrap_or("")));
    }
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_by_position() {
        let v = track_list(4);
        assert_eq!(v[0], json!({"n": 1, "name": "Mix"}));
        assert_eq!(v[3], json!({"n": 4, "name": "Discord"}));
        assert_eq!(track_list(6)[4]["name"], "Voice + client");
        assert_eq!(track_list(6)[5]["name"], "Track 6");
        assert_eq!(track_list(0).as_array().unwrap().len(), 1);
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
}
