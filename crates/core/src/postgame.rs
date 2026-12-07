//! Post-game round: recorder.py worker() (lines 723-761) and process() (lines 595-645), ported line by line.
//! One round takes the oldest queued job, moves or trims its original, makes the ranked review copy and its sidecar,
//! then prunes as recorder.py does. ffmpeg and ffprobe sit behind `Tools`: the Windows app runs the real processes,
//! the tests run a fake.
//! lookup_game_id (recorder.py reads the League client's match history) is `Tools::lookup_game_id`: the app asks the
//! client; the default (tests, no client) finds nothing, as recorder.py does when the lookup fails.
use crate::config::{Paths, BYTES_PER_GB, DEFAULT_CHAMP_NAME, ORIGINALS_MAX_GB, RANKED_QUEUES, REVIEW_MAX_GB, UNRANKED_KEEP, UPLOAD_QUEUES};
use crate::naming;
use crate::queue::{self, Job};
use crate::retention;
use crate::sidecar::{self, Sidecar};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub trait Tools {
    /// Runs ffmpeg with `args` (the output path is the last arg) at low priority; Err on non-zero exit.
    /// An Err of kind `Interrupted` means the run was stopped because a game started (recorder.py GameStarted):
    /// the job is kept without a try counted. The implementation must kill ffmpeg and return that error when a game starts.
    fn ffmpeg(&self, args: &[String]) -> std::io::Result<()>;
    /// Media duration in seconds (recorder.py duration()), None if unknown.
    fn duration(&self, path: &std::path::Path) -> Option<f64>;
    /// recorder.py lookup_game_id(started): the game id from the client's match history for a game that started at
    /// `started_ts` (unix seconds), None if not found. Asked once per job (id_lookup_done), like recorder.py.
    fn lookup_game_id(&self, _started_ts: f64) -> Option<u64> {
        None
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RoundReport {
    /// The job's original file when the job finished this round (None when it did not finish, or had no original).
    pub processed: Option<std::path::PathBuf>,
    /// process() raised an error (recorder.py "post-processing failed"): a try was counted. The caller should back off
    /// 60 s, as recorder.py does.
    pub failed: bool,
    /// queue.json was corrupt: nothing processed, nothing pruned (see queue::load_checked).
    pub queue_corrupt: bool,
    /// Files deleted this round by the prune steps.
    pub pruned: Vec<std::path::PathBuf>,
}

/// recorder.py ffmpeg(): every call runs with these flags first.
const FFMPEG_PREFIX: [&str; 4] = ["-y", "-hide_banner", "-loglevel", "error"];

/// The ffmpeg argument list for the ranked review copy (recorder.py process() step 2), in the order recorder.py
/// gives it, including the FFMPEG_PREFIX flags, so it can be passed to `Tools::ffmpeg` as is. `part` is the
/// output path (the .mp4.part file in the review folder), the last argument.
pub fn review_copy_args(original: &Path, part: &Path) -> Vec<String> {
    let mut args = owned(&FFMPEG_PREFIX);
    args.extend(owned(&["-hwaccel", "cuda", "-i"]));
    args.push(path_arg(original));
    args.extend(owned(&[
        "-map", "0:v:0", "-map", "0:a:0?", "-vf", "scale=-2:1080,fps=30", "-c:v", "h264_nvenc", "-preset", "p5",
        "-rc", "vbr", "-cq", "30", "-b:v", "0", "-maxrate", "6M", "-bufsize", "12M", "-c:a", "aac", "-b:a", "128k",
        "-ac", "2", "-movflags", "+faststart", "-f", "mp4",
    ]));
    args.push(path_arg(part));
    args
}

/// One worker() round from recorder.py: take the oldest job, process() it, retry bookkeeping (tries, progress fields
/// kept, re-inserted at the front), prune afterwards as recorder.py does. `busy()` true = a game is running: stop and
/// keep the job untouched.
pub fn run_round(paths: &Paths, tools: &dyn Tools, busy: &dyn Fn() -> bool) -> RoundReport {
    run_round_with(paths, &Limits::default(), tools, busy)
}

/// The two retention numbers the settings file can change (defaults = the constants in config.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub originals_max_gb: u64,
    pub unranked_keep: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { originals_max_gb: ORIGINALS_MAX_GB, unranked_keep: UNRANKED_KEEP }
    }
}

/// `run_round` with the retention limits given.
pub fn run_round_with(paths: &Paths, limits: &Limits, tools: &dyn Tools, busy: &dyn Fn() -> bool) -> RoundReport {
    let mut report = RoundReport::default();
    if busy() {
        return report;
    }
    let file = paths.queue_file();
    let jobs = match queue::load_checked(&file) {
        Ok(jobs) => jobs,
        Err(_) => {
            report.queue_corrupt = true;
            return report;
        }
    };
    let mut job = match jobs.first() {
        Some(first) => first.clone(),
        None => return report,
    };

    let outcome = process(paths, limits, tools, busy, &mut job, &jobs, &mut report.pruned);
    let done = match outcome {
        Ok(()) => {
            report.processed = job.original.as_deref().map(PathBuf::from);
            true
        }
        Err(Stop::GameStarted) => false,
        Err(Stop::Failed) => {
            report.failed = true;
            let tries = job.tries.unwrap_or(0) + 1;
            job.tries = Some(tries);
            tries >= 3
        }
    };

    let mut jobs = match queue::load_checked(&file) {
        Ok(jobs) => jobs,
        Err(_) => {
            report.queue_corrupt = true;
            return report;
        }
    };
    jobs.retain(|j| j.src != job.src);
    if !done {
        jobs.insert(0, job.clone());
    }
    if queue::save(&file, &jobs).is_err() {
        report.failed = true;
        return report;
    }
    if done {
        let keep = queue::referenced_files(&jobs);
        if let Ok(deleted) = retention::prune_originals(paths, &keep, limits.originals_max_gb * BYTES_PER_GB, false) {
            report.pruned.extend(deleted);
        }
    }
    report
}

/// Why process() stopped early. GameStarted is not a failure (recorder.py GameStarted).
enum Stop {
    GameStarted,
    Failed,
}

fn process(
    paths: &Paths,
    limits: &Limits,
    tools: &dyn Tools,
    busy: &dyn Fn() -> bool,
    job: &mut Job,
    queue_now: &[Job],
    pruned: &mut Vec<PathBuf>,
) -> Result<(), Stop> {
    let src = PathBuf::from(&job.src);
    if job.game_id.filter(|&g| g != 0).is_none() && !job.id_lookup_done.unwrap_or(false) {
        if let Some(ts) = job.started_ts.filter(|&t| t != 0.0) {
            job.game_id = tools.lookup_game_id(ts);
            job.id_lookup_done = Some(true);
        }
    }
    let mid = job.game_id.filter(|&g| g != 0).map(naming::match_id);
    let champ = job.champ.as_deref().filter(|c| !c.is_empty()).unwrap_or(DEFAULT_CHAMP_NAME);
    let name = match &mid {
        Some(m) => format!("{} {} ({})", job.started, champ, m),
        None => format!("{} {}", job.started, champ),
    };
    let ranked = is_ranked(job.queue);
    // Ranked originals are grouped in one folder per champion; everything else goes to Unranked.
    let folder = naming::destination(paths, job.queue, job.champ.as_deref());
    let suffix = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let dst = match job.original.as_deref().filter(|o| !o.is_empty()) {
        Some(original) => PathBuf::from(original),
        None => folder.join(format!("{}{}", name, suffix)),
    };
    fs::create_dir_all(&folder).map_err(|_| Stop::Failed)?;

    // 1. Original: cut the loading screen (stream copy, no quality loss) or just move it.
    let has_original = job.original.as_deref().map_or(false, |o| !o.is_empty());
    if src.exists() && !has_original {
        let off = job.offset.unwrap_or(0.0);
        if off > 2.0 {
            let args = ffmpeg_args(&[
                "-ss", &format!("{:.2}", off), "-i", &path_arg(&src), "-map", "0", "-c", "copy", "-movflags",
                "+faststart", &path_arg(&dst),
            ]);
            run_ffmpeg(tools, busy, args, &dst)?;
            let full = tools.duration(&src).unwrap_or(0.0);
            let cut = tools.duration(&dst).unwrap_or(0.0);
            if cut > 0.0 && cut >= full - off - 5.0 {
                fs::remove_file(&src).map_err(|_| Stop::Failed)?;
            } else {
                // something's off: keep the untrimmed file, drop the cut
                let _ = fs::remove_file(&dst);
                move_new(&src, &dst)?;
            }
        } else {
            move_new(&src, &dst)?;
        }
        job.original = Some(path_arg(&dst));
    }
    if !ranked {
        let protect = protected(queue_now, job);
        pruned.extend(retention::prune_unranked_keep(paths, &protect, limits.unranked_keep, false).map_err(|_| Stop::Failed)?);
    }

    // 2. Without review copies (Jason 2026-11-30: nothing reads them since Regimen was cut out): the sidecar with the
    //    marks goes next to the original, "<original>.json", for every game, so the review window has them.
    if !REVIEW_COPIES && dst.exists() {
        let sc = Sidecar {
            match_id: mid.clone().unwrap_or_default(),
            champion: job.champ.clone(),
            recorded: job.started.clone(),
            duration_s: tools.duration(&dst).unwrap_or(0.0).round_ties_even() as u64,
            loading_trimmed: sidecar::loading_trimmed(job),
            cut_s: sidecar::cut_fields(job).0,
            offset_s: sidecar::cut_fields(job).1,
            queue: job.queue,
            original: dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            marks: sidecar::review_marks(job),
            events: None,
        };
        sc.write(&dst.with_extension("json")).map_err(|_| Stop::Failed)?;
    }
    // 2b. Review copy (1080p30 NVENC, named by match id; was for Regimen's Games page). Off in the app, kept tested.
    if let Some(mid) = mid.as_deref() {
        if REVIEW_COPIES && is_upload(job.queue) && dst.exists() {
            fs::create_dir_all(&paths.review).map_err(|_| Stop::Failed)?;
            let final_path = paths.review.join(format!("{}.mp4", mid));
            if !final_path.exists() {
                let part = paths.review.join(format!("{}.mp4.part", mid));
                // a part left by an interrupted or killed earlier encode must not be appended to or shared with a new ffmpeg
                let _ = fs::remove_file(&part);
                run_ffmpeg(tools, busy, review_copy_args(&dst, &part), &part)?;
                let sc = Sidecar {
                    match_id: mid.to_string(),
                    champion: job.champ.clone(),
                    recorded: job.started.clone(),
                    duration_s: tools.duration(&part).unwrap_or(0.0).round_ties_even() as u64,
                    loading_trimmed: sidecar::loading_trimmed(job),
                    cut_s: sidecar::cut_fields(job).0,
                    offset_s: sidecar::cut_fields(job).1,
                    queue: job.queue,
                    original: dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    marks: sidecar::review_marks(job),
                    events: None,
                };
                sc.write(&paths.review.join(format!("{}.json", mid))).map_err(|_| Stop::Failed)?;
                move_new(&part, &final_path)?;
            }
            pruned.extend(retention::prune_review(paths, REVIEW_MAX_GB * BYTES_PER_GB, false).map_err(|_| Stop::Failed)?);
        }
    }
    Ok(())
}

/// recorder.py ffmpeg(): runs ffmpeg, and on any failure deletes the partial output. Does not start ffmpeg when a
/// game is already running.
fn run_ffmpeg(tools: &dyn Tools, busy: &dyn Fn() -> bool, args: Vec<String>, out: &Path) -> Result<(), Stop> {
    let result = if busy() {
        Err(io::Error::new(io::ErrorKind::Interrupted, "game started"))
    } else {
        tools.ffmpeg(&args)
    };
    match result {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(out);
            Err(if e.kind() == io::ErrorKind::Interrupted { Stop::GameStarted } else { Stop::Failed })
        }
    }
}

/// recorder.py Path.rename: refuses to replace an existing file (std::fs::rename would overwrite it).
fn move_new(from: &Path, to: &Path) -> Result<(), Stop> {
    if to.exists() {
        return Err(Stop::Failed);
    }
    fs::rename(from, to).map_err(|_| Stop::Failed)
}

/// Every file a queued job still needs: the queue as loaded this round plus the job itself (its original may be new).
fn protected(queue_now: &[Job], job: &Job) -> HashSet<PathBuf> {
    let mut keep = queue::referenced_files(queue_now);
    keep.extend(queue::referenced_files(std::slice::from_ref(job)));
    keep
}

fn is_ranked(queue: Option<u32>) -> bool {
    queue.map_or(false, |q| RANKED_QUEUES.contains(&q))
}

/// Review copies are off in the app (Jason 2026-11-30); the code path stays and is still exercised by the unit tests.
const REVIEW_COPIES: bool = cfg!(test);

fn is_upload(queue: Option<u32>) -> bool {
    queue.map_or(false, |q| UPLOAD_QUEUES.contains(&q))
}

/// The prefix plus `rest`, as recorder.py's ffmpeg() builds it.
fn ffmpeg_args(rest: &[&str]) -> Vec<String> {
    let mut args = owned(&FFMPEG_PREFIX);
    args.extend(owned(rest));
    args
}

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{file_at, TempDir};
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Ok,
        /// ffmpeg exits non-zero after writing a partial output.
        Fail,
        /// ffmpeg is stopped because a game started.
        GameStarts,
    }

    /// Records every ffmpeg call. Writes a 3-byte dummy output (or a partial one on failure) to the last arg.
    /// duration() looks the file name up in `durations`.
    struct FakeTools {
        calls: RefCell<Vec<Vec<String>>>,
        mode: Cell<Mode>,
        durations: HashMap<String, f64>,
        lookup: Option<u64>,
    }

    impl FakeTools {
        fn new(durations: &[(&str, f64)]) -> Self {
            FakeTools {
                calls: RefCell::new(Vec::new()),
                mode: Cell::new(Mode::Ok),
                durations: durations.iter().map(|(n, d)| (n.to_string(), *d)).collect(),
                lookup: None,
            }
        }
    }

    impl Tools for FakeTools {
        fn lookup_game_id(&self, _started_ts: f64) -> Option<u64> {
            self.lookup
        }
        fn ffmpeg(&self, args: &[String]) -> io::Result<()> {
            self.calls.borrow_mut().push(args.to_vec());
            let out = PathBuf::from(args.last().unwrap());
            match self.mode.get() {
                Mode::Ok => fs::write(&out, b"cut"),
                Mode::Fail => {
                    fs::write(&out, b"partial")?;
                    Err(io::Error::new(io::ErrorKind::Other, "boom"))
                }
                Mode::GameStarts => {
                    fs::write(&out, b"partial")?;
                    Err(io::Error::new(io::ErrorKind::Interrupted, "game started"))
                }
            }
        }

        fn duration(&self, path: &Path) -> Option<f64> {
            self.durations.get(path.file_name()?.to_str()?).copied()
        }
    }

    fn setup(root: &TempDir) -> Paths {
        let paths = Paths::under(root.path());
        fs::create_dir_all(&paths.state).unwrap();
        paths
    }

    /// A replay file in the state folder (not scanned by pruning), with the given mtime.
    fn replay(paths: &Paths, name: &str, mtime: u64) -> PathBuf {
        let p = paths.state.join("Videos").join(name);
        file_at(&p, 10, mtime);
        p
    }

    fn job(src: &Path, game_id: Option<u64>, queue: Option<u32>, champ: Option<&str>, offset: Option<f64>) -> Job {
        Job {
            src: path_arg(src),
            game_id,
            queue,
            champ: champ.map(String::from),
            offset,
            started: "2026-11-26 21-17".into(),
            started_ts: None,
            marks: vec![],
            cut_s: None,
            original: None,
            tries: None,
            id_lookup_done: None,
            extra: Default::default(),
        }
    }

    fn no_game() -> bool {
        false
    }

    fn queue_of(paths: &Paths) -> Vec<Job> {
        queue::load(&paths.queue_file())
    }

    #[test]
    fn missing_game_id_is_looked_up_once() {
        let root = TempDir::new("pg-lookup");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 1.mp4", 1000);
        let mut j = job(&src, None, Some(420), Some("Rengar"), None);
        j.started_ts = Some(1795735020.5);
        queue::save(&paths.queue_file(), &[j]).unwrap();
        let mut tools = FakeTools::new(&[("NA1_42.mp4.part", 1700.0)]);
        tools.lookup = Some(42);

        let report = run_round(&paths, &tools, &no_game);

        let dst = paths.originals.join("Rengar").join("2026-11-26 21-17 Rengar (NA1_42).mp4");
        assert_eq!(report.processed, Some(dst.clone()));
        assert!(dst.exists() && paths.review.join("NA1_42.mp4").exists());
    }

    #[test]
    fn ranked_job_makes_review_copy_and_sidecar() {
        let root = TempDir::new("pg-ranked");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 1.mp4", 1000);
        let mut j = job(&src, Some(4000001310), Some(420), Some("Rengar"), None);
        j.marks = vec![61.0, 120.25];
        queue::save(&paths.queue_file(), &[j]).unwrap();
        let tools = FakeTools::new(&[("NA1_4000001310.mp4.part", 1702.4)]);

        let report = run_round(&paths, &tools, &no_game);

        let dst = paths.originals.join("Rengar").join("2026-11-26 21-17 Rengar (NA1_4000001310).mp4");
        let part = paths.review.join("NA1_4000001310.mp4.part");
        assert_eq!(report.processed, Some(dst.clone()));
        assert!(!report.failed && !report.queue_corrupt && report.pruned.is_empty());
        assert!(dst.exists() && !src.exists());
        assert!(queue_of(&paths).is_empty());

        let mut expected: Vec<String> = owned(&["-y", "-hide_banner", "-loglevel", "error", "-hwaccel", "cuda", "-i"]);
        expected.push(path_arg(&dst));
        expected.extend(
            "-map 0:v:0 -map 0:a:0? -vf scale=-2:1080,fps=30 -c:v h264_nvenc -preset p5 -rc vbr -cq 30 -b:v 0 -maxrate 6M -bufsize 12M -c:a aac -b:a 128k -ac 2 -movflags +faststart -f mp4"
                .split(' ')
                .map(String::from),
        );
        expected.push(path_arg(&part));
        assert_eq!(*tools.calls.borrow(), vec![expected]);

        let sidecar_text = fs::read_to_string(paths.review.join("NA1_4000001310.json")).unwrap();
        let expected_text = [
            "{",
            " \"match_id\": \"NA1_4000001310\",",
            " \"champion\": \"Rengar\",",
            " \"recorded\": \"2026-11-26 21-17\",",
            " \"duration_s\": 1702,",
            " \"loading_trimmed\": false,",
            " \"queue\": 420,",
            " \"original\": \"2026-11-26 21-17 Rengar (NA1_4000001310).mp4\",",
            " \"marks\": [",
            "  {",
            "   \"t\": 61.0,",
            "   \"game_s\": 61.0",
            "  },",
            "  {",
            "   \"t\": 120.2,",
            "   \"game_s\": 120.25",
            "  }",
            " ]",
            "}",
        ]
        .join("\r\n");
        assert_eq!(sidecar_text, expected_text);

        assert!(paths.review.join("NA1_4000001310.mp4").exists());
        assert!(!part.exists());
    }

    /// Fails the test if the review .part still exists when ffmpeg is started.
    struct NoStalePart(PathBuf);
    impl Tools for NoStalePart {
        fn ffmpeg(&self, args: &[String]) -> io::Result<()> {
            assert!(!self.0.exists(), "a stale review .part was left in place");
            fs::write(args.last().unwrap(), b"cut")
        }
        fn duration(&self, _path: &Path) -> Option<f64> {
            Some(10.0)
        }
    }

    #[test]
    fn a_stale_review_part_is_deleted_before_a_new_encode() {
        let root = TempDir::new("pg-stale");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 1.mp4", 1000);
        queue::save(&paths.queue_file(), &[job(&src, Some(77), Some(420), Some("Rengar"), None)]).unwrap();
        fs::create_dir_all(&paths.review).unwrap();
        let part = paths.review.join("NA1_77.mp4.part");
        fs::write(&part, b"left by a killed ffmpeg").unwrap();
        let report = run_round(&paths, &NoStalePart(part), &no_game);
        assert!(!report.failed, "{report:?}");
        assert!(paths.review.join("NA1_77.mp4").exists());
    }

    #[test]
    fn review_copy_args_matches_recorder_py() {
        let args = review_copy_args(Path::new("o.mp4"), Path::new("r.mp4.part"));
        assert_eq!(args.len(), 4 + 3 + 1 + 30 + 1);
        assert_eq!(&args[..4], &owned(&["-y", "-hide_banner", "-loglevel", "error"])[..]);
        assert_eq!(args.last().map(String::as_str), Some("r.mp4.part"));
        assert!(args.contains(&"h264_nvenc".to_string()));
    }

    #[test]
    fn unranked_job_moves_to_unranked_without_review() {
        let root = TempDir::new("pg-unranked");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 2.mp4", 2000);
        let mut j = job(&src, None, Some(450), Some("Talon"), None);
        j.started = "2026-11-27 20-02".into();
        queue::save(&paths.queue_file(), &[j]).unwrap();
        let tools = FakeTools::new(&[]);

        let report = run_round(&paths, &tools, &no_game);

        let dst = paths.unranked().join("2026-11-27 20-02 Talon.mp4");
        assert_eq!(report.processed, Some(dst.clone()));
        assert!(dst.exists() && !src.exists());
        assert!(tools.calls.borrow().is_empty());
        assert!(!paths.review.exists());
        assert!(paths.kept().is_dir());
        let help = fs::read_to_string(paths.unranked().join("HOW TO KEEP A VIDEO.txt")).unwrap();
        assert!(help.starts_with("Unranked games (ARAM, normals, Arena, ...) land here.") && help.contains("\r\n"));
        assert!(queue_of(&paths).is_empty());
    }

    #[test]
    fn trim_cuts_loading_screen_and_drops_source() {
        let root = TempDir::new("pg-trim");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 3.mp4", 3000);
        queue::save(&paths.queue_file(), &[job(&src, None, Some(450), Some("Talon"), Some(10.0))]).unwrap();
        let tools = FakeTools::new(&[("Replay 3.mp4", 100.0), ("2026-11-26 21-17 Talon.mp4", 90.0)]);

        let report = run_round(&paths, &tools, &no_game);

        let dst = paths.unranked().join("2026-11-26 21-17 Talon.mp4");
        assert_eq!(report.processed, Some(dst.clone()));
        assert!(!src.exists());
        let mut expected = owned(&["-y", "-hide_banner", "-loglevel", "error", "-ss", "10.00", "-i"]);
        expected.push(path_arg(&src));
        expected.extend(owned(&["-map", "0", "-c", "copy", "-movflags", "+faststart"]));
        expected.push(path_arg(&dst));
        assert_eq!(*tools.calls.borrow(), vec![expected]);
    }

    #[test]
    fn failed_trim_check_keeps_untrimmed_original() {
        let root = TempDir::new("pg-trim-check");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 4.mp4", 3000);
        queue::save(&paths.queue_file(), &[job(&src, None, Some(450), Some("Talon"), Some(10.0))]).unwrap();
        // 50 s cut from a 100 s source with a 10 s offset: shorter than 100 - 10 - 5, so the cut is dropped.
        let tools = FakeTools::new(&[("Replay 4.mp4", 100.0), ("2026-11-26 21-17 Talon.mp4", 50.0)]);

        run_round(&paths, &tools, &no_game);

        let dst = paths.unranked().join("2026-11-26 21-17 Talon.mp4");
        assert!(!src.exists());
        assert_eq!(fs::metadata(&dst).unwrap().len(), 10, "the untrimmed source (10 bytes) must be kept");
    }

    #[test]
    fn ffmpeg_failure_counts_tries_and_drops_after_three() {
        let root = TempDir::new("pg-retry");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 5.mp4", 5000);
        queue::save(&paths.queue_file(), &[job(&src, Some(4000001310), Some(420), Some("Rengar"), None)]).unwrap();
        let tools = FakeTools::new(&[]);
        tools.mode.set(Mode::Fail);
        let dst = paths.originals.join("Rengar").join("2026-11-26 21-17 Rengar (NA1_4000001310).mp4");
        let part = paths.review.join("NA1_4000001310.mp4.part");

        let first = run_round(&paths, &tools, &no_game);
        assert!(first.failed && first.processed.is_none());
        let kept = queue_of(&paths);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].tries, Some(1));
        assert_eq!(kept[0].original.as_deref(), Some(path_arg(&dst).as_str()), "progress field kept for the retry");
        assert!(dst.exists() && !src.exists());
        assert!(!part.exists(), "partial review copy deleted");

        let second = run_round(&paths, &tools, &no_game);
        assert!(second.failed);
        assert_eq!(queue_of(&paths)[0].tries, Some(2));

        let third = run_round(&paths, &tools, &no_game);
        assert!(third.failed && third.processed.is_none());
        assert!(queue_of(&paths).is_empty(), "dropped after 3 tries");
        assert_eq!(tools.calls.borrow().len(), 3, "original is not moved again on retry");
    }

    #[test]
    fn game_starting_mid_round_keeps_job_without_a_try() {
        let root = TempDir::new("pg-gamestart");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 6.mp4", 6000);
        queue::save(&paths.queue_file(), &[job(&src, Some(4000001310), Some(420), Some("Rengar"), None)]).unwrap();
        let tools = FakeTools::new(&[]);
        tools.mode.set(Mode::GameStarts);

        let report = run_round(&paths, &tools, &no_game);

        assert!(!report.failed && report.processed.is_none());
        let kept = queue_of(&paths);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].tries, None);
        assert!(kept[0].original.is_some(), "the move before the review copy is kept as progress");
        assert!(!paths.review.join("NA1_4000001310.mp4.part").exists());
    }

    #[test]
    fn busy_game_leaves_queue_and_files_untouched() {
        let root = TempDir::new("pg-busy");
        let paths = setup(&root);
        let src = replay(&paths, "Replay 7.mp4", 7000);
        queue::save(&paths.queue_file(), &[job(&src, Some(4000001310), Some(420), Some("Rengar"), None)]).unwrap();
        let before = fs::read(paths.queue_file()).unwrap();
        let tools = FakeTools::new(&[]);

        let report = run_round(&paths, &tools, &|| true);

        assert_eq!(report, RoundReport::default());
        assert_eq!(fs::read(paths.queue_file()).unwrap(), before);
        assert!(src.exists());
        assert!(tools.calls.borrow().is_empty());
    }

    #[test]
    fn corrupt_queue_is_backed_up_and_nothing_is_pruned() {
        let root = TempDir::new("pg-corrupt");
        let paths = setup(&root);
        for (i, name) in ["a", "b", "c", "d"].iter().enumerate() {
            file_at(&paths.unranked().join(format!("{}.mp4", name)), 10, 100 + i as u64);
        }
        fs::write(paths.queue_file(), "{not json").unwrap();
        let tools = FakeTools::new(&[]);

        let report = run_round(&paths, &tools, &no_game);

        assert!(report.queue_corrupt && !report.failed && report.processed.is_none());
        assert!(report.pruned.is_empty());
        assert!(tools.calls.borrow().is_empty());
        assert_eq!(fs::read_to_string(paths.queue_file()).unwrap(), "{not json");
        let backups: Vec<_> = fs::read_dir(&paths.state)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("queue.json.corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(paths.state.join(&backups[0])).unwrap(), "{not json");
        for name in ["a", "b", "c", "d"] {
            assert!(paths.unranked().join(format!("{}.mp4", name)).exists());
        }
    }

    #[test]
    fn prune_skips_files_a_queued_job_references() {
        let root = TempDir::new("pg-prune");
        let paths = setup(&root);
        let unranked = paths.unranked();
        file_at(&unranked.join("A.mp4"), 10, 100); // oldest, still needed by the second job
        file_at(&unranked.join("B.mp4"), 10, 200);
        file_at(&unranked.join("C.mp4"), 10, 300);
        file_at(&unranked.join("D.mp4"), 10, 400);
        let src = replay(&paths, "Replay 8.mp4", 500);
        let mut second = job(&unranked.join("A.mp4"), None, Some(450), Some("Talon"), None);
        second.started = "2026-11-25 10-00".into();
        queue::save(&paths.queue_file(), &[job(&src, None, Some(450), Some("Talon"), None), second]).unwrap();
        let tools = FakeTools::new(&[]);

        let report = run_round(&paths, &tools, &no_game);

        assert_eq!(report.pruned, vec![unranked.join("B.mp4")]);
        assert!(unranked.join("A.mp4").exists(), "queued job's file must survive");
        assert!(!unranked.join("B.mp4").exists());
        for name in ["C.mp4", "D.mp4"] {
            assert!(unranked.join(name).exists());
        }
        assert_eq!(queue_of(&paths).len(), 1);
    }
}
