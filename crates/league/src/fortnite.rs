//! Fortnite match detection from FortniteGame.log (Fortnite 44.00, checked on the 2026-12-07 log of 8 matches).
//! A pure line-by-line state machine: no I/O, no clock (the log's own UTC stamp travels with a death so the app can
//! place it in the video). The log is tailed by `fortnite_tail`.
//!
//! Lines used (brackets are UTC `[YYYY.MM.DD-HH.MM.SS:mmm][frame]`):
//! - match start: `LogLoad: LoadMap: <url>` whose url has `game=/Game/Athena/` and is not the Frontend (8 of 8 matches);
//! - match end: `LogFort: ClientSendEndBattleRoyaleMatchForPlayer_Implementation: 0|1`, or earlier a LoadMap of the
//!   Frontend (back in the lobby), a new match LoadMap, or `LogExit: Exiting.`;
//! - death: `AFortPlayerControllerAthena::FixupInvalidRespawnVisuals has been triggered. also triggering OnPlayerPawnDied`,
//!   else the ClientSendEnd value 0. Eliminations BY the player are not in the log: no kill marks.

/// Seconds the recording runs on after the match-end line (the end screen, the replay of the last moments).
pub const END_TAIL_S: f64 = 10.0;
/// Two death lines this close together are one death (the end line and the respawn line sit within a few ms).
const DEATH_DEDUPE_S: f64 = 5.0;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// a match began (stop the previous recording if there is one, start a new file)
    MatchStart,
    /// the match is over: keep recording `tail_s` more seconds, then stop (0 = stop now)
    MatchEnd { tail_s: f64, why: &'static str },
    /// the player died; `at_unix` is the log line's time (UTC, unix seconds) when it parses
    Death { at_unix: Option<f64> },
    /// the game process is shutting down
    Exited,
    /// Fortnite started recording its replay of this match (`RecordReplay: Starting recording`): replay t=0, UTC unix seconds
    ReplayStart { at_unix: f64 },
    /// the signed-in player's Epic account id (32 hex), from the login line; given once per log file
    Account(String),
}

#[derive(Debug, Default, Clone)]
pub struct Detector {
    in_match: bool,
    last_death: Option<f64>,
    deaths_in_match: u32,
    account_sent: bool,
    replay_sent: bool,
}

/// Is this LoadMap url a Battle Royale (or any Athena) match rather than the lobby or a menu map?
pub fn is_match_map(url: &str) -> bool {
    url.contains("game=/Game/Athena/") && !url.contains("/Game/Maps/Frontend")
}

/// `[2026.12.08-02.08.20:226]` at the start of a line -> unix seconds (UTC).
pub fn line_unix(line: &str) -> Option<f64> {
    let b = line.strip_prefix('[')?;
    let n = |s: &str| s.parse::<i64>().ok();
    let y = n(b.get(0..4)?)?;
    let mo = n(b.get(5..7)?)?;
    let d = n(b.get(8..10)?)?;
    let h = n(b.get(11..13)?)?;
    let mi = n(b.get(14..16)?)?;
    let s = n(b.get(17..19)?)?;
    let ms = n(b.get(20..23)?)?;
    if b.as_bytes().get(4) != Some(&b'.') || b.as_bytes().get(10) != Some(&b'-') || b.as_bytes().get(19) != Some(&b':') || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    Some(civil_to_unix(y, mo, d, h, mi, s) + ms as f64 / 1000.0)
}

/// The 32-hex id in `UserId=[...]`.
fn account_in(line: &str) -> Option<String> {
    let i = line.find("UserId=[")? + "UserId=[".len();
    let id = line[i..].split(']').next()?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then(|| id.to_ascii_lowercase())
}

/// Civil date and time (taken as UTC) -> unix seconds (days from civil, Howard Hinnant).
pub fn civil_to_unix(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> f64 {
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = if yy >= 0 { yy } else { yy - 399 } / 400;
    let yoe = yy - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (days * 86_400 + h * 3600 + mi * 60 + s) as f64
}

impl Detector {
    pub fn new() -> Detector {
        Detector::default()
    }

    /// True between a match's start line and its end line.
    pub fn in_match(&self) -> bool {
        self.in_match
    }

    /// A new log file (a new launch): nothing is known any more.
    pub fn reset(&mut self) {
        *self = Detector::default();
    }

    /// One log line (no trailing newline). Usually nothing happens; a death can come with the match end.
    pub fn feed(&mut self, line: &str) -> Vec<Action> {
        let mut out = Vec::new();
        if line.starts_with("Log file open") {
            // the first line of a new launch's log: nothing from before counts
            self.reset();
        } else if let Some(i) = line.find("LogLoad: LoadMap: ") {
            let url = &line[i + "LogLoad: LoadMap: ".len()..];
            if is_match_map(url) {
                self.in_match = true;
                self.last_death = None;
                self.deaths_in_match = 0;
                self.replay_sent = false;
                out.push(Action::MatchStart);
            } else if url.contains("/Game/Maps/Frontend") && self.in_match {
                self.in_match = false;
                out.push(Action::MatchEnd { tail_s: 0.0, why: "back in the lobby" });
            }
        } else if let Some(i) = line.find("ClientSendEndBattleRoyaleMatchForPlayer_Implementation:") {
            if self.in_match {
                let value = line[i..].rsplit(':').next().map(str::trim);
                // the player died without a death line (the value is 0): that is the death mark
                if value == Some("0") && self.deaths_in_match == 0 {
                    out.extend(self.death(line));
                }
                self.in_match = false;
                out.push(Action::MatchEnd { tail_s: END_TAIL_S, why: "match ended" });
            }
        } else if line.contains("FixupInvalidRespawnVisuals has been triggered. also triggering OnPlayerPawnDied") {
            if self.in_match {
                out.extend(self.death(line));
            }
        } else if self.in_match && !self.replay_sent && line.contains("UReplaySubsystem::RecordReplay: Starting recording") {
            if let Some(at_unix) = line_unix(line) {
                self.replay_sent = true;
                out.push(Action::ReplayStart { at_unix });
            }
        } else if !self.account_sent && line.contains("process_user_login") && line.contains("UserId=[") {
            if let Some(id) = account_in(line) {
                self.account_sent = true;
                out.push(Action::Account(id));
            }
        } else if line.contains("LogExit: Exiting.") {
            self.in_match = false;
            out.push(Action::Exited);
        }
        out
    }

    fn death(&mut self, line: &str) -> Option<Action> {
        let at = line_unix(line);
        if let (Some(a), Some(l)) = (at, self.last_death) {
            if (a - l).abs() < DEATH_DEDUPE_S {
                return None; // the same death twice
            }
        }
        self.last_death = at.or(self.last_death);
        self.deaths_in_match += 1;
        Some(Action::Death { at_unix: at })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXCERPT: &str = include_str!("../../../fixtures/fortnite/FortniteGame-excerpt.log");

    /// (line number, action) for every action the detector gives over the lines.
    fn replay(text: &str) -> Vec<(usize, Action)> {
        let mut d = Detector::new();
        let mut out = Vec::new();
        for (i, l) in text.lines().enumerate() {
            let l = l.trim_start_matches('\u{feff}');
            for a in d.feed(l) {
                out.push((i + 1, a));
            }
        }
        out
    }

    fn check_eight_matches(acts: &[(usize, Action)], text: &str) {
        let lines: Vec<&str> = text.lines().collect();
        let starts: Vec<usize> = acts.iter().filter(|(_, a)| *a == Action::MatchStart).map(|(i, _)| *i).collect();
        let ends: Vec<usize> = acts.iter().filter(|(_, a)| matches!(a, Action::MatchEnd { tail_s, .. } if *tail_s == END_TAIL_S)).map(|(i, _)| *i).collect();
        let deaths: Vec<usize> = acts.iter().filter(|(_, a)| matches!(a, Action::Death { .. })).map(|(i, _)| *i).collect();
        assert_eq!(starts.len(), 8, "{starts:?}");
        assert_eq!(ends.len(), 8, "{ends:?}");
        assert_eq!(deaths.len(), 7, "{deaths:?}");
        // every action sits on the line that says it
        for &i in &starts {
            assert!(lines[i - 1].contains("LoadMap") && lines[i - 1].contains("game=/Game/Athena/"), "{}", lines[i - 1]);
        }
        for &i in &ends {
            assert!(lines[i - 1].contains("ClientSendEndBattleRoyaleMatchForPlayer_Implementation: "), "{}", lines[i - 1]);
        }
        // pairing: start < (death) < end < next start, exactly one end per start, at most one death per match
        for (k, &s) in starts.iter().enumerate() {
            let next = starts.get(k + 1).copied().unwrap_or(usize::MAX);
            assert_eq!(ends.iter().filter(|&&e| e > s && e < next).count(), 1, "match {k}");
            let e = *ends.iter().find(|&&e| e > s && e < next).unwrap();
            let d: Vec<_> = deaths.iter().filter(|&&d| d > s && d < next).collect();
            assert!(d.len() <= 1, "match {k}: {d:?}");
            assert!(d.iter().all(|&&d| d <= e), "match {k}: the death comes with or before the end");
        }
        // the one match that ended with value 1 has no death
        assert_eq!(acts.iter().filter(|(_, a)| matches!(a, Action::Exited)).count(), 1);
        assert!(matches!(acts.last(), Some((_, Action::Exited))));
        // the lobby lines after a finished match do not end it a second time
        assert!(!acts.iter().any(|(_, a)| matches!(a, Action::MatchEnd { why: "back in the lobby", .. })));
    }

    #[test]
    fn replays_the_scrubbed_real_log_into_eight_matches() {
        let acts = replay(EXCERPT);
        check_eight_matches(&acts, EXCERPT);
    }

    /// The full private log (never committed): RIFT_FORTNITE_FULL_LOG=<path> cargo test -p rift-league -- --ignored
    #[test]
    #[ignore]
    fn replays_the_full_private_log() {
        let Some(p) = std::env::var_os("RIFT_FORTNITE_FULL_LOG") else { return };
        let text = String::from_utf8_lossy(&std::fs::read(&p).unwrap()).into_owned();
        let acts = replay(&text);
        check_eight_matches(&acts, &text);
        let starts = acts.iter().filter(|(_, a)| *a == Action::MatchStart).count();
        let ends = acts.iter().filter(|(_, a)| matches!(a, Action::MatchEnd { .. })).count();
        let deaths = acts.iter().filter(|(_, a)| matches!(a, Action::Death { .. })).count();
        println!("FULL LOG: {} lines, {starts} starts, {ends} ends, {deaths} deaths", text.lines().count());
        for (i, a) in &acts {
            println!("  line {i}: {a:?}");
        }
    }

    #[test]
    fn a_death_line_before_the_end_line_is_the_death_and_the_end_adds_none() {
        let mut d = Detector::new();
        assert!(d.feed("[2026.12.08-02.00.00:000][  1]LogLoad: LoadMap: 1.2.3.4:9000/Vega_Map/Maps/Vega_Terrain?x?game=/Game/Athena/Athena_GameMode.Athena_GameMode_C").contains(&Action::MatchStart));
        let a = d.feed("[2026.12.08-02.05.00:000][ 70]LogFort: Warning: AFortPlayerControllerAthena::FixupInvalidRespawnVisuals has been triggered. also triggering OnPlayerPawnDied().Broadcast(PlayerDeathReport)");
        assert!(matches!(a.as_slice(), [Action::Death { at_unix: Some(_) }]));
        let a = d.feed("[2026.12.08-02.05.01:000][ 71]LogFort: ClientSendEndBattleRoyaleMatchForPlayer_Implementation: 0");
        assert_eq!(a, vec![Action::MatchEnd { tail_s: END_TAIL_S, why: "match ended" }]);
        assert!(!d.in_match());
        // the plain "has been triggered." line (without OnPlayerPawnDied) is not a death
        let mut d = Detector::new();
        d.feed("LogLoad: LoadMap: x/Vega_Map?game=/Game/Athena/Athena_GameMode");
        assert!(d.feed("LogFort: Warning: AFortPlayerControllerAthena::FixupInvalidRespawnVisuals has been triggered.").is_empty());
    }

    #[test]
    fn map_rule_is_generic_and_the_lobby_ends_a_match_early() {
        assert!(is_match_map("1.2.3.4:9/NewMap/Maps/Next?x?game=/Game/Athena/Athena_GameMode.Athena_GameMode_C"));
        assert!(!is_match_map("/Game/Maps/Frontend?Name=Player"));
        assert!(!is_match_map("/Game/Maps/Frontend?game=/Game/Athena/x"));
        let mut d = Detector::new();
        assert!(d.feed("LogLoad: LoadMap: /Game/Maps/Frontend?closed").is_empty(), "lobby while not in a match: nothing");
        d.feed("LogLoad: LoadMap: a/b?game=/Game/Athena/G");
        assert_eq!(d.feed("LogLoad: LoadMap: /Game/Maps/Frontend?closed"), vec![Action::MatchEnd { tail_s: 0.0, why: "back in the lobby" }]);
        // a new match while one runs: another MatchStart (the caller stops the old file)
        d.feed("LogLoad: LoadMap: a/b?game=/Game/Athena/G");
        assert_eq!(d.feed("LogLoad: LoadMap: a/b?game=/Game/Athena/G"), vec![Action::MatchStart]);
        assert_eq!(d.feed("[2026.12.08-03.34.09:582][754]LogExit: Exiting."), vec![Action::Exited]);
        assert!(!d.in_match());
    }

    #[test]
    fn the_account_and_the_replay_start_are_reported_once() {
        let mut d = Detector::new();
        let id = "0123456789ABCDEF0123456789abcdef";
        let login = format!("[2026.12.08-01.49.41:836][628]LogOnlineAccount: Display: [OnlineAccount:index=2][process_user_login] Successfully logged in user. UserId=[{id}] DisplayName=[x]");
        assert_eq!(d.feed(&login), vec![Action::Account(id.to_ascii_lowercase())]);
        assert!(d.feed(&login).is_empty(), "once");
        let rr = "[2026.12.08-01.57.50:703][503]LogDemo: UReplaySubsystem::RecordReplay: Starting recording with demo driver.  Name:  FriendlyName: Unsaved Replay";
        assert!(d.feed(rr).is_empty(), "not in a match: the lobby's replay line means nothing");
        d.feed("LogLoad: LoadMap: a/b?game=/Game/Athena/G");
        assert!(matches!(d.feed(rr).as_slice(), [Action::ReplayStart { at_unix }] if (*at_unix - 1_796_695_070.703).abs() < 1e-6));
        assert!(d.feed(rr).is_empty(), "once per match");
        d.feed("LogLoad: LoadMap: a/b?game=/Game/Athena/G");
        assert_eq!(d.feed(rr).len(), 1, "the next match has its own");
    }

    #[test]
    fn a_new_log_file_forgets_the_match() {
        let mut d = Detector::new();
        d.feed("LogLoad: LoadMap: a/b?game=/Game/Athena/G");
        assert!(d.in_match());
        assert!(d.feed("Log file open, 12/07/26 20:49:20").is_empty());
        assert!(!d.in_match());
    }

    #[test]
    fn log_stamps_are_utc_unix() {
        assert_eq!(line_unix("[1970.01.01-00.00.01:500][  0]x"), Some(1.5));
        assert_eq!(line_unix("[2026.12.08-02.08.20:226][195]LogFort"), Some(1_796_695_700.226));
        assert_eq!(line_unix("Log file open, 12/07/26 20:49:20"), None);
    }
}
