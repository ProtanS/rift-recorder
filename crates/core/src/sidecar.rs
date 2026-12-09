//! The .json sidecar written next to each review copy (recorder.py process() step 2, review_marks() line 647).
use crate::queue::Job;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;

/// Planned addition: optional event list. Shape not defined yet; Regimen ignores it. Absent when empty.
pub type Event = serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FortniteInfo {
    pub elims: u32,
    pub placement: Option<u32>,
}

/// What Fortnite's own replay file told about a match (kills, knocks, ...), already placed on the video's clock.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayFacts {
    /// `[{"t": video seconds, "kind": "kill"|"knock"|"death"|"knocked", "weapon"?: str, "credited"?: true}]`
    pub events: Vec<Event>,
    pub elims: u32,
    pub placement: Option<u32>,
}

/// One mark from an old recording (the in-game mark hotkey is gone; sidecars written before still carry these): `t` is seconds into the review copy, `game_s` is the in-game clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub t: f64,
    pub game_s: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sidecar {
    pub match_id: String,
    pub champion: Option<String>,
    pub recorded: String,
    pub duration_s: u64,
    pub loading_trimmed: bool,
    /// Seconds cut from the start of the recording (rift-recorder's trim; 0.0 = left in on purpose). Absent for
    /// recorder.py files. Game time g is at `g + offset_s - cut_s` in the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_s: Option<f64>,
    /// The game clock's 0:00 in recording seconds (the log's "game clock started N s into the recording"); written with `cut_s`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_s: Option<f64>,
    /// The queue id the recorder detected (420 solo, 440 flex, 2400 ARAM ...); absent when it was not known. The review's
    /// mode separation uses it when the client's cached match has no queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<u32>,
    /// "fortnite" for a Fortnite recording; absent for League (so League sidecars stay byte-identical).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
    /// Fortnite only, from the game's own replay file: eliminations credited to the player and the final placement
    /// (null when unknown). Absent for League and when no replay could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fortnite: Option<FortniteInfo>,
    pub original: String,
    pub marks: Vec<Mark>,
    #[serde(default, skip_serializing_if = "events_absent")]
    pub events: Option<Vec<Event>>,
}

fn events_absent(events: &Option<Vec<Event>>) -> bool {
    events.as_ref().map_or(true, |e| e.is_empty())
}

impl Sidecar {
    /// File text exactly as recorder.py writes it (indent 1, CRLF, no trailing newline).
    pub fn to_file_text(&self) -> serde_json::Result<String> {
        crate::json_file_text(self)
    }

    pub fn read(path: &Path) -> io::Result<Sidecar> {
        let text = std::fs::read_to_string(path)?;
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn write(&self, path: &Path) -> io::Result<()> {
        let text = self.to_file_text().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, text)
    }
}

/// Round to one decimal like Python's round(x, 1) (round half to even on the exact binary value).
fn round1(x: f64) -> f64 {
    format!("{:.1}", x).parse().unwrap_or(x)
}

/// Whether the loading screen was cut: the recorder only trims when the offset is more than 2 s. `cut_s == Some(0.0)` is
/// the recorder's "trimming is off" (settings `recording.trimLoadingScreen`): nothing was cut, 0:00 lies `offset` in.
pub fn loading_trimmed(job: &Job) -> bool {
    job.offset.unwrap_or(0.0) > 2.0 && job.cut_s != Some(0.0)
}

/// `(cut_s, offset_s)` for the sidecar: both only when rift-recorder recorded the cut (rounded to 2 decimals).
pub fn cut_fields(job: &Job) -> (Option<f64>, Option<f64>) {
    let r2 = |x: f64| (x * 100.0).round() / 100.0;
    match (job.cut_s, job.offset) {
        (Some(c), Some(o)) => (Some(r2(c)), Some(r2(o))),
        _ => (None, None),
    }
}

/// The sidecar `events` of a job, the ONE place they are built: the deaths the recorder saw in the log, replaced/extended
/// by the events of Fortnite's own replay file when there is one (a death from the replay replaces the log's death).
pub fn events_for(job: &Job, replay: Option<&ReplayFacts>) -> Option<Vec<Event>> {
    let mut out: Vec<Event> = Vec::new();
    if let Some(r) = replay {
        out.extend(r.events.iter().cloned());
    }
    let has_death = out.iter().any(|e| e.get("kind").and_then(|k| k.as_str()) == Some("death"));
    if !has_death {
        out.extend(death_events(job).unwrap_or_default());
    }
    out.sort_by(|a, b| a.get("t").and_then(|t| t.as_f64()).unwrap_or(0.0).total_cmp(&b.get("t").and_then(|t| t.as_f64()).unwrap_or(0.0)));
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Deaths as sidecar events: `[{"t": <seconds from video start>, "kind": "death"}]` (Fortnite). None when there are none.
pub fn death_events(job: &Job) -> Option<Vec<Event>> {
    if job.deaths.is_empty() {
        return None;
    }
    Some(job.deaths.iter().map(|&d| serde_json::json!({"t": round1(d.max(0.0)), "kind": "death"})).collect())
}

/// Old hotkey marks as seconds into the review copy (a job recorded now has none, so this is empty). Trimmed copies start at 0:00 (recorder.py: cut snaps up to 2 s
/// early); rift-recorder's trim records where the kept video starts (`cut_s`), so 0:00 lies `offset - cut_s` into the
/// file. Untrimmed ones still have the loading screen in front, so they are shifted by the offset.
pub fn review_marks(job: &Job) -> Vec<Mark> {
    let off = job.offset.unwrap_or(0.0);
    // the shift is negative when the cut lies after 0:00 (the cut snaps to the first keyframe at or after start_at); a
    // mark in the dropped fraction of a second then clamps to the first frame
    let shift = if off > 2.0 { job.cut_s.map_or(0.0, |c| off - c) } else { off };
    job.marks.iter().map(|&g| Mark { t: round1((g + shift).max(0.0)), game_s: g }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/raw/sidecar-NA1_4000001310.json");

    fn job(offset: Option<f64>, marks: Vec<f64>) -> Job {
        Job {
            src: "x.mp4".into(),
            game_id: Some(1),
            queue: Some(420),
            champ: Some("Rengar".into()),
            offset,
            started: "2026-11-26 21-17".into(),
            started_ts: None,
            marks,
            cut_s: None,
            original: None,
            tries: None,
            id_lookup_done: None,
            game: None,
            deaths: Vec::new(),
            fn_anchor: None,
            extra: Default::default(),
        }
    }

    #[test]
    fn fixture_round_trips_byte_for_byte() {
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        let parsed: Sidecar = serde_json::from_str(&fixture).unwrap();
        assert_eq!(parsed.match_id, "NA1_4000001310");
        assert_eq!(parsed.champion.as_deref(), Some("Rengar"));
        assert_eq!(parsed.duration_s, 1702);
        assert!(parsed.loading_trimmed);
        assert!(parsed.marks.is_empty());
        assert_eq!(parsed.events, None);
        assert_eq!(parsed.to_file_text().unwrap(), fixture);
    }

    #[test]
    fn queue_is_written_when_known_and_absent_files_still_parse() {
        let mut s: Sidecar = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
        assert_eq!(s.queue, None);
        s.queue = Some(2400);
        let text = s.to_file_text().unwrap();
        assert!(text.contains("\"queue\": 2400"));
        assert_eq!(serde_json::from_str::<Sidecar>(&text).unwrap().queue, Some(2400));
    }

    #[test]
    fn cut_fields_are_written_only_with_a_recorded_cut() {
        let mut j = job(Some(5.8), vec![]);
        assert_eq!(cut_fields(&j), (None, None));
        j.cut_s = Some(6.0);
        assert_eq!(cut_fields(&j), (Some(6.0), Some(5.8)));
        let mut s: Sidecar = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
        s.cut_s = Some(7.0);
        s.offset_s = Some(5.8);
        let text = s.to_file_text().unwrap();
        assert!(text.contains("\"cut_s\": 7.0") && text.contains("\"offset_s\": 5.8"));
        assert_eq!(serde_json::from_str::<Sidecar>(&text).unwrap(), s);
    }

    #[test]
    fn events_written_last_and_absent_when_empty() {
        let mut s: Sidecar = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
        s.events = Some(vec![]);
        assert!(!s.to_file_text().unwrap().contains("events"));
        s.events = Some(vec![serde_json::json!({"t": 1.0})]);
        let text = s.to_file_text().unwrap();
        assert!(text.contains(" \"events\": [\r\n  {\r\n   \"t\": 1.0\r\n  }\r\n ]\r\n}"));
    }

    #[test]
    fn a_job_without_marks_writes_an_empty_marks_array() {
        // new recordings have no marks (the hotkey is gone); old readers still expect the key
        assert!(review_marks(&job(Some(5.0), vec![])).is_empty());
        let mut s: Sidecar = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
        s.marks = review_marks(&job(None, vec![]));
        assert!(s.to_file_text().unwrap().contains(" \"marks\": []"));
    }

    #[test]
    fn marks_serialise_t_then_game_s() {
        let mut s: Sidecar = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
        s.marks = vec![Mark { t: 12.5, game_s: 10.5 }];
        let text = s.to_file_text().unwrap();
        assert!(text.contains(" \"marks\": [\r\n  {\r\n   \"t\": 12.5,\r\n   \"game_s\": 10.5\r\n  }\r\n ]"));
    }

    #[test]
    fn non_ascii_is_escaped_like_python() {
        let mut s: Sidecar = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
        s.champion = Some("Café".into());
        assert!(s.to_file_text().unwrap().contains("\"champion\": \"Caf\\u00e9\""));
    }

    #[test]
    fn write_then_read_back() {
        let dir = TempDir::new("sidecar-write");
        let path = dir.path().join("NA1_4000001310.json");
        let s: Sidecar = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
        s.write(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), std::fs::read_to_string(FIXTURE).unwrap());
        assert_eq!(Sidecar::read(&path).unwrap(), s);
    }

    #[test]
    fn review_marks_trimmed_start_at_zero() {
        let marks = review_marks(&job(Some(5.0), vec![61.0, 120.25]));
        assert_eq!(marks, vec![Mark { t: 61.0, game_s: 61.0 }, Mark { t: 120.2, game_s: 120.25 }]);
    }

    #[test]
    fn review_marks_with_a_cut_start_shift_by_offset_minus_cut() {
        // the file starts at recording second 4.0 and 0:00 was at 5.3: the game's 0:25 is 26.3 s into the file
        let mut j = job(Some(5.3), vec![25.0, 40.0]);
        j.cut_s = Some(4.0);
        let marks = review_marks(&j);
        assert_eq!(marks, vec![Mark { t: 26.3, game_s: 25.0 }, Mark { t: 41.3, game_s: 40.0 }]);
        assert!(loading_trimmed(&j), "loading_trimmed stays offset > 2");
        // the cut after 0:00 (first keyframe at or after start_at): negative shift, marks never below 0
        j.cut_s = Some(5.9);
        j.marks = vec![0.3, 25.0];
        assert_eq!(review_marks(&j), vec![Mark { t: 0.0, game_s: 0.3 }, Mark { t: 24.4, game_s: 25.0 }]);
        let mut u = job(Some(1.5), vec![10.0]);
        u.cut_s = Some(0.0);
        assert_eq!(review_marks(&u), vec![Mark { t: 11.5, game_s: 10.0 }]);
    }

    #[test]
    fn review_marks_untrimmed_add_offset() {
        let marks = review_marks(&job(Some(1.5), vec![10.0]));
        assert_eq!(marks, vec![Mark { t: 11.5, game_s: 10.0 }]);
        let none = review_marks(&job(None, vec![10.0]));
        assert_eq!(none, vec![Mark { t: 10.0, game_s: 10.0 }]);
    }

    #[test]
    fn loading_trimmed_needs_offset_over_two() {
        assert!(!loading_trimmed(&job(Some(2.0), vec![])));
        assert!(loading_trimmed(&job(Some(2.5), vec![])));
        assert!(!loading_trimmed(&job(None, vec![])));
        let mut off = job(Some(20.0), vec![30.0]);
        off.cut_s = Some(0.0); // trimming switched off: not cut, and the marks are shifted by the whole offset
        assert!(!loading_trimmed(&off));
        assert_eq!(review_marks(&off)[0].t, 50.0);
    }
}
