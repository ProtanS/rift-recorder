//! status.json: what the recorder is doing now, for the review window's Recorder menu
//! (`%USERPROFILE%\.rift-recorder\status.json`, contract CONTRACT-fortnite-onoff). Written atomically on every state
//! change and at least every 30 s; the recorder never reads it.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "status.json";
/// The file is rewritten at least this often (the review window calls an older one "not running").
pub const HEARTBEAT_S: u64 = 30;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusGames {
    pub league: bool,
    pub fortnite: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub v: u32,
    pub pid: u32,
    /// unix ms of this write
    pub updated: u64,
    /// "off" | "idle" | "recording" | "finishing"
    pub state: String,
    /// null | "league" | "fortnite"
    pub game: Option<String>,
    /// unix ms the state began
    pub since: u64,
    pub enabled: bool,
    pub games: StatusGames,
    /// the FortniteGame log folder exists on this PC
    pub fortnite_found: bool,
}

/// status.json next to the settings file.
pub fn status_path(settings_file: &Path) -> PathBuf {
    settings_file.with_file_name(FILE_NAME)
}

pub fn write(path: &Path, s: &Status) -> std::io::Result<()> {
    let text = serde_json::to_string(s).map_err(std::io::Error::other)?;
    crate::settings::write_atomic(path, text.as_bytes())
}

/// The state word: off beats everything while nothing records; a recording shows even with the switch just turned off
/// (it is about to stop); "finishing" is the post-game work.
pub fn state_word(enabled: bool, recording: bool, finishing: bool) -> &'static str {
    if recording {
        "recording"
    } else if finishing {
        "finishing"
    } else if !enabled {
        "off"
    } else {
        "idle"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_is_the_contract() {
        let s = Status {
            v: 1,
            pid: 42,
            updated: 1_800_000_000_000,
            state: "recording".into(),
            game: Some("fortnite".into()),
            since: 1_799_999_990_000,
            enabled: true,
            games: StatusGames { league: true, fortnite: false },
            fortnite_found: true,
        };
        let v: serde_json::Value = serde_json::to_value(&s).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"v":1,"pid":42,"updated":1800000000000u64,"state":"recording","game":"fortnite","since":1799999990000u64,
                "enabled":true,"games":{"league":true,"fortnite":false},"fortniteFound":true})
        );
        let none = Status { game: None, ..s };
        assert_eq!(serde_json::to_value(&none).unwrap()["game"], serde_json::Value::Null);
    }

    #[test]
    fn written_atomically_next_to_the_settings() {
        let dir = std::env::temp_dir().join(format!("rift-status-{}", std::process::id()));
        let p = status_path(&dir.join("settings.json"));
        assert_eq!(p, dir.join("status.json"));
        let s = Status { v: 1, pid: 1, updated: 2, state: "idle".into(), game: None, since: 2, enabled: true, games: StatusGames { league: true, fortnite: true }, fortnite_found: false };
        write(&p, &s).unwrap();
        let back: Status = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp file left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_words() {
        assert_eq!(state_word(true, false, false), "idle");
        assert_eq!(state_word(false, false, false), "off");
        assert_eq!(state_word(false, true, false), "recording");
        assert_eq!(state_word(true, false, true), "finishing");
        assert_eq!(state_word(false, false, true), "finishing");
    }
}
