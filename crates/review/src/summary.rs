//! The trimmed per-game summary ("match" in /api/library) and "me" (the local player) from a raw LCU game answer.
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    pub puuid: String,
    pub participant_id: u64,
}

impl Me {
    pub fn to_json(&self) -> Value {
        json!({"puuid": self.puuid, "participantId": self.participant_id})
    }

    pub fn from_json(v: &Value) -> Option<Me> {
        Some(Me { puuid: v.get("puuid")?.as_str()?.to_string(), participant_id: v.get("participantId")?.as_u64()? })
    }
}

/// The participant whose identity puuid matches.
pub fn me_by_puuid(game: &Value, puuid: &str) -> Option<Me> {
    let id = game.get("participantIdentities")?.as_array()?.iter().find(|i| i.pointer("/player/puuid").and_then(Value::as_str) == Some(puuid))?;
    Some(Me { puuid: puuid.to_string(), participant_id: id.get("participantId")?.as_u64()? })
}

/// Fallback when the puuid is unknown: the participant playing `champion_id` (only if exactly one does).
pub fn me_by_champion(game: &Value, champion_id: u64) -> Option<Me> {
    let mut hits = game.get("participants")?.as_array()?.iter().filter(|p| p.get("championId").and_then(Value::as_u64) == Some(champion_id));
    let p = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    let pid = p.get("participantId")?.as_u64()?;
    let puuid = game.get("participantIdentities")?.as_array()?.iter().find(|i| i.get("participantId").and_then(Value::as_u64) == Some(pid)).and_then(|i| i.pointer("/player/puuid")).and_then(Value::as_str).unwrap_or("");
    Some(Me { puuid: puuid.to_string(), participant_id: pid })
}

/// Champion name (Riot alias, e.g. "MonkeyKing") -> id from /lol-game-data/assets/v1/champion-summary.json.
pub fn champion_id_by_name(summary: &Value, name: &str) -> Option<u64> {
    let norm = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let want = norm(name);
    summary.as_array()?.iter().find(|c| ["alias", "name"].iter().any(|k| c.get(k).and_then(Value::as_str).map_or(false, |n| norm(n) == want))).and_then(|c| c.get("id")?.as_u64())
}

fn stat_u(p: &Value, k: &str) -> u64 {
    p.pointer(&format!("/stats/{k}")).and_then(Value::as_u64).unwrap_or(0)
}

fn won(game: &Value, p: &Value) -> bool {
    match p.pointer("/stats/win") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "Win",
        _ => {
            let team = p.get("teamId").and_then(Value::as_u64);
            game.get("teams").and_then(Value::as_array).and_then(|t| t.iter().find(|t| t.get("teamId").and_then(Value::as_u64) == team)).and_then(|t| t.get("win")).and_then(Value::as_str) == Some("Win")
        }
    }
}

fn has_smite(p: &Value) -> bool {
    ["spell1Id", "spell2Id"].iter().any(|k| p.get(k).and_then(Value::as_u64) == Some(11))
}

/// Lane opponent: enemy with the same lane and role (roles are unreliable in the history, so same lane alone is the
/// fallback); when several remain (two junglers), the one holding Smite.
fn opponent(game: &Value, me: &Value) -> Option<u64> {
    let (lane, role) = (me.pointer("/timeline/lane")?, me.pointer("/timeline/role"));
    let team = me.get("teamId")?;
    let enemies: Vec<&Value> = game.get("participants")?.as_array()?.iter().filter(|p| p.get("teamId") != Some(team)).collect();
    let mut cands: Vec<&Value> = enemies.iter().copied().filter(|p| p.pointer("/timeline/lane") == Some(lane) && p.pointer("/timeline/role") == role).collect();
    if cands.is_empty() {
        cands = enemies.iter().copied().filter(|p| p.pointer("/timeline/lane") == Some(lane)).collect();
    }
    if cands.len() > 1 {
        let smite: Vec<&Value> = cands.iter().copied().filter(|p| has_smite(p)).collect();
        if smite.len() == 1 {
            cands = smite;
        }
    }
    cands.first()?.get("championId")?.as_u64()
}

pub fn summarize(game: &Value, me: &Me) -> Option<Value> {
    let p = game.get("participants")?.as_array()?.iter().find(|p| p.get("participantId").and_then(Value::as_u64) == Some(me.participant_id))?;
    Some(json!({
        "queueId": game.get("queueId"), "gameDuration": game.get("gameDuration"), "gameCreation": game.get("gameCreation"),
        "win": won(game, p), "championId": p.get("championId"),
        "k": stat_u(p, "kills"), "d": stat_u(p, "deaths"), "a": stat_u(p, "assists"),
        "cs": stat_u(p, "totalMinionsKilled") + stat_u(p, "neutralMinionsKilled"),
        "opponentChampionId": opponent(game, p),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../../../fixtures/raw/lcu-games-4000001310-ranked.json")).unwrap()
    }

    #[test]
    fn me_by_puuid_finds_the_participant() {
        let g = fixture();
        let me = me_by_puuid(&g, "00000000-fake-puuid-0007").unwrap();
        assert_eq!(me.participant_id, 1);
        assert_eq!(me_by_puuid(&g, "nope"), None);
        assert_eq!(Me::from_json(&me.to_json()), Some(me));
    }

    #[test]
    fn summary_of_the_ranked_fixture() {
        let g = fixture();
        let me = me_by_puuid(&g, "00000000-fake-puuid-0007").unwrap();
        let s = summarize(&g, &me).unwrap();
        assert_eq!(s["queueId"], 420);
        assert_eq!(s["gameDuration"], 1700);
        assert_eq!(s["gameCreation"], 1795745875031u64);
        assert_eq!(s["win"], false);
        assert_eq!(s["championId"], 887);
        assert_eq!((s["k"].as_u64(), s["d"].as_u64(), s["a"].as_u64()), (Some(5), Some(8), Some(3)));
        assert_eq!(s["cs"], 182);
        // Rengar (no Smite shown on p1's list) vs the two enemy junglers: p7 (Smite) is picked
        assert_eq!(s["opponentChampionId"], 32);
    }

    #[test]
    fn winner_and_lane_opponent() {
        let g = fixture();
        let me = Me { puuid: String::new(), participant_id: 8 }; // mid, won
        let s = summarize(&g, &me).unwrap();
        assert_eq!(s["win"], true);
        assert_eq!(s["opponentChampionId"], 432 /* p5 is MIDDLE on team 100 */);
        assert_eq!(s["cs"], 161);
        let bot = summarize(&g, &Me { puuid: String::new(), participant_id: 9 }).unwrap();
        assert_eq!(bot["opponentChampionId"], 134);
    }

    #[test]
    fn fallback_by_champion() {
        let g = fixture();
        let me = me_by_champion(&g, 887).unwrap();
        assert_eq!(me.participant_id, 1);
        assert_eq!(me.puuid, "00000000-fake-puuid-0007");
        assert_eq!(me_by_champion(&g, 1), None);
        let cs = json!([{"id": 887, "name": "Gwen", "alias": "Gwen"}, {"id": 107, "name": "Rengar", "alias": "Rengar"}, {"id": 62, "name": "Wukong", "alias": "MonkeyKing"}]);
        assert_eq!(champion_id_by_name(&cs, "monkeyking"), Some(62));
        assert_eq!(champion_id_by_name(&cs, "Rengar"), Some(107));
        assert_eq!(champion_id_by_name(&cs, "Zed"), None);
    }

    #[test]
    fn missing_participant_gives_none() {
        assert_eq!(summarize(&fixture(), &Me { puuid: String::new(), participant_id: 99 }), None);
        assert_eq!(summarize(&json!({}), &Me { puuid: String::new(), participant_id: 1 }), None);
    }
}
