//! Replays the real recorder.log through the Detector (test only).
//!
//! The log gives, per game: the start line (game id, queue, pid), the clock line (offset), the GameEnd line, the
//! "stopped" line and the switch lines. The log has no session polls, gameTime samples or window events, so each
//! game's inputs are synthesised from those lines (see `inputs_for`). The test then asserts that the Detector's
//! actions match what the log says happened, for every logged game.

use crate::detector::{Action, Detector, Input, StopReason};
use crate::lcu::{GameflowPhase, Session};
use crate::live::LiveEvent;

const LOG: &str = include_str!("../../../fixtures/raw/recorder.log");
const SIDECAR: &str = include_str!("../../../fixtures/raw/sidecar-NA1_4000001310.json");

/// recorder.log timestamps are local Eastern time (the server log / game creation check: 21:17:59 EST = 02:17:59 UTC).
const EASTERN_OFFSET_S: f64 = 5.0 * 3600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// "recording game N (queue Q, pid P)"
    Recorded,
    /// "game N: recorder is switched off on Regimen, not recording"
    SwitchedOff,
    /// "game process P but client phase is X: replay/spectate, not recording"
    Replay,
}

#[derive(Debug, Clone)]
struct Logged {
    kind: Kind,
    /// The log line that opened this game (the "recording game" / "not recording" / "replay" line).
    start_ts: f64,
    pid: Option<u32>,
    game_id: Option<u64>,
    queue: Option<i64>,
    /// "game clock started X s": X and its log time.
    offset: Option<f64>,
    clock_ts: Option<f64>,
    /// "GameEnd event" log time.
    end_ts: Option<f64>,
    /// "stopped: ..." log time.
    stop_ts: Option<f64>,
    stop: Option<StopReason>,
    /// The log message for skipped games (without the timestamp and level): what the Detector must return.
    skip_text: Option<String>,
    phase: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct SwitchLine {
    ts: f64,
    on: bool,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "2026-10-07 12:38:05,502 ..." -> seconds (Unix epoch, Eastern local time turned into UTC).
fn line_ts(line: &str) -> Option<f64> {
    let b = line.as_bytes();
    if b.len() < 23 || !b[0].is_ascii_digit() {
        return None;
    }
    let n = |s: &str| s.parse::<i64>().ok();
    let y = n(&line[0..4])?;
    let mo = n(&line[5..7])?;
    let d = n(&line[8..10])?;
    let h = n(&line[11..13])?;
    let mi = n(&line[14..16])?;
    let s = n(&line[17..19])?;
    let ms = n(&line[20..23])?;
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s;
    Some(secs as f64 + ms as f64 / 1000.0 + EASTERN_OFFSET_S)
}

/// Text between `a` and `b` in `s` (both must be present).
fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)? + a.len();
    let j = i + s[i..].find(b)?;
    Some(&s[i..j])
}

fn game_id_of(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

struct Parsed {
    games: Vec<Logged>,
    switches: Vec<SwitchLine>,
    /// "league recorder started": a new Detector each time (the app restarted).
    restarts: Vec<f64>,
}

fn parse_log() -> Parsed {
    let mut games: Vec<Logged> = Vec::new();
    let mut switches = Vec::new();
    let mut restarts = Vec::new();
    let mut open: Option<Logged> = None;
    let mut mid_switch = false;
    for raw in LOG.lines() {
        let line = raw.trim_end_matches('\r');
        let Some(ts) = line_ts(line) else { continue }; // traceback lines
        // "<date> <time> LEVEL message"
        let Some((_level, msg)) = line.get(24..).and_then(|rest| rest.split_once(' ')) else { continue };
        if msg == "league recorder started" {
            restarts.push(ts);
            // The app was restarted while a game was open (the log has no "stopped" for it): stop is unknown.
            if let Some(g) = open.take() {
                games.push(g);
            }
        } else if let Some(rest) = msg.strip_prefix("recording game ") {
            assert!(open.is_none(), "a recording started before the previous one stopped: {line}");
            let id = rest.split_whitespace().next().and_then(game_id_of);
            let queue = between(rest, "(queue ", ",").and_then(|q| q.trim().parse().ok());
            let pid = between(rest, "pid ", ")").and_then(|p| p.trim().parse().ok());
            open = Some(Logged {
                kind: Kind::Recorded, start_ts: ts, pid, game_id: id, queue, offset: None, clock_ts: None,
                end_ts: None, stop_ts: None, stop: None, skip_text: None, phase: None,
            });
            mid_switch = false;
        } else if let Some(rest) = msg.strip_prefix("game clock started ") {
            let g = open.as_mut().expect("clock line outside a recording");
            // "20.1s into the recording"
            g.offset = rest.split('s').next().and_then(|x| x.trim().parse().ok());
            g.clock_ts = Some(ts);
        } else if msg == "GameEnd event" {
            open.as_mut().expect("GameEnd outside a recording").end_ts = Some(ts);
        } else if msg.starts_with("switched off on Regimen mid-game") {
            mid_switch = true;
        } else if msg == "switched off on Regimen" {
            switches.push(SwitchLine { ts, on: false });
        } else if msg == "switched on on Regimen" {
            switches.push(SwitchLine { ts, on: true });
        } else if msg.starts_with("stopped: ") {
            let mut g = open.take().expect("stopped without a recording");
            g.stop_ts = Some(ts);
            g.stop = Some(if g.end_ts.is_some() {
                StopReason::GameEnd
            } else if mid_switch {
                StopReason::SwitchedOff
            } else {
                StopReason::ProcessExit
            });
            games.push(g);
        } else if msg.starts_with("game ") && msg.ends_with("recorder is switched off on Regimen, not recording") {
            let id = between(msg, "game ", ":").and_then(game_id_of);
            games.push(Logged {
                kind: Kind::SwitchedOff, start_ts: ts, pid: None, game_id: id, queue: None, offset: None,
                clock_ts: None, end_ts: None, stop_ts: None, stop: None, skip_text: Some(msg.to_string()), phase: None,
            });
        } else if msg.starts_with("game process ") && msg.contains("replay/spectate, not recording") {
            let rest = &msg["game process ".len()..];
            let pid = rest.split_whitespace().next().and_then(|p| p.parse().ok());
            let phase = between(msg, "client phase is ", ":").map(str::to_string);
            games.push(Logged {
                kind: Kind::Replay, start_ts: ts, pid, game_id: None, queue: None, offset: None, clock_ts: None,
                end_ts: None, stop_ts: None, stop: None, skip_text: Some(msg.to_string()), phase,
            });
        }
    }
    assert!(open.is_none(), "the log ends during a recording");
    Parsed { games, switches, restarts }
}

/// Inputs that reproduce one logged game. Times are the log's own times; game-clock values are synthetic
/// (5.0 s, then 20.0 s at the clock line), so the offset comes from the logged number.
fn inputs_for(g: &Logged, synthetic_pid: u32) -> Vec<(f64, Input)> {
    let mut v = Vec::new();
    let t0 = g.start_ts;
    let session = |phase: GameflowPhase, game_id: Option<u64>, queue: Option<i64>| {
        Input::Session(Some(Session { phase, game_id, queue_id: queue, game_mode: None }))
    };
    match g.kind {
        Kind::Recorded => {
            let pid = g.pid.expect("recorded game has a pid");
            v.push((t0 - 1.0, Input::GameWindow { pid }));
            // One non-live poll first (champ select), then the live one the log line reports.
            v.push((t0 - 0.5, session(GameflowPhase::ChampSelect, None, g.queue)));
            v.push((t0, session(GameflowPhase::InProgress, g.game_id, g.queue)));
            if let (Some(off), Some(c)) = (g.offset, g.clock_ts) {
                v.push((c - 1.0, Input::GameStats { game_time: 5.0, rec_s: off + 5.0 }));
                v.push((c, Input::GameStats { game_time: 20.0, rec_s: off + 20.0 }));
            }
            if let Some(e) = g.end_ts {
                v.push((e, Input::Events(vec![LiveEvent { id: 0, name: "GameEnd".into(), time: 0.0 }])));
            }
            if g.stop == Some(StopReason::ProcessExit) {
                v.push((g.stop_ts.unwrap() - 1.0, Input::GameWindowGone));
            }
        }
        Kind::SwitchedOff => {
            v.push((t0 - 1.0, Input::GameWindow { pid: synthetic_pid }));
            v.push((t0, session(GameflowPhase::InProgress, g.game_id, None)));
        }
        Kind::Replay => {
            let pid = g.pid.expect("replay line has a pid");
            v.push((t0 - 15.0, Input::GameWindow { pid }));
            // record(): 15 polls, one per second; the last one is at the log line.
            for i in 0..15 {
                let phase = GameflowPhase::from_name(g.phase.as_deref().unwrap_or("None"));
                v.push((t0 - 14.0 + i as f64, session(phase, None, None)));
            }
        }
    }
    v
}

/// What the log says the detector must output for this game, in order.
fn expected_actions(g: &Logged) -> Vec<Action> {
    match g.kind {
        Kind::Recorded => {
            let mut v = vec![Action::StartRecording { game_id: g.game_id, queue_id: g.queue, pid: g.pid.unwrap() }];
            if let Some(off) = g.offset {
                v.push(Action::ZeroAt { offset_s: off });
                v.push(Action::NeedChampion);
            }
            match g.stop {
                Some(StopReason::GameEnd) => {
                    v.push(Action::StopAt { t_stop: g.end_ts.unwrap() + 4.0, reason: StopReason::GameEnd })
                }
                Some(reason) => v.push(Action::StopNow { reason }),
                // App restarted during this game: nothing is logged about its end.
                None => {}
            }
            v
        }
        Kind::SwitchedOff | Kind::Replay => vec![Action::Skip { reason: g.skip_text.clone().unwrap() }],
    }
}

fn same(expected: &Action, actual: &Action) -> Result<(), String> {
    use Action::*;
    let ok = match (expected, actual) {
        (ZeroAt { offset_s: e }, ZeroAt { offset_s: a }) => (e - a).abs() <= 0.1,
        (StopAt { t_stop: e, reason: re }, StopAt { t_stop: a, reason: ra }) => (e - a).abs() < 1e-6 && re == ra,
        _ => expected == actual,
    };
    if ok { Ok(()) } else { Err(format!("expected {expected:?}, got {actual:?}")) }
}

#[derive(Debug, Clone)]
enum Step {
    Feed(Input),
    /// The app restarted: a new Detector (switch state carried over as the log implies).
    Restart,
}

/// Replays every logged game, in log order, through the Detector (one Detector per app start). Returns the games,
/// the per-game mismatch descriptions (empty = identical), and how many switch states had to be inferred.
fn replay_all() -> (Vec<Logged>, Vec<Vec<String>>, usize) {
    let Parsed { games, switches, restarts } = parse_log();
    let mut timeline: Vec<(f64, Step)> = Vec::new();
    for s in &switches {
        timeline.push((s.ts, Step::Feed(if s.on { Input::SwitchOn } else { Input::SwitchOff })));
    }
    for &t in &restarts {
        timeline.push((t, Step::Restart));
    }
    // The log does not show the switch state after a restart (`_on` is read from the off file at start). Each game's
    // own outcome shows it: a recorded game needed it on, a "switched off" skip needed it off (a replay skip does not
    // look at the switch). Where the state so far does not say so, it is fed just before the game and counted.
    enum Ev {
        Explicit(bool),
        Restart,
        Game(bool),
    }
    let mut events: Vec<(f64, Ev)> = switches.iter().map(|s| (s.ts, Ev::Explicit(s.on))).collect();
    events.extend(restarts.iter().map(|&t| (t, Ev::Restart)));
    events.extend(games.iter().filter_map(|g| match g.kind {
        Kind::Recorded => Some((g.start_ts, Ev::Game(true))),
        Kind::SwitchedOff => Some((g.start_ts, Ev::Game(false))),
        Kind::Replay => None,
    }));
    events.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let mut cur: Option<bool> = None;
    let mut inferred = 0;
    let mut extra: Vec<(f64, Step)> = Vec::new();
    for (ts, ev) in events {
        match ev {
            Ev::Explicit(on) => cur = Some(on),
            // A new Detector starts "on"; a switch that was off stays off across a restart (the off file).
            Ev::Restart => {
                if cur == Some(false) {
                    extra.push((ts + 0.001, Step::Feed(Input::SwitchOff)));
                }
            }
            Ev::Game(on) => {
                if cur != Some(on) {
                    inferred += 1;
                    extra.push((ts - 1.5, Step::Feed(if on { Input::SwitchOn } else { Input::SwitchOff })));
                    cur = Some(on);
                }
            }
        }
    }
    timeline.extend(extra);
    let mut synth = 900_000_000u32;
    for g in &games {
        let pid = if g.kind == Kind::SwitchedOff {
            synth += 1;
            synth
        } else {
            0
        };
        for (t, inp) in inputs_for(g, pid) {
            timeline.push((t, Step::Feed(inp)));
        }
    }
    // Stable sort: same-time steps keep the order they were pushed in.
    timeline.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());

    let mut det = Detector::new();
    let mut buckets: Vec<Vec<Action>> = vec![Vec::new(); games.len()];
    let mut idx: Option<usize> = None;
    for (t, step) in timeline {
        let inp = match step {
            Step::Restart => {
                det = Detector::new();
                continue;
            }
            Step::Feed(inp) => inp,
        };
        for a in det.feed(t, inp) {
            if matches!(a, Action::StartRecording { .. } | Action::Skip { .. }) {
                idx = Some(idx.map_or(0, |i| i + 1));
            }
            let i = idx.expect("an action before any game started");
            assert!(i < buckets.len(), "more games than logged: {a:?}");
            buckets[i].push(a);
        }
    }
    let mut mismatches = Vec::new();
    for (g, got) in games.iter().zip(buckets.iter()) {
        let exp = expected_actions(g);
        let mut why = Vec::new();
        if got.len() != exp.len() {
            why.push(format!("expected {} actions, got {}: {:?}", exp.len(), got.len(), got));
        }
        for (e, a) in exp.iter().zip(got.iter()) {
            if let Err(msg) = same(e, a) {
                why.push(msg);
            }
        }
        mismatches.push(why);
    }
    (games, mismatches, inferred)
}

#[test]
fn every_logged_game_replays_identically() {
    let (games, mismatches, inferred) = replay_all();
    let recorded = games.iter().filter(|g| g.kind == Kind::Recorded).count();
    let switched = games.iter().filter(|g| g.kind == Kind::SwitchedOff).count();
    let replay = games.iter().filter(|g| g.kind == Kind::Replay).count();
    let same_count = mismatches.iter().filter(|m| m.is_empty()).count();
    println!("replay: {} games ({recorded} recorded, {switched} switched-off skips, {replay} replay/spectate skip)",
        games.len());
    println!("replay: {same_count} identical, {} differ; switch state inferred for {inferred} games", games.len() - same_count);
    for (g, m) in games.iter().zip(mismatches.iter()) {
        if !m.is_empty() {
            println!("replay: DIFFERS {:?} at {:?}: {}", g.kind, g.start_ts, m.join("; "));
        }
    }
    // Sanity check of the parser against the counts in the log: 87 "recording game" lines.
    assert_eq!(recorded, 87);
    assert_eq!(switched + replay + recorded, games.len());
    assert_eq!(same_count, games.len(), "games that differ are listed above");
}

#[test]
fn sidecar_agrees_with_the_log() {
    let (games, _, _) = replay_all();
    let sc: serde_json::Value = serde_json::from_str(SIDECAR).unwrap();
    let id = sc["match_id"].as_str().unwrap().strip_prefix("NA1_").unwrap().parse::<u64>().unwrap();
    let g = games.iter().find(|g| g.game_id == Some(id)).expect("sidecar game is in the log");
    assert_eq!(g.kind, Kind::Recorded);
    assert_eq!(g.queue, Some(420));
    let off = g.offset.unwrap();
    assert!((off - 20.1).abs() < 0.05, "log offset {off}");
    // recorder.py line 536-537 writes loading_trimmed from the offset (offset > 2).
    assert_eq!(sc["loading_trimmed"].as_bool(), Some(off > 2.0));
    assert_eq!(sc["champion"].as_str(), Some("Rengar"));
}

#[test]
fn switch_off_mid_game_stops_now() {
    // Log: 2026-11-27 00:44:42 recording 4000001317, switch off at 00:45:13, stopped with no GameEnd.
    let (games, _, _) = replay_all();
    let g = games.iter().find(|g| g.game_id == Some(4000001317)).unwrap();
    assert_eq!(g.stop, Some(StopReason::SwitchedOff));
    assert_eq!(g.offset, None);
}
