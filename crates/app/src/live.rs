//! The user's settings file (`%USERPROFILE%\.rift-recorder\settings.json`, spec ui/SETTINGS.md) as the recorder uses it.
//! `reload` runs at launch and when a new game starts (never mid-recording: a recording keeps the values it started
//! with because they are copied into its `SessionOpts`). A bad value falls back to its default and is logged. In test
//! mode `recording.home` is ignored (the test folders stay). No Windows dependency.
use crate::applog;
use crate::config::{is_absolute, AppConfig};
use rift_audio::AudioConfig;
use rift_core::config::Paths;
use rift_core::postgame::Limits;
use rift_core::settings::{self, Settings};
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, RwLock};

/// Dotted keys this recorder honours; published as settings-supported.json at launch (the review app marks the rest).
pub const SUPPORTED_KEYS: &[&str] = &[
    "recording.home",
    "recording.leagueFolder",
    "recording.championCapGB",
    "recording.unrankedKeep",
    "recording.recordQueues",
    "recording.enabled",
    "recording.games",
    "recording.fortniteCapGB",
    "updates.auto",
    "recording.trimLoadingScreen",
    "video.cq",
    "video.maxMbps",
    "video.fps",
    "video.keyframeSeconds",
    "video.captureCursor",
    "video.dynamic.enabled",
    "video.dynamic.steps",
    "video.dynamic.triggerSeconds",
    "video.dynamic.recoverSeconds",
    "video.dynamic.fastPreset",
    "video.dynamic.lowHeight",
    "video.dynamic.lowFps",
    "audio.spotifyExe",
    "audio.discordExe",
    "audio.micInMix",
    "integrations.fpsLog",
    "integrations.alertCommand",
];

/// The checked values in force since the last `reload`.
#[derive(Debug, Clone)]
pub struct Applied {
    /// validated; invalid values are already their defaults
    pub s: Settings,
    /// folders in force (`recording.home` applied outside test mode)
    pub paths: Paths,
}

#[derive(PartialEq)]
enum Kind {
    RankedSolo,
    RankedFlex,
    Normal,
    Aram,
    Arena,
    Other,
}

fn kind_of(queue: i64) -> Kind {
    match queue {
        420 => Kind::RankedSolo,
        440 => Kind::RankedFlex,
        400 | 430 | 480 | 490 => Kind::Normal, // draft, blind, swiftplay, quickplay
        450 | 2400 => Kind::Aram,              // ARAM, ARAM Mayhem
        1700 | 1710 => Kind::Arena,
        _ => Kind::Other, // bots, rotating modes, the practice tool (3140)
    }
}

fn reset(s: &mut Settings, field: &str) -> bool {
    let d = Settings::default();
    match field {
        "recording.home" => s.recording.home = d.recording.home,
        "recording.leagueFolder" => s.recording.league_folder = d.recording.league_folder,
        "integrations.alertCommand" => s.integrations.alert_command = d.integrations.alert_command,
        "recording.championCapGB" => s.recording.champion_cap_gb = d.recording.champion_cap_gb,
        "recording.unrankedKeep" => s.recording.unranked_keep = d.recording.unranked_keep,
        "recording.fortniteCapGB" => s.recording.fortnite_cap_gb = d.recording.fortnite_cap_gb,
        "video.cq" => s.video.cq = d.video.cq,
        "video.maxMbps" => s.video.max_mbps = d.video.max_mbps,
        "video.fps" => s.video.fps = d.video.fps,
        "video.keyframeSeconds" => s.video.keyframe_seconds = d.video.keyframe_seconds,
        "video.captureCursor" => s.video.capture_cursor = d.video.capture_cursor,
        "video.dynamic.enabled" => s.video.dynamic.enabled = d.video.dynamic.enabled,
        "video.dynamic.steps" => s.video.dynamic.steps = d.video.dynamic.steps,
        "video.dynamic.triggerSeconds" => s.video.dynamic.trigger_seconds = d.video.dynamic.trigger_seconds,
        "video.dynamic.recoverSeconds" => s.video.dynamic.recover_seconds = d.video.dynamic.recover_seconds,
        "video.dynamic.fastPreset" => s.video.dynamic.fast_preset = d.video.dynamic.fast_preset,
        "video.dynamic.lowHeight" => s.video.dynamic.low_height = d.video.dynamic.low_height,
        "video.dynamic.lowFps" => s.video.dynamic.low_fps = d.video.dynamic.low_fps,
        "video.dynamic.forceLevel" => s.video.dynamic.force_level = d.video.dynamic.force_level,
        "audio.spotifyExe" => s.audio.spotify_exe = d.audio.spotify_exe,
        "audio.discordExe" => s.audio.discord_exe = d.audio.discord_exe,
        _ => return false,
    }
    true
}

fn value_at(s: &Settings, dotted: &str) -> String {
    let mut v = serde_json::to_value(s).unwrap_or(Value::Null);
    for part in dotted.split('.') {
        v = v.get(part).cloned().unwrap_or(Value::Null);
    }
    v.to_string()
}

impl Applied {
    /// Checks `raw` value by value. Returns what is in force and one note per value that had to go back to its default.
    /// `home_ok`: is this an existing folder (a typo must not create folders on the wrong drive).
    pub fn build(mut s: Settings, cfg: &AppConfig, home_ok: &dyn Fn(&Path) -> bool) -> (Applied, Vec<String>) {
        let mut notes = Vec::new();
        let d = Settings::default();
        s.review = d.review.clone(); // the review app's own keys: not checked here
        if cfg.test_mode() {
            s.recording.home = d.recording.home.clone();
        } else if !s.recording.home.trim().is_empty() {
            let h = Path::new(s.recording.home.trim());
            if !is_absolute(h) || !home_ok(h) {
                notes.push(format!("recording.home {} is not an existing folder: using {}", value_at(&s, "recording.home"), cfg.paths.originals.display()));
                s.recording.home = d.recording.home.clone();
            }
        }
        for _ in 0..20 {
            let Err((field, why)) = settings::validate(&s) else { break };
            notes.push(format!("{field} = {} {why}: using the default", value_at(&s, &field)));
            if !reset(&mut s, &field) {
                s = Settings { review: d.review.clone(), ..Settings::default() };
            }
        }
        // empty home = the launch layout (the default folder under the profile)
        let paths = if cfg.test_mode() || s.recording.home.trim().is_empty() { cfg.paths.clone() } else { Paths::with_home(Path::new(s.recording.home.trim()), &cfg.paths.state) };
        (Applied { s, paths }, notes)
    }

    pub fn limits(&self) -> Limits {
        Limits { originals_max_gb: self.s.recording.champion_cap_gb as u64, unranked_keep: self.s.recording.unranked_keep as usize, fortnite_max_gb: self.s.recording.fortnite_cap_gb as u64 }
    }

    /// Is a game of this queue recorded? Unknown queue (the client did not say) is recorded.
    pub fn queue_wanted(&self, queue: Option<i64>) -> bool {
        let q = &self.s.recording.record_queues;
        match queue.map(kind_of) {
            None => true,
            Some(Kind::RankedSolo) => q.ranked_solo,
            Some(Kind::RankedFlex) => q.ranked_flex,
            Some(Kind::Normal) => q.normal,
            Some(Kind::Aram) => q.aram,
            Some(Kind::Arena) => q.arena,
            Some(Kind::Other) => q.other,
        }
    }

    pub fn fps(&self) -> i64 {
        self.s.video.fps
    }

    /// `video.captureCursor`: the mouse cursor is drawn into the recording
    pub fn cursor(&self) -> bool {
        self.s.video.capture_cursor
    }

    pub fn audio(&self, start_qpc: u64) -> AudioConfig {
        let a = &self.s.audio;
        AudioConfig::standard_with(start_qpc, &a.spotify_exe, &a.discord_exe, a.mic_in_mix)
    }

    /// Fortnite's tracks: Mix, Game, Spotify, Discord (no voice track).
    pub fn audio_fortnite(&self, start_qpc: u64) -> AudioConfig {
        let a = &self.s.audio;
        AudioConfig::fortnite_with(start_qpc, &a.spotify_exe, &a.discord_exe, a.mic_in_mix)
    }

    /// The live on/off keys as the supervisor reads them.
    pub fn gate(&self) -> crate::logic::Gate {
        let r = &self.s.recording;
        crate::logic::Gate { enabled: r.enabled, league: r.games.league, fortnite: r.games.fortnite }
    }
}

/// "recording.championCapGB=300" for every honoured value that is not the default.
pub fn differences(s: &Settings) -> Vec<String> {
    fn walk(prefix: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for (k, av) in x {
                    if let Some(bv) = y.get(k) {
                        walk(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, av, bv, out);
                    }
                }
            }
            // a command line can carry a token (a webhook URL): the log only says it is set
            _ if a != b && prefix == "integrations.alertCommand" => out.push(format!("{prefix}=(set)")),
            _ if a != b => out.push(format!("{prefix}={a}")),
            _ => {}
        }
    }
    let (a, b) = (serde_json::to_value(s).unwrap_or(Value::Null), serde_json::to_value(Settings::default()).unwrap_or(Value::Null));
    let mut out = Vec::new();
    for sec in ["recording", "video", "audio", "integrations"] {
        walk(sec, &a[sec], &b[sec], &mut out);
    }
    out
}

/// Keys of removed features (the in-game mark hotkey, 2026-12-09): an old settings file may still hold them. They are
/// kept untouched in the `extra` maps and are not worth a warning.
const RETIRED_KEYS: &[&str] = &["recording.markKey", "integrations.streamConsolePing"];

/// "audio.spotifyexe" for every key in the file that is not a field of this build's settings structs (they are kept in the
/// serde `extra` maps, untouched, but have no effect here). The `review` section belongs to the review app: not walked.
pub fn unknown_keys(s: &Settings) -> Vec<String> {
    fn walk(prefix: &str, a: &Value, b: &Value, out: &mut Vec<String>) {
        if let (Value::Object(x), Value::Object(y)) = (a, b) {
            for (k, av) in x {
                let name = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                match y.get(k) {
                    Some(bv) => walk(&name, av, bv, out),
                    None => out.push(name),
                }
            }
        }
    }
    let (a, b) = (serde_json::to_value(s).unwrap_or(Value::Null), serde_json::to_value(Settings::default()).unwrap_or(Value::Null));
    let mut out = Vec::new();
    if let (Value::Object(x), Value::Object(y)) = (&a, &b) {
        for (k, av) in x {
            if k == "review" {
                continue;
            }
            match y.get(k) {
                Some(bv) => walk(k, av, bv, &mut out),
                None => out.push(k.clone()),
            }
        }
    }
    // forceLevel (test only, never written by default) is honoured but absent from the default settings' JSON
    out.retain(|k| !RETIRED_KEYS.contains(&k.as_str()) && k != "video.dynamic.forceLevel");
    out
}

static LIVE: RwLock<Option<Arc<Applied>>> = RwLock::new(None);

/// The values in force, None before the first `reload` (callers then use today's built-in behaviour).
pub fn get() -> Option<Arc<Applied>> {
    LIVE.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The folders in force; `base` (the launch layout) before the first `reload`.
pub fn paths(base: &Paths) -> Paths {
    get().map(|a| a.paths.clone()).unwrap_or_else(|| base.clone())
}

/// True the first time `key` is seen in this process (the unknown-key warning repeated at every game start).
fn first_warning(key: &str) -> bool {
    static SEEN: std::sync::Mutex<Option<std::collections::HashSet<String>>> = std::sync::Mutex::new(None);
    SEEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(key.to_string())
}

/// Read the file, check it, make it current and log what differs from the defaults.
pub fn reload(cfg: &AppConfig) -> Arc<Applied> {
    let (raw, bad) = settings::load_checked(&cfg.settings_file);
    if let Some(b) = bad {
        applog::warn(&format!("settings: the file was corrupt; moved to {}, using the defaults", b.display()));
    }
    let (a, notes) = Applied::build(raw, cfg, &|p| p.is_dir());
    for n in &notes {
        applog::warn(&format!("settings: {n}"));
    }
    for k in unknown_keys(&a.s) {
        if !first_warning(&k) {
            continue; // reload runs at every game start: say it once per process
        }
        applog::warn(&format!("settings: ignoring unknown key {k}"));
    }
    let diff = differences(&a.s);
    applog::info(&if diff.is_empty() { "settings: all defaults".to_string() } else { format!("settings: differs from the defaults: {}", diff.join(", ")) });
    let a = Arc::new(a);
    *LIVE.write().unwrap_or_else(|e| e.into_inner()) = Some(a.clone());
    a
}

/// Watches the settings file's (modified time, size): one `stat` per call, so a once-a-second check costs next to nothing.
/// `changed` is true once per change (and once for the file appearing or disappearing).
#[derive(Debug)]
pub struct SettingsWatch {
    path: std::path::PathBuf,
    last: Option<(std::time::SystemTime, u64)>,
}

impl SettingsWatch {
    /// Starts from the file as it is now (the caller has just read it).
    pub fn new(path: &Path) -> SettingsWatch {
        let mut w = SettingsWatch { path: path.to_path_buf(), last: None };
        w.last = w.stat();
        w
    }

    fn stat(&self) -> Option<(std::time::SystemTime, u64)> {
        let m = std::fs::metadata(&self.path).ok()?;
        Some((m.modified().ok()?, m.len()))
    }

    /// The change was seen but could not be used (a read failed): report it again on the next call.
    pub fn retry(&mut self) {
        self.last = Some((std::time::UNIX_EPOCH, u64::MAX));
    }

    pub fn changed(&mut self) -> bool {
        let now = self.stat();
        let c = now != self.last;
        self.last = now;
        c
    }
}

/// What a refresh of the live keys came to.
#[derive(Debug, PartialEq)]
pub enum Refresh {
    Applied(crate::logic::Gate),
    /// the file could not be read just now: keep the current keys and look again next tick
    RetryLater,
    /// the file does not parse: keep the current keys until it changes
    Unusable,
}

/// The settings file changed: apply ONLY the live keys (`recording.enabled`, `recording.games`, `recording.recordQueues`)
/// to the values in force; everything else (video, audio, folders ...) waits for the next game as before.
/// A file that cannot be read, or does not parse, changes nothing: recording must not turn back on because a read failed.
/// Before the first `reload` this is a full reload.
pub fn refresh_live_keys(cfg: &AppConfig) -> Refresh {
    let Some(cur) = get() else { return Refresh::Applied(reload(cfg).gate()) };
    let raw = match settings::read(&cfg.settings_file) {
        Ok(s) => s,
        Err(settings::ReadError::Io(e)) => {
            applog::warn(&format!("settings: couldn't read the file right now ({e}); keeping the current on/off switches, trying again"));
            return Refresh::RetryLater;
        }
        Err(settings::ReadError::Parse(e)) => {
            applog::warn(&format!("settings: the file does not parse ({e}); keeping the current on/off switches until it changes"));
            return Refresh::Unusable;
        }
    };
    let (fresh, _) = Applied::build(raw, cfg, &|p| p.is_dir());
    let mut next = (*cur).clone();
    let (old, new) = (cur.gate(), fresh.gate());
    next.s.recording.enabled = fresh.s.recording.enabled;
    next.s.recording.games = fresh.s.recording.games.clone();
    next.s.recording.record_queues = fresh.s.recording.record_queues.clone();
    next.s.updates = fresh.s.updates.clone();
    if old != new || cur.s.recording.record_queues != next.s.recording.record_queues {
        applog::info(&format!(
            "settings: recording on/off changed: enabled={} league={} fortnite={}",
            new.enabled, new.league, new.fortnite
        ));
    }
    let next = Arc::new(next);
    *LIVE.write().unwrap_or_else(|e| e.into_inner()) = Some(next.clone());
    Refresh::Applied(next.gate())
}

/// `{"version": "...", "keys": [...]}`
pub fn supported_json() -> String {
    serde_json::json!({"version": env!("CARGO_PKG_VERSION"), "keys": SUPPORTED_KEYS}).to_string()
}

/// Publish settings-supported.json next to the settings file (temp + rename). Not in test mode.
pub fn write_supported(cfg: &AppConfig) -> std::io::Result<()> {
    if !cfg.write_supported {
        return Ok(());
    }
    let path = cfg.settings_file.with_file_name(settings::SUPPORTED_FILE_NAME);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.file_name().unwrap_or_default().to_os_string();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = path.with_file_name(tmp);
    std::fs::write(&tmp, supported_json())?;
    std::fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_keys_are_listed_with_their_section() {
        let json = r#"{"v":1,"audio":{"spotifyexe":"x.exe","discordExe":"D.exe"},"integrations":{"fpsLog":true,"discordAlerts":true,"streamConsolePing":true},"recording":{"recordQueues":{"aramm":false},"markKey":"F3"},"review":{"anything":1},"topLevel":2}"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        let mut k = unknown_keys(&s);
        k.sort();
        assert_eq!(k, vec!["audio.spotifyexe", "integrations.discordAlerts", "recording.recordQueues.aramm", "topLevel"]);
        assert!(unknown_keys(&Settings::default()).is_empty());
    }

    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_key_is_warned_about_once_per_process() {
        assert!(first_warning("test.once"));
        assert!(!first_warning("test.once"));
        assert!(first_warning("test.other"));
    }

    fn cfg(extra: &[&str]) -> AppConfig {
        let mut a = vec!["tray".to_string()];
        a.extend(extra.iter().map(|s| s.to_string()));
        AppConfig::parse(&a, Path::new(r"C:\Users\player")).unwrap()
    }
    fn prod() -> AppConfig {
        cfg(&[])
    }
    fn test_cfg() -> AppConfig {
        cfg(&["--test-root", r"G:\RECORDINGS\rift-test"])
    }
    fn exists(_: &Path) -> bool {
        true
    }
    fn parse(json: &str) -> Settings {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn defaults_give_exactly_todays_config() {
        let c = prod();
        let (a, notes) = Applied::build(Settings::default(), &c, &exists);
        assert!(notes.is_empty() && differences(&a.s).is_empty());
        assert_eq!(a.paths, c.paths);
        assert_eq!(a.paths, Paths::default_windows(Path::new(r"C:\Users\player")));
        assert_eq!(a.paths.originals, Path::new(r"C:\Users\player").join("Videos").join("Rift Recorder"));
        assert_eq!(a.limits(), Limits::default());
        for q in [None, Some(420), Some(440), Some(400), Some(450), Some(1700), Some(3140), Some(0)] {
            assert!(a.queue_wanted(q), "{q:?}");
        }
        let v = &a.s.video;
        assert_eq!((v.fps, v.cq, v.max_mbps, v.keyframe_seconds), (60, 22, 12, 1), "today's encoder values (record.rs builds EncoderSettings::with from them)");
        assert!(a.cursor(), "the cursor is recorded by default");
        assert_eq!(format!("{:?}", a.audio(7).sources), format!("{:?}", AudioConfig::standard(7).sources));
        assert_eq!(a.gate(), crate::logic::Gate::ALL_ON);
        assert!(a.queue_wanted(Some(420)) && a.s.recording.fortnite_cap_gb == 100);
        assert!(a.s.recording.trim_loading_screen);
        let i = &a.s.integrations;
        assert!(!i.fps_log && i.alert_command.is_empty(), "nothing outside this PC is used by default");
        assert_eq!(Settings::default().recording.champion_cap_gb as u64, rift_core::config::ORIGINALS_MAX_GB);
        assert_eq!(Settings::default().recording.unranked_keep as usize, rift_core::config::UNRANKED_KEEP);
    }

    #[test]
    fn set_values_reach_the_config() {
        let s = parse(r#"{"recording":{"home":"D:\\Games","championCapGB":300,"unrankedKeep":5,"recordQueues":{"aram":false,"other":false}},
            "video":{"cq":18,"maxMbps":20,"fps":30,"keyframeSeconds":2},"audio":{"spotifyExe":"Spotify.exe","micInMix":false}}"#);
        let c = prod();
        let (a, notes) = Applied::build(s, &c, &exists);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(a.paths, Paths::with_home(Path::new(r"D:\Games"), &c.paths.state));
        assert_eq!(a.paths.review, Path::new(r"D:\Games").join(".review"));
        assert_eq!(a.limits(), Limits { originals_max_gb: 300, unranked_keep: 5, fortnite_max_gb: 100 });
        assert!(!a.queue_wanted(Some(450)) && !a.queue_wanted(Some(2400)) && !a.queue_wanted(Some(3140)));
        assert!(a.queue_wanted(Some(420)) && a.queue_wanted(Some(1700)) && a.queue_wanted(None));
        let v = &a.s.video;
        assert_eq!((v.fps, v.cq, v.max_mbps, v.keyframe_seconds), (30, 18, 20, 2));
        let au = a.audio(1);
        assert!(matches!(&au.sources[1].kind, rift_audio::SourceKind::App { exe, .. } if exe == "Spotify.exe"));
        assert!(!au.sources[3].in_mix);
        let d = differences(&a.s);
        assert!(d.contains(&"video.cq=18".to_string()) && d.contains(&"recording.home=\"D:\\\\Games\"".to_string()), "{d:?}");
    }

    #[test]
    fn a_value_out_of_range_falls_back_alone() {
        let s = parse(r#"{"video":{"cq":99,"fps":45,"maxMbps":30},"recording":{"championCapGB":5,"unrankedKeep":9},"audio":{"discordExe":"C:\\x\\d.exe"}}"#);
        let (a, notes) = Applied::build(s, &prod(), &exists);
        assert_eq!(notes.len(), 4, "{notes:?}");
        assert!(notes.iter().any(|n| n.starts_with("video.cq = 99")), "{notes:?}");
        let (v, d) = (&a.s, Settings::default());
        assert_eq!((v.video.cq, v.video.fps, v.recording.champion_cap_gb, v.audio.discord_exe.as_str()), (d.video.cq, d.video.fps, d.recording.champion_cap_gb, "Discord.exe"));
        assert_eq!((v.video.max_mbps, v.recording.unranked_keep), (30, 9), "the valid values stay");
        // a home that is not an existing folder (or not absolute) is the default too
        for home in ["D:\\\\Nope", "relative"] {
            let (a, notes) = Applied::build(parse(&format!(r#"{{"recording":{{"home":"{home}"}}}}"#)), &prod(), &|p| p != Path::new(r"D:\Nope"));
            assert_eq!(a.paths.originals, prod().paths.originals);
            assert_eq!(notes.len(), 1);
        }
    }

    #[test]
    fn jasons_values_keep_his_setup() {
        // the keys a settings.json needs to behave like the recorder did before these became settings (2026-12-01)
        let s = parse(r#"{"recording":{"home":"G:\\LeagueReview"},"integrations":{"fpsLog":true,
            "alertCommand":"ssh -o BatchMode=yes server python3 /srv/rift_alert.py"}}"#);
        let (a, notes) = Applied::build(s, &prod(), &exists);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!((a.paths.originals.clone(), a.paths.review.clone()), (PathBuf::from(r"G:\LeagueReview"), PathBuf::from(r"G:\LeagueReview").join(".review")));
        assert!(a.s.integrations.fps_log);
        let d = differences(&a.s);
        assert!(d.contains(&"integrations.alertCommand=(set)".to_string()) && !d.iter().any(|x| x.contains("ssh")), "{d:?}");
    }

    #[test]
    fn test_mode_ignores_home_but_takes_the_rest() {
        let c = test_cfg();
        let s = parse(r#"{"recording":{"home":"D:\\Games","championCapGB":300},"video":{"cq":30}}"#);
        let (a, notes) = Applied::build(s, &c, &exists);
        assert!(notes.is_empty());
        assert_eq!(a.paths, c.paths, "paths stay under the test root");
        assert!(a.paths.originals.starts_with(r"G:\RECORDINGS\rift-test"));
        assert_eq!((a.limits().originals_max_gb, a.s.video.cq), (300, 30));
        assert!(!differences(&a.s).iter().any(|d| d.starts_with("recording.home")));
    }

    #[test]
    fn supported_keys_are_real_and_published_atomically() {
        let d = serde_json::to_value(Settings::default()).unwrap();
        for k in SUPPORTED_KEYS {
            let v = k.split('.').fold(&d, |v, p| &v[p]);
            assert!(!v.is_null(), "{k} is not a settings key");
        }
        let v: Value = serde_json::from_str(&supported_json()).unwrap();
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["keys"].as_array().unwrap().len(), SUPPORTED_KEYS.len());
        let dir = std::env::temp_dir().join(format!("rift-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut c = prod();
        c.settings_file = dir.join(".rift-recorder").join("settings.json");
        write_supported(&c).unwrap();
        let f = dir.join(".rift-recorder").join("settings-supported.json");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), supported_json());
        assert_eq!(std::fs::read_dir(f.parent().unwrap()).unwrap().count(), 1, "no temp file left");
        // test mode never writes it
        let _ = std::fs::remove_file(&f);
        let mut t = test_cfg();
        t.settings_file = c.settings_file.clone();
        write_supported(&t).unwrap();
        assert!(!f.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod live_key_tests {
    use super::*;

    #[test]
    fn watch_sees_each_change_once_and_costs_one_stat() {
        let dir = std::env::temp_dir().join(format!("rift-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("settings.json");
        let mut w = SettingsWatch::new(&f);
        assert!(!w.changed(), "still no file");
        std::fs::write(&f, "{}").unwrap();
        assert!(w.changed(), "appeared");
        assert!(!w.changed(), "same file: quiet");
        std::fs::write(&f, r#"{"recording":{"enabled":false}}"#).unwrap();
        assert!(w.changed(), "size changed");
        assert!(!w.changed());
        std::fs::remove_file(&f).unwrap();
        assert!(w.changed(), "gone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_live_keys_apply_while_the_rest_waits_for_the_next_game() {
        // the LIVE global is shared by tests in this process: this is the only test that writes it
        let dir = std::env::temp_dir().join(format!("rift-livekeys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = AppConfig::parse(&["tray".to_string()], Path::new(r"C:\Users\player")).unwrap();
        cfg.settings_file = dir.join("settings.json");
        std::fs::write(&cfg.settings_file, r#"{"video":{"cq":20}}"#).unwrap();
        let first = reload(&cfg);
        assert_eq!((first.s.video.cq, first.gate()), (20, crate::logic::Gate::ALL_ON));
        std::fs::write(&cfg.settings_file, r#"{"video":{"cq":30},"recording":{"enabled":false,"games":{"fortnite":false},"recordQueues":{"aram":false}}}"#).unwrap();
        let g = refresh_live_keys(&cfg);
        assert_eq!(g, Refresh::Applied(crate::logic::Gate { enabled: false, league: true, fortnite: false }));
        let now = get().unwrap();
        assert_eq!(now.s.video.cq, 20, "video.cq waits for the next game");
        assert!(!now.queue_wanted(Some(450)), "recordQueues is live");
        assert!(!now.gate().allows(crate::logic::Game::League), "master off beats a game switched on");
        // a parse failure and an unreadable file both keep the switches that are in force (and are not "recording on")
        std::fs::write(&cfg.settings_file, "{ half written").unwrap();
        assert_eq!(refresh_live_keys(&cfg), Refresh::Unusable);
        assert_eq!(get().unwrap().gate(), crate::logic::Gate { enabled: false, league: true, fortnite: false });
        std::fs::remove_file(&cfg.settings_file).unwrap();
        std::fs::create_dir_all(&cfg.settings_file).unwrap(); // a directory in its place: reading it fails with an I/O error
        assert_eq!(refresh_live_keys(&cfg), Refresh::RetryLater);
        assert!(!get().unwrap().gate().enabled);
        // the watch asks again after `retry`
        let mut w = SettingsWatch::new(&cfg.settings_file);
        assert!(!w.changed());
        w.retry();
        assert!(w.changed() && !w.changed());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Dynamic quality (`video.dynamic`): the overload rule, the step ladder and its controller. Pure (no Windows, no encoder):
/// record.rs feeds it one `Second` of numbers per recording second and carries out the `Move` it returns.
pub mod dynamic {
    use rift_core::settings::Dynamic;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Step {
        /// NVENC preset P5 -> `fastPreset` (nvEncReconfigureEncoder): invisible to the viewer, the cheapest step
        Preset,
        /// capture scaled to `lowHeight` on the GPU (rift_capture::Scaler), the encoder reconfigured to that size, the muxer switched
        Resolution,
        /// encode every Nth tick, evenly: `lowFps` instead of `fps`
        Framerate,
    }

    impl Step {
        pub fn name(self) -> &'static str {
            match self {
                Step::Preset => "preset",
                Step::Resolution => "resolution",
                Step::Framerate => "framerate",
            }
        }
    }

    /// The numbers of one recording second that decide whether the recorder is overloaded.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Second {
        /// the output frame rate in force this second (fps, or lowFps at the framerate step)
        pub fps: i64,
        /// ticks skipped by the pacing loop (it fell > 100 ms behind)
        pub dropped: u64,
        /// scheduled encode ticks that started > 1 ms late
        pub late: u64,
        /// median wall time of encode() this second, ms (slot wait + copy + map + submit)
        pub enc_p50_ms: f64,
        /// distinct frames the capture delivered this second
        pub captured: u64,
        /// encoded frames that were the same captured picture as the one before
        pub repeats: u64,
        /// the game is in progress (see `judging_starvation`): only then can a starved capture count as overload
        pub in_game: bool,
    }

    /// After this many recording seconds the capture-starvation clause counts even if the game clock never came
    /// (Live Client API down): the fallback of `judging_starvation`.
    pub const STARVATION_FALLBACK_S: i64 = 180;

    /// Does clause 4 (starved capture) count in this recording second? Only once the game is in progress: League's loading
    /// screen draws 1-26 frames/s (2026-12-10: it stepped the ladder down at t=1-3 s for nothing), while a real overload
    /// starves the capture all game long (Dec 9: 37-51/s from second 0), so "wait for a healthy second" would miss that;
    /// the game clock (`Host::game_clock_started`, set at the League detector's ZeroAt) is the signal. `clock_started` =
    /// the session's in_game flag (true from the start for Fortnite and the `record` command); `rec_secs` = recording
    /// seconds done; after STARVATION_FALLBACK_S the clause counts regardless.
    pub fn judging_starvation(clock_started: bool, rec_secs: i64) -> bool {
        clock_started || rec_secs >= STARVATION_FALLBACK_S
    }

    /// THE OVERLOAD RULE. A recording second is OVERLOADED if ANY of these holds (f = the output fps in force):
    ///   1. dropped > 0                      (the loop skipped ticks: it was > 100 ms behind)
    ///   2. late > f / 4                     (more than a quarter of the encode ticks started > 1 ms late)
    ///   3. encode p50 > 500 / f ms          (encode() took more than half a frame interval at the median: 8.3 ms at 60 fps;
    ///                                        a normal game measures 0.4 ms, the contended game 18 ms)
    ///   4. in_game && captured < f && repeats > f / 3
    ///                                       (the capture delivered fewer distinct frames than the output rate AND more than a
    ///                                        third of the encoded frames were repeats)
    /// otherwise it is HEALTHY. (Integer division as written, f / 4 and f / 3 round down.) Returns the reasons that hold,
    /// with their numbers, empty = healthy.
    pub fn overload_reasons(s: &Second) -> Vec<String> {
        let f = s.fps.max(1);
        let mut r = Vec::new();
        if s.dropped > 0 {
            r.push(format!("{} ticks dropped", s.dropped));
        }
        if s.late as i64 > f / 4 {
            r.push(format!("{} late ticks (> {})", s.late, f / 4));
        }
        if s.enc_p50_ms > 500.0 / f as f64 {
            r.push(format!("encode p50 {:.1} ms (> {:.1})", s.enc_p50_ms, 500.0 / f as f64));
        }
        if s.in_game && (s.captured as i64) < f && s.repeats as i64 > f / 3 {
            r.push(format!("{} captured < {f} with {} repeats (> {})", s.captured, s.repeats, f / 3));
        }
        r
    }

    /// Which steps this recording's ladder has, and why the others are left out.
    #[derive(Clone, Debug, PartialEq)]
    pub struct Plan {
        /// the ladder in order: level n (n >= 1) has the first n steps applied
        pub steps: Vec<Step>,
        /// one line per step that was asked for and is not available
        pub notes: Vec<String>,
    }

    /// `resolution_wired`: can the recording do the resolution step (record.rs passes true once the scaler and the encoder's
    /// low-size input pool exist; false when creating them failed, which then shows as a note). The step is also left out,
    /// with a note, when the capture is not taller than `lowHeight`.
    pub fn plan(d: &Dynamic, fps: i64, capture_h: u32, resolution_wired: bool) -> Plan {
        let mut p = Plan { steps: Vec::new(), notes: Vec::new() };
        if !d.enabled {
            return p;
        }
        for name in d.ladder_steps() {
            match name {
                "preset" => p.steps.push(Step::Preset),
                "resolution" => {
                    if !resolution_wired {
                        p.notes.push("resolution step not available yet".into());
                    } else if capture_h as i64 <= d.low_height {
                        p.notes.push(format!("resolution step skipped: the capture is {capture_h} high, not above {}", d.low_height));
                    } else {
                        p.steps.push(Step::Resolution);
                    }
                }
                "framerate" => {
                    if d.low_fps >= fps {
                        p.notes.push(format!("framerate step skipped: lowFps {} is not below fps {fps}", d.low_fps));
                    } else {
                        p.steps.push(Step::Framerate);
                    }
                }
                _ => {}
            }
        }
        p
    }

    /// The coded size of the resolution step: height `low_h` (even, never above the capture), width keeping the capture's aspect
    /// (even, rounded to nearest). 2560x1440 at 1080 -> 1920x1080; 3440x1440 -> 2580x1080; 1920x1200 at 1080 -> 1728x1080.
    pub fn low_size(cap_w: u32, cap_h: u32, low_h: u32) -> (u32, u32) {
        let h = (low_h.min(cap_h) & !1).max(2);
        let w = ((cap_w as u64 * h as u64 + cap_h as u64 / 2) / cap_h.max(1) as u64) as u32;
        ((w & !1).clamp(2, cap_w.max(2) & !1), h)
    }

    /// Orders the muxer's `switch_video` against the video packets. Every encoded packet carries the configuration generation
    /// it was coded under (`EncodedPacket::config_gen`); packets reach the muxer in decode order through a queue (audio sync
    /// holds them back), so the switch is not made when the encoder is reconfigured but right before the first packet of the
    /// new generation is written. That makes the two invariants structural: packets drained from the old size are written
    /// before the switch (they come first in decode order and carry the old generation), and the first packet after it is an
    /// IDR of the new size (checked here, so a violation is an error and not a corrupt file).
    #[derive(Debug, Default)]
    pub struct SwitchGate {
        written_gen: u32,
    }

    impl SwitchGate {
        /// Call before every video packet write. Ok(Some(gen)) = call `switch_video` with the configuration of `gen` first;
        /// Ok(None) = just write. Err = the stream is out of order (a generation went backwards, or a new generation starts
        /// with a non-IDR); nothing is changed then.
        pub fn before_write(&mut self, gen: u32, keyframe: bool) -> Result<Option<u32>, String> {
            if gen < self.written_gen {
                return Err(format!("video packet of configuration {gen} after one of {}", self.written_gen));
            }
            if gen == self.written_gen {
                return Ok(None);
            }
            if !keyframe {
                return Err(format!("the first video packet of configuration {gen} is not an IDR"));
            }
            self.written_gen = gen;
            Ok(Some(gen))
        }
    }

    impl Plan {
        pub fn has(&self, level: usize, s: Step) -> bool {
            self.steps.iter().take(level).any(|x| *x == s)
        }

        /// "level 2 (preset p2 + 1920x1080)": `low` = the coded size of the resolution step, when known
        pub fn describe_size(&self, level: usize, d: &Dynamic, low: Option<(u32, u32)>) -> String {
            if level == 0 {
                return "level 0 (full quality)".into();
            }
            let parts: Vec<String> = self
                .steps
                .iter()
                .take(level)
                .map(|s| match s {
                    Step::Preset => format!("preset {}", d.fast_preset),
                    Step::Resolution => low.map_or_else(|| format!("{}p", d.low_height), |(w, h)| format!("{w}x{h}")),
                    Step::Framerate => format!("{} fps", d.low_fps),
                })
                .collect();
            format!("level {level} ({})", parts.join(" + "))
        }
    }

    /// Encode this tick? At the framerate step the output rate is `low` of `fps` ticks, spread evenly by the absolute tick
    /// index (stateless: a pacing skip cannot move the pattern). 60 -> 30: every 2nd tick; 60 -> 24: gaps 3,2,3,2,3.
    pub fn encode_tick(i: i64, fps: i64, low: i64, framerate_step: bool) -> bool {
        !framerate_step || (i * low).div_euclid(fps) != ((i - 1) * low).div_euclid(fps)
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct Change {
        /// recording second at which it happened
        pub t: i64,
        pub from: usize,
        pub to: usize,
        pub why: String,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Move {
        Down,
        Up,
    }

    /// The controller: counts overloaded / healthy seconds and says when to step.
    /// Step down one level after `trigger` consecutive overloaded seconds, up one after `recover` consecutive healthy seconds.
    /// The second right after a change is not judged (the change itself costs a hiccup). Beyond the contract: a step up that
    /// is followed by a step down within 60 s doubles the healthy seconds needed for the next step up (x2 per failed try, at
    /// most x16 and never above 600 s), so a load that stays (Discord Go Live) is not retried every 30 s.
    #[derive(Debug)]
    pub struct Ladder {
        pub max_level: usize,
        pub level: usize,
        trigger: i64,
        recover: i64,
        frozen: bool,
        over: i64,
        healthy: i64,
        settle: i64,
        backoff: u32,
        last_up: Option<i64>,
        secs: i64,
        pub seconds_per_level: Vec<i64>,
        pub changes: Vec<Change>,
    }

    impl Ladder {
        /// `force`: pin the ladder at this level for good (test only); clamped to the top.
        pub fn new(max_level: usize, trigger: i64, recover: i64, force: Option<i64>) -> Ladder {
            let level = force.map_or(0, |f| (f.max(0) as usize).min(max_level));
            Ladder {
                max_level,
                level,
                trigger,
                recover,
                frozen: force.is_some() || max_level == 0,
                over: 0,
                healthy: 0,
                settle: 0,
                backoff: 0,
                last_up: None,
                secs: 0,
                seconds_per_level: vec![0; max_level + 1],
                changes: Vec::new(),
            }
        }

        /// healthy seconds needed for the next step up
        pub fn recover_needed(&self) -> i64 {
            (self.recover << self.backoff).min(600).max(self.recover)
        }

        /// One recording second (`covered` > 1 when the loop skipped over seconds: they count as `covered` seconds that all
        /// were like this one). `reasons` = `overload_reasons` of it. Returns the step to take (the caller applies it, then
        /// calls `confirm` or `cancel`).
        pub fn on_second(&mut self, reasons: &[String], covered: i64) -> Option<Move> {
            let covered = covered.max(1);
            for _ in 0..covered {
                self.secs += 1;
                self.seconds_per_level[self.level] += 1;
            }
            if self.frozen {
                return None;
            }
            if self.settle > 0 {
                self.settle -= 1;
                return None;
            }
            if !reasons.is_empty() {
                self.healthy = 0;
                self.over += covered;
                if self.over >= self.trigger && self.level < self.max_level {
                    return Some(Move::Down);
                }
            } else {
                self.over = 0;
                self.healthy += covered;
                if self.level > 0 && self.healthy >= self.recover_needed() {
                    return Some(Move::Up);
                }
            }
            None
        }

        /// The caller carried the move out.
        pub fn confirm(&mut self, mv: Move, why: String) {
            let from = self.level;
            match mv {
                Move::Down => {
                    self.level += 1;
                    self.backoff = match self.last_up {
                        Some(t) if self.secs - t < 60 => (self.backoff + 1).min(4),
                        _ => 0,
                    };
                }
                Move::Up => {
                    self.level -= 1;
                    self.last_up = Some(self.secs);
                }
            }
            self.over = 0;
            self.healthy = 0;
            self.settle = 1;
            self.changes.push(Change { t: self.secs, from, to: self.level, why });
        }

        /// The caller could not carry the move out (the encoder refused): stay, and stop moving for this recording.
        pub fn cancel(&mut self) {
            self.frozen = true;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn sec(fps: i64) -> Second {
            Second { fps, dropped: 0, late: 0, enc_p50_ms: 0.4, captured: 150, repeats: 2, in_game: true }
        }

        #[test]
        fn the_rule_each_clause_alone() {
            assert!(overload_reasons(&sec(60)).is_empty(), "a normal second is healthy");
            let mut s = sec(60);
            s.dropped = 1;
            assert_eq!(overload_reasons(&s).len(), 1);
            let mut s = sec(60);
            s.late = 15;
            assert!(overload_reasons(&s).is_empty(), "late must exceed fps/4 = 15");
            s.late = 16;
            assert_eq!(overload_reasons(&s).len(), 1);
            let mut s = sec(60);
            s.enc_p50_ms = 8.3;
            assert!(overload_reasons(&s).is_empty());
            s.enc_p50_ms = 8.4;
            assert_eq!(overload_reasons(&s).len(), 1);
            // at 30 fps the median limit is 16.7 ms
            let mut s = sec(30);
            s.enc_p50_ms = 16.0;
            assert!(overload_reasons(&s).is_empty());
            s.enc_p50_ms = 17.0;
            assert_eq!(overload_reasons(&s).len(), 1);
            // starved capture: both halves needed
            let mut s = sec(60);
            s.captured = 45;
            s.repeats = 20;
            assert!(overload_reasons(&s).is_empty(), "repeats must exceed fps/3 = 20");
            s.repeats = 21;
            assert_eq!(overload_reasons(&s).len(), 1);
            s.captured = 60;
            assert!(overload_reasons(&s).is_empty(), "captured >= fps: not starved");
        }

        #[test]
        fn starvation_only_counts_in_game_the_other_clauses_always() {
            // the loading screen of 2026-12-10: captured 1 and 26 with repeats: healthy before the game clock
            let mut s = sec(60);
            s.in_game = false;
            for (c, r) in [(1u64, 59u64), (26, 34)] {
                s.captured = c;
                s.repeats = r;
                assert!(overload_reasons(&s).is_empty(), "captured {c}: not judged before the game starts");
                s.in_game = true;
                assert_eq!(overload_reasons(&s).len(), 1, "captured {c}: judged in game");
                s.in_game = false;
            }
            // dropped / late / encode time count from the first second
            s.dropped = 1;
            s.late = 16;
            s.enc_p50_ms = 9.0;
            assert_eq!(overload_reasons(&s).len(), 3);
        }

        #[test]
        fn starvation_fallback_after_180_s() {
            assert!(!judging_starvation(false, 0) && !judging_starvation(false, 179));
            assert!(judging_starvation(false, 180) && judging_starvation(false, 1502));
            assert!(judging_starvation(true, 0), "Fortnite / the record command: from the start");
        }

        #[test]
        fn the_contended_game_second_is_overloaded_on_every_clause() {
            // seconds from the Dec 9 game: ticks 42, captured 45, repeats 23, late 35, dropped 17, enc p50 18 ms
            let s = Second { fps: 60, dropped: 17, late: 35, enc_p50_ms: 18.0, captured: 45, repeats: 23, in_game: true };
            assert_eq!(overload_reasons(&s).len(), 4);
        }

        #[test]
        fn ladder_steps_down_after_trigger_and_up_after_recover() {
            let mut l = Ladder::new(2, 3, 30, None);
            let bad = vec!["x".to_string()];
            assert_eq!(l.on_second(&bad, 1), None);
            assert_eq!(l.on_second(&bad, 1), None);
            assert_eq!(l.on_second(&bad, 1), Some(Move::Down));
            l.confirm(Move::Down, "t".into());
            assert_eq!(l.level, 1);
            // the second after a change is not judged
            assert_eq!(l.on_second(&bad, 1), None);
            assert_eq!(l.on_second(&bad, 1), None);
            assert_eq!(l.on_second(&bad, 1), None);
            assert_eq!(l.on_second(&bad, 1), Some(Move::Down));
            l.confirm(Move::Down, "t".into());
            assert_eq!(l.level, 2);
            // at the top: no further move however long it stays overloaded
            for _ in 0..20 {
                assert_eq!(l.on_second(&bad, 1), None);
            }
            // recovery: 30 consecutive healthy seconds (the first after the change is settle)
            let mut up_at = None;
            for k in 1..=40 {
                if l.on_second(&[], 1) == Some(Move::Up) {
                    up_at = Some(k);
                    break;
                }
            }
            assert!(up_at.unwrap() >= 30 && up_at.unwrap() <= 32, "{up_at:?}");
            l.confirm(Move::Up, "t".into());
            assert_eq!(l.level, 1);
            assert_eq!(l.changes.len(), 3);
        }

        #[test]
        fn one_good_second_resets_the_overload_count_and_vice_versa() {
            let mut l = Ladder::new(2, 3, 30, None);
            let bad = vec!["x".to_string()];
            for _ in 0..10 {
                assert_eq!(l.on_second(&bad, 1), None);
                assert_eq!(l.on_second(&bad, 1), None);
                assert_eq!(l.on_second(&[], 1), None);
            }
            assert_eq!(l.level, 0, "never three in a row");
        }

        #[test]
        fn skipped_seconds_count_as_overloaded_seconds() {
            let mut l = Ladder::new(2, 3, 30, None);
            assert_eq!(l.on_second(&["dropped".to_string()], 3), Some(Move::Down));
            assert_eq!(l.seconds_per_level, vec![3, 0, 0]);
        }

        #[test]
        fn a_failed_step_up_makes_the_next_try_wait_longer() {
            let mut l = Ladder::new(1, 3, 30, None);
            let bad = vec!["x".to_string()];
            let round = |l: &mut Ladder, needed: i64| {
                // overloaded until down
                while l.on_second(&bad, 1) != Some(Move::Down) {}
                l.confirm(Move::Down, "d".into());
                let mut n = 0;
                loop {
                    n += 1;
                    if l.on_second(&[], 1) == Some(Move::Up) {
                        break;
                    }
                    assert!(n < 1000);
                }
                assert!((needed..=needed + 1).contains(&n), "needed {needed} healthy seconds, took {n}");
                l.confirm(Move::Up, "u".into());
            };
            round(&mut l, 30);
            assert_eq!(l.recover_needed(), 30);
            // overloaded again right after the step up: the recovery after that wants 60, then 120
            round(&mut l, 60);
            assert_eq!(l.recover_needed(), 60);
            round(&mut l, 120);
            assert_eq!(l.recover_needed(), 120);
        }

        #[test]
        fn force_pins_the_level_and_clamps() {
            let mut l = Ladder::new(2, 3, 30, Some(1));
            assert_eq!(l.level, 1);
            for _ in 0..50 {
                assert_eq!(l.on_second(&["x".to_string()], 1), None);
            }
            assert_eq!(Ladder::new(2, 3, 30, Some(3)).level, 2, "forceLevel beyond the ladder = its top");
            assert_eq!(Ladder::new(2, 3, 30, Some(0)).level, 0);
            assert_eq!(Ladder::new(0, 3, 30, None).on_second(&["x".to_string()], 1), None, "no steps: nothing to do");
        }

        #[test]
        fn plan_leaves_out_what_is_not_available_and_says_why() {
            // the default ladder has no resolution step (opt-in since 2026-12-10)
            let p = plan(&Dynamic::default(), 60, 1440, true);
            assert_eq!((p.steps, p.notes.len()), (vec![Step::Preset, Step::Framerate], 0));
            let mut d = Dynamic::default();
            d.steps = rift_core::settings::DYNAMIC_STEPS.iter().map(|s| s.to_string()).collect();
            let p = plan(&d, 60, 1440, false);
            assert_eq!(p.steps, vec![Step::Preset, Step::Framerate]);
            assert_eq!(p.notes, vec!["resolution step not available yet"]);
            assert_eq!(plan(&d, 60, 1440, true).describe_size(2, &d, Some((1920, 1080))), "level 2 (preset p2 + 1920x1080)");
            let p = plan(&d, 60, 1440, true);
            assert_eq!(p.steps, vec![Step::Preset, Step::Resolution, Step::Framerate]);
            let p = plan(&d, 60, 1080, true);
            assert_eq!(p.steps, vec![Step::Preset, Step::Framerate]);
            assert!(p.notes[0].contains("not above 1080"));
            let p = plan(&d, 30, 1440, true);
            assert!(!p.steps.contains(&Step::Framerate) && p.notes.iter().any(|n| n.contains("not below fps 30")));
            let mut off = Dynamic::default();
            off.enabled = false;
            assert!(plan(&off, 60, 1440, true).steps.is_empty());
            let mut some = Dynamic::default();
            some.steps = vec!["framerate".into()];
            assert_eq!(plan(&some, 60, 1440, true).steps, vec![Step::Framerate]);
            let p = plan(&d, 60, 1440, true);
            assert_eq!(p.describe_size(0, &d, None), "level 0 (full quality)");
            assert_eq!(p.describe_size(2, &d, None), "level 2 (preset p2 + 1080p)");
            assert!(p.has(1, Step::Preset) && !p.has(1, Step::Framerate) && p.has(3, Step::Framerate));
        }

        #[test]
        fn low_size_keeps_the_aspect_and_is_even() {
            assert_eq!(low_size(2560, 1440, 1080), (1920, 1080));
            assert_eq!(low_size(2560, 1440, 720), (1280, 720));
            assert_eq!(low_size(3440, 1440, 1080), (2580, 1080));
            assert_eq!(low_size(1920, 1200, 1080), (1728, 1080));
            assert_eq!(low_size(2562, 1442, 1080), (1918, 1080)); // odd-ish capture: still even
            let (w, h) = low_size(1366, 768, 720);
            assert!(w % 2 == 0 && h % 2 == 0 && h == 720 && w <= 1366);
            assert_eq!(low_size(1280, 720, 1080), (1280, 720), "never above the capture");
        }

        #[test]
        fn switch_gate_orders_the_switch_before_the_first_new_idr() {
            // decode order as the encoder delivers it around a 1440p -> 1080p reconfigure: old-size packets drained by the
            // reconfigure (generation 0, incl. non-IDR), then the new IDR (generation 1) and its followers
            let stream = [(0, true), (0, false), (0, false), (1, true), (1, false), (1, false), (2, true), (2, false)];
            let mut g = SwitchGate::default();
            let mut written: Vec<String> = Vec::new();
            for (i, (gen, key)) in stream.iter().enumerate() {
                if let Some(to) = g.before_write(*gen, *key).unwrap() {
                    written.push(format!("switch {to}"));
                }
                written.push(format!("pkt{i}"));
            }
            assert_eq!(written.join(","), "pkt0,pkt1,pkt2,switch 1,pkt3,pkt4,pkt5,switch 2,pkt6,pkt7");
        }

        #[test]
        fn switch_gate_refuses_a_new_generation_that_starts_with_a_non_idr_or_goes_backwards() {
            let mut g = SwitchGate::default();
            assert_eq!(g.before_write(0, true), Ok(None));
            assert!(g.before_write(1, false).unwrap_err().contains("not an IDR"));
            // the refusal changed nothing: the IDR is still accepted as the switch point
            assert_eq!(g.before_write(1, true), Ok(Some(1)));
            assert!(g.before_write(0, true).is_err(), "an old-size packet after the switch is out of order");
            assert_eq!(g.before_write(1, false), Ok(None));
        }

        #[test]
        fn framerate_ticks_are_even() {
            let pick = |fps, low, n| (0..n).filter(|i| encode_tick(*i, fps, low, true)).collect::<Vec<i64>>();
            assert_eq!(pick(60, 30, 8), vec![0, 2, 4, 6]);
            assert_eq!(pick(60, 24, 10), vec![0, 3, 5, 8]);
            assert_eq!(pick(60, 20, 7), vec![0, 3, 6]);
            assert!((0..100).all(|i| encode_tick(i, 60, 30, false)), "not at the step: every tick");
            // exactly `low` ticks per `fps` ticks, whatever the starting second
            for start in [0i64, 7, 123_457] {
                assert_eq!((start..start + 60).filter(|i| encode_tick(*i, 60, 24, true)).count(), 24);
                assert_eq!((start..start + 60).filter(|i| encode_tick(*i, 60, 45, true)).count(), 45);
            }
            // gaps are the two neighbouring integers
            let t = pick(60, 24, 600);
            assert!(t.windows(2).all(|w| (2..=3).contains(&(w[1] - w[0]))));
        }
    }
}
