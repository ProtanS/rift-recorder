//! The FPS-log hand-off (recorder.py fps_start / fps_event): every real game, recorded or not, is handed to
//! fps_capture.py through `current.json` and the "League FPS Log" task; rec_start / rec_stop go into the game's events
//! file so phase 4 can compare recorded and unrecorded games. Production only (test mode never touches it).
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub struct Fps {
    dir: PathBuf,
    task: String,
    platform: &'static str,
    matched: Option<String>,
}

pub fn current_json(match_id: &str, pid: u32, queue: Option<i64>, switch_on: bool, written: f64, started_text: &str) -> String {
    serde_json::json!({
        "match": match_id, "pid": pid, "queue": queue, "switch_on": switch_on, "written": written, "started_text": started_text
    })
    .to_string()
}

impl Fps {
    pub fn new(state_dir: &std::path::Path, task: &str) -> Fps {
        Fps { dir: state_dir.join("fps"), task: task.to_string(), platform: rift_core::config::PLATFORM, matched: None }
    }

    /// Hand this game to fps_capture.py (current.json) and start its task. Never blocks or fails the recording.
    pub fn start(&mut self, pid: u32, game_id: Option<u64>, queue: Option<i64>, switch_on: bool) {
        let m = match game_id.filter(|&g| g != 0) {
            Some(id) => format!("{}_{}", self.platform, id),
            None => format!("pid{pid}"),
        };
        let now = crate::clock::local();
        let text = current_json(&m, pid, queue, switch_on, crate::clock::unix_now(), &format!("{:04}-{:02}-{:02} {:02}:{:02}", now.y, now.mo, now.d, now.h, now.mi));
        let r = fs::create_dir_all(&self.dir).and_then(|_| fs::write(self.dir.join("current.json"), text));
        if let Err(e) = r {
            crate::applog::warn(&format!("FPS log not started: {e}"));
            return;
        }
        let mut c = Command::new("schtasks");
        c.args(["/run", "/tn", &self.task]).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000);
        }
        match c.status() {
            Ok(st) if st.success() => crate::applog::info(&format!("FPS log started: {m}")),
            Ok(st) => crate::applog::warn(&format!("FPS log task not started: schtasks {st}")),
            Err(e) => crate::applog::warn(&format!("FPS log task not started: {e}")),
        }
        self.matched = Some(m);
    }

    /// settings integrations.fpsLog is off for this game: later events must not land in an older game's file.
    pub fn forget(&mut self) {
        self.matched = None;
    }

    /// rec_start / rec_stop with wall time, appended to `<match>.events.jsonl`.
    pub fn event(&mut self, ev: &str) {
        if let Some(m) = &self.matched {
            let line = serde_json::json!({"ev": ev, "t": crate::clock::unix_now()}).to_string();
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(self.dir.join(format!("{m}.events.jsonl"))) {
                let _ = writeln!(f, "{line}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_json_has_the_keys_fps_capture_reads() {
        let v: serde_json::Value = serde_json::from_str(&current_json("NA1_5", 12, Some(420), true, 1.5, "2026-11-30 14:05")).unwrap();
        for k in ["match", "pid", "queue", "switch_on", "written", "started_text"] {
            assert!(v.get(k).is_some(), "{k}");
        }
        assert_eq!(v["match"], "NA1_5");
    }

    #[test]
    fn events_append_to_the_games_file() {
        let dir = std::env::temp_dir().join(format!("rift-app-fps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut f = Fps::new(&dir, "No Such Task");
        f.event("rec_start"); // no game followed yet: nothing written
        assert!(!dir.join("fps").exists());
        f.matched = Some("NA1_5".into());
        fs::create_dir_all(dir.join("fps")).unwrap();
        f.event("rec_start");
        f.event("rec_stop");
        let text = fs::read_to_string(dir.join("fps").join("NA1_5.events.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("\"ev\":\"rec_stop\""));
        let _ = fs::remove_dir_all(&dir);
    }
}
