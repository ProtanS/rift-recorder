//! Startup configuration: production (the real folders and machine-wide names) or test mode (`--test-root`), where
//! nothing the live recorder.py uses is touched. No Windows dependency.
use rift_core::config::Paths;
use std::path::{Path, PathBuf};

/// recorder.py's LOCK_PORT: the single-instance guard. The production app uses the same port, so it can never run
/// beside recorder.py (and phase 3's cut-over leaves exactly one of them).
pub const LOCK_PORT: u16 = 47811;
/// Test mode uses another port (and must never exit just because recorder.py holds 47811).
pub const TEST_LOCK_PORT: u16 = 47821;
/// Settings integrations.streamConsolePing sends each mark press here as the UDP datagram "clip" (a stream tool can
/// listen; the port is recorder.py's, where Jason's Stream Console listens).
pub const CONSOLE_UDP: (&str, u16) = ("127.0.0.1", 47811);
pub const FPS_TASK: &str = "League FPS Log";

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_NOREPEAT: u32 = 0x4000;
pub const VK_F3: u32 = 0x72;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub test_root: Option<PathBuf>,
    pub paths: Paths,
    pub lock_port: u16,
    pub hotkey_mods: u32,
    pub hotkey_vk: u32,
    /// "Ctrl+Shift+Alt+" in test mode, "" in production (see `hotkey_label`)
    pub hotkey_prefix: &'static str,
    /// other F-keys to try with the same modifiers when the first is taken by another app (test mode only)
    pub hotkey_fallbacks: Vec<u32>,
    /// may forward mark presses over UDP (production only; settings integrations.streamConsolePing decides)
    pub udp_ping: bool,
    /// may hand games to the FPS logger (production only; settings integrations.fpsLog decides)
    pub fps_handoff: bool,
    /// may run the alert command (production only, `--alerts` in test mode; settings integrations.alertCommand decides)
    pub alerts: bool,
    pub log_file: PathBuf,
    /// %USERPROFILE%\.rift-recorder\settings.json (read at launch and at each game start; live.rs)
    pub settings_file: PathBuf,
    /// FortniteGame.log (env RIFT_FORTNITE_LOG overrides it, for tests)
    pub fortnite_log: PathBuf,
    /// status.json, next to the settings file
    pub status_file: PathBuf,
    /// publish settings-supported.json at launch (production only)
    pub write_supported: bool,
    /// window class of the game window ("RiotWindowClass"; the test window's class when simulating)
    pub window_class: String,
    pub simulate: Option<PathBuf>,
    /// keep the console (stdout, Ctrl+C) instead of freeing it
    pub console: bool,
    /// with --simulate: stay running when the scenario is over
    pub keep: bool,
    /// `--after-update`: started by the updater right after it swapped the files; the old process may still hold the
    /// single-instance port for a moment
    pub after_update: bool,
    pub no_audio: bool,
    /// test aid: press the tray menu's Quit this many seconds after start
    pub quit_after: Option<f64>,
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

pub(crate) fn is_absolute(p: &Path) -> bool {
    let s = p.to_string_lossy();
    let b = s.as_bytes();
    (b.len() >= 3 && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')) || s.starts_with('/') || s.starts_with("\\\\")
}

/// Components of a path, lower-cased, with `.` and `..` resolved and both kinds of separator, `\\?\` stripped.
pub fn norm(p: &Path) -> Vec<String> {
    let s = p.to_string_lossy().replace('/', "\\");
    let s = s.trim_start_matches("\\\\?\\");
    let mut out: Vec<String> = Vec::new();
    for c in s.split('\\').filter(|c| !c.is_empty() && *c != ".") {
        if c == ".." {
            out.pop();
        } else {
            out.push(c.to_lowercase());
        }
    }
    out
}

/// One path is the other or lies inside it (compared by whole components, so `League2` is not inside `League`).
pub fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (norm(a), norm(b));
    let n = a.len().min(b.len());
    n > 0 && a[..n] == b[..n]
}

impl AppConfig {
    pub fn parse(args: &[String], userprofile: &Path) -> Result<AppConfig, String> {
        let flag = |n: &str| args.iter().any(|a| a == n);
        let test_root = arg(args, "--test-root").map(PathBuf::from);
        let simulate = arg(args, "--simulate").map(PathBuf::from);
        if args.iter().any(|a| a == "--test-root") && test_root.is_none() {
            return Err("--test-root needs a folder".into());
        }
        if let Some(r) = &test_root {
            if !is_absolute(r) {
                return Err(format!("--test-root {} must be an absolute path", r.display()));
            }
        }
        if simulate.is_some() && test_root.is_none() {
            return Err("--simulate needs --test-root (a simulated game must never touch the real folders)".into());
        }
        let test = test_root.is_some();
        let paths = match &test_root {
            Some(r) => Paths::under(r),
            None => Paths::default_windows(userprofile),
        };
        if test_root.is_some() {
            // the real folders: the default layout and the recordings home set in settings.json (if any)
            let real = Paths::default_windows(userprofile);
            let set = rift_core::settings::load(&rift_core::settings::settings_path(userprofile)).recording.home;
            let mut reals = vec![("recordings folder", real.originals.clone()), ("review folder", real.review.clone()), ("state folder", real.state.clone())];
            if !set.trim().is_empty() {
                reals.push(("recordings folder (settings recording.home)", PathBuf::from(set.trim())));
            }
            for (name, t) in [("recordings", &paths.originals), ("review", &paths.review), ("state", &paths.state)] {
                for (rname, r) in &reals {
                    if overlaps(t, r) {
                        return Err(format!("test {name} folder {} overlaps the real {rname} ({}): pick another --test-root", t.display(), r.display()));
                    }
                }
            }
        }
        let log_file = paths.state.join("rift-recorder.log");
        // test aids: another settings file (so a test never touches the real one) and another Fortnite log
        let settings_file = std::env::var_os("RIFT_SETTINGS").map(PathBuf::from).unwrap_or_else(|| rift_core::settings::settings_path(userprofile));
        let fortnite_log = std::env::var_os("RIFT_FORTNITE_LOG").map(PathBuf::from).unwrap_or_else(|| {
            let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| userprofile.join("AppData").join("Local"));
            local.join("FortniteGame").join("Saved").join("Logs").join("FortniteGame.log")
        });
        let status_file = rift_core::status::status_path(&settings_file);
        Ok(AppConfig {
            fortnite_log,
            status_file,
            paths,
            lock_port: if test { TEST_LOCK_PORT } else { LOCK_PORT },
            // test mode: a chord League and the usual overlays never use (Ctrl+F3 is League's champion-interaction key)
            hotkey_mods: if test { MOD_CONTROL | MOD_SHIFT | MOD_ALT | MOD_NOREPEAT } else { MOD_NOREPEAT },
            hotkey_vk: VK_F3,
            hotkey_prefix: if test { "Ctrl+Shift+Alt+" } else { "" },
            hotkey_fallbacks: if test { vec![0x78, 0x79, 0x7A] } else { Vec::new() }, // F9, F10, F11
            udp_ping: !test,
            fps_handoff: !test,
            alerts: !test || flag("--alerts"),
            log_file,
            settings_file,
            write_supported: !test,
            window_class: if simulate.is_some() { "RiftTestSrc".into() } else { arg(args, "--class").unwrap_or_else(|| "RiotWindowClass".into()) },
            simulate,
            test_root,
            console: flag("--console"),
            keep: flag("--keep"),
            after_update: flag("--after-update"),
            no_audio: flag("--no-audio"),
            quit_after: arg(args, "--quit-after").and_then(|s| s.parse().ok()),
        })
    }

    /// "Ctrl+Shift+Alt+F3" / "F3"
    pub fn hotkey_label(&self, vk: u32) -> String {
        format!("{}F{}", self.hotkey_prefix, vk.saturating_sub(0x6F))
    }

    pub fn test_mode(&self) -> bool {
        self.test_root.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn production_defaults_match_recorder_py() {
        let c = AppConfig::parse(&a(&["tray"]), Path::new(r"C:\Users\player")).unwrap();
        assert_eq!(c.lock_port, 47811);
        assert_eq!((c.hotkey_mods, c.hotkey_vk, c.hotkey_label(c.hotkey_vk)), (MOD_NOREPEAT, 0x72, "F3".to_string()));
        assert!(c.hotkey_fallbacks.is_empty(), "production owns F3 or says so");
        assert!(c.udp_ping && c.fps_handoff && c.alerts, "allowed; the settings decide (all off by default)");
        assert_eq!(c.paths.originals, Path::new(r"C:\Users\player").join("Videos").join("Rift Recorder"));
        assert_eq!(c.paths.review, c.paths.originals.join(".review"));
        assert_eq!(c.paths.state, Path::new(r"C:\Users\player").join(".league-recorder"));
        assert_eq!(c.window_class, "RiotWindowClass");
    }

    #[test]
    fn test_mode_isolates_everything() {
        let c = AppConfig::parse(&a(&["tray", "--test-root", r"G:\RECORDINGS\rift-test"]), Path::new(r"C:\Users\player")).unwrap();
        assert_eq!(c.lock_port, TEST_LOCK_PORT);
        assert_ne!(c.lock_port, LOCK_PORT);
        assert_eq!(c.hotkey_mods & (MOD_CONTROL | MOD_SHIFT | MOD_ALT), MOD_CONTROL | MOD_SHIFT | MOD_ALT, "not Ctrl+F3: League's");
        assert_eq!(c.hotkey_label(c.hotkey_vk), "Ctrl+Shift+Alt+F3");
        assert_eq!(c.hotkey_label(c.hotkey_fallbacks[0]), "Ctrl+Shift+Alt+F9");
        assert!(!c.udp_ping && !c.fps_handoff && !c.alerts);
        assert_eq!(c.paths.originals, Path::new(r"G:\RECORDINGS\rift-test").join("RECORDINGS").join("League"));
        assert_eq!(c.paths.review, Path::new(r"G:\RECORDINGS\rift-test").join("LeagueReview"));
        assert!(c.paths.state.starts_with(r"G:\RECORDINGS\rift-test"));
        assert!(c.log_file.starts_with(r"G:\RECORDINGS\rift-test"));
        let c = AppConfig::parse(&a(&["tray", "--test-root", r"G:\RECORDINGS\rift-test", "--alerts"]), Path::new("/")).unwrap();
        assert!(c.alerts);
    }

    #[test]
    fn simulate_needs_a_test_root_and_uses_the_test_window() {
        assert!(AppConfig::parse(&a(&["tray", "--simulate", "x.json"]), Path::new("/")).is_err());
        let c = AppConfig::parse(&a(&["tray", "--test-root", r"D:\t", "--simulate", "x.json"]), Path::new(r"C:\Users\player")).unwrap();
        assert_eq!(c.window_class, "RiftTestSrc");
    }

    #[test]
    fn real_folders_are_refused_however_they_are_spelled() {
        let up = Path::new(r"C:\Users\player");
        let bad = |root: &str| AppConfig::parse(&a(&["tray", "--test-root", root]), up).is_err();
        // the root puts the test folders ON the real ones
        assert!(bad(r"C:\Users\player"), "state would be the real .league-recorder");
        assert!(bad(r"c:\users\PLAYER\.\"), "case, dot");
        // inside a real folder
        assert!(bad(r"C:\Users\player\Videos\Rift Recorder\x"));
        assert!(bad(r"C:\Users\player\Videos\x\..\Rift Recorder"));
        assert!(bad(r"C:\Users\player\.league-recorder\t"));
        // not absolute
        assert!(bad("rift-test"));
        assert!(bad(r"..\x"));
        assert!(AppConfig::parse(&a(&["tray", "--test-root"]), up).is_err());
        // look-alikes are fine: whole components are compared, not substrings
        assert!(!bad(r"G:\RECORDINGS\rift-test"));
        assert!(!bad(r"G:\RECORDINGS\League2"));
        assert!(!bad(r"G:\RECORDINGS\Leagues-test"));
        assert!(!bad(r"D:\anything"));
        assert!(!bad(r"G:\RECORDINGS\rift-test-.league-recorder-notes"));
    }

    #[test]
    fn the_home_from_settings_is_refused_too() {
        // a profile whose settings.json moves the recordings home to G:\LeagueReview
        let up = std::env::temp_dir().join(format!("rift-cfg-{}", std::process::id()));
        let f = rift_core::settings::settings_path(&up);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, r#"{"recording":{"home":"G:\\LeagueReview"}}"#).unwrap();
        let bad = |root: &str| AppConfig::parse(&a(&["tray", "--test-root", root]), &up).is_err();
        assert!(bad(r"G:\"), "a drive root puts the test review folder (G:\\LeagueReview) on the real home");
        assert!(bad(r"g:/"), "other spelling");
        assert!(bad(r"G:\RECORDINGS\..\"), "dot-dot");
        assert!(bad(r"G:\LeagueReview\test"));
        assert!(!bad(r"G:\RECORDINGS\rift-test"));
        let _ = std::fs::remove_dir_all(&up);
    }

    #[test]
    fn overlaps_compares_components() {
        assert!(overlaps(Path::new(r"G:\a\b"), Path::new(r"g:/a")));
        assert!(overlaps(Path::new(r"G:\a"), Path::new(r"G:\a\b\c")));
        assert!(!overlaps(Path::new(r"G:\ab"), Path::new(r"G:\a")));
        assert!(!overlaps(Path::new(r"G:\a"), Path::new(r"H:\a")));
        assert_eq!(norm(Path::new(r"\\?\G:\x\.\y\..\z")), vec!["g:", "x", "z"]);
    }
}
