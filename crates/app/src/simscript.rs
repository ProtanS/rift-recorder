//! `--simulate <file>`: a saved game's inputs as a timeline (seconds since the simulation started). The file is a JSON
//! array of games; the state machine runs on these inputs in real time with the test window as the capture target.
//! Times follow what recorder.log shows for a real game: the game window appears, the client's session turns live a
//! moment later, the in-game clock (gameTime) reads a loading-screen value until 0:00, the champion answer comes some
//! time after the clock starts, GameEnd appears, then the window closes. No Windows dependency.
use rift_league::lcu::{GameflowPhase, Session};
use rift_league::live::LiveEvent;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct SimGame {
    #[serde(default)]
    pub name: String,
    pub game_id: u64,
    pub queue: i64,
    pub champion: String,
    /// the game window opens
    pub window_at: f64,
    /// the client's session turns InProgress with the game id (before: ChampSelect with gameId 0)
    pub session_at: f64,
    /// in-game 0:00 (gameTime = t - clock_zero_at from here; a loading-screen value of 5 s before)
    pub clock_zero_at: f64,
    /// allgamedata starts naming the player's champion (before: no answer)
    pub champion_at: f64,
    /// the GameEnd event appears (None = never: the game is cut short by a quit / kill / switch)
    #[serde(default)]
    pub game_end_at: Option<f64>,
    /// the game window closes
    pub window_close_at: f64,
    /// F3 presses (simulation seconds)
    #[serde(default)]
    pub marks_at: Vec<f64>,
    /// Regimen switches off at this time (None = stays on)
    #[serde(default)]
    pub switch_off_at: Option<f64>,
}

impl SimGame {
    pub fn window_open(&self, t: f64) -> bool {
        t >= self.window_at && t < self.window_close_at
    }

    pub fn session(&self, t: f64) -> Option<Session> {
        if t < self.session_at - 20.0 {
            return None;
        }
        if t < self.session_at {
            return Some(Session { phase: GameflowPhase::ChampSelect, game_id: None, queue_id: Some(self.queue), game_mode: None });
        }
        Some(Session { phase: GameflowPhase::InProgress, game_id: Some(self.game_id), queue_id: Some(self.queue), game_mode: Some("CLASSIC".into()) })
    }

    pub fn game_time(&self, t: f64) -> Option<f64> {
        if !self.window_open(t) || t < self.window_at + 1.0 {
            return None;
        }
        Some(if t < self.clock_zero_at { 5.0 } else { t - self.clock_zero_at })
    }

    pub fn champion(&self, t: f64) -> Option<String> {
        (self.window_open(t) && t >= self.champion_at).then(|| self.champion.clone())
    }

    pub fn events(&self, t: f64) -> Vec<LiveEvent> {
        match self.game_end_at {
            Some(e) if self.window_open(t) && t >= e => vec![LiveEvent { id: 5, name: "GameEnd".into(), time: e }],
            _ => Vec::new(),
        }
    }
}

pub fn parse(text: &str) -> Result<Vec<SimGame>, String> {
    let games: Vec<SimGame> = serde_json::from_str(text).map_err(|e| format!("simulation file: {e}"))?;
    if games.is_empty() {
        return Err("simulation file has no games".into());
    }
    for (i, g) in games.iter().enumerate() {
        if g.window_close_at <= g.window_at {
            return Err(format!("game {i}: window_close_at must be after window_at"));
        }
        if i > 0 && g.window_at < games[i - 1].window_close_at {
            return Err(format!("game {i}: starts before the previous game's window closed"));
        }
    }
    Ok(games)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"[{"name":"ranked","game_id":5689999001,"queue":420,"champion":"Rengar","window_at":2,"session_at":3,
        "clock_zero_at":8,"champion_at":14,"game_end_at":22,"window_close_at":30,"marks_at":[12,16]}]"#;

    #[test]
    fn timeline_follows_the_game() {
        let g = &parse(TEXT).unwrap()[0];
        assert!(!g.window_open(1.0) && g.window_open(2.0) && !g.window_open(30.0));
        assert_eq!(g.session(1.0).unwrap().phase, GameflowPhase::ChampSelect);
        assert_eq!(g.session(1.0).unwrap().game_id, None);
        assert_eq!(g.session(3.0).unwrap().game_id, Some(5689999001));
        assert_eq!(g.game_time(2.5), None);
        assert_eq!(g.game_time(4.0), Some(5.0));
        assert_eq!(g.game_time(28.0), Some(20.0));
        assert_eq!(g.champion(13.0), None);
        assert_eq!(g.champion(14.0).as_deref(), Some("Rengar"));
        assert!(g.events(21.9).is_empty());
        assert_eq!(g.events(22.0)[0].name, "GameEnd");
        assert!(g.events(31.0).is_empty());
    }

    #[test]
    fn bad_files_are_refused() {
        assert!(parse("[]").is_err());
        assert!(parse("{}").is_err());
        let bad = TEXT.replace("\"window_close_at\":30", "\"window_close_at\":1");
        assert!(parse(&bad).unwrap_err().contains("after window_at"));
    }
}
