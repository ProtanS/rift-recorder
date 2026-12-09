//! %USERPROFILE%\.rift-recorder\update.json (atomic writes) and the update-request file.
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const STATE_FILE: &str = "update.json";
/// Written by the review window's POST /api/update/apply; the recorder looks at it once a second, like quit-request.
pub const REQUEST_FILE: &str = "update-request";
/// A request older than this is stale (the person has long moved on) and is deleted unread. 6 h: a click made while a game
/// is running must still count when the game ends (update.json says state "waiting" meanwhile).
pub const REQUEST_FRESH_SECS: u64 = 6 * 3600;

pub fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn default_doc(current: &str) -> Map<String, Value> {
    let v = json!({"v": 1, "current": current, "latest": null, "state": "none", "notes": "", "lastCheck": 0, "error": null, "appliedFrom": null, "appliedAt": null});
    v.as_object().unwrap().clone()
}

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    current: String,
}

impl Store {
    pub fn new(state_dir: &Path, current: &str) -> Store {
        Store { path: state_dir.join(STATE_FILE), current: current.to_string() }
    }

    pub fn read(&self) -> Map<String, Value> {
        let mut m = std::fs::read_to_string(&self.path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
        for (k, v) in default_doc(&self.current) {
            m.entry(k).or_insert(v);
        }
        m
    }

    /// Read, change, write atomically (temp file + rename). Errors are swallowed: a state file we cannot write must never
    /// stop the recorder (the next write retries).
    pub fn patch(&self, f: impl FnOnce(&mut Map<String, Value>)) {
        let mut m = self.read();
        f(&mut m);
        m.insert("v".into(), json!(1));
        let _ = self.write(&m);
    }

    fn write(&self, m: &Map<String, Value>) -> std::io::Result<()> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(m).unwrap_or_default())?;
        std::fs::rename(&tmp, &self.path)
    }

    pub fn state(&self) -> String {
        self.read().get("state").and_then(Value::as_str).unwrap_or("none").to_string()
    }
}

/// The review window's GET /api/update body (it adds "reviewVersion" itself): update.json, or the "nothing yet" document.
pub fn state_json(state_dir: &Path) -> Value {
    Value::Object(Store::new(state_dir, env!("CARGO_PKG_VERSION")).read())
}

/// For POST /api/update/apply: ask the recorder to apply a staged update as soon as it is idle.
pub fn write_request(state_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    std::fs::write(state_dir.join(REQUEST_FILE), unix_ms().to_string())
}

/// Fresh (< 60 s) request present? Always deletes a stale one; deletes a fresh one only when `consume`.
pub fn request_pending(state_dir: &Path, consume: bool) -> bool {
    let f = state_dir.join(REQUEST_FILE);
    let Ok(m) = std::fs::metadata(&f) else { return false };
    let fresh = m.modified().ok().and_then(|t| t.elapsed().ok()).map_or(true, |a| a.as_secs() < REQUEST_FRESH_SECS);
    if consume || !fresh {
        let _ = std::fs::remove_file(&f);
    }
    fresh
}
