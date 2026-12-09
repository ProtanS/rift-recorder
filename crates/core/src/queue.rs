//! Post-game queue, queue.json (recorder.py load_queue/save_queue/enqueue, lines 542-556).
//! The app must serialise calls itself (recorder.py used _qlock); this module does no locking.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};


/// What ties a Fortnite recording to its replay file: the log's `RecordReplay` line (UTC unix seconds), the player's account id,
/// and the PC's local-time offset (seconds; the replay file names use local time).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FnAnchor {
    pub replay_utc: f64,
    pub account: Option<String>,
    pub offset_s: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub src: String,
    #[serde(default)]
    pub game_id: Option<u64>,
    #[serde(default)]
    pub queue: Option<u32>,
    #[serde(default)]
    pub champ: Option<String>,
    #[serde(default)]
    pub offset: Option<f64>,
    #[serde(default)]
    pub started: String,
    #[serde(default)]
    pub started_ts: Option<f64>,
    #[serde(default)]
    pub marks: Vec<f64>,
    /// Progress fields the Python worker adds later (absent until set).
    /// Where the kept video starts in the recording, in seconds (rift-recorder's trim keeps the fragment that holds
    /// 0:00, so the file starts up to ~1 s earlier). recorder.py ignores it (its own jobs never have it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_lookup_done: Option<bool>,
    /// "fortnite" for a Fortnite recording; absent (League) is never written, so League jobs stay byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// Fortnite: seconds into the recording at each death (the log's death lines). Absent when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deaths: Vec<f64>,
    /// Fortnite: where the game's replay file starts on the clock, noted while the match ran (so a relaunch of Fortnite before the
    /// post-game step cannot lose it). Absent for League.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fn_anchor: Option<FnAnchor>,
    /// Any other key the Python wrote is kept as-is so a rewrite never drops it.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Jobs in the file, oldest first. A missing, unreadable or invalid file is an empty queue (as in Python).
pub fn load(path: &Path) -> Vec<Job> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Like `load`, but a corrupt file is not silently treated as empty (a later save would wipe its jobs). A missing file
/// is Ok(empty). An unreadable or invalid file is copied to `queue.json.corrupt-<len>-<hash>` next to it (once per content), the original
/// is left in place, and Err(backup path) is returned. If the copy fails, Err(the queue path) is returned.
pub fn load_checked(path: &Path) -> Result<Vec<Job>, PathBuf> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(backup_corrupt(path)),
    };
    match serde_json::from_str(&text) {
        Ok(jobs) => Ok(jobs),
        Err(_) => Err(backup_corrupt(path)),
    }
}

fn backup_corrupt(path: &Path) -> PathBuf {
    // Named by content (length + FNV-1a), so a file that stays corrupt is backed up once, not on every round.
    let bytes = fs::read(path).unwrap_or_default();
    let hash = bytes.iter().fold(0xcbf29ce484222325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    let name = format!("{}.corrupt-{}-{:016x}", path.file_name().unwrap_or_default().to_string_lossy(), bytes.len(), hash);
    let backup = path.with_file_name(name);
    if backup.exists() {
        return backup;
    }
    match fs::copy(path, &backup) {
        Ok(_) => backup,
        Err(_) => path.to_path_buf(),
    }
}

/// Atomic write: a .tmp file in the same folder, then rename over queue.json.
pub fn save(path: &Path, jobs: &[Job]) -> io::Result<()> {
    let text = crate::json_file_text(&jobs).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

/// Appends a job (load, push, save).
pub fn enqueue(path: &Path, job: Job) -> io::Result<()> {
    let mut jobs = load(path);
    jobs.push(job);
    save(path, &jobs)
}

/// Every src and original path a queued job still needs (recorder.py prune_originals/prune_unranked "busy" set).
/// Empty strings are skipped, as Python's truthiness check does.
pub fn referenced_files(jobs: &[Job]) -> HashSet<PathBuf> {
    let mut set = HashSet::new();
    for job in jobs {
        if !job.src.is_empty() {
            set.insert(PathBuf::from(&job.src));
        }
        if let Some(orig) = job.original.as_deref().filter(|o| !o.is_empty()) {
            set.insert(PathBuf::from(orig));
        }
    }
    set
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// Shaped like recorder.py's json.dumps(indent=1) output with CRLF line ends (Windows text mode).
    fn python_queue_text() -> String {
        [
            "[",
            " {",
            "  \"src\": \"C:\\\\Users\\\\player\\\\Videos\\\\Replay 1.mp4\",",
            "  \"game_id\": 4000001310,",
            "  \"queue\": 420,",
            "  \"champ\": \"Rengar\",",
            "  \"offset\": 143.52,",
            "  \"started\": \"2026-11-26 21-17\",",
            "  \"started_ts\": 1795735020.5,",
            "  \"marks\": [",
            "   61.0,",
            "   120.2",
            "  ],",
            "  \"original\": \"G:\\\\RECORDINGS\\\\League\\\\Rengar\\\\2026-11-26 21-17 Rengar (NA1_4000001310).mp4\",",
            "  \"tries\": 1,",
            "  \"id_lookup_done\": true,",
            "  \"future_key\": {\"kept\": true}",
            " },",
            " {",
            "  \"src\": \"C:\\\\Users\\\\player\\\\Videos\\\\Replay 2.mp4\",",
            "  \"game_id\": null,",
            "  \"queue\": 450,",
            "  \"champ\": null,",
            "  \"offset\": null,",
            "  \"started\": \"2026-11-27 20-02\",",
            "  \"started_ts\": 1795822920.0,",
            "  \"marks\": []",
            " }",
            "]",
        ]
        .join("\r\n")
    }

    #[test]
    fn loads_python_written_queue() {
        let dir = TempDir::new("queue-load");
        let path = dir.path().join("queue.json");
        fs::write(&path, python_queue_text()).unwrap();
        let jobs = load(&path);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].game_id, Some(4000001310));
        assert_eq!(jobs[0].offset, Some(143.52));
        assert_eq!(jobs[0].marks, vec![61.0, 120.2]);
        assert_eq!(jobs[0].tries, Some(1));
        assert_eq!(jobs[1].game_id, None);
        assert_eq!(jobs[1].queue, Some(450));
    }

    #[test]
    fn round_trip_keeps_every_python_key() {
        let dir = TempDir::new("queue-roundtrip");
        let path = dir.path().join("queue.json");
        fs::write(&path, python_queue_text()).unwrap();
        let before: Value = serde_json::from_str(&python_queue_text()).unwrap();
        save(&path, &load(&path)).unwrap();
        let after: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(before, after);
        assert!(!dir.path().join("queue.json.tmp").exists());
    }

    #[test]
    fn saved_file_uses_python_layout() {
        let dir = TempDir::new("queue-layout");
        let path = dir.path().join("queue.json");
        let job = Job {
            src: "a.mp4".into(),
            game_id: None,
            queue: Some(420),
            champ: None,
            offset: Some(0.0),
            started: "2026-11-26 21-17".into(),
            started_ts: Some(1.5),
            marks: vec![],
            cut_s: None,
            original: None,
            tries: None,
            id_lookup_done: None,
            game: None,
            deaths: Vec::new(),
            fn_anchor: None,
            extra: Map::new(),
        };
        save(&path, &[job]).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("[\r\n {\r\n  \"src\": \"a.mp4\",\r\n  \"game_id\": null,"));
        assert!(text.ends_with("\"marks\": []\r\n }\r\n]"));
        assert!(!text.contains("\"original\""));
        assert!(!text.contains("\"game\"") && !text.contains("\"deaths\""), "League jobs never carry the Fortnite fields");
    }

    #[test]
    fn enqueue_appends_and_missing_file_is_empty() {
        let dir = TempDir::new("queue-enqueue");
        let path = dir.path().join("queue.json");
        assert!(load(&path).is_empty());
        let job = |src: &str| Job {
            src: src.into(),
            game_id: Some(1),
            queue: Some(420),
            champ: None,
            offset: None,
            started: "2026-11-26 21-17".into(),
            started_ts: None,
            marks: vec![],
            cut_s: None,
            original: None,
            tries: None,
            id_lookup_done: None,
            game: None,
            deaths: Vec::new(),
            fn_anchor: None,
            extra: Map::new(),
        };
        enqueue(&path, job("one.mp4")).unwrap();
        enqueue(&path, job("two.mp4")).unwrap();
        let jobs = load(&path);
        assert_eq!(jobs.iter().map(|j| j.src.as_str()).collect::<Vec<_>>(), ["one.mp4", "two.mp4"]);
    }

    #[test]
    fn invalid_file_loads_as_empty() {
        let dir = TempDir::new("queue-invalid");
        let path = dir.path().join("queue.json");
        fs::write(&path, "{not json").unwrap();
        assert!(load(&path).is_empty());
    }

    #[test]
    fn load_checked_missing_file_is_empty() {
        let dir = TempDir::new("queue-checked-missing");
        assert_eq!(load_checked(&dir.path().join("queue.json")), Ok(Vec::new()));
    }

    #[test]
    fn load_checked_invalid_file_is_backed_up() {
        let dir = TempDir::new("queue-checked-corrupt");
        let path = dir.path().join("queue.json");
        fs::write(&path, "{not json").unwrap();
        let backup = load_checked(&path).unwrap_err();
        assert_eq!(backup.parent(), Some(dir.path()));
        let name = backup.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("queue.json.corrupt-9-"), "{name}");
        assert_eq!(fs::read_to_string(&backup).unwrap(), "{not json");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{not json", "original left in place");
        // Still corrupt next round: the same backup, not a second one.
        assert_eq!(load_checked(&path).unwrap_err(), backup);
        let backups = fs::read_dir(dir.path()).unwrap().filter(|e| {
            e.as_ref().unwrap().file_name().to_string_lossy().starts_with("queue.json.corrupt-")
        });
        assert_eq!(backups.count(), 1);
    }

    #[test]
    fn load_checked_valid_file_loads_jobs() {
        let dir = TempDir::new("queue-checked-valid");
        let path = dir.path().join("queue.json");
        fs::write(&path, python_queue_text()).unwrap();
        assert_eq!(load_checked(&path).unwrap(), load(&path));
    }

    #[test]
    fn referenced_files_has_src_and_original_only() {
        let jobs: Vec<Job> = serde_json::from_str(&python_queue_text().replace("\r\n", "\n")).unwrap();
        let refs = referenced_files(&jobs);
        assert!(refs.contains(Path::new("C:\\Users\\player\\Videos\\Replay 1.mp4")));
        assert!(refs.contains(Path::new(
            "G:\\RECORDINGS\\League\\Rengar\\2026-11-26 21-17 Rengar (NA1_4000001310).mp4"
        )));
        assert_eq!(refs.len(), 3);
    }
}
