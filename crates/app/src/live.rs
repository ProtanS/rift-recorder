//! The user's settings file (`%USERPROFILE%\.rift-recorder\settings.json`, spec ui/SETTINGS.md) as the recorder uses it.
//! `reload` runs at launch and when a new game starts (never mid-recording: a recording keeps the values it started
//! with because they are copied into its `SessionOpts`). A bad value falls back to its default and is logged. In test
//! mode `recording.home` and `recording.markKey` are ignored (test folders and the test hotkey stay). No Windows dependency.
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
    "recording.markKey",
    "recording.trimLoadingScreen",
    "video.cq",
    "video.maxMbps",
    "video.fps",
    "video.keyframeSeconds",
    "video.captureCursor",
    "audio.spotifyExe",
    "audio.discordExe",
    "audio.micInMix",
    "integrations.streamConsolePing",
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
    pub hotkey_vk: u32,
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
        "recording.markKey" => s.recording.mark_key = d.recording.mark_key,
        "video.cq" => s.video.cq = d.video.cq,
        "video.maxMbps" => s.video.max_mbps = d.video.max_mbps,
        "video.fps" => s.video.fps = d.video.fps,
        "video.keyframeSeconds" => s.video.keyframe_seconds = d.video.keyframe_seconds,
        "video.captureCursor" => s.video.capture_cursor = d.video.capture_cursor,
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
            s.recording.mark_key = d.recording.mark_key.clone();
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
        let hotkey_vk = if cfg.test_mode() { cfg.hotkey_vk } else { s.mark_vk().unwrap_or(cfg.hotkey_vk) };
        (Applied { s, paths, hotkey_vk }, notes)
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
/// to the values in force; everything else (video, audio, folders, hotkey ...) waits for the next game as before.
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
        let json = r#"{"v":1,"audio":{"spotifyexe":"x.exe","discordExe":"D.exe"},"integrations":{"fpsLog":true,"discordAlerts":true},"recording":{"recordQueues":{"aramm":false}},"review":{"anything":1},"topLevel":2}"#;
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
        assert_eq!(a.hotkey_vk, c.hotkey_vk);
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
        assert!(!i.stream_console_ping && !i.fps_log && i.alert_command.is_empty(), "nothing outside this PC is used by default");
        assert_eq!(Settings::default().recording.champion_cap_gb as u64, rift_core::config::ORIGINALS_MAX_GB);
        assert_eq!(Settings::default().recording.unranked_keep as usize, rift_core::config::UNRANKED_KEEP);
    }

    #[test]
    fn set_values_reach_the_config() {
        let s = parse(r#"{"recording":{"home":"D:\\Games","championCapGB":300,"unrankedKeep":5,"markKey":"F7","recordQueues":{"aram":false,"other":false}},
            "video":{"cq":18,"maxMbps":20,"fps":30,"keyframeSeconds":2},"audio":{"spotifyExe":"Spotify.exe","micInMix":false}}"#);
        let c = prod();
        let (a, notes) = Applied::build(s, &c, &exists);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(a.paths, Paths::with_home(Path::new(r"D:\Games"), &c.paths.state));
        assert_eq!(a.paths.review, Path::new(r"D:\Games").join(".review"));
        assert_eq!(a.limits(), Limits { originals_max_gb: 300, unranked_keep: 5, fortnite_max_gb: 100 });
        assert_eq!(a.hotkey_vk, 0x76);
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
        let s = parse(r#"{"video":{"cq":99,"fps":45,"maxMbps":30},"recording":{"championCapGB":5,"markKey":"F13","unrankedKeep":9},"audio":{"discordExe":"C:\\x\\d.exe"}}"#);
        let (a, notes) = Applied::build(s, &prod(), &exists);
        assert_eq!(notes.len(), 5, "{notes:?}");
        assert!(notes.iter().any(|n| n.starts_with("video.cq = 99")), "{notes:?}");
        let (v, d) = (&a.s, Settings::default());
        assert_eq!((v.video.cq, v.video.fps, v.recording.champion_cap_gb, v.recording.mark_key.as_str(), v.audio.discord_exe.as_str()), (d.video.cq, d.video.fps, d.recording.champion_cap_gb, "F3", "Discord.exe"));
        assert_eq!((v.video.max_mbps, v.recording.unranked_keep), (30, 9), "the valid values stay");
        assert_eq!(a.hotkey_vk, 0x72);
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
        let s = parse(r#"{"recording":{"home":"G:\\LeagueReview"},"integrations":{"streamConsolePing":true,"fpsLog":true,
            "alertCommand":"ssh -o BatchMode=yes server python3 /srv/rift_alert.py"}}"#);
        let (a, notes) = Applied::build(s, &prod(), &exists);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!((a.paths.originals.clone(), a.paths.review.clone()), (PathBuf::from(r"G:\LeagueReview"), PathBuf::from(r"G:\LeagueReview").join(".review")));
        assert!(a.s.integrations.stream_console_ping && a.s.integrations.fps_log);
        let d = differences(&a.s);
        assert!(d.contains(&"integrations.alertCommand=(set)".to_string()) && !d.iter().any(|x| x.contains("ssh")), "{d:?}");
    }

    #[test]
    fn test_mode_ignores_home_and_hotkey_but_takes_the_rest() {
        let c = test_cfg();
        let s = parse(r#"{"recording":{"home":"D:\\Games","markKey":"F9","championCapGB":300},"video":{"cq":30}}"#);
        let (a, notes) = Applied::build(s, &c, &exists);
        assert!(notes.is_empty());
        assert_eq!(a.paths, c.paths, "paths stay under the test root");
        assert!(a.paths.originals.starts_with(r"G:\RECORDINGS\rift-test"));
        assert_eq!(a.hotkey_vk, c.hotkey_vk);
        assert_eq!((a.limits().originals_max_gb, a.s.video.cq), (300, 30));
        assert!(!differences(&a.s).iter().any(|d| d.starts_with("recording.home") || d.starts_with("recording.markKey")));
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
