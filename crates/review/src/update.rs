//! The review window's side of auto-update: it only READS update.json and WRITES update-request; the recorder does the
//! downloading and the swapping (contract: Auto-update). Paths are next to settings.json (%USERPROFILE%\.rift-recorder).
use serde_json::{json, Value};
use std::path::Path;

pub use rift_update::{REQUEST_FILE, STATE_FILE};

/// update.json (the updater's own reader, so its defaults and format are the recorder's) plus `reviewVersion`: this exe's
/// own version, so the page can tell it is older than the installed recorder.
pub fn update_json(dir: &Path, review_version: &str) -> Value {
    let mut v = rift_update::state_json(dir);
    v["reviewVersion"] = json!(review_version);
    v
}

/// Ask the recorder to apply a ready update now (it checks once a second and only does it when idle).
pub fn request_apply(dir: &Path) -> std::io::Result<()> {
    rift_update::write_request(dir)
}

/// The window action for "restart this window, reopening the same view": `relaunch:<hash>`. The hash is the page's
/// `location.hash` (e.g. `#/game/NA1_123`); only plain URL characters are kept.
pub fn relaunch_action(hash: &str) -> String {
    let ok: String = hash.chars().filter(|c| c.is_ascii_alphanumeric() || "#/_-.%~:=&?".contains(*c)).take(300).collect();
    format!("relaunch:{ok}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(n: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rift-upd-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_state_adds_review_version_and_defaults_when_missing() {
        let d = dir("a");
        let v = update_json(&d, "0.3.0");
        assert_eq!((v["state"].clone(), v["reviewVersion"].clone(), v["latest"].clone()), ("none".into(), "0.3.0".into(), Value::Null));
        std::fs::write(d.join(STATE_FILE), r#"{"v":1,"current":"0.3.1","latest":null,"state":"applied","notes":"n","lastCheck":5,"error":null,"appliedFrom":"0.3.0","appliedAt":9}"#).unwrap();
        let v = update_json(&d, "0.3.0");
        assert_eq!((v["current"].clone(), v["appliedFrom"].clone(), v["reviewVersion"].clone()), ("0.3.1".into(), "0.3.0".into(), "0.3.0".into()));
        std::fs::write(d.join(STATE_FILE), "{ nope").unwrap();
        assert_eq!(update_json(&d, "0.3.0")["state"], "none");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn apply_writes_the_request_file_and_relaunch_keeps_only_url_characters() {
        let d = dir("b");
        request_apply(&d).unwrap();
        assert!(rift_update::request_pending(&d, false), "a fresh request file the recorder will see");
        assert_eq!(relaunch_action("#/game/NA1_123"), "relaunch:#/game/NA1_123");
        assert_eq!(relaunch_action("#/x\" & calc \n"), "relaunch:#/x&calc");
        let _ = std::fs::remove_dir_all(&d);
    }
}
