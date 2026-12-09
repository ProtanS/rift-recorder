//! File and folder names (recorder.py process(), champ_folder(), line 602 and 655-658).
use crate::config::{Paths, DEFAULT_CHAMP_NAME, PLATFORM, RANKED_QUEUES, UNKNOWN_CHAMPION};
use std::path::PathBuf;

/// "NA1_<gameId>" (the same match id Regimen uses).
pub fn match_id(game_id: u64) -> String {
    format!("{}_{}", PLATFORM, game_id)
}

/// Original file name, e.g. "2026-11-26 21-17 Rengar (NA1_4000001310).mp4".
/// `started_local` is the recorder's "%Y-%m-%d %H-%M" start time. A missing or empty champion becomes "League";
/// a missing or 0 game id drops the " (NA1_...)" part. The ".mp4" suffix is added here (the recorder only writes mp4).
pub fn original_name(started_local: &str, champ: Option<&str>, game_id: Option<u64>) -> String {
    let champ = champ.filter(|c| !c.is_empty()).unwrap_or(DEFAULT_CHAMP_NAME);
    match game_id.filter(|&g| g != 0) {
        Some(id) => format!("{} {} ({}).mp4", started_local, champ, match_id(id)),
        None => format!("{} {}.mp4", started_local, champ),
    }
}

/// The game value a Fortnite job and sidecar carry.
pub const GAME_FORTNITE: &str = "fortnite";
/// The champion a Fortnite sidecar carries.
pub const FORTNITE_NAME: &str = "Fortnite";

pub fn is_fortnite(game: Option<&str>) -> bool {
    game == Some(GAME_FORTNITE)
}

/// "2026-12-08 20-14 Fortnite.mp4"
pub fn fortnite_name(started_local: &str) -> String {
    format!("{} {}.mp4", started_local, FORTNITE_NAME)
}

/// Folder name for a champion's ranked originals (Riot's championName). Drops characters Windows forbids,
/// trims spaces and dots, and falls back to "Unknown champion" when nothing is left.
pub fn champ_folder(champ: Option<&str>) -> String {
    let name: String = champ
        .unwrap_or("")
        .chars()
        .filter(|c| !"<>:\"/\\|?*".contains(*c))
        .collect();
    let name = name.trim_matches(|c| c == ' ' || c == '.');
    if name.is_empty() {
        UNKNOWN_CHAMPION.to_string()
    } else {
        name.to_string()
    }
}

/// Folder a new original goes into: ranked queues get <ORIGINALS>\<Champion>\, everything else Unranked\.
pub fn destination(paths: &Paths, queue: Option<u32>, champ: Option<&str>) -> PathBuf {
    let ranked = queue.map_or(false, |q| RANKED_QUEUES.contains(&q));
    if ranked {
        paths.originals.join(champ_folder(champ))
    } else {
        paths.unranked()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn fortnite_names_and_folder() {
        assert_eq!(fortnite_name("2026-12-08 20-14"), "2026-12-08 20-14 Fortnite.mp4");
        assert!(is_fortnite(Some("fortnite")) && !is_fortnite(None) && !is_fortnite(Some("league")));
        let p = Paths::under(Path::new("C:/t"));
        assert_eq!(p.fortnite(), p.originals.join("Fortnite"));
    }

    #[test]
    fn match_id_format() {
        assert_eq!(match_id(4000001310), "NA1_4000001310");
    }

    #[test]
    fn original_name_matches_fixture() {
        assert_eq!(
            original_name("2026-11-26 21-17", Some("Rengar"), Some(4000001310)),
            "2026-11-26 21-17 Rengar (NA1_4000001310).mp4"
        );
    }

    #[test]
    fn original_name_without_champion_uses_league() {
        assert_eq!(original_name("2026-11-26 21-17", None, Some(7)), "2026-11-26 21-17 League (NA1_7).mp4");
        assert_eq!(original_name("2026-11-26 21-17", Some(""), Some(7)), "2026-11-26 21-17 League (NA1_7).mp4");
    }

    #[test]
    fn original_name_without_id_has_no_suffix() {
        assert_eq!(original_name("2026-11-26 21-17", Some("Talon"), None), "2026-11-26 21-17 Talon.mp4");
        assert_eq!(original_name("2026-11-26 21-17", Some("Talon"), Some(0)), "2026-11-26 21-17 Talon.mp4");
    }

    #[test]
    fn champ_folder_strips_forbidden_chars_and_edges() {
        assert_eq!(champ_folder(Some("MonkeyKing")), "MonkeyKing");
        assert_eq!(champ_folder(Some("Bad<>:\"/\\|?*Name. ")), "BadName");
        assert_eq!(champ_folder(Some(" . Talon . ")), "Talon");
        assert_eq!(champ_folder(Some("Kai'Sa")), "Kai'Sa");
    }

    #[test]
    fn champ_folder_unknown_when_empty() {
        assert_eq!(champ_folder(None), "Unknown champion");
        assert_eq!(champ_folder(Some("")), "Unknown champion");
        assert_eq!(champ_folder(Some(" . ? ")), "Unknown champion");
    }

    #[test]
    fn destination_ranked_goes_to_champion_folder() {
        let p = Paths::under(Path::new("/root"));
        assert_eq!(destination(&p, Some(420), Some("Nidalee")), p.originals.join("Nidalee"));
        assert_eq!(destination(&p, Some(440), Some("Talon")), p.originals.join("Talon"));
        assert_eq!(destination(&p, Some(420), None), p.originals.join("Unknown champion"));
    }

    #[test]
    fn destination_other_queues_go_to_unranked() {
        let p = Paths::under(Path::new("/root"));
        assert_eq!(destination(&p, Some(450), Some("Talon")), p.unranked());
        assert_eq!(destination(&p, None, Some("Talon")), p.unranked());
    }
}
