//! League client access: lockfile + HTTPS GET. A closed client is a normal state, not an error.
use rift_league::lockfile;


#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LcuResult {
    Ok(String),
    /// no lockfile, or the client did not answer
    ClientClosed,
    /// the client answered with a non-200 status (unknown game, ...)
    NotFound(u16),
}

pub type Fetch = Box<dyn Fn(&str) -> LcuResult + Send + Sync>;

/// `/lol-match-history/v1/games/{gameId}`
pub fn game_path(game_id: u64) -> String {
    format!("/lol-match-history/v1/games/{game_id}")
}

/// `/lol-match-history/v1/game-timelines/{gameId}`
pub fn timeline_path(game_id: u64) -> String {
    format!("/lol-match-history/v1/game-timelines/{game_id}")
}

pub const SUMMONER_PATH: &str = "/lol-summoner/v1/current-summoner";
pub const CHAMPIONS_PATH: &str = "/lol-game-data/assets/v1/champion-summary.json";

pub fn parse_lockfile(text: &str) -> Option<lockfile::Lockfile> {
    lockfile::parse(text).ok()
}

#[cfg(windows)]
pub fn real_fetch() -> Fetch {
    Box::new(|path| {
        // settings recording.leagueFolder (empty = the default folder, then RiotClientInstalls.json)
        let up = std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
        let folder = rift_core::settings::load(&rift_core::settings::settings_path(&up)).recording.league_folder;
        let Some(lf) = lockfile::find(&folder, &|p| std::fs::read_to_string(p).ok()) else { return LcuResult::ClientClosed };
        match crate::winhttp::get_local_https(lf.port, path, &lf.password, 6000) {
            None => LcuResult::ClientClosed,
            Some(r) if r.status == 200 => LcuResult::Ok(r.body),
            Some(r) => LcuResult::NotFound(r.status),
        }
    })
}

#[cfg(not(windows))]
pub fn real_fetch() -> Fetch {
    Box::new(|_| LcuResult::ClientClosed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(game_path(4000001310), "/lol-match-history/v1/games/4000001310");
        assert_eq!(timeline_path(1), "/lol-match-history/v1/game-timelines/1");
    }

    #[test]
    fn lockfile_fixture_parses() {
        let lf = parse_lockfile(include_str!("../../../fixtures/raw/lockfile-handmade.txt")).unwrap();
        assert_eq!(lf.protocol, "https");
        assert!(parse_lockfile("garbage").is_none());
    }
}
