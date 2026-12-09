//! Settings and folder layout (recorder.py lines 34-82).
use std::path::{Path, PathBuf};

/// The default recordings home, under %USERPROFILE%: `Videos\Rift Recorder` (champion folders, Unranked, Kept). Settings
/// `recording.home` moves it (empty = this default). Review copies go to a dot-folder inside it (`.review`), which
/// retention skips when it counts originals.
pub const DEFAULT_HOME_REL: &[&str] = &["Videos", "Rift Recorder"];
pub const REVIEW_DIR_NAME: &str = ".review";
/// Oldest originals are deleted past this (only ORIGINALS and its champion folders).
pub const ORIGINALS_MAX_GB: u64 = 200;
/// Oldest review copies are deleted past this.
pub const REVIEW_MAX_GB: u64 = 100;
/// recorder.py uses 1e9 bytes per GB.
pub const BYTES_PER_GB: u64 = 1_000_000_000;
/// Match id = PLATFORM_<gameId>.
pub const PLATFORM: &str = "NA1";
/// Solo/duo + flex: kept in ORIGINALS under the champion folders.
pub const RANKED_QUEUES: &[u32] = &[420, 440];
/// Ranked solo/duo, the only queue Regimen tracks; review copies are made only for these.
pub const UPLOAD_QUEUES: &[u32] = &[420];
/// Unranked folder keeps only the newest this many videos.
pub const UNRANKED_KEEP: usize = 3;

pub const UNRANKED_DIR_NAME: &str = "Unranked";
/// Fortnite recordings: <home>\Fortnite, never counted by the League caps.
pub const FORTNITE_DIR: &str = "Fortnite";
/// Oldest Fortnite originals are deleted past this (settings `recording.fortniteCapGB`).
pub const FORTNITE_MAX_GB: u64 = 100;
pub const KEPT_DIR_NAME: &str = "Kept";
/// Clips Jason cuts from his recordings: `<home>\Clips`. Not a game folder: the library scan skips it and no cap or
/// cleanup may ever delete anything in it.
pub const CLIPS_DIR_NAME: &str = "Clips";
pub const UNKNOWN_CHAMPION: &str = "Unknown champion";
/// Name used in the original file name when the champion is missing or empty.
pub const DEFAULT_CHAMP_NAME: &str = "League";
pub const STATE_DIR_NAME: &str = ".league-recorder";
pub const QUEUE_FILE_NAME: &str = "queue.json";
pub const OFF_FILE_NAME: &str = "switched-off";
/// `rift-recorder ctl quit` from another Windows session (SSH = session 0 can't see the tray window) leaves this file;
/// the running app quits within ~1 s when it appears (only if it is under a minute old).
pub const QUIT_FILE_NAME: &str = "quit-request";

/// `<userprofile>\Videos\Rift Recorder`
pub fn default_home(userprofile: &Path) -> PathBuf {
    DEFAULT_HOME_REL.iter().fold(userprofile.to_path_buf(), |p, c| p.join(c))
}

/// The recordings home in force for settings `recording.home`: empty = the default under the profile.
pub fn home_for(setting: &str, userprofile: &Path) -> PathBuf {
    if setting.trim().is_empty() {
        default_home(userprofile)
    } else {
        PathBuf::from(setting.trim())
    }
}

/// Folder layout. The app passes the Windows paths in; the library never reads the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub originals: PathBuf,
    pub review: PathBuf,
    pub state: PathBuf,
}

impl Paths {
    /// The default layout. `userprofile` is %USERPROFILE%: recordings in `<profile>\Videos\Rift Recorder`, state in
    /// `<profile>\.league-recorder`.
    pub fn default_windows(userprofile: &Path) -> Self {
        Paths::with_home(&default_home(userprofile), &userprofile.join(STATE_DIR_NAME))
    }

    /// The Windows layout with another originals folder (settings `recording.home`): the review copies folder lives
    /// under it, `state` stays where it is.
    pub fn with_home(home: &Path, state: &Path) -> Self {
        Paths { originals: home.to_path_buf(), review: home.join(REVIEW_DIR_NAME), state: state.to_path_buf() }
    }

    /// Same shape as the Windows layout, under `root` (for tests).
    pub fn under(root: &Path) -> Self {
        Paths {
            originals: root.join("RECORDINGS").join("League"),
            review: root.join("LeagueReview"),
            state: root.join(STATE_DIR_NAME),
        }
    }

    /// ORIGINALS\Unranked
    pub fn unranked(&self) -> PathBuf {
        self.originals.join(UNRANKED_DIR_NAME)
    }

    /// ORIGINALS\Fortnite
    pub fn fortnite(&self) -> PathBuf {
        self.originals.join(FORTNITE_DIR)
    }

    /// ORIGINALS\Kept
    pub fn kept(&self) -> PathBuf {
        self.originals.join(KEPT_DIR_NAME)
    }

    /// ORIGINALS\Clips
    pub fn clips(&self) -> PathBuf {
        self.originals.join(CLIPS_DIR_NAME)
    }

    /// state\queue.json
    pub fn queue_file(&self) -> PathBuf {
        self.state.join(QUEUE_FILE_NAME)
    }

    /// state\switched-off
    pub fn off_file(&self) -> PathBuf {
        self.state.join(OFF_FILE_NAME)
    }

    /// state\quit-request
    pub fn quit_file(&self) -> PathBuf {
        self.state.join(QUIT_FILE_NAME)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_layout_matches_recorder_py() {
        let up = Path::new(r"C:\Users\player");
        let p = Paths::default_windows(up);
        assert_eq!(p.originals, up.join("Videos").join("Rift Recorder"));
        assert_eq!(p.review, p.originals.join(".review"));
        assert_eq!(p.state, up.join(".league-recorder"));
        assert_eq!(p.queue_file(), p.state.join("queue.json"));
        assert_eq!(p.off_file(), p.state.join("switched-off"));
        assert_eq!(p.unranked(), p.originals.join("Unranked"));
        assert_eq!(p.kept(), p.originals.join("Kept"));
    }

    #[test]
    fn with_home_moves_originals_and_review_but_not_state() {
        let up = Path::new(r"C:\Users\player");
        let state = up.join(STATE_DIR_NAME);
        let p = Paths::with_home(&default_home(up), &state);
        assert_eq!(p, Paths::default_windows(up), "the default home gives the default layout");
        let p = Paths::with_home(Path::new(r"D:\Games"), &state);
        assert_eq!((p.originals, p.review, p.state), (PathBuf::from(r"D:\Games"), Path::new(r"D:\Games").join(".review"), state));
    }

    #[test]
    fn home_for_empty_is_the_default() {
        let up = Path::new(r"C:\Users\player");
        assert_eq!(home_for("", up), default_home(up));
        assert_eq!(home_for("  ", up), default_home(up));
        assert_eq!(home_for(r"G:\LeagueReview", up), PathBuf::from(r"G:\LeagueReview"));
    }

    #[test]
    fn under_builds_test_layout() {
        let root = Path::new("/tmp-root");
        let p = Paths::under(root);
        assert_eq!(p.originals, root.join("RECORDINGS").join("League"));
        assert_eq!(p.review, root.join("LeagueReview"));
        assert_eq!(p.kept(), root.join("RECORDINGS").join("League").join("Kept"));
    }

    #[test]
    fn constants_match_recorder_py() {
        assert_eq!(ORIGINALS_MAX_GB, 200);
        assert_eq!(REVIEW_MAX_GB, 100);
        assert_eq!(PLATFORM, "NA1");
        assert_eq!(RANKED_QUEUES, &[420, 440]);
        assert_eq!(UPLOAD_QUEUES, &[420]);
        assert_eq!(UNRANKED_KEEP, 3);
        assert_eq!(BYTES_PER_GB, 1_000_000_000);
    }
}
