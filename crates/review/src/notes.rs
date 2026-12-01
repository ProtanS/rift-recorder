//! Notes per game: notes\<id>.json = [{"id","t","text","created"}], saved atomically.
use crate::util::{iso_utc, now_millis, now_secs, write_atomic};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub fn file(state: &Path, id: &str) -> PathBuf {
    state.join("notes").join(format!("{id}.json"))
}

/// Read-only view: a missing or corrupt file reads as empty (nothing is touched; the next write backs a corrupt file up).
pub fn list(state: &Path, id: &str) -> Vec<Value> {
    std::fs::read_to_string(file(state, id)).ok().and_then(|t| serde_json::from_str::<Vec<Value>>(&t).ok()).unwrap_or_default()
}

/// For read-modify-write: a missing file is empty; an unreadable/corrupt one is renamed to `<id>.json.bad-<unix time>`
/// (logged) so the next save starts a fresh file instead of silently replacing the user's notes.
fn load(state: &Path, id: &str, log: &dyn Fn(&str)) -> std::io::Result<Vec<Value>> {
    let f = file(state, id);
    let text = match std::fs::read_to_string(&f) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => String::from("\u{0}"), // not UTF-8: treat as corrupt
        Err(e) => return Err(e),
    };
    if let Ok(v) = serde_json::from_str::<Vec<Value>>(&text) {
        return Ok(v);
    }
    let mut ts = now_secs();
    let mut bad = f.with_file_name(format!("{id}.json.bad-{ts}"));
    while bad.exists() {
        ts += 1;
        bad = f.with_file_name(format!("{id}.json.bad-{ts}"));
    }
    std::fs::rename(&f, &bad)?;
    log(&format!("notes {id}: corrupt notes file backed up to {}", bad.display()));
    Ok(Vec::new())
}

fn save(state: &Path, id: &str, notes: &[Value]) -> std::io::Result<()> {
    write_atomic(&file(state, id), serde_json::to_string_pretty(notes)?.as_bytes())
}

/// Callers hold the notes lock around each of these (read-modify-write).
pub fn add(state: &Path, id: &str, t: f64, text: &str, log: &dyn Fn(&str)) -> std::io::Result<Value> {
    let mut notes = load(state, id, log)?;
    let n = json!({"id": format!("n{}-{}", now_millis(), notes.len()), "t": t, "text": text, "created": iso_utc(now_secs())});
    notes.push(n.clone());
    save(state, id, &notes)?;
    Ok(n)
}

pub fn update(state: &Path, id: &str, note_id: &str, text: &str, log: &dyn Fn(&str)) -> std::io::Result<Option<Value>> {
    let mut notes = load(state, id, log)?;
    let Some(n) = notes.iter_mut().find(|n| n["id"] == note_id) else { return Ok(None) };
    n["text"] = json!(text);
    let out = n.clone();
    save(state, id, &notes)?;
    Ok(Some(out))
}

pub fn delete(state: &Path, id: &str, note_id: &str, log: &dyn Fn(&str)) -> std::io::Result<bool> {
    let mut notes = load(state, id, log)?;
    let before = notes.len();
    notes.retain(|n| n["id"] != note_id);
    if notes.len() == before {
        return Ok(false);
    }
    save(state, id, &notes)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nolog(_: &str) {}

    #[test]
    fn corrupt_notes_file_is_backed_up_not_overwritten() {
        let dir = std::env::temp_dir().join(format!("rift-review-notes-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::write(file(&dir, "NA1_2"), "[{\"id\":\"n1\",\"t\":1,\"te").unwrap();
        assert!(list(&dir, "NA1_2").is_empty());
        assert!(file(&dir, "NA1_2").exists(), "a read must not touch the file");
        let logged = std::sync::Mutex::new(Vec::<String>::new());
        let log = |m: &str| logged.lock().unwrap().push(m.to_string());
        add(&dir, "NA1_2", 3.0, "fresh", &log).unwrap();
        assert_eq!(list(&dir, "NA1_2").len(), 1);
        let bads: Vec<_> = std::fs::read_dir(dir.join("notes")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("NA1_2.json.bad-")).collect();
        assert_eq!(bads.len(), 1);
        assert_eq!(std::fs::read_to_string(dir.join("notes").join(&bads[0])).unwrap(), "[{\"id\":\"n1\",\"t\":1,\"te");
        assert_eq!(logged.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_update_delete_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rift-review-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(list(&dir, "NA1_1").is_empty());
        let a = add(&dir, "NA1_1", 12.5, "first", &nolog).unwrap();
        let b = add(&dir, "NA1_1", 99.0, "second", &nolog).unwrap();
        assert_ne!(a["id"], b["id"]);
        assert_eq!(list(&dir, "NA1_1").len(), 2);
        assert_eq!(a["t"], 12.5);
        let u = update(&dir, "NA1_1", a["id"].as_str().unwrap(), "edited", &nolog).unwrap().unwrap();
        assert_eq!(u["text"], "edited");
        assert_eq!(update(&dir, "NA1_1", "zzz", "x", &nolog).unwrap(), None);
        assert!(delete(&dir, "NA1_1", a["id"].as_str().unwrap(), &nolog).unwrap());
        assert!(!delete(&dir, "NA1_1", a["id"].as_str().unwrap(), &nolog).unwrap());
        let left = list(&dir, "NA1_1");
        assert_eq!(left.len(), 1);
        assert_eq!(left[0]["text"], "second");
        assert!(!dir.join("notes").join("NA1_1.json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
