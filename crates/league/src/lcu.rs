//! League client REST answers used by recorder.py: gameflow phase, gameflow session, match history.
//! Endpoints (recorder.py lcu()): /lol-gameflow/v1/gameflow-phase, /lol-gameflow/v1/session,
//! /lol-match-history/v1/products/lol/current-summoner/matches, /lol-match-history/v1/games/{id}.

use serde_json::Value;

/// recorder.py LIVE_STATES = ("GameStart", "InProgress", "Reconnect") (line 50).
/// The other names are the LCU's own phase names; anything else is `Other`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameflowPhase {
    None,
    Lobby,
    Matchmaking,
    ReadyCheck,
    ChampSelect,
    GameStart,
    InProgress,
    Reconnect,
    WaitingForStats,
    PreEndOfGame,
    EndOfGame,
    TerminatedInError,
    Other(String),
}

impl GameflowPhase {
    pub fn from_name(name: &str) -> GameflowPhase {
        match name {
            "None" => GameflowPhase::None,
            "Lobby" => GameflowPhase::Lobby,
            "Matchmaking" => GameflowPhase::Matchmaking,
            "ReadyCheck" => GameflowPhase::ReadyCheck,
            "ChampSelect" => GameflowPhase::ChampSelect,
            "GameStart" => GameflowPhase::GameStart,
            "InProgress" => GameflowPhase::InProgress,
            "Reconnect" => GameflowPhase::Reconnect,
            "WaitingForStats" => GameflowPhase::WaitingForStats,
            "PreEndOfGame" => GameflowPhase::PreEndOfGame,
            "EndOfGame" => GameflowPhase::EndOfGame,
            "TerminatedInError" => GameflowPhase::TerminatedInError,
            other => GameflowPhase::Other(other.to_string()),
        }
    }

    /// The phase's LCU name, as recorder.py prints it in its log lines.
    pub fn name(&self) -> &str {
        match self {
            GameflowPhase::None => "None",
            GameflowPhase::Lobby => "Lobby",
            GameflowPhase::Matchmaking => "Matchmaking",
            GameflowPhase::ReadyCheck => "ReadyCheck",
            GameflowPhase::ChampSelect => "ChampSelect",
            GameflowPhase::GameStart => "GameStart",
            GameflowPhase::InProgress => "InProgress",
            GameflowPhase::Reconnect => "Reconnect",
            GameflowPhase::WaitingForStats => "WaitingForStats",
            GameflowPhase::PreEndOfGame => "PreEndOfGame",
            GameflowPhase::EndOfGame => "EndOfGame",
            GameflowPhase::TerminatedInError => "TerminatedInError",
            GameflowPhase::Other(s) => s,
        }
    }

    /// recorder.py LIVE_STATES (line 50): a real game is running.
    pub fn is_live(&self) -> bool {
        matches!(self, GameflowPhase::GameStart | GameflowPhase::InProgress | GameflowPhase::Reconnect)
    }

    /// recorder.py SESS_PHASES = ("ChampSelect",) + LIVE_STATES (line 422): sessions worth caching (watch_client).
    pub fn is_session_phase(&self) -> bool {
        matches!(self, GameflowPhase::ChampSelect) || self.is_live()
    }
}

/// `/lol-gameflow/v1/gameflow-phase` answers a bare JSON string, e.g. `"InProgress"`.
/// None if the text is not a JSON string.
pub fn parse_phase(json: &str) -> Option<GameflowPhase> {
    let v: Value = serde_json::from_str(json).ok()?;
    Some(GameflowPhase::from_name(v.as_str()?))
}

/// The parts of `/lol-gameflow/v1/session` that recorder.py reads (record(), watch_client()).
#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub phase: GameflowPhase,
    /// gameData.gameId. 0 means "not known yet" (champ select), so it is None (recorder.py: `game_id or None`).
    pub game_id: Option<u64>,
    /// gameData.queue.id
    pub queue_id: Option<i64>,
    /// gameData.gameMode. Not in R4's session schema and not in any saved session fixture: None unless present.
    pub game_mode: Option<String>,
}

/// None for the 404 error body (`{"errorCode":"RPC_ERROR",...}`, no session) and for anything without a phase.
pub fn parse_session(json: &str) -> Option<Session> {
    let v: Value = serde_json::from_str(json).ok()?;
    let phase = GameflowPhase::from_name(v.get("phase")?.as_str()?);
    let gd = v.get("gameData");
    let game_id = gd.and_then(|g| g.get("gameId")).and_then(Value::as_u64).filter(|&id| id != 0);
    let queue_id = gd.and_then(|g| g.get("queue")).and_then(|q| q.get("id")).and_then(Value::as_i64);
    let game_mode = gd.and_then(|g| g.get("gameMode")).and_then(Value::as_str).map(str::to_string);
    Some(Session { phase, game_id, queue_id, game_mode })
}

/// One match from the match history (`games.games[]`, or a single `/games/{id}` answer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryGame {
    pub game_id: u64,
    pub queue_id: Option<i64>,
    /// gameCreation, ms since the Unix epoch.
    pub game_creation_ms: u64,
    pub game_mode: Option<String>,
}

fn history_game(g: &Value) -> Option<HistoryGame> {
    Some(HistoryGame {
        game_id: g.get("gameId")?.as_u64()?,
        queue_id: g.get("queueId").and_then(Value::as_i64),
        game_creation_ms: g.get("gameCreation").and_then(Value::as_u64).unwrap_or(0),
        game_mode: g.get("gameMode").and_then(Value::as_str).map(str::to_string),
    })
}

/// `/lol-match-history/v1/products/lol/current-summoner/matches`: `{"games": {"games": [ ... ]}}`.
/// Entries without a gameId are skipped. Empty for an error body.
pub fn parse_match_history(json: &str) -> Vec<HistoryGame> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    v.get("games")
        .and_then(|g| g.get("games"))
        .and_then(Value::as_array)
        .map(|games| games.iter().filter_map(history_game).collect())
        .unwrap_or_default()
}

/// `/lol-match-history/v1/games/{id}`: one match.
pub fn parse_game(json: &str) -> Option<HistoryGame> {
    history_game(&serde_json::from_str::<Value>(json).ok()?)
}

/// recorder.py lookup_game_id(): the FIRST history entry whose gameCreation is within 600 s of the start time.
/// Ported as-is (list order, not closest match). `started_unix_s` is the recorder's start time, Unix seconds.
pub fn find_game_id(history: &[HistoryGame], started_unix_s: f64) -> Option<u64> {
    history
        .iter()
        .find(|g| (g.game_creation_ms as f64 / 1000.0 - started_unix_s).abs() < 600.0)
        .map(|g| g.game_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_phase_fixture_is_none() {
        let text = include_str!("../../../fixtures/raw/lcu-gameflow-phase.json");
        assert_eq!(parse_phase(text), Some(GameflowPhase::None));
        assert!(!GameflowPhase::None.is_live());
    }

    #[test]
    fn phase_strings() {
        assert_eq!(parse_phase("\"InProgress\""), Some(GameflowPhase::InProgress));
        assert_eq!(parse_phase("\"FailedToLaunch\""), Some(GameflowPhase::Other("FailedToLaunch".into())));
        assert_eq!(parse_phase("{\"phase\":\"Lobby\"}"), None);
        assert_eq!(parse_phase("not json"), None);
    }

    #[test]
    fn live_states_match_recorder_py() {
        for p in ["GameStart", "InProgress", "Reconnect"] {
            assert!(GameflowPhase::from_name(p).is_live(), "{p}");
        }
        for p in ["None", "Lobby", "ChampSelect", "WaitingForStats", "PreEndOfGame", "EndOfGame"] {
            assert!(!GameflowPhase::from_name(p).is_live(), "{p}");
        }
        assert!(GameflowPhase::ChampSelect.is_session_phase());
        assert!(!GameflowPhase::Lobby.is_session_phase());
    }

    #[test]
    fn real_404_session_is_none() {
        let text = include_str!("../../../fixtures/raw/lcu-gameflow-session-idle.json");
        assert_eq!(parse_session(text), None);
    }

    #[test]
    fn handmade_in_progress_session() {
        let text = include_str!("../../../fixtures/raw/lcu-gameflow-session-inprogress-handmade.json");
        let s = parse_session(text).unwrap();
        assert_eq!(s.phase, GameflowPhase::InProgress);
        assert_eq!(s.game_id, Some(4000001429));
        assert_eq!(s.queue_id, Some(420));
        assert_eq!(s.game_mode, None);
    }

    #[test]
    fn champ_select_session_has_no_game_id() {
        // gameId is 0 in champ select (recorder.py line 418-419 comment; `game_id or None` on line 537).
        let s = parse_session(r#"{"phase":"ChampSelect","gameData":{"gameId":0,"queue":{"id":420}}}"#).unwrap();
        assert_eq!(s.phase, GameflowPhase::ChampSelect);
        assert_eq!(s.game_id, None);
        assert_eq!(s.queue_id, Some(420));
    }

    #[test]
    fn real_match_history_fixture() {
        let text = include_str!("../../../fixtures/raw/lcu-match-history.json");
        let games = parse_match_history(text);
        let ids: Vec<u64> = games.iter().map(|g| g.game_id).collect();
        assert_eq!(ids, vec![4000001422, 4000001415, 4000001408]);
        assert!(games.iter().all(|g| g.queue_id == Some(3140)));
        assert!(games.iter().all(|g| g.game_mode.as_deref() == Some("PRACTICETOOL")));
    }

    #[test]
    fn real_ranked_game_detail() {
        let text = include_str!("../../../fixtures/raw/lcu-games-4000001310-ranked.json");
        let g = parse_game(text).unwrap();
        assert_eq!(g.game_id, 4000001310);
        assert_eq!(g.queue_id, Some(420));
        assert_eq!(g.game_mode.as_deref(), Some("CLASSIC"));
        assert_eq!(g.game_creation_ms, 1795745875031);
    }

    #[test]
    fn real_practice_game_details() {
        for (text, id) in [
            (include_str!("../../../fixtures/raw/lcu-game-4000001408.json"), 4000001408u64),
            (include_str!("../../../fixtures/raw/lcu-game-4000001415.json"), 4000001415),
            (include_str!("../../../fixtures/raw/lcu-game-4000001422.json"), 4000001422),
        ] {
            let g = parse_game(text).unwrap();
            assert_eq!(g.game_id, id);
            assert_eq!(g.queue_id, Some(3140));
        }
    }

    #[test]
    fn find_game_id_uses_600s_window() {
        let h = vec![HistoryGame { game_id: 7, queue_id: Some(420), game_creation_ms: 1_000_000, game_mode: None }];
        assert_eq!(find_game_id(&h, 1000.0 + 599.0), Some(7));
        assert_eq!(find_game_id(&h, 1000.0 - 599.0), Some(7));
        assert_eq!(find_game_id(&h, 1000.0 + 600.0), None);
        assert_eq!(find_game_id(&[], 1000.0), None);
    }

    #[test]
    fn find_game_id_on_real_history() {
        let h = parse_match_history(include_str!("../../../fixtures/raw/lcu-match-history.json"));
        // Log line "game 4000001415" at 2026-11-30 00:23:37 local (Eastern, EST = UTC-5 in November): gameCreation is 3 s before.
        // 1796016214.943 is 2026-11-30 05:23:34.943 UTC.
        let started = 1_796_016_217.0;
        assert_eq!(find_game_id(&h, started), Some(4000001422),
            "lookup_game_id returns the FIRST entry inside 600 s, and 4000001422 (358 s away) is listed before 4000001415 (3 s away)");
        assert_eq!(find_game_id(&h, 1_796_016_217.0 + 10_000.0), None);
    }

    /// Game timelines (`/lol-match-history/v1/game-timelines/{id}`) are not parsed by recorder.py; this only checks
    /// the real files have the expected frame shape (frames[].timestamp, increasing).
    #[test]
    fn real_timeline_fixtures_have_frames() {
        let files = [
            include_str!("../../../fixtures/raw/lcu-game-timelines-4000001310-ranked.json"),
            include_str!("../../../fixtures/raw/lcu-game-timeline-4000001408.json"),
            include_str!("../../../fixtures/raw/lcu-game-timeline-4000001415.json"),
            include_str!("../../../fixtures/raw/lcu-game-timeline-4000001422.json"),
        ];
        for text in files {
            let v: Value = serde_json::from_str(text).unwrap();
            let frames = v["frames"].as_array().unwrap();
            assert!(!frames.is_empty());
            let ts: Vec<f64> = frames.iter().map(|f| f["timestamp"].as_f64().unwrap()).collect();
            // The last frame of lcu-game-timeline-4000001415.json is at 5627 ms, after 300060 ms (a quirk of the real
            // file, kept as recorded), so only the frames before the last one are checked for order.
            let body = &ts[..ts.len() - 1];
            assert!(body.windows(2).all(|w| w[0] < w[1]), "timestamps increase");
        }
    }
}
