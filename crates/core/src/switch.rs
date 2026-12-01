//! On/off switch from Regimen (recorder.py switch_on(), lines 82-103). Pure: the HTTP GET is the app's job.
//! The off file `switched-off` exists while the switch was last seen off, so the state survives restarts and
//! an offline server.
use serde_json::Value;
use std::fs::{self, OpenOptions};
use std::path::Path;

/// Python's bool(json["enabled"]) with the same failure rule: None when the body is not JSON, not an object,
/// or has no "enabled" key (the caller then keeps its last answer).
pub fn parse_switch_response(body: &str) -> Option<bool> {
    let value: Value = serde_json::from_str(body).ok()?;
    let enabled = value.as_object()?.get("enabled")?;
    Some(match enabled {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map_or(true, |f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    })
}

/// Startup value (recorder.py line 83): on unless the off file exists.
pub fn initial_on(off_file: &Path) -> bool {
    !off_file.exists()
}

/// One check (recorder.py switch_on() after the request). `answer` is the parsed response, None when Regimen
/// could not be reached (the last answer is kept). When the state changes, the off file is created (off) or
/// removed (on); file errors are ignored, as in Python. Returns the new state.
pub fn apply(off_file: &Path, last_on: bool, answer: Option<bool>) -> bool {
    let on = match answer {
        None => return last_on,
        Some(on) => on,
    };
    if on != last_on {
        if on {
            let _ = fs::remove_file(off_file);
        } else {
            let _ = OpenOptions::new().create(true).append(true).open(off_file);
        }
    }
    on
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn parses_enabled_like_python_bool() {
        assert_eq!(parse_switch_response(r#"{"enabled": true}"#), Some(true));
        assert_eq!(parse_switch_response(r#"{"enabled": false}"#), Some(false));
        assert_eq!(parse_switch_response(r#"{"enabled": null}"#), Some(false));
        assert_eq!(parse_switch_response(r#"{"enabled": 0}"#), Some(false));
        assert_eq!(parse_switch_response(r#"{"enabled": 0.0}"#), Some(false));
        assert_eq!(parse_switch_response(r#"{"enabled": 2}"#), Some(true));
        assert_eq!(parse_switch_response(r#"{"enabled": "no"}"#), Some(true));
        assert_eq!(parse_switch_response(r#"{"enabled": ""}"#), Some(false));
        assert_eq!(parse_switch_response(r#"{"enabled": []}"#), Some(false));
        assert_eq!(parse_switch_response(r#"{"enabled": {"a": 1}}"#), Some(true));
    }

    #[test]
    fn unusable_response_is_none() {
        assert_eq!(parse_switch_response("not json"), None);
        assert_eq!(parse_switch_response(""), None);
        assert_eq!(parse_switch_response(r#"{"on": true}"#), None);
        assert_eq!(parse_switch_response("[true]"), None);
        assert_eq!(parse_switch_response("true"), None);
    }

    #[test]
    fn startup_state_follows_off_file() {
        let dir = TempDir::new("switch-initial");
        let off = dir.path().join("switched-off");
        assert!(initial_on(&off));
        fs::write(&off, "").unwrap();
        assert!(!initial_on(&off));
    }

    #[test]
    fn switching_off_creates_and_on_removes_the_file() {
        let dir = TempDir::new("switch-toggle");
        let off = dir.path().join("switched-off");
        assert!(!apply(&off, true, Some(false)));
        assert!(off.exists());
        assert!(apply(&off, false, Some(true)));
        assert!(!off.exists());
    }

    #[test]
    fn unchanged_answer_does_not_touch_the_file() {
        let dir = TempDir::new("switch-unchanged");
        let off = dir.path().join("switched-off");
        assert!(apply(&off, true, Some(true)));
        assert!(!off.exists());
        fs::write(&off, "").unwrap();
        assert!(!apply(&off, false, Some(false)));
        assert!(off.exists());
    }

    #[test]
    fn offline_keeps_last_answer_and_file() {
        let dir = TempDir::new("switch-offline");
        let off = dir.path().join("switched-off");
        // Last seen on: offline keeps it on and creates nothing.
        assert!(apply(&off, true, None));
        assert!(!off.exists());
        // Last seen off (file present): offline keeps it off, file kept.
        fs::write(&off, "").unwrap();
        assert!(!apply(&off, false, None));
        assert!(off.exists());
    }

    #[test]
    fn off_state_survives_restart() {
        let dir = TempDir::new("switch-restart");
        let off = dir.path().join("switched-off");
        apply(&off, true, Some(false));
        // Restart: the app reads the file, not an in-memory value.
        assert!(!initial_on(&off));
        assert!(!apply(&off, initial_on(&off), None));
        assert!(off.exists());
    }
}
