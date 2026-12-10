//! The shared settings file `%USERPROFILE%\.rift-recorder\settings.json` (spec: ui/SETTINGS.md). Missing file or keys =
//! today's built-in constants; unknown keys survive a save. Written atomically.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FILE_NAME: &str = "settings.json";
pub const SUPPORTED_FILE_NAME: &str = "settings-supported.json";
pub const STATE_DIR_NAME: &str = ".rift-recorder";
pub const AUDIO_CHOICES: &[&str] = &["Mix", "Game", "Game+Discord", "Game+Spotify", "Game+Spotify+Discord"];
pub const SPEED_CHOICES: &[f64] = &[0.25, 0.5, 1.0, 1.5, 2.0];
pub const OPEN_ON_CHOICES: &[&str] = &["library", "lastGame"];
/// The steps of video.dynamic, cheapest first (the ladder takes them in this order whatever order the file lists).
pub const DYNAMIC_STEPS: &[&str] = &["preset", "resolution", "framerate"];
/// The steps on by default. "resolution" is opt-in (2026-12-10): a recording whose picture size changes mid-file played fine
/// in Edge without audio, but with the recording's audio tracks Chromium's playback stalled for good after a switch in 2 of 3
/// seek runs (and 1 of 3 plain plays); see docs rift-recorder.html#gotchas2.
pub const DYNAMIC_DEFAULT_STEPS: &[&str] = &["preset", "framerate"];
/// video.dynamic.fastPreset choices (the normal preset is P5)
pub const FAST_PRESETS: &[&str] = &["p1", "p2", "p3", "p4"];

/// `%USERPROFILE%\.rift-recorder\settings.json`
pub fn settings_path(userprofile: &Path) -> PathBuf {
    userprofile.join(STATE_DIR_NAME).join(FILE_NAME)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub v: i64,
    pub recording: Recording,
    pub video: Video,
    pub audio: Audio,
    pub integrations: Integrations,
    pub review: Review,
    pub updates: Updates,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Updates {
    /// true: a newer release is downloaded and applied by itself when the recorder is idle; false: downloaded, applied only
    /// when asked (the review window's update button)
    pub auto: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Updates {
    fn default() -> Self {
        Updates { auto: true, extra: Map::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Recording {
    /// master switch: false = record nothing (applies live)
    pub enabled: bool,
    /// per-game switches (apply live)
    pub games: Games,
    /// the Fortnite originals folder is pruned (oldest first) above this many GB
    #[serde(rename = "fortniteCapGB")]
    pub fortnite_cap_gb: i64,
    /// empty = `%USERPROFILE%\Videos\Rift Recorder` (rift_core::config::home_for)
    pub home: String,
    /// the League install folder that holds `lockfile`; empty = found by itself (rift_league::lockfile::candidates)
    pub league_folder: String,
    #[serde(rename = "championCapGB")]
    pub champion_cap_gb: i64,
    pub unranked_keep: i64,
    pub record_queues: RecordQueues,
    pub trim_loading_screen: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Games {
    pub league: bool,
    pub fortnite: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Games {
    fn default() -> Self {
        Games { league: true, fortnite: true, extra: Map::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RecordQueues {
    pub ranked_solo: bool,
    pub ranked_flex: bool,
    pub normal: bool,
    pub aram: bool,
    pub arena: bool,
    pub other: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Video {
    pub cq: i64,
    pub max_mbps: i64,
    pub fps: i64,
    pub keyframe_seconds: i64,
    /// draw the mouse cursor into the recording (default on)
    pub capture_cursor: bool,
    /// Dynamic quality: step down when the recorder falls behind (the GPU is shared), back up when it recovers
    pub dynamic: Dynamic,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `video.dynamic` (read when a game starts; a game keeps what it started with). The ladder: level 0 = full quality, then
/// one level per enabled step in the order preset, resolution, framerate (each level keeps the steps before it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Dynamic {
    pub enabled: bool,
    /// subset of DYNAMIC_STEPS
    pub steps: Vec<String>,
    /// consecutive overloaded seconds before one step down
    pub trigger_seconds: i64,
    /// consecutive healthy seconds before one step up
    pub recover_seconds: i64,
    /// the preset of the "preset" step ("p1".."p4"; normal is p5)
    pub fast_preset: String,
    /// the height of the "resolution" step (width keeps the aspect)
    pub low_height: i64,
    /// the frame rate of the "framerate" step
    pub low_fps: i64,
    /// TEST ONLY (hidden in the UI): start at this ladder level and never move; None = automatic
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_level: Option<i64>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Dynamic {
    fn default() -> Self {
        Dynamic {
            enabled: true,
            steps: DYNAMIC_DEFAULT_STEPS.iter().map(|s| s.to_string()).collect(),
            trigger_seconds: 3,
            recover_seconds: 30,
            fast_preset: "p2".into(),
            low_height: 1080,
            low_fps: 30,
            force_level: None,
            extra: Map::new(),
        }
    }
}

impl Dynamic {
    /// The enabled steps in ladder order, each once (the file's order and duplicates do not matter).
    pub fn ladder_steps(&self) -> Vec<&'static str> {
        DYNAMIC_STEPS.iter().copied().filter(|st| self.steps.iter().any(|x| x == st)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Audio {
    pub spotify_exe: String,
    pub discord_exe: String,
    pub mic_in_mix: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Integrations {
    /// hand each game to an external FPS logger: `<state>\fps\current.json` + the scheduled task "League FPS Log"
    pub fps_log: bool,
    /// a command run for each alert (a recording that failed, ...) with one JSON line on stdin; empty = no alerts
    pub alert_command: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Review {
    pub lead_death: i64,
    pub lead_kill: i64,
    pub lead_note: i64,
    pub lead_mark: i64,
    pub default_audio: String,
    pub default_speed: f64,
    pub timeline_in_fullscreen: bool,
    pub open_on: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            v: 1,
            recording: Recording::default(),
            video: Video::default(),
            audio: Audio::default(),
            integrations: Integrations::default(),
            review: Review::default(),
            updates: Updates::default(),
            extra: Map::new(),
        }
    }
}
impl Default for Recording {
    fn default() -> Self {
        Recording {
            enabled: true,
            games: Games::default(),
            fortnite_cap_gb: crate::config::FORTNITE_MAX_GB as i64,
            home: String::new(),
            league_folder: String::new(),
            champion_cap_gb: crate::config::ORIGINALS_MAX_GB as i64,
            unranked_keep: crate::config::UNRANKED_KEEP as i64,
            record_queues: RecordQueues::default(),
            trim_loading_screen: true,
            extra: Map::new(),
        }
    }
}
impl Default for RecordQueues {
    fn default() -> Self {
        RecordQueues { ranked_solo: true, ranked_flex: true, normal: true, aram: true, arena: true, other: true, extra: Map::new() }
    }
}
impl Default for Video {
    fn default() -> Self {
        Video { cq: 22, max_mbps: 12, fps: 60, keyframe_seconds: 1, capture_cursor: true, dynamic: Dynamic::default(), extra: Map::new() }
    }
}
impl Default for Audio {
    fn default() -> Self {
        Audio { spotify_exe: "Spotify.exe".into(), discord_exe: "Discord.exe".into(), mic_in_mix: true, extra: Map::new() }
    }
}
impl Default for Integrations {
    fn default() -> Self {
        Integrations { fps_log: false, alert_command: String::new(), extra: Map::new() }
    }
}
impl Default for Review {
    fn default() -> Self {
        Review {
            lead_death: 8,
            lead_kill: 5,
            lead_note: 3,
            lead_mark: 10,
            default_audio: "Mix".into(),
            default_speed: 1.0,
            timeline_in_fullscreen: false,
            open_on: "library".into(),
            extra: Map::new(),
        }
    }
}

pub fn defaults() -> Settings {
    Settings::default()
}

/// Loads the file. Missing = defaults. Corrupt = defaults, and the bad file is renamed to `settings.json.bad-<unix time>`
/// (its path is returned so the caller can log it).
pub fn load_checked(path: &Path) -> (Settings, Option<PathBuf>) {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return (Settings::default(), None),
    };
    match serde_json::from_str::<Settings>(text.trim_start_matches('\u{feff}')) {
        Ok(s) => (s, None),
        Err(_) => {
            let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(format!(".bad-{secs}"));
            let bad = path.with_file_name(name);
            let moved = fs::rename(path, &bad).is_ok();
            (Settings::default(), moved.then_some(bad))
        }
    }
}

/// Why a settings file could not be read right now.
#[derive(Debug)]
pub enum ReadError {
    /// the file exists but could not be read (a sharing violation while a writer renames, an antivirus scan): try again
    Io(std::io::Error),
    /// it does not parse (a half-written or hand-broken file); it is left where it is
    Parse(String),
}

/// Reads and parses WITHOUT moving anything: a missing file is the defaults (`Ok`), any other failure is an error the caller
/// answers by keeping what it had (the recorder's live on/off switches must never flip back on because a read failed).
pub fn read(path: &Path) -> Result<Settings, ReadError> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(e) => return Err(ReadError::Io(e)),
    };
    serde_json::from_str::<Settings>(text.trim_start_matches('\u{feff}')).map_err(|e| ReadError::Parse(e.to_string()))
}

pub fn load(path: &Path) -> Settings {
    load_checked(path).0
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Atomic write: unique temp file next to `path`, then rename over it.
pub fn save(path: &Path, s: &Settings) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(s).map_err(std::io::Error::other)?;
    write_atomic(path, text.as_bytes())
}

/// tmp + rename, creating the folder (also used for status.json).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}-{n}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    let res = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Change ONE boolean in the settings file (the tray menu's writer): the file is read again right now, so a change the
/// review window made a moment ago is kept, every other key (known or not) stays as it is, and the write is atomic.
/// A file that does not parse is left alone (Err) instead of being replaced.
pub fn set_bool(path: &Path, keys: &[&str], value: bool) -> std::io::Result<()> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
        Err(e) => return Err(e),
    };
    let mut root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if !root.is_object() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "settings.json is not an object"));
    }
    let mut cur = &mut root;
    for (i, k) in keys.iter().enumerate() {
        let obj = cur.as_object_mut().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{k}: parent is not an object")))?;
        if i + 1 == keys.len() {
            obj.insert((*k).to_string(), Value::Bool(value));
            break;
        }
        cur = obj.entry((*k).to_string()).or_insert_with(|| Value::Object(Map::new()));
    }
    let out = serde_json::to_string_pretty(&root).map_err(std::io::Error::other)?;
    write_atomic(path, out.as_bytes())
}

fn range(field: &str, v: i64, lo: i64, hi: i64) -> Result<(), (String, String)> {
    if (lo..=hi).contains(&v) {
        Ok(())
    } else {
        Err((field.to_string(), format!("must be between {lo} and {hi}")))
    }
}

fn one_of(field: &str, v: &str, choices: &[&str]) -> Result<(), (String, String)> {
    if choices.contains(&v) {
        Ok(())
    } else {
        Err((field.to_string(), format!("must be one of: {}", choices.join(", "))))
    }
}

/// Splits a command line into program + arguments: spaces separate, double quotes group (no escapes, so Windows paths
/// stay as written). Err on an unclosed quote.
pub fn split_command(line: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if quoted {
        return Err("has an unclosed \"".into());
    }
    if any {
        out.push(cur);
    }
    Ok(out)
}

fn exe_name(field: &str, v: &str) -> Result<(), (String, String)> {
    let bad = v.trim().is_empty() || v.contains(['/', '\\', '\0']);
    if bad {
        Err((field.to_string(), "must be a process name like Discord.exe".to_string()))
    } else {
        Ok(())
    }
}

/// Checks every range in SETTINGS.md. Err = (dotted field name like "video.cq", message). That `recording.home` exists as a
/// folder is checked by the caller (the review exe), since it depends on the machine.
pub fn validate(s: &Settings) -> Result<(), (String, String)> {
    if s.recording.home.contains('\0') || s.recording.league_folder.contains('\0') {
        let f = if s.recording.home.contains('\0') { "recording.home" } else { "recording.leagueFolder" };
        return Err((f.into(), "must be a folder path".into()));
    }
    range("recording.championCapGB", s.recording.champion_cap_gb, 20, 4000)?;
    range("recording.fortniteCapGB", s.recording.fortnite_cap_gb, 10, 4000)?;
    range("recording.unrankedKeep", s.recording.unranked_keep, 0, 50)?;
    range("video.cq", s.video.cq, 15, 35)?;
    range("video.maxMbps", s.video.max_mbps, 4, 60)?;
    if s.video.fps != 30 && s.video.fps != 60 {
        return Err(("video.fps".into(), "must be 30 or 60".into()));
    }
    range("video.keyframeSeconds", s.video.keyframe_seconds, 1, 4)?;
    let d = &s.video.dynamic;
    if let Some(bad) = d.steps.iter().find(|x| !DYNAMIC_STEPS.contains(&x.as_str())) {
        return Err(("video.dynamic.steps".into(), format!("has {bad:?}; allowed: {}", DYNAMIC_STEPS.join(", "))));
    }
    range("video.dynamic.triggerSeconds", d.trigger_seconds, 1, 30)?;
    range("video.dynamic.recoverSeconds", d.recover_seconds, 5, 600)?;
    one_of("video.dynamic.fastPreset", &d.fast_preset, FAST_PRESETS)?;
    range("video.dynamic.lowHeight", d.low_height, 720, 1440)?;
    range("video.dynamic.lowFps", d.low_fps, 20, 60)?;
    if let Some(l) = d.force_level {
        range("video.dynamic.forceLevel", l, 0, 3)?;
    }
    exe_name("audio.spotifyExe", &s.audio.spotify_exe)?;
    exe_name("audio.discordExe", &s.audio.discord_exe)?;
    if let Err(e) = split_command(&s.integrations.alert_command) {
        return Err(("integrations.alertCommand".into(), e));
    }
    range("review.leadDeath", s.review.lead_death, 0, 30)?;
    range("review.leadKill", s.review.lead_kill, 0, 30)?;
    range("review.leadNote", s.review.lead_note, 0, 30)?;
    range("review.leadMark", s.review.lead_mark, 0, 30)?;
    one_of("review.defaultAudio", &s.review.default_audio, AUDIO_CHOICES)?;
    if !SPEED_CHOICES.iter().any(|x| (*x - s.review.default_speed).abs() < 1e-9) {
        return Err(("review.defaultSpeed".into(), "must be 0.25, 0.5, 1, 1.5 or 2".into()));
    }
    one_of("review.openOn", &s.review.open_on, OPEN_ON_CHOICES)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use serde_json::json;

    #[test]
    fn defaults_round_trip() {
        let d = tempdir("rt");
        let p = d.path().join("x").join(FILE_NAME);
        assert_eq!(load(&p), Settings::default());
        save(&p, &Settings::default()).unwrap();
        assert_eq!(load(&p), Settings::default());
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["recording"]["championCapGB"], 200);
        assert_eq!(v["recording"]["recordQueues"]["rankedSolo"], true);
        assert_eq!(v["review"]["defaultSpeed"], 1.0);
        assert!(validate(&Settings::default()).is_ok());
        let d = Settings::default();
        assert!(d.recording.home.is_empty() && d.recording.league_folder.is_empty(), "a stranger's first run uses the default folders");
        assert!(!d.integrations.fps_log && d.integrations.alert_command.is_empty(), "no integration is on by default");
        assert_eq!(settings_path(Path::new("C:/u")), Path::new("C:/u").join(".rift-recorder").join("settings.json"));
    }

    fn tempdir(n: &str) -> TempDir {
        TempDir::new(&format!("settings-{n}"))
    }

    #[test]
    fn on_off_keys_default_on_and_survive_a_save() {
        let d = tempdir("onoff");
        let p = d.path().join(FILE_NAME);
        let s = Settings::default();
        assert!(s.recording.enabled && s.recording.games.league && s.recording.games.fortnite);
        assert_eq!(s.recording.fortnite_cap_gb, 100);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["recording"]["enabled"], true);
        assert_eq!(v["recording"]["games"], json!({"league": true, "fortnite": true}));
        assert_eq!(v["recording"]["fortniteCapGB"], 100);
        fs::write(&p, r#"{"recording":{"enabled":false,"games":{"fortnite":false,"valorant":true}}}"#).unwrap();
        let mut s = load(&p);
        assert!(!s.recording.enabled && s.recording.games.league && !s.recording.games.fortnite);
        s.recording.games.league = false;
        save(&p, &s).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["recording"]["games"], json!({"league": false, "fortnite": false, "valorant": true}));
        assert_eq!(v["recording"]["enabled"], false);
        let mut bad = Settings::default();
        bad.recording.fortnite_cap_gb = 9;
        assert_eq!(validate(&bad).unwrap_err().0, "recording.fortniteCapGB");
    }

    #[test]
    fn set_bool_changes_one_key_and_keeps_the_rest() {
        let d = tempdir("setbool");
        let p = d.path().join("sub").join(FILE_NAME);
        // no file: created with just that key
        set_bool(&p, &["recording", "enabled"], false).unwrap();
        assert!(!load(&p).recording.enabled);
        fs::write(&p, "\u{feff}{\"future\":{\"a\":1},\"video\":{\"cq\":20},\"recording\":{\"games\":{\"fortnite\":true,\"valorant\":true},\"fortniteCapGB\":55}}").unwrap();
        set_bool(&p, &["recording", "games", "fortnite"], false).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["recording"]["games"], json!({"fortnite": false, "valorant": true}));
        assert_eq!((&v["future"], &v["video"]["cq"], &v["recording"]["fortniteCapGB"]), (&json!({"a": 1}), &json!(20), &json!(55)));
        // a change another writer made between our two writes is not lost (the file is re-read each time)
        let mut other = load(&p);
        other.video.cq = 31;
        save(&p, &other).unwrap();
        set_bool(&p, &["recording", "enabled"], false).unwrap();
        let s = load(&p);
        assert_eq!((s.video.cq, s.recording.enabled, s.recording.games.fortnite), (31, false, false));
        // a broken file is not overwritten
        fs::write(&p, "{ nope").unwrap();
        assert!(set_bool(&p, &["recording", "enabled"], true).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "{ nope");
    }

    #[test]
    fn removed_mark_keys_load_and_survive_a_save() {
        // recording.markKey and integrations.streamConsolePing were removed (the in-game mark is gone): an old file still
        // loads, the values are no longer validated (any value is fine), and saving writes them back untouched
        let d = tempdir("oldmark");
        let p = d.path().join(FILE_NAME);
        fs::write(&p, r#"{"recording":{"markKey":"F13","championCapGB":55},"integrations":{"streamConsolePing":true,"fpsLog":true}}"#).unwrap();
        let s = load(&p);
        assert!(validate(&s).is_ok(), "a markKey of F13 is no longer an error");
        assert_eq!((s.recording.champion_cap_gb, s.integrations.fps_log), (55, true));
        assert_eq!(s.recording.extra.get("markKey"), Some(&json!("F13")));
        assert_eq!(s.integrations.extra.get("streamConsolePing"), Some(&json!(true)));
        save(&p, &s).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!((&v["recording"]["markKey"], &v["integrations"]["streamConsolePing"]), (&json!("F13"), &json!(true)));
        // a fresh default file does not write them
        save(&p, &Settings::default()).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v["recording"].get("markKey").is_none() && v["integrations"].get("streamConsolePing").is_none());
    }

    #[test]
    fn capture_cursor_defaults_on_and_false_is_kept() {
        let d = tempdir("cur");
        let p = d.path().join(FILE_NAME);
        assert!(Settings::default().video.capture_cursor);
        fs::write(&p, r#"{"video":{"cq":18}}"#).unwrap();
        assert!(load(&p).video.capture_cursor, "missing key = on");
        fs::write(&p, r#"{"video":{"captureCursor":false}}"#).unwrap();
        let s = load(&p);
        assert!(!s.video.capture_cursor);
        assert_eq!(serde_json::to_value(&s).unwrap()["video"]["captureCursor"], false);
        assert!(s.video.extra.is_empty(), "known key, not an unknown extra");
    }

    #[test]
    fn dynamic_quality_defaults_and_validation() {
        let d = Dynamic::default();
        assert_eq!((d.enabled, d.trigger_seconds, d.recover_seconds, d.fast_preset.as_str(), d.low_height, d.low_fps, d.force_level), (true, 3, 30, "p2", 1080, 30, None));
        assert_eq!(d.ladder_steps(), vec!["preset", "framerate"]);
        assert!(validate(&Settings::default()).is_ok());
        // a partial object keeps the other defaults; steps come out in ladder order, once each
        let s: Settings = serde_json::from_str(r#"{"video":{"dynamic":{"triggerSeconds":5,"steps":["framerate","preset","framerate"],"future":1}}}"#).unwrap();
        assert_eq!((s.video.dynamic.trigger_seconds, s.video.dynamic.recover_seconds, s.video.dynamic.enabled), (5, 30, true));
        assert_eq!(s.video.dynamic.ladder_steps(), vec!["preset", "framerate"]);
        assert!(validate(&s).is_ok());
        let s2: Settings = serde_json::from_str(r#"{"video":{"dynamic":{"steps":[]}}}"#).unwrap();
        assert!(validate(&s2).is_ok() && s2.video.dynamic.ladder_steps().is_empty());
        let bad = |f: &dyn Fn(&mut Dynamic), field: &str| {
            let mut s = Settings::default();
            f(&mut s.video.dynamic);
            assert_eq!(validate(&s).unwrap_err().0, field);
        };
        bad(&|d| d.steps = vec!["preset".into(), "bitrate".into()], "video.dynamic.steps");
        bad(&|d| d.trigger_seconds = 0, "video.dynamic.triggerSeconds");
        bad(&|d| d.trigger_seconds = 31, "video.dynamic.triggerSeconds");
        bad(&|d| d.recover_seconds = 4, "video.dynamic.recoverSeconds");
        bad(&|d| d.recover_seconds = 601, "video.dynamic.recoverSeconds");
        bad(&|d| d.fast_preset = "p5".into(), "video.dynamic.fastPreset");
        bad(&|d| d.fast_preset = "fast".into(), "video.dynamic.fastPreset");
        bad(&|d| d.low_height = 719, "video.dynamic.lowHeight");
        bad(&|d| d.low_height = 1441, "video.dynamic.lowHeight");
        bad(&|d| d.low_fps = 19, "video.dynamic.lowFps");
        bad(&|d| d.low_fps = 61, "video.dynamic.lowFps");
        bad(&|d| d.force_level = Some(4), "video.dynamic.forceLevel");
        bad(&|d| d.force_level = Some(-1), "video.dynamic.forceLevel");
        let mut ok = Settings::default();
        ok.video.dynamic.force_level = Some(3);
        ok.video.dynamic.fast_preset = "p4".into();
        assert!(validate(&ok).is_ok());
    }

    #[test]
    fn dynamic_quality_round_trips_and_keeps_unknown_keys() {
        let d = tempdir("dynamic");
        let p = d.path().join(FILE_NAME);
        fs::write(&p, r#"{"video":{"dynamic":{"enabled":false,"lowFps":24,"forceLevel":2,"later":true}}}"#).unwrap();
        let mut s = load(&p);
        assert!(!s.video.dynamic.enabled);
        assert_eq!((s.video.dynamic.low_fps, s.video.dynamic.force_level), (24, Some(2)));
        s.video.dynamic.trigger_seconds = 4;
        save(&p, &s).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["video"]["dynamic"]["later"], true);
        assert_eq!((&v["video"]["dynamic"]["triggerSeconds"], &v["video"]["dynamic"]["forceLevel"]), (&json!(4), &json!(2)));
        // the default file does not write forceLevel (test-only key)
        save(&p, &Settings::default()).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v["video"]["dynamic"].get("forceLevel").is_none());
        assert_eq!(v["video"]["dynamic"]["steps"], json!(["preset", "framerate"]));
        assert_eq!(v["video"]["dynamic"]["fastPreset"], "p2");
        // a wrong type is a corrupt file like for every other key
        fs::write(&p, r#"{"video":{"dynamic":{"triggerSeconds":"fast"}}}"#).unwrap();
        assert!(load_checked(&p).1.is_some());
    }

    #[test]
    fn partial_file_fills_defaults() {
        let d = tempdir("partial");
        let p = d.path().join(FILE_NAME);
        fs::write(&p, r#"{"video":{"cq":18},"recording":{"recordQueues":{"aram":false}}}"#).unwrap();
        let s = load(&p);
        assert_eq!(s.video.cq, 18);
        assert_eq!(s.video.max_mbps, 12);
        assert!(!s.recording.record_queues.aram);
        assert!(s.recording.record_queues.arena);
        assert_eq!(s.audio.discord_exe, "Discord.exe");
    }

    #[test]
    fn unknown_keys_survive() {
        let d = tempdir("extra");
        let p = d.path().join(FILE_NAME);
        fs::write(&p, r#"{"future":{"a":1},"video":{"cq":20,"newThing":"x"},"recording":{"recordQueues":{"brawl":true}}}"#).unwrap();
        let mut s = load(&p);
        s.video.cq = 21;
        save(&p, &s).unwrap();
        let v: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["future"], json!({"a": 1}));
        assert_eq!(v["video"]["newThing"], "x");
        assert_eq!(v["video"]["cq"], 21);
        assert_eq!(v["recording"]["recordQueues"]["brawl"], true);
    }

    #[test]
    fn validation_errors_per_field() {
        let bad = |f: &dyn Fn(&mut Settings), field: &str| {
            let mut s = Settings::default();
            f(&mut s);
            let e = validate(&s).unwrap_err();
            assert_eq!(e.0, field, "{e:?}");
            assert!(!e.1.is_empty());
        };
        bad(&|s| s.recording.home = "a\0b".into(), "recording.home");
        bad(&|s| s.integrations.alert_command = "\"C:\\x y\\a.exe".into(), "integrations.alertCommand");
        bad(&|s| s.recording.champion_cap_gb = 19, "recording.championCapGB");
        bad(&|s| s.recording.champion_cap_gb = 4001, "recording.championCapGB");
        bad(&|s| s.recording.unranked_keep = 51, "recording.unrankedKeep");
        bad(&|s| s.recording.unranked_keep = -1, "recording.unrankedKeep");
        bad(&|s| s.video.cq = 14, "video.cq");
        bad(&|s| s.video.cq = 36, "video.cq");
        bad(&|s| s.video.max_mbps = 3, "video.maxMbps");
        bad(&|s| s.video.max_mbps = 61, "video.maxMbps");
        bad(&|s| s.video.fps = 45, "video.fps");
        bad(&|s| s.video.keyframe_seconds = 5, "video.keyframeSeconds");
        bad(&|s| s.audio.spotify_exe = "".into(), "audio.spotifyExe");
        bad(&|s| s.audio.discord_exe = r"C:\x\Discord.exe".into(), "audio.discordExe");
        bad(&|s| s.review.lead_death = 31, "review.leadDeath");
        bad(&|s| s.review.lead_kill = -1, "review.leadKill");
        bad(&|s| s.review.lead_note = 31, "review.leadNote");
        bad(&|s| s.review.lead_mark = 31, "review.leadMark");
        bad(&|s| s.review.default_audio = "Loud".into(), "review.defaultAudio");
        bad(&|s| s.review.default_speed = 3.0, "review.defaultSpeed");
        bad(&|s| s.review.open_on = "x".into(), "review.openOn");
        let mut ok = Settings::default();
        ok.video.fps = 30;
        ok.review.default_speed = 0.25;
        assert!(validate(&ok).is_ok());
    }

    #[test]
    fn split_command_quotes_and_spaces() {
        assert_eq!(split_command("").unwrap(), Vec::<String>::new());
        assert_eq!(split_command("  ssh  -o BatchMode=yes server ").unwrap(), vec!["ssh", "-o", "BatchMode=yes", "server"]);
        assert_eq!(split_command(r#""C:\Program Files\x\a.exe" --k "two words" """#).unwrap(), vec![r"C:\Program Files\x\a.exe", "--k", "two words", ""]);
        assert!(split_command(r#"a "b"#).is_err());
    }

    #[test]
    fn old_discord_alerts_key_is_kept_but_unused() {
        let s: Settings = serde_json::from_str(r#"{"integrations":{"discordAlerts":true}}"#).unwrap();
        assert!(s.integrations.alert_command.is_empty());
        assert_eq!(s.integrations.extra["discordAlerts"], json!(true));
    }

    #[test]
    fn corrupt_file_is_backed_up() {
        let d = tempdir("corrupt");
        let p = d.path().join(FILE_NAME);
        fs::write(&p, "{ not json").unwrap();
        let (s, bad) = load_checked(&p);
        assert_eq!(s, Settings::default());
        let bad = bad.unwrap();
        assert!(bad.file_name().unwrap().to_string_lossy().starts_with("settings.json.bad-"));
        assert_eq!(fs::read_to_string(&bad).unwrap(), "{ not json");
        assert!(!p.exists());
        // wrong type for a key is corrupt too
        fs::write(&p, r#"{"video":{"cq":"high"}}"#).unwrap();
        assert!(load_checked(&p).1.is_some());
    }
}
