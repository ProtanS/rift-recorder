//! Finalising a stopped (or crashed) recording: the `.part` becomes a normal MP4 with the loading screen cut off
//! (rift_mux, #14: only fragments wholly before 0:00 go), it is moved to `<Champion>\` or `Unranked\` under its final
//! name, and the post-game job is queued (with `original` set, so rift_core's round skips its own move/trim step:
//! the trim happens here and nowhere else). A recording whose process was killed takes the same path on the next
//! start (`pending`). No Windows dependency.
use crate::applog;
use crate::logic::{final_of, job_path, PendingJob};
use rift_core::config::Paths;
use rift_core::{naming, queue};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// recorder.py trims only when the clock started more than 2 s into the recording (process() line 612).
pub const TRIM_MIN_S: f64 = 2.0;

/// Seconds after the game clock's 0:00 before the kept video may start (wave 3 W2). Measured on the 8 real games of
/// 2026-12-02 (every file's frame 0 was still a pre-game screen): the loading screen (champion cards) stays up until
/// 0.37-0.57 s after the clock offset on the 5 Summoner's Rift games (the first game frame shows 0.13-0.40 s after the
/// cut, which snaps up to the next whole-second keyframe), so frame 0 of the next keyframe after offset + 1.0 s is game
/// with at least 0.43 s to spare. A margin, not a content check: the muxer cannot decode.
pub const TRIM_MARGIN_S: f64 = 1.0;
/// ARAM (queue 2400): the game opens with a team-intro scene (lights, curtain, scoreboard over it) of 3.2-4.3 s after the
/// clock offset before the map shows (Tristana, Taliyah, Gangplank), so the margin is 5.0 s (0.7 s to spare).
pub const TRIM_MARGIN_ARAM_S: f64 = 5.0;

fn trim_margin_s(queue: Option<u32>) -> f64 {
    if queue == Some(2400) { TRIM_MARGIN_ARAM_S } else { TRIM_MARGIN_S }
}

/// Where the kept video starts at the earliest (seconds of recording time), None = keep everything (no clock offset, or
/// trimming is off). rift_mux cuts at the first keyframe at or after this.
fn trim_start(pj: &PendingJob) -> Option<f64> {
    pj.job.offset.filter(|&o| o > TRIM_MIN_S).filter(|_| pj.trim).map(|o| o + trim_margin_s(pj.job.queue))
}

/// `job.cut_s` after finalising: the cut when trimmed; `Some(0.0)` when the loading screen was left in on purpose
/// (settings `recording.trimLoadingScreen` off), which tells rift_core::sidecar that nothing was cut.
fn cut_s_of(pj: &PendingJob, start_at: Option<f64>, cut: Option<f64>) -> Option<f64> {
    match start_at {
        Some(_) => cut, // None: an already finished file was kept, its cut is unknown
        None if !pj.trim && pj.job.offset.map_or(false, |o| o > TRIM_MIN_S) => Some(0.0),
        None => None,
    }
}

/// The log line for the trim decision made while finalising.
fn trim_line(pj: &PendingJob, start_at: Option<f64>, cut: Option<f64>) -> String {
    let q = pj.job.queue.map(|q| q.to_string()).unwrap_or_else(|| "None".into());
    match (start_at, cut) {
        (Some(_), Some(c)) => format!(
            "trimmed {c:.1} s (clock offset {:.1} s, margin {:.1} s, queue {q})",
            pj.job.offset.unwrap_or(0.0),
            trim_margin_s(pj.job.queue)
        ),
        (Some(_), None) => format!("not trimmed (a finished file already existed, its cut is unknown; queue {q})"),
        (None, _) if !pj.trim => format!("not trimmed (trimming is switched off in the settings; queue {q})"),
        (None, _) => format!("not trimmed (no clock offset above {TRIM_MIN_S:.0} s: {}; queue {q})", pj.job.offset.map_or("none recorded".to_string(), |o| format!("{o:.1} s"))),
    }
}

/// Where parts and their job files live: `<originals>\.recording` (outside every folder the caps walk for *.mp4 parts).
pub fn recording_dir(paths: &Paths) -> PathBuf {
    paths.originals.join(".recording")
}

/// Job files left in the recording folder (a crash, a quit during shutdown, a failed finalise), oldest name first.
pub fn pending(paths: &Paths) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(recording_dir(paths))
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.file_name().map_or(false, |n| n.to_string_lossy().ends_with(".job.json")))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub fn read_job(file: &Path) -> Result<PendingJob, String> {
    let text = fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))
}

/// Atomic write of a job file (tmp + rename), so a kill never leaves half a file.
pub fn write_job(file: &Path, pj: &PendingJob) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(pj).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = PathBuf::from(format!("{}.tmp", file.display()));
    fs::write(&tmp, text)?;
    fs::rename(&tmp, file)
}

fn unique(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (name.to_string(), String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("endless range")
}

/// Rename, retried for a few seconds: a just-written file can be held for a moment by a virus scanner or the indexer
/// (os error 32 happened on the first desktop run). Only a move between drives falls back to copy + delete (os error
/// 17), so a failed move never leaves a second copy behind.
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = None;
    for _ in 0..20 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if e.raw_os_error() == Some(17) => {
                fs::copy(from, to)?;
                return fs::remove_file(from);
            }
            Err(e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "move failed")))
}

/// What became of a job file.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// the original is in its folder and the post-game job is queued
    Saved(PathBuf),
    /// nothing worth keeping (an empty or missing recording): the job file is gone, the text says why (log it)
    Discarded(String),
}

/// Where the original of this job goes: `<Champion>\` or `Unranked\`, under its final name.
fn target_of(paths: &Paths, pj: &PendingJob) -> (PathBuf, PathBuf) {
    if naming::is_fortnite(pj.job.game.as_deref()) {
        let folder = paths.fortnite();
        return (folder.clone(), folder.join(naming::fortnite_name(&pj.job.started)));
    }
    let folder = naming::destination(paths, pj.job.queue, pj.job.champ.as_deref());
    let name = naming::original_name(&pj.job.started, pj.job.champ.as_deref(), pj.job.game_id);
    (folder.clone(), folder.join(name))
}

/// Finalise one job file. `lookup` is recorder.py's lookup_game_id (only called when the game id is unknown);
/// `queue_lock` is held while queue.json is read and written.
pub fn finalise(paths: &Paths, job_file: &Path, lookup: &mut dyn FnMut(f64) -> Option<u64>, queue_lock: &Mutex<()>) -> Result<Outcome, String> {
    let mut pj = read_job(job_file)?;
    let part = PathBuf::from(&pj.part);
    let mp4 = final_of(&part);

    // 1. the .part -> a normal MP4 (cut at 0:00). Already done (a retry) = skip.
    let mut already_moved = pj.job.original.as_deref().filter(|o| !o.is_empty()).map(PathBuf::from).filter(|o| o.exists());
    if already_moved.is_none() && !part.exists() && !mp4.exists() {
        // the move happened but the job file never learned it (a crash or a failed write between the two): the file
        // is where the job would have put it
        let (_, candidate) = target_of(paths, &pj);
        if candidate.exists() {
            already_moved = Some(candidate);
        }
    }
    let dst = if let Some(o) = already_moved {
        o
    } else {
        let have_mp4 = if part.exists() {
            match rift_mux::fragment_count(&part) {
                Ok(n) if n > 0 => {}
                other => {
                    // empty, header-only or not a recording: nothing to keep
                    let why = match other {
                        Ok(_) => "no media was written".to_string(),
                        Err(e) => format!("not a readable recording ({e})"),
                    };
                    let _ = fs::remove_file(&part);
                    let _ = fs::remove_file(job_file);
                    return Ok(Outcome::Discarded(format!("{}: {why}", part.display())));
                }
            }
            let start_at = trim_start(&pj);
            let (_, cut) = rift_mux::recover_cut(&part, start_at).map_err(|e| format!("finalise {}: {e}", part.display()))?;
            pj.job.cut_s = cut_s_of(&pj, start_at, cut);
            applog::info(&trim_line(&pj, start_at, cut));
            true
        } else {
            mp4.exists()
        };
        if !have_mp4 {
            let _ = fs::remove_file(job_file);
            return Ok(Outcome::Discarded(format!("neither {} nor {} exists", part.display(), mp4.display())));
        }
        // 2. the game id, if the client never told us (recorder.py process() lines 597-600). Found nothing (the client
        // may not list the game yet): leave id_lookup_done unset so the post-game round asks again later.
        if !naming::is_fortnite(pj.job.game.as_deref()) && pj.job.game_id.filter(|&g| g != 0).is_none() && !pj.job.id_lookup_done.unwrap_or(false) {
            if let Some(ts) = pj.job.started_ts.filter(|&t| t != 0.0) {
                pj.job.game_id = lookup(ts);
                pj.job.id_lookup_done = pj.job.game_id.map(|_| true);
            }
        }
        // 3. move to <Champion>\ or Unranked\ under the final name
        let (folder, target) = target_of(paths, &pj);
        fs::create_dir_all(&folder).map_err(|e| format!("create {}: {e}", folder.display()))?;
        let dst = unique(&folder, target.file_name().and_then(|n| n.to_str()).unwrap_or("recording.mp4"));
        move_file(&mp4, &dst).map_err(|e| format!("move to {}: {e}", dst.display()))?;
        pj.job.src = dst.to_string_lossy().into_owned();
        pj.job.original = Some(dst.to_string_lossy().into_owned());
        let _ = write_job(job_file, &pj); // if this fails, the retry finds the file by its name (see above)
        dst
    };

    // 4. queue the post-game job (the original is already trimmed and in place)
    {
        let _g = queue_lock.lock().unwrap_or_else(|e| e.into_inner());
        let qfile = paths.queue_file();
        if let Some(dir) = qfile.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let mut jobs = queue::load_checked(&qfile).map_err(|b| format!("queue.json is corrupt (copy at {}); the job file stays", b.display()))?;
        if pj.job.src.is_empty() || pj.job.original.is_none() {
            pj.job.src = dst.to_string_lossy().into_owned();
            pj.job.original = Some(dst.to_string_lossy().into_owned());
        }
        if !jobs.iter().any(|j| j.src == pj.job.src) {
            jobs.push(pj.job.clone());
        }
        queue::save(&qfile, &jobs).map_err(|e| format!("save queue.json: {e}"))?;
    }
    let _ = fs::remove_file(job_file);
    Ok(Outcome::Saved(dst))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rift_core::queue::Job;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(n: &str) -> Tmp {
            let p = std::env::temp_dir().join(format!("rift-app-test-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Tmp(p)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn saved(o: Outcome) -> PathBuf {
        match o {
            Outcome::Saved(p) => p,
            other => panic!("{other:?}"),
        }
    }

    fn job(dir: &Path, name: &str, queue: Option<u32>, champ: Option<&str>, game_id: Option<u64>) -> (PendingJob, PathBuf) {
        let part = dir.join(format!("{name}.mp4.part"));
        let pj = PendingJob {
            part: part.to_string_lossy().into_owned(),
            job: Job {
                src: final_of(&part).to_string_lossy().into_owned(),
                game_id,
                queue,
                champ: champ.map(str::to_string),
                offset: None,
                started: "2026-11-30 14-05".into(),
                started_ts: Some(1_800_000_000.0),
                marks: vec![],
                cut_s: None,
                original: None,
                tries: None,
                id_lookup_done: None,
                game: None,
                deaths: Vec::new(),
                fn_anchor: None,
                extra: Default::default(),
            },
            stopped: true,
            reason: "game end".into(),
            trim: true,
        };
        let jf = job_path(&part);
        write_job(&jf, &pj).unwrap();
        (pj, jf)
    }

    #[test]
    fn ranked_goes_to_champion_folder_and_is_queued_with_original() {
        let t = Tmp::new("ranked");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        let (_pj, jf) = job(&rec, "g1", Some(420), Some("Nidalee"), Some(5));
        fs::write(rec.join("g1.mp4"), b"video").unwrap(); // finalised but not moved (no .part)
        let lock = Mutex::new(());
        let dst = saved(finalise(&paths, &jf, &mut |_| panic!("id is known"), &lock).unwrap());
        assert_eq!(dst, paths.originals.join("Nidalee").join("2026-11-30 14-05 Nidalee (NA1_5).mp4"));
        assert_eq!(fs::read(&dst).unwrap(), b"video");
        assert!(!jf.exists());
        let q = queue::load(&paths.queue_file());
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].original.as_deref(), Some(dst.to_string_lossy().as_ref()));
        assert_eq!(q[0].src, q[0].original.clone().unwrap());
        assert_eq!(q[0].queue, Some(420));
    }

    #[test]
    fn fortnite_goes_to_its_folder_keeps_game_and_deaths_through_a_job_file_and_never_asks_league() {
        let t = Tmp::new("fortnite");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        let (mut pj, jf) = job(&rec, "f1", Some(0), Some("Fortnite"), None);
        pj.job.game = Some("fortnite".into());
        pj.job.deaths = vec![61.5];
        write_job(&jf, &pj).unwrap();
        // the crash-recovery path: the job is read back from its file (game and deaths survive)
        let back = read_job(&jf).unwrap();
        assert_eq!((back.job.game.as_deref(), back.job.deaths.clone()), (Some("fortnite"), vec![61.5]));
        fs::write(rec.join("f1.mp4"), b"video").unwrap();
        let lock = Mutex::new(());
        let dst = saved(finalise(&paths, &jf, &mut |_| panic!("no League lookup for Fortnite"), &lock).unwrap());
        assert_eq!(dst, paths.fortnite().join("2026-11-30 14-05 Fortnite.mp4"));
        let q = queue::load(&paths.queue_file());
        assert_eq!((q[0].game.as_deref(), q[0].deaths.clone(), q[0].queue), (Some("fortnite"), vec![61.5], Some(0)));
        // a League job file written before this version has no game: it still reads, and still goes to League folders
        let old = r#"{"part":"a.mp4.part","job":{"src":"a.mp4","game_id":5,"queue":420,"champ":"Nidalee","offset":null,"started":"s","started_ts":null,"marks":[]}}"#;
        let pj: PendingJob = serde_json::from_str(old).unwrap();
        assert_eq!(pj.job.game, None);
        assert!(!serde_json::to_string(&pj).unwrap().contains("game\":"), "League job files stay as they were");
    }

    #[test]
    fn unranked_goes_to_unranked_and_game_id_is_looked_up() {
        let t = Tmp::new("unranked");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        let (_pj, jf) = job(&rec, "g2", Some(450), None, None);
        fs::write(rec.join("g2.mp4"), b"v").unwrap();
        let lock = Mutex::new(());
        let mut asked = 0;
        let dst = saved(finalise(&paths, &jf, &mut |ts| { asked += 1; assert_eq!(ts, 1_800_000_000.0); Some(77) }, &lock).unwrap());
        assert_eq!(asked, 1);
        assert_eq!(dst, paths.unranked().join("2026-11-30 14-05 League (NA1_77).mp4"));
        let q = queue::load(&paths.queue_file());
        assert_eq!(q[0].game_id, Some(77));
        assert_eq!(q[0].id_lookup_done, Some(true));
    }

    #[test]
    fn existing_name_gets_a_number_and_nothing_is_overwritten() {
        let t = Tmp::new("dup");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        fs::create_dir_all(paths.unranked()).unwrap();
        fs::write(paths.unranked().join("2026-11-30 14-05 League (NA1_9).mp4"), b"old").unwrap();
        let (_pj, jf) = job(&rec, "g3", Some(450), None, Some(9));
        fs::write(rec.join("g3.mp4"), b"new").unwrap();
        let dst = saved(finalise(&paths, &jf, &mut |_| None, &Mutex::new(())).unwrap());
        assert!(dst.to_string_lossy().ends_with("(NA1_9) (2).mp4"), "{dst:?}");
        assert_eq!(fs::read(paths.unranked().join("2026-11-30 14-05 League (NA1_9).mp4")).unwrap(), b"old");
    }

    #[test]
    fn corrupt_queue_keeps_the_job_file_and_loses_nothing() {
        let t = Tmp::new("corrupt");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        fs::create_dir_all(&paths.state).unwrap();
        fs::write(paths.queue_file(), "{not json").unwrap();
        let (_pj, jf) = job(&rec, "g4", Some(450), None, Some(1));
        fs::write(rec.join("g4.mp4"), b"v").unwrap();
        let e = finalise(&paths, &jf, &mut |_| None, &Mutex::new(())).unwrap_err();
        assert!(e.contains("corrupt"), "{e}");
        assert!(jf.exists(), "the job file stays");
        assert_eq!(fs::read_to_string(paths.queue_file()).unwrap(), "{not json", "queue.json untouched");
        // the retry after the queue is repaired finds the moved file and queues it
        fs::write(paths.queue_file(), "[]").unwrap();
        let dst = saved(finalise(&paths, &jf, &mut |_| None, &Mutex::new(())).unwrap());
        assert!(dst.exists());
        assert_eq!(queue::load(&paths.queue_file()).len(), 1);
        assert!(!jf.exists());
    }

    #[test]
    fn nothing_recorded_discards_the_job_file_with_a_reason() {
        let t = Tmp::new("missing");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        let (_pj, jf) = job(&rec, "g5", Some(450), None, Some(1));
        match finalise(&paths, &jf, &mut |_| None, &Mutex::new(())).unwrap() {
            Outcome::Discarded(why) => assert!(why.contains("neither"), "{why}"),
            o => panic!("{o:?}"),
        }
        assert!(!jf.exists(), "no job file that fails forever");
    }

    #[test]
    fn empty_and_junk_parts_are_discarded_not_retried_forever() {
        let t = Tmp::new("emptypart");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        for (name, bytes) in [("e0", &b""[..]), ("e1", &b"not an mp4, just text"[..])] {
            let (_pj, jf) = job(&rec, name, Some(450), None, Some(1));
            fs::write(rec.join(format!("{name}.mp4.part")), bytes).unwrap();
            match finalise(&paths, &jf, &mut |_| None, &Mutex::new(())).unwrap() {
                Outcome::Discarded(why) => assert!(why.contains("not a readable recording"), "{name}: {why}"),
                o => panic!("{name}: {o:?}"),
            }
            assert!(!jf.exists() && !rec.join(format!("{name}.mp4.part")).exists(), "{name}");
        }
        assert!(queue::load(&paths.queue_file()).is_empty());
    }

    #[test]
    fn a_job_file_that_never_learned_about_the_move_finds_the_moved_file() {
        let t = Tmp::new("moved");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        let (_pj, jf) = job(&rec, "g6", Some(420), Some("Talon"), Some(8));
        // the file was moved (and nothing else happened): no .part, no mp4 in .recording, no `original` in the job file
        let moved = paths.originals.join("Talon").join("2026-11-30 14-05 Talon (NA1_8).mp4");
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::write(&moved, b"v").unwrap();
        let dst = saved(finalise(&paths, &jf, &mut |_| panic!("id is known"), &Mutex::new(())).unwrap());
        assert_eq!(dst, moved);
        let q = queue::load(&paths.queue_file());
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].original.as_deref(), Some(moved.to_string_lossy().as_ref()));
        assert_eq!(q[0].src, q[0].original.clone().unwrap());
        assert!(!jf.exists());
    }

    #[test]
    fn a_lookup_that_finds_nothing_is_left_for_the_post_game_round() {
        let t = Tmp::new("lookup-none");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        let (_pj, jf) = job(&rec, "g7", Some(450), None, None);
        fs::write(rec.join("g7.mp4"), b"v").unwrap();
        let mut asked = 0;
        saved(finalise(&paths, &jf, &mut |_| { asked += 1; None }, &Mutex::new(())).unwrap());
        assert_eq!(asked, 1);
        let q = queue::load(&paths.queue_file());
        assert_eq!(q[0].game_id, None);
        assert_eq!(q[0].id_lookup_done, None, "post-game asks the client again, as recorder.py did");
    }

    /// The 8 real games of 2026-12-02: (queue, log offset, seconds after the offset at which the first non-loading game
    /// frame showed, assuming the cut at the next whole-second keyframe). Frame 0 must be at or after that moment.
    #[test]
    fn the_cut_rule_clears_the_measured_loading_screens() {
        let games: [(u32, f64, f64); 8] = [
            (420, 5.8, 6.0 + 22.0 / 60.0 - 5.8),
            (420, 7.0, 7.0 + 24.0 / 60.0 - 7.0),
            (2400, 15.6, 16.0 + 3.0 - 15.6),
            (2400, 5.4, 6.0 + 3.7 - 5.4),
            (440, 8.9, 9.0 + 23.0 / 60.0 - 8.9),
            (440, 4.7, 5.0 + 8.0 / 60.0 - 4.7),
            (440, 3.8, 4.0 + 10.0 / 60.0 - 3.8),
            (2400, 7.8, 8.0 + 3.5 - 7.8),
        ];
        let dir = Tmp::new("margin");
        for (q, off, ready) in games {
            let (mut pj, _) = job(&dir.0, "m", Some(q), Some("X"), Some(1));
            pj.job.offset = Some(off);
            let start_at = trim_start(&pj).unwrap();
            let cut = start_at.ceil(); // keyframes every whole second
            assert!(cut - off >= ready + 0.4, "queue {q}: cut {cut} vs game ready {ready} s after the offset");
        }
        assert_eq!(trim_margin_s(None), TRIM_MARGIN_S);
    }

    #[test]
    fn the_trim_line_says_what_was_cut_or_why_not() {
        let dir = Tmp::new("trimline");
        let (mut pj, _) = job(&dir.0, "tl", Some(420), Some("Rengar"), Some(1));
        pj.job.offset = Some(5.8);
        assert_eq!(trim_line(&pj, Some(6.8), Some(7.0)), "trimmed 7.0 s (clock offset 5.8 s, margin 1.0 s, queue 420)");
        assert!(trim_line(&pj, Some(6.8), None).starts_with("not trimmed (a finished file"));
        pj.job.offset = Some(1.0);
        assert!(trim_line(&pj, None, Some(0.0)).starts_with("not trimmed (no clock offset above"));
        pj.trim = false;
        assert!(trim_line(&pj, None, Some(0.0)).contains("switched off"));
    }

    #[test]
    fn trimming_off_keeps_the_loading_screen_and_says_so() {
        let dir = Tmp::new("trim");
        let (mut pj, _) = job(&dir.0, "t", Some(420), Some("Rengar"), Some(1));
        pj.job.offset = Some(20.0);
        assert_eq!(trim_start(&pj), Some(21.0), "Summoner's Rift: clock offset + 1 s");
        assert_eq!(cut_s_of(&pj, Some(21.0), Some(21.0)), Some(21.0));
        assert_eq!(cut_s_of(&pj, Some(21.0), None), None, "a kept finished file: cut unknown");
        pj.trim = false;
        assert_eq!(trim_start(&pj), None);
        assert_eq!(cut_s_of(&pj, None, Some(0.0)), Some(0.0));
        pj.job.offset = Some(1.0); // nothing to cut anyway
        assert_eq!(cut_s_of(&pj, None, Some(0.0)), None);
        // a job file written before the setting existed still means "trim"
        let old = r#"{"part":"a.mp4.part","job":{"src":"","started":"2026-11-30 14-05"}}"#;
        assert!(serde_json::from_str::<PendingJob>(old).unwrap().trim);
    }

    #[test]
    fn pending_lists_job_files_only() {
        let t = Tmp::new("pending");
        let paths = Paths::under(&t.0);
        let rec = recording_dir(&paths);
        fs::create_dir_all(&rec).unwrap();
        assert!(pending(&paths).is_empty());
        job(&rec, "b", None, None, None);
        job(&rec, "a", None, None, None);
        fs::write(rec.join("a.mp4.part"), b"x").unwrap();
        let names: Vec<String> = pending(&paths).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.job.json", "b.job.json"]);
    }
}
