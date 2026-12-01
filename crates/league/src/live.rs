//! Live Client Data API (https://127.0.0.1:2999/liveclientdata/, recorder.py live()): gamestats, eventdata,
//! allgamedata. Only up once the game has loaded.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct LiveEvent {
    pub id: u64,
    pub name: String,
    /// EventTime, seconds on the in-game clock.
    pub time: f64,
}

/// `/gamestats`: gameTime in seconds (recorder.py line 499 reads `gs.get("gameTime", 0)`).
pub fn game_time(gamestats_json: &str) -> Option<f64> {
    let v: Value = serde_json::from_str(gamestats_json).ok()?;
    v.get("gameTime")?.as_f64()
}

/// `/eventdata`: `{"Events": [{"EventID", "EventName", "EventTime"}, ...]}`.
pub fn events(eventdata_json: &str) -> Vec<LiveEvent> {
    let Ok(v) = serde_json::from_str::<Value>(eventdata_json) else { return Vec::new() };
    v.get("Events")
        .and_then(Value::as_array)
        .map(|evs| {
            evs.iter()
                .filter_map(|e| {
                    Some(LiveEvent {
                        id: e.get("EventID").and_then(Value::as_u64).unwrap_or(0),
                        name: e.get("EventName")?.as_str()?.to_string(),
                        time: e.get("EventTime").and_then(Value::as_f64).unwrap_or(0.0),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// recorder.py line 506: any event named GameEnd.
pub fn has_game_end(eventdata_json: &str) -> bool {
    events(eventdata_json).iter().any(|e| e.name == "GameEnd")
}

/// Exact port of recorder.py my_champion() (lines 158-167): the activePlayer's riotId / summonerName (None and
/// "" ignored) is matched against every player's riotId / summonerName; the first match's championName is returned
/// (None if that player has none).
pub fn my_champion(allgamedata_json: &str) -> Option<String> {
    let d: Value = serde_json::from_str(allgamedata_json).ok()?;
    let me = d.get("activePlayer").cloned().unwrap_or(Value::Null);
    let ids: Vec<&str> = [me.get("riotId"), me.get("summonerName")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    for p in d.get("allPlayers").and_then(Value::as_array).into_iter().flatten() {
        let matched = [p.get("riotId"), p.get("summonerName")]
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|s| ids.contains(&s));
        if matched {
            return p.get("championName").and_then(Value::as_str).map(str::to_string);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = include_str!("../../../fixtures/raw/liveclientdata_sample.json");
    const EVENTS: &str = include_str!("../../../fixtures/raw/liveclientdata_events.json");

    #[test]
    fn handmade_gamestats_fixture() {
        let text = include_str!("../../../fixtures/raw/liveclientdata-gamestats-handmade.json");
        assert_eq!(game_time(text), Some(20.1));
        assert_eq!(game_time("{}"), None);
    }

    #[test]
    fn riot_sample_events() {
        let evs = events(EVENTS);
        assert_eq!(evs.len(), 15);
        assert_eq!(evs[0], LiveEvent { id: 0, name: "GameStart".into(), time: 0.0 });
        assert_eq!(evs[14].name, "Ace");
        // Riot's static sample has no GameEnd (R4 Q1c: NOT FOUND in the official sample).
        assert!(!has_game_end(EVENTS));
        assert!(has_game_end(r#"{"Events":[{"EventID":3,"EventName":"GameEnd","EventTime":1500.2}]}"#));
    }

    #[test]
    fn riot_sample_my_champion() {
        // activePlayer.summonerName "Riot Tuxedo" is allPlayers[0] (championName Annie); its riotId is null.
        assert_eq!(my_champion(SAMPLE).as_deref(), Some("Annie"));
    }

    #[test]
    fn my_champion_matches_riot_id_first() {
        let j = r#"{"activePlayer":{"riotId":"Me#NA1","summonerName":"Me"},
            "allPlayers":[{"riotId":"Other#1","summonerName":"Me","championName":"Ahri"},
                          {"riotId":"Me#NA1","summonerName":"Me","championName":"Nidalee"}]}"#;
        // Player 1 matches on summonerName "Me" before player 2 matches on riotId: the first match wins.
        assert_eq!(my_champion(j).as_deref(), Some("Ahri"));
    }

    #[test]
    fn my_champion_ignores_empty_identity() {
        let j = r#"{"activePlayer":{"riotId":"","summonerName":""},"allPlayers":[{"riotId":"","summonerName":"","championName":"Ahri"}]}"#;
        assert_eq!(my_champion(j), None);
        assert_eq!(my_champion(r#"{"allPlayers":[]}"#), None);
        assert_eq!(my_champion("not json"), None);
    }
}
