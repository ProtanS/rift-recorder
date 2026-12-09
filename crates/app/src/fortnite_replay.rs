//! Kills and knocks from Fortnite's own replay file, placed on the recording's clock. No Windows dependency.
//!
//! The recorder cannot see eliminations in FortniteGame.log, but with "Record Replays" on, Fortnite writes a `.replay`
//! per match into `%LOCALAPPDATA%\FortniteGame\Saved\Demos` (rift_fnreplay reads its small event chunks). The two are
//! tied together by one line of the log, `LogDemo: UReplaySubsystem::RecordReplay: Starting recording ...`, which is the
//! replay's t=0 (+ ~20 ms): its UTC stamp is known exactly, and the file name carries the same moment as LOCAL time.
//! The video's own t=0 is the recording's tick 0 (`Job.started_ts`, unix seconds), so
//! `video time = (RecordReplay UTC + 0.02 - tick 0) + replay seconds`.
use rift_core::postgame::FnReplay;
use rift_core::sidecar::ReplayFacts;
use rift_fnreplay::{Elim, Kind, ReplayInfo};
use rift_league::fortnite::{civil_to_unix, is_match_map, line_unix};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// A replay file written to within this many seconds may still be growing: wait.
pub const SETTLE_S: f64 = 5.0;
/// An unreadable replay younger than this may be unfinished (the event chunks are written at the end): wait.
pub const UNREADABLE_WAIT_S: f64 = 120.0;
/// The replay file is created when the match starts: one that is missing after the match ended is a path problem.
pub const NO_FILE_WAIT_S: f64 = 60.0;
/// The finished video is older than this and still no readable replay: give up.
pub const GIVE_UP_S: f64 = 900.0;
/// Replay t=0 lies this far after the RecordReplay log line (measured 13-25 ms on 8 real replays).
const T0_AFTER_LINE_S: f64 = 0.02;
const NO_REPLAY_HINT: &str = "the log has no replay start for this match (Replays are off in Fortnite: Settings > Game > Replays)";

#[derive(Debug, Clone)]
pub struct Where {
    pub log: PathBuf,
    pub demos: PathBuf,
}

impl Where {
    /// `%LOCALAPPDATA%\FortniteGame\Saved\Demos` unless env RIFT_FORTNITE_DEMOS says otherwise.
    pub fn demos_dir(log: &Path) -> PathBuf {
        if let Some(d) = std::env::var_os("RIFT_FORTNITE_DEMOS") {
            return PathBuf::from(d);
        }
        // <...>\Saved\Logs\FortniteGame.log -> <...>\Saved\Demos
        log.parent().and_then(|l| l.parent()).map(|s| s.join("Demos")).unwrap_or_else(|| PathBuf::from("Demos"))
    }
}

/// What one pass over the log yields.
#[derive(Debug, Default, PartialEq)]
pub struct LogFacts {
    pub account: Option<String>,
    /// local time minus UTC, seconds (from the header line's local clock against the first UTC stamp), in 15 min steps
    pub offset_s: Option<i64>,
    pub matches: Vec<f64>,
    pub replays: Vec<f64>,
    /// the first UTC stamp in the file (a log from a later launch starts after the recording did)
    pub first_utc: Option<f64>,
}

/// One streaming pass (the log can be 40 MB): the account id, the local-time offset, match starts, replay starts.
pub fn scan_log(path: &Path) -> std::io::Result<LogFacts> {
    let mut r = BufReader::new(std::fs::File::open(path)?);
    let mut f = LogFacts::default();
    let mut header_local: Option<f64> = None;
    let mut buf = Vec::new();
    let mut first = true;
    loop {
        buf.clear();
        if r.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches(['\r', '\n']).trim_start_matches('\u{feff}');
        if first {
            first = false;
            header_local = header_local_secs(line);
            if header_local.is_some() {
                continue;
            }
        }
        if !line.starts_with('[') {
            continue;
        }
        if f.account.is_none() && line.contains("process_user_login") && line.contains("UserId=[") {
            f.account = rift_fnreplay::account_id_from_log(line);
        }
        let Some(u) = line_unix(line) else { continue };
        f.first_utc.get_or_insert(u);
        if f.offset_s.is_none() {
            if let Some(h) = header_local {
                f.offset_s = Some((((h - u) / 900.0).round() as i64) * 900);
            }
        }
        if let Some(i) = line.find("LogLoad: LoadMap: ") {
            if is_match_map(&line[i + 18..]) {
                f.matches.push(u);
            }
        } else if line.contains("UReplaySubsystem::RecordReplay: Starting recording") {
            f.replays.push(u);
        }
    }
    Ok(f)
}

/// `Log file open, 12/07/26 20:49:20` -> the local clock as if it were UTC.
fn header_local_secs(line: &str) -> Option<f64> {
    let t = line.strip_prefix("Log file open, ")?;
    let (d, tm) = t.split_once(' ')?;
    let mut dp = d.split('/').map(|x| x.parse::<i64>().ok());
    let (mo, da, yy) = (dp.next()??, dp.next()??, dp.next()??);
    let mut tp = tm.trim().split(':').map(|x| x.parse::<i64>().ok());
    let (h, mi, s) = (tp.next()??, tp.next()??, tp.next()??);
    Some(civil_to_unix(2000 + yy, mo, da, h, mi, s))
}

/// The RecordReplay line of the match that holds a recording which began at `rec_start` (unix seconds): the first one
/// after the latest match start at or before the recording's start (a recording that begins mid-match also finds it).
pub fn replay_anchor(f: &LogFacts, rec_start: f64) -> Option<f64> {
    let m = f.matches.iter().copied().filter(|&m| m <= rec_start + 5.0).last();
    match m {
        Some(m) => {
            let next = f.matches.iter().copied().find(|&n| n > m).unwrap_or(f64::MAX);
            f.replays.iter().copied().find(|&r| r >= m - 0.5 && r < next)
        }
        None => f.replays.iter().copied().filter(|&r| r <= rec_start + 120.0 && r >= rec_start - 3600.0).last(),
    }
}

/// "UnsavedReplay-2026.12.07-20.57.50.replay" -> the local clock as if it were UTC.
fn name_local_secs(name: &str) -> Option<f64> {
    let stem = name.strip_suffix(".replay")?;
    let t = stem.rsplit_once('-')?.0.rsplit_once('-')?;
    let (date, time) = (t.1, stem.rsplit_once('-')?.1);
    let d: Vec<i64> = date.split('.').filter_map(|x| x.parse().ok()).collect();
    let tm: Vec<i64> = time.split('.').filter_map(|x| x.parse().ok()).collect();
    if d.len() != 3 || tm.len() != 3 {
        return None;
    }
    Some(civil_to_unix(d[0], d[1], d[2], tm[0], tm[1], tm[2]))
}

/// The replay file that was started at UTC `anchor`: its name's local time minus the offset, within 2 s.
pub fn find_replay(demos: &Path, anchor: f64, offset_s: i64) -> Option<PathBuf> {
    let mut best: Option<(f64, PathBuf)> = None;
    for e in std::fs::read_dir(demos).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(n) = name_local_secs(&name) else { continue };
        let diff = (n - offset_s as f64 - anchor).abs();
        if diff <= 2.0 && best.as_ref().map_or(true, |(d, _)| diff < *d) {
            best = Some((diff, e.path()));
        }
    }
    best.map(|(_, p)| p)
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Kill => "kill",
        Kind::Knock => "knock",
        Kind::Death => "death",
        Kind::Knocked => "knocked",
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The replay's events on the video's clock; events before the video began are dropped.
pub fn map_events(info: &ReplayInfo, anchor: f64, rec_start: f64) -> Vec<Value> {
    let shift = anchor + T0_AFTER_LINE_S - rec_start;
    let mut out = Vec::new();
    for e in &info.events {
        let Elim { t_s, kind, weapon, credited } = e;
        let t = shift + t_s;
        if t < -0.5 {
            continue;
        }
        let mut v = json!({"t": round1(t.max(0.0)), "kind": kind_name(*kind)});
        if let Some(w) = weapon.as_deref().filter(|w| !w.is_empty()) {
            v["weapon"] = json!(w);
        }
        if *credited {
            v["credited"] = json!(true);
        }
        out.push(v);
    }
    out
}

/// What ties one recording to its replay file; found once per job, then kept in `Cache`.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub anchor: f64,
    pub account: String,
    pub offset_s: i64,
}

pub type Cache = std::sync::Mutex<std::collections::HashMap<String, Resolved>>;

/// From the job's own note (taken while the match ran: no log read at all), else from one pass over the log (a recorder that
/// started mid-session, or a job from an older version).
pub fn resolve(w: &Where, rec_start: f64, job: Option<&rift_core::queue::FnAnchor>) -> Result<Resolved, String> {
    if let Some(a) = job {
        if let Some(account) = &a.account {
            return Ok(Resolved { anchor: a.replay_utc, account: account.clone(), offset_s: a.offset_s });
        }
    }
    let facts = scan_log(&w.log).map_err(|e| format!("can't read {}: {e}", w.log.display()))?;
    // the log of a later launch has replaced the one of this match
    if facts.first_utc.map_or(false, |f| f > rec_start + 5.0) {
        return Err("the game log was replaced by a newer launch of Fortnite before the replay could be matched".into());
    }
    let anchor = match job.map(|a| a.replay_utc).or_else(|| replay_anchor(&facts, rec_start)) {
        Some(a) => a,
        None => return Err(NO_REPLAY_HINT.into()),
    };
    let account = facts.account.clone().ok_or("no account id in the Fortnite log")?;
    Ok(Resolved { anchor, account, offset_s: job.map(|a| a.offset_s).or(facts.offset_s).unwrap_or(0) })
}

/// Everything: the answer for one finished recording. `now` and `file_age` are injected for tests; `read` reads a replay.
/// `video_age_s` = how long ago the recording ended: nothing waits longer than `GIVE_UP_S` after that, whatever the branch.
pub fn lookup_with(
    w: &Where,
    rec_start: Option<f64>,
    job: Option<&rift_core::queue::FnAnchor>,
    cache: &Cache,
    key: &str,
    video_age_s: f64,
    read: &dyn Fn(&Path, &str) -> Result<ReplayInfo, String>,
    file_age: &dyn Fn(&Path) -> Option<f64>,
) -> FnReplay {
    let wait_if = |young: bool, why: String| if young && video_age_s < GIVE_UP_S { FnReplay::Wait(why) } else { FnReplay::Absent(why) };
    let Some(rec_start) = rec_start else { return FnReplay::Absent("this recording has no start time (made by an older version)".into()) };
    let cached = cache.lock().unwrap_or_else(|e| e.into_inner()).get(key).cloned();
    let r = match cached {
        Some(r) => r,
        None => match resolve(w, rec_start, job) {
            Ok(r) => {
                cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), r.clone());
                r
            }
            Err(why) => return FnReplay::Absent(why),
        },
    };
    let Some(file) = find_replay(&w.demos, r.anchor, r.offset_s) else {
        return wait_if(video_age_s < NO_FILE_WAIT_S, format!("no replay file for that match in {}", w.demos.display()));
    };
    let age = file_age(&file).unwrap_or(f64::MAX);
    if age < SETTLE_S {
        return wait_if(true, "the replay is still being written".into());
    }
    match read(&file, &r.account) {
        Ok(info) => FnReplay::Found(ReplayFacts { events: map_events(&info, r.anchor, rec_start), elims: info.credited_elims, placement: info.placement }),
        Err(e) => wait_if(age < UNREADABLE_WAIT_S, format!("couldn't read the replay {}: {e}", file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())),
    }
}

/// The real thing. `cache` keeps what was found between retries of a waiting job (`key` = the job's file).
pub fn lookup(w: &Where, job: &rift_core::queue::Job, video_age_s: f64, cache: &Cache) -> FnReplay {
    lookup_with(
        w,
        job.started_ts,
        job.fn_anchor.as_ref(),
        cache,
        &job.src,
        video_age_s,
        &|p, me| rift_fnreplay::read_replay(p, Some(me)).map_err(|e| format!("{e:?}")),
        &|p| std::fs::metadata(p).ok()?.modified().ok().and_then(|m| m.elapsed().ok()).map(|d| d.as_secs_f64()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn dir(n: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rift-fnrep-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Demos")).unwrap();
        d
    }

    /// A log of two matches (local = UTC-5): replay lines 15 s after the match starts.
    fn log(d: &Path, replays_on: bool) -> PathBuf {
        let p = d.join("FortniteGame.log");
        let mut f = std::fs::File::create(&p).unwrap();
        writeln!(f, "\u{feff}Log file open, 12/07/26 20:49:20").unwrap();
        writeln!(f, "[2026.12.08-01.49.21:000][  0]LogConfig: x").unwrap();
        writeln!(f, "[2026.12.08-01.49.41:836][628]LogOnlineAccount: Display: [OnlineAccount:index=2][process_user_login] Successfully logged in user. UserId=[{ID}] DisplayName=[x]").unwrap();
        for (m, r) in [("01.57.35:415", "01.57.50:703"), ("02.08.50:864", "02.08.59:901")] {
            writeln!(f, "[2026.12.08-{m}][133]LogLoad: LoadMap: 1.2.3.4:9000/Vega_Map/Maps/Vega_Terrain?x?game=/Game/Athena/Athena_GameMode.Athena_GameMode_C").unwrap();
            if replays_on {
                writeln!(f, "[2026.12.08-{r}][503]LogDemo: UReplaySubsystem::RecordReplay: Starting recording with demo driver.  Name:  FriendlyName: Unsaved Replay").unwrap();
            }
        }
        p
    }

    fn info(events: Vec<Elim>) -> ReplayInfo {
        ReplayInfo { started_utc_ms: None, length_s: 600.0, events, stats_elims: Some(1), credited_elims: 1, placement: Some(7), version: "v".into() }
    }

    fn elim(t: f64, kind: Kind, credited: bool) -> Elim {
        Elim { t_s: t, kind, weapon: Some("AR".into()), credited }
    }

    // match 1: log says RecordReplay at 01:57:50.703 UTC; the recording's tick 0 was 01:57:36.0 UTC
    const REC_START: f64 = 1_796_695_056.0; // 2026-12-08 01:57:36 UTC
    const ANCHOR: f64 = 1_796_695_070.703; // 01:57:50.703

    #[test]
    fn the_log_gives_account_offset_matches_and_replay_starts() {
        let d = dir("scan");
        let f = scan_log(&log(&d, true)).unwrap();
        assert_eq!(f.account.as_deref(), Some(ID));
        assert_eq!(f.offset_s, Some(-18000));
        assert_eq!((f.matches.len(), f.replays.len()), (2, 2));
        assert!((f.replays[0] - ANCHOR).abs() < 1e-6, "{}", f.replays[0]);
        assert_eq!(replay_anchor(&f, REC_START), Some(f.replays[0]));
        // the recording of match 2, begun 1 s after its LoadMap, finds match 2's line, not match 1's
        assert_eq!(replay_anchor(&f, f.matches[1] + 1.0), Some(f.replays[1]));
        // recorder started mid-match 2: still match 2's line
        assert_eq!(replay_anchor(&f, f.replays[1] + 120.0), Some(f.replays[1]));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_file_is_found_by_its_local_time_name() {
        let d = dir("find");
        std::fs::write(d.join("Demos").join("UnsavedReplay-2026.12.07-20.57.50.replay"), b"x").unwrap();
        std::fs::write(d.join("Demos").join("UnsavedReplay-2026.12.07-21.08.59.replay"), b"x").unwrap();
        std::fs::write(d.join("Demos").join("notes.txt"), b"x").unwrap();
        assert!(find_replay(&d.join("Demos"), ANCHOR, -18000).unwrap().ends_with("UnsavedReplay-2026.12.07-20.57.50.replay"));
        assert!(find_replay(&d.join("Demos"), ANCHOR + 30.0, -18000).is_none());
        assert!(find_replay(&d.join("Demos"), ANCHOR, 0).is_none(), "the wrong offset finds nothing");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn events_land_on_the_videos_clock_and_early_ones_are_dropped() {
        // replay t=0 is 14.723 s after the video's tick 0
        let i = info(vec![elim(-30.0, Kind::Knock, false), elim(10.0, Kind::Kill, true), elim(100.0, Kind::Death, false)]);
        let ev = map_events(&i, ANCHOR, REC_START);
        assert_eq!(ev.len(), 2, "the event before the video began is dropped");
        assert_eq!(ev[0], json!({"t": 24.7, "kind": "kill", "weapon": "AR", "credited": true}));
        assert_eq!(ev[1], json!({"t": 114.7, "kind": "death", "weapon": "AR"}));
    }

    fn run(d: &Path, rec: Option<f64>, video_age: f64, file_age: f64, read: &dyn Fn(&Path, &str) -> Result<ReplayInfo, String>) -> FnReplay {
        let w = Where { log: d.join("FortniteGame.log"), demos: d.join("Demos") };
        lookup_with(&w, rec, None, &Cache::default(), "k", video_age, read, &|_| Some(file_age))
    }

    #[test]
    fn found_waiting_and_absent() {
        let d = dir("lookup");
        log(&d, true);
        let name = "UnsavedReplay-2026.12.07-20.57.50.replay";
        let ok = |_: &Path, me: &str| {
            assert_eq!(me, ID);
            Ok(info(vec![elim(10.0, Kind::Kill, true)]))
        };
        // no file yet: wait (the match just ended), give up once the video is old
        assert!(matches!(run(&d, Some(REC_START), 30.0, 99.0, &ok), FnReplay::Wait(_)));
        assert!(matches!(run(&d, Some(REC_START), 3000.0, 99.0, &ok), FnReplay::Absent(_)));
        std::fs::write(d.join("Demos").join(name), b"x").unwrap();
        // still being written
        assert!(matches!(run(&d, Some(REC_START), 30.0, 1.0, &ok), FnReplay::Wait(_)));
        // done
        match run(&d, Some(REC_START), 30.0, 60.0, &ok) {
            FnReplay::Found(f) => assert_eq!((f.elims, f.placement, f.events.len()), (1, Some(7), 1)),
            other => panic!("{other:?}"),
        }
        // unreadable: wait while young, absent once old
        let bad = |_: &Path, _: &str| Err("bad chunk".to_string());
        assert!(matches!(run(&d, Some(REC_START), 30.0, 60.0, &bad), FnReplay::Wait(_)));
        assert!(matches!(run(&d, Some(REC_START), 30.0, 600.0, &bad), FnReplay::Absent(_)));
        // no start time on the job (old version)
        assert!(matches!(run(&d, None, 30.0, 60.0, &ok), FnReplay::Absent(_)));
        // Replays off in Fortnite: the log has no RecordReplay line at all
        let d2 = dir("off");
        log(&d2, false);
        match run(&d2, Some(REC_START), 30.0, 60.0, &ok) {
            FnReplay::Absent(why) => assert!(why.contains("Replays")),
            other => panic!("{other:?}"),
        }
        // no log
        let d3 = dir("nolog");
        assert!(matches!(run(&d3, Some(REC_START), 30.0, 60.0, &ok), FnReplay::Absent(_)));
        for x in [d, d2, d3] {
            let _ = std::fs::remove_dir_all(x);
        }
    }

    #[test]
    fn the_jobs_own_anchor_needs_no_log_and_waits_are_capped_and_cached() {
        let d = dir("anchor");
        // NO log file at all (Fortnite was restarted: a new launch replaced it) - the job's own note is enough
        let w = Where { log: d.join("FortniteGame.log"), demos: d.join("Demos") };
        let anchor = rift_core::queue::FnAnchor { replay_utc: ANCHOR, account: Some(ID.into()), offset_s: -18000 };
        let ok = |_: &Path, me: &str| {
            assert_eq!(me, ID);
            Ok(info(vec![elim(10.0, Kind::Kill, true)]))
        };
        let cache = Cache::default();
        let go = |video_age: f64, file_age: f64| lookup_with(&w, Some(REC_START), Some(&anchor), &cache, "job", video_age, &ok, &|_| Some(file_age));
        assert!(matches!(go(30.0, 99.0), FnReplay::Wait(_)), "no file yet, the match just ended");
        std::fs::write(d.join("Demos").join("UnsavedReplay-2026.12.07-20.57.50.replay"), b"x").unwrap();
        assert_eq!(cache.lock().unwrap().len(), 1, "resolved once, kept");
        // still being written: wait, but never past the cap
        assert!(matches!(go(30.0, 1.0), FnReplay::Wait(_)));
        assert!(matches!(go(GIVE_UP_S + 1.0, 1.0), FnReplay::Absent(_)), "the cap holds for the still-writing branch too");
        assert!(matches!(go(30.0, 60.0), FnReplay::Found(_)));
        // no anchor in the job and the log is a later launch's: said so (not "replays are off")
        let d2 = dir("later");
        log(&d2, true);
        let w2 = Where { log: d2.join("FortniteGame.log"), demos: d2.join("Demos") };
        match lookup_with(&w2, Some(REC_START - 3600.0), None, &Cache::default(), "j", 30.0, &ok, &|_| Some(60.0)) {
            FnReplay::Absent(why) => assert!(why.contains("newer launch") && !why.contains("Replays"), "{why}"),
            other => panic!("{other:?}"),
        }
        for x in [d, d2] {
            let _ = std::fs::remove_dir_all(x);
        }
    }

    /// The real 12-07 log + replays (private, never committed):
    /// RIFT_FORTNITE_FULL_LOG=<log> FNREPLAY_DIR=<folder of .replay files> cargo test -p rift-app -- --ignored --nocapture
    #[test]
    #[ignore]
    fn real_log_and_replays_give_each_matchs_kills() {
        let (Some(logp), Some(demos)) = (std::env::var_os("RIFT_FORTNITE_FULL_LOG"), std::env::var_os("FNREPLAY_DIR")) else { return };
        let w = Where { log: logp.into(), demos: demos.into() };
        let facts = scan_log(&w.log).unwrap();
        println!("account found: {}, offset {:?}, {} matches, {} replay lines", facts.account.is_some(), facts.offset_s, facts.matches.len(), facts.replays.len());
        let mut elims = Vec::new();
        for (i, m) in facts.matches.iter().enumerate() {
            let rec_start = m + 1.0; // the recorder starts about a second after the LoadMap line
            let now = rec_start + 100_000.0;
            let r = lookup_with(&w, Some(rec_start), None, &Cache::default(), "k", 10.0, &|p, me| rift_fnreplay::read_replay(p, Some(me)).map_err(|e| format!("{e:?}")), &|_| Some(1000.0));
            let _ = now;
            match r {
                FnReplay::Found(f) => {
                    let first_kill = f.events.iter().find(|e| e["kind"] == "kill").map(|e| e["t"].as_f64().unwrap());
                    let kinds = |k: &str| f.events.iter().filter(|e| e["kind"] == k).count();
                    println!("match {}: elims {} placement {:?} kills {} knocks {} deaths {} knocked {} first kill at video {:?} s", i + 1, f.elims, f.placement, kinds("kill"), kinds("knock"), kinds("death"), kinds("knocked"), first_kill);
                    elims.push(f.elims);
                }
                other => panic!("match {}: {other:?}", i + 1),
            }
        }
        assert_eq!(elims, vec![2, 2, 1, 8, 2, 8, 10, 1]);
    }
}
