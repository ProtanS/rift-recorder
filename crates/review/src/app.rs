//! Shared state and the data logic behind the API (no sockets here, so it is testable).
use crate::lcu::{self, Fetch, LcuResult};
use crate::library::{self, Entry};
use crate::summary::{self, Me};
use crate::tracks::Ff;
use crate::util::{iso_utc, lcu_line, now_secs, track_outcome_line, write_atomic};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const CAP_BYTES: u64 = 200_000_000_000;
const PROBE_RETRY: Duration = Duration::from_secs(60);

pub struct App {
    pub home: PathBuf,
    pub state: PathBuf,
    pub token: String,
    pub ff: Ff,
    pub fetch: Fetch,
    /// minimize | maximize | restore | close | drag; false = unknown action
    pub window: Box<dyn Fn(&str) -> bool + Send + Sync>,
    pub notes_lock: Mutex<()>,
    pub keep_lock: Mutex<()>,
    pub settings_lock: Mutex<()>,
    summaries: Mutex<HashMap<String, Value>>,
    /// id -> (audio streams, Some(when) if that is a cached ffprobe failure, retried after PROBE_RETRY)
    track_counts: Mutex<HashMap<String, (usize, Option<Instant>)>>,
    probe_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// the scanned library; rebuilt by /api/library, on an id miss / vanished file, and after keep/unkeep
    lib: Mutex<Option<Arc<Vec<Entry>>>>,
    /// set by server::serve so request handlers can start background work
    pub self_ref: std::sync::OnceLock<std::sync::Weak<App>>,
    extract_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    log: Mutex<Option<std::fs::File>>,
    /// "<match>.<kind>" cache hits already logged (one line per file per run)
    cache_logged: Mutex<HashSet<String>>,
}

pub struct GameData {
    pub game: Option<Value>,
    pub timeline: Option<Value>,
    pub me: Option<Me>,
    pub lcu: &'static str,
}

impl App {
    pub fn new(home: PathBuf, state: PathBuf, token: String, ff: Ff, fetch: Fetch, window: Box<dyn Fn(&str) -> bool + Send + Sync>) -> App {
        let _ = std::fs::create_dir_all(&state);
        let log = std::fs::OpenOptions::new().create(true).append(true).open(state.join("review.log")).ok();
        App { home, state, token, ff, fetch, window, notes_lock: Mutex::new(()), keep_lock: Mutex::new(()), settings_lock: Mutex::new(()), summaries: Mutex::new(HashMap::new()), track_counts: Mutex::new(HashMap::new()), probe_locks: Mutex::new(HashMap::new()), lib: Mutex::new(None), self_ref: std::sync::OnceLock::new(), extract_locks: Mutex::new(HashMap::new()), log: Mutex::new(log), cache_logged: Mutex::new(HashSet::new()) }
    }

    /// `<state>\..\settings.json` = %USERPROFILE%\.rift-recorder\settings.json (state is ...\.rift-recorder\review).
    pub fn settings_path(&self) -> PathBuf {
        self.state.parent().unwrap_or(&self.state).join(rift_core::settings::FILE_NAME)
    }

    /// `%USERPROFILE%\.rift-recorder`: settings.json, status.json, update.json, update-request live here.
    pub fn settings_dir(&self) -> PathBuf {
        self.state.parent().unwrap_or(&self.state).to_path_buf()
    }

    /// What the feedback diagnostics are made of, read from this PC now.
    pub fn diagnostic_sources(&self) -> crate::feedback::Sources {
        crate::feedback::gather(&self.settings_dir(), &self.state, env!("CARGO_PKG_VERSION"))
    }

    /// The GET /api/settings (and PUT answer) body.
    pub fn settings_json(&self, s: &rift_core::settings::Settings) -> Value {
        let supported = self.settings_path().with_file_name(rift_core::settings::SUPPORTED_FILE_NAME);
        let reads = std::fs::read_to_string(supported)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v.get("keys").cloned())
            .filter(Value::is_array)
            .unwrap_or_else(|| Value::Array(vec![]));
        serde_json::json!({"settings": s, "defaults": rift_core::settings::defaults(), "path": self.settings_path().to_string_lossy(), "recorderReads": reads})
    }

    pub fn load_settings(&self) -> rift_core::settings::Settings {
        let (s, bad) = rift_core::settings::load_checked(&self.settings_path());
        if let Some(b) = bad {
            self.log(&format!("settings.json was corrupt, moved to {}", b.display()));
        }
        s
    }

    pub fn log(&self, msg: &str) {
        if let Some(f) = self.log.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{} {msg}", iso_utc(now_secs()));
        }
    }

    /// One League-client GET, timed and logged (path, status, ms; never the lockfile password or auth header).
    fn lcu_get(&self, path: &str) -> LcuResult {
        let t = Instant::now();
        let r = (self.fetch)(path);
        let ms = t.elapsed().as_millis();
        let line = match &r {
            LcuResult::Ok(_) => lcu_line(path, Some(200), "", ms),
            LcuResult::NotFound(code) => lcu_line(path, Some(*code), "", ms),
            LcuResult::ClientClosed => lcu_line(path, None, "client closed or did not answer", ms),
        };
        self.log(&line);
        r
    }

    // ---- LCU cache -------------------------------------------------------------------------------------------------
    fn mdir(&self) -> PathBuf {
        self.state.join("matches")
    }

    fn cache_file(&self, mid: &str, kind: &str) -> PathBuf {
        self.mdir().join(format!("{mid}.{kind}.json"))
    }

    fn read_json(path: &Path) -> Option<Value> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }

    fn champions(&self, allow_fetch: bool) -> Option<Value> {
        let f = self.state.join("champions.json");
        if let Some(v) = Self::read_json(&f) {
            return Some(v);
        }
        if !allow_fetch {
            return None;
        }
        if let LcuResult::Ok(t) = self.lcu_get(lcu::CHAMPIONS_PATH) {
            let v: Value = serde_json::from_str(&t).ok()?;
            let _ = write_atomic(&f, t.as_bytes());
            return Some(v);
        }
        None
    }

    /// "me": the saved answer; else (client open) the participant with the current summoner's puuid, saved; else the
    /// participant playing the sidecar's champion (not saved).
    fn resolve_me(&self, e: &Entry, mid: &str, game: &Value, allow_fetch: bool) -> Option<Me> {
        if let Some(me) = Self::read_json(&self.cache_file(mid, "me")).and_then(|v| Me::from_json(&v)) {
            return Some(me);
        }
        if allow_fetch {
            if let LcuResult::Ok(t) = self.lcu_get(lcu::SUMMONER_PATH) {
                let puuid = serde_json::from_str::<Value>(&t).ok().and_then(|v| v.get("puuid").and_then(Value::as_str).map(str::to_string));
                if let Some(me) = puuid.and_then(|p| summary::me_by_puuid(game, &p)) {
                    let _ = write_atomic(&self.cache_file(mid, "me"), me.to_json().to_string().as_bytes());
                    return Some(me);
                }
            }
        }
        let champ = e.champion()?;
        let cid = summary::champion_id_by_name(&self.champions(allow_fetch)?, &champ)?;
        summary::me_by_champion(game, cid)
    }

    /// The trimmed "match" for the library list; cached files only, never the network. Only found summaries are memoised.
    pub fn summary_for(&self, e: &Entry) -> Option<Value> {
        let mid = e.match_id.as_deref()?;
        if let Some(s) = self.summaries.lock().unwrap().get(mid) {
            return Some(s.clone());
        }
        let game = Self::read_json(&self.cache_file(mid, "game"))?;
        let me = self.resolve_me(e, mid, &game, false)?;
        let s = summary::summarize(&game, &me)?;
        self.summaries.lock().unwrap().insert(mid.to_string(), s.clone());
        Some(s)
    }

    /// Cached answers, else fetched from the League client (and cached). A closed client gives nulls + "client-closed".
    pub fn load_game(&self, e: &Entry) -> GameData {
        let (Some(mid), Some(gid)) = (e.match_id.as_deref(), e.game_id()) else { return GameData { game: None, timeline: None, me: None, lcu: "not-found" } };
        // one load per match at a time: concurrent callers wait, then find the first one's cache files (review.log showed
        // three identical game-timelines fetches of one match)
        static LOADING: Mutex<Option<HashMap<String, Arc<Mutex<()>>>>> = Mutex::new(None);
        let gate = LOADING.lock().unwrap_or_else(|er| er.into_inner()).get_or_insert_with(Default::default).entry(mid.to_string()).or_default().clone();
        let _one = gate.lock().unwrap_or_else(|er| er.into_inner());
        let status = std::cell::Cell::new("ok");
        let get = |kind: &str, path: String| -> Option<Value> {
            let f = self.cache_file(mid, kind);
            if let Some(v) = Self::read_json(&f) {
                if self.cache_logged.lock().unwrap().insert(format!("{mid}.{kind}")) {
                    self.log(&format!("LCU {path}: cached ({mid}.{kind}.json), client not asked"));
                }
                return Some(v);
            }
            match self.lcu_get(&path) {
                LcuResult::Ok(t) => {
                    let v: Value = serde_json::from_str(&t).ok()?;
                    if let Err(er) = write_atomic(&f, t.as_bytes()) {
                        self.log(&format!("cache write {}: {er}", f.display()));
                    }
                    Some(v)
                }
                LcuResult::ClientClosed => {
                    if kind == "game" {
                        status.set("client-closed");
                    }
                    None
                }
                LcuResult::NotFound(_) => {
                    if kind == "game" {
                        status.set("not-found");
                    }
                    None
                }
            }
        };
        let game = get("game", lcu::game_path(gid));
        let timeline = if game.is_some() || status.get() == "ok" { get("timeline", lcu::timeline_path(gid)) } else { None };
        let me = game.as_ref().and_then(|g| self.resolve_me(e, mid, g, true));
        GameData { game, timeline, me, lcu: status.get() }
    }

    // ---- tracks ----------------------------------------------------------------------------------------------------
    fn cached_count(&self, id: &str) -> Option<usize> {
        match self.track_counts.lock().unwrap().get(id) {
            Some((n, None)) => Some(*n),
            Some((n, Some(at))) if at.elapsed() < PROBE_RETRY => Some(*n),
            _ => None,
        }
    }

    /// Audio stream count: cached per game (a failure too, for a minute); concurrent callers share one ffprobe.
    pub fn audio_track_count(&self, e: &Entry) -> usize {
        if let Some(n) = self.cached_count(&e.id) {
            return n;
        }
        let lock = self.probe_locks.lock().unwrap().entry(e.id.clone()).or_default().clone();
        let _g = lock.lock().unwrap();
        if let Some(n) = self.cached_count(&e.id) {
            return n; // the caller that held the lock before us already probed
        }
        match crate::tracks::probe_audio_count(&self.ff, &e.abs) {
            Ok((n, route)) => {
                self.log(&format!("tracks {}: {n} audio via {route}", e.id));
                self.track_counts.lock().unwrap().insert(e.id.clone(), (n, None));
                n
            }
            Err(er) => {
                self.log(&format!("tracks {}: {er}", e.id));
                self.track_counts.lock().unwrap().insert(e.id.clone(), (1, Some(Instant::now())));
                1
            }
        }
    }

    /// Starts the ffprobe for this game on a background thread so /api/tracks (or a track request) finds it cached.
    pub fn prewarm_tracks(&self, e: &Entry) {
        let Some(app) = self.self_ref.get().and_then(std::sync::Weak::upgrade) else { return };
        if self.cached_count(&e.id).is_some() {
            return;
        }
        let e = e.clone();
        let _ = std::thread::Builder::new().name("review-probe".into()).spawn(move || {
            app.audio_track_count(&e);
        });
    }

    pub fn track_file(&self, id: &str, n: usize) -> PathBuf {
        self.state.join("tracks").join(id).join(format!("{n}.m4a"))
    }

    /// The extracted track n (n >= 2), extracting it once; concurrent requests for it wait for the first.
    pub fn ensure_track(&self, e: &Entry, n: usize) -> Result<PathBuf, (u16, String)> {
        let dest = self.track_file(&e.id, n);
        if dest.is_file() {
            return Ok(dest);
        }
        let count = self.audio_track_count(e);
        if n < 2 || n > count {
            return Err((404, format!("no audio track {n} (the video has {count})")));
        }
        let lock = self.extract_locks.lock().unwrap().entry(format!("{}/{n}", e.id)).or_default().clone();
        let _g = lock.lock().unwrap();
        if dest.is_file() {
            return Ok(dest);
        }
        self.log(&format!("extracting track {n} of {}", e.id));
        let t = Instant::now();
        let routed = crate::tracks::extract(&self.ff, &e.abs, n, &dest);
        let route = routed.as_ref().copied().unwrap_or("none");
        let res = routed.map(|_| std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0));
        self.log(&format!("{} (via {route})", track_outcome_line(n, &e.id, t.elapsed().as_millis(), &res)));
        res.map_err(|er| (500, er))?;
        Ok(dest)
    }

    // ---- library ---------------------------------------------------------------------------------------------------
    pub fn entry_json(&self, e: &Entry) -> Value {
        e.to_json(self.summary_for(e))
    }

    /// Rescans the disk and replaces the cache.
    pub fn rescan(&self) -> Arc<Vec<Entry>> {
        let games = Arc::new(library::scan(&self.home));
        *self.lib.lock().unwrap() = Some(games.clone());
        games
    }

    /// One game by id from the cache; a miss (new game) or a file that moved/vanished rescans once.
    pub fn find(&self, id: &str) -> Option<Entry> {
        let cached = self.lib.lock().unwrap().clone();
        if let Some(e) = cached.as_ref().and_then(|c| c.iter().find(|e| e.id == id)) {
            if e.abs.is_file() {
                return Some(e.clone());
            }
        }
        self.rescan().iter().find(|e| e.id == id).cloned()
    }

    pub fn library_json(&self) -> Value {
        let games = self.rescan();
        let used: u64 = games.iter().map(|g| g.size).sum();
        let list: Vec<Value> = games.iter().map(|g| self.entry_json(g)).collect();
        json!({"home": self.home.to_string_lossy(), "games": list, "disk": {"usedBytes": used, "freeBytes": free_bytes(&self.home), "capBytes": CAP_BYTES}})
    }

    /// Queue of a game (for the unkeep destination): the cached match's, else the one the recorder wrote into the
    /// sidecar (new files since wave 3), else unknown (= treated like ranked by `unkeep_folder`).
    pub fn cached_queue(&self, e: &Entry) -> Option<u32> {
        let cached = e.match_id.as_deref().and_then(|m| Self::read_json(&self.cache_file(m, "game"))).and_then(|g| g.get("queueId")?.as_u64());
        cached.or_else(|| e.sidecar.as_ref()?.get("queue")?.as_u64()).map(|q| q as u32)
    }
}

#[cfg(windows)]
pub fn free_bytes(p: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    let w: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free = 0u64;
    unsafe {
        let _ = windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), None, None);
    }
    free
}

#[cfg(not(windows))]
pub fn free_bytes(_p: &Path) -> u64 {
    0
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::library::scan;

    pub fn test_app(name: &str, fetch: Fetch) -> (App, PathBuf) {
        let root = std::env::temp_dir().join(format!("rift-review-app-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&root);
        let home = root.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let ff = Ff { ffmpeg: "ffmpeg".into(), ffprobe: "ffprobe".into() };
        (App::new(home, root.join("state"), "t".repeat(32), ff, fetch, Box::new(|_| true)), root)
    }

    fn sample_files(home: &Path) {
        std::fs::create_dir_all(home.join("Rengar")).unwrap();
        std::fs::write(home.join("Rengar").join("g (NA1_4000001310).mp4"), "x").unwrap();
        std::fs::write(home.join("Rengar").join("g (NA1_4000001310).json"), r#"{"match_id":"NA1_4000001310","champion":"Rengar","recorded":"x","duration_s":1,"loading_trimmed":true,"original":"x","marks":[]}"#).unwrap();
    }

    const GAME: &str = include_str!("../../../fixtures/raw/lcu-games-4000001310-ranked.json");
    const TL: &str = include_str!("../../../fixtures/raw/lcu-game-timelines-4000001310-ranked.json");

    fn fake_client(open: bool) -> Fetch {
        Box::new(move |path| {
            if !open {
                return LcuResult::ClientClosed;
            }
            if path.ends_with("/games/4000001310") {
                LcuResult::Ok(GAME.to_string())
            } else if path.ends_with("/game-timelines/4000001310") {
                LcuResult::Ok(TL.to_string())
            } else if path == lcu::SUMMONER_PATH {
                LcuResult::Ok(r#"{"puuid":"00000000-fake-puuid-0007"}"#.into())
            } else {
                LcuResult::NotFound(404)
            }
        })
    }

    #[test]
    fn queue_comes_from_the_cached_match_else_the_sidecar() {
        let (app, root) = test_app("queue", fake_client(false));
        sample_files(&app.home);
        let e = app.find("NA1_4000001310").unwrap();
        assert_eq!(app.cached_queue(&e), None, "no cache, no queue in the sidecar");
        std::fs::write(e.abs.with_extension("json"), r#"{"match_id":"NA1_4000001310","champion":"Rengar","queue":2400,"marks":[]}"#).unwrap();
        let e = app.rescan().iter().find(|g| g.id == "NA1_4000001310").cloned().unwrap();
        assert_eq!(app.cached_queue(&e), Some(2400), "the sidecar's queue");
        let f = app.cache_file("NA1_4000001310", "game");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, GAME).unwrap();
        assert_eq!(app.cached_queue(&e), Some(420), "the cached match wins");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn library_is_cached_between_requests() {
        let (app, root) = test_app("libcache", fake_client(false));
        sample_files(&app.home);
        let e = app.find("NA1_4000001310").unwrap(); // miss -> scan
        assert_eq!(e.sidecar.as_ref().unwrap()["champion"], "Rengar");
        // change the sidecar on disk: a cached lookup must not re-read it
        std::fs::write(e.abs.with_extension("json"), r#"{"match_id":"NA1_4000001310","champion":"Changed"}"#).unwrap();
        assert_eq!(app.find("NA1_4000001310").unwrap().sidecar.unwrap()["champion"], "Rengar");
        // a game that is not cached yet is found by one rescan
        std::fs::write(app.home.join("new (NA1_9).mp4"), "x").unwrap();
        assert!(app.find("NA1_9").is_some());
        assert!(app.find("NA1_404").is_none());
        // /api/library refreshes the cache
        let lib = app.library_json();
        assert_eq!(lib["games"].as_array().unwrap().len(), 2);
        assert_eq!(app.find("NA1_4000001310").unwrap().sidecar.unwrap()["champion"], "Changed");
        // a file moved away (keep by another program) is found at its new place
        let kept = app.home.join("Kept");
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::rename(app.home.join("new (NA1_9).mp4"), kept.join("new (NA1_9).mp4")).unwrap();
        assert_eq!(app.find("NA1_9").unwrap().folder, "Kept");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    fn script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn probe_is_cached_and_a_failure_too() {
        let (mut app, root) = test_app("probe", fake_client(false));
        let count = root.join("probe.count");
        let probe = root.join("fake-ffprobe");
        script(&probe, &format!("echo x >> '{}'\nsleep 0.2\nprintf '1\\n2\\n3\\n'", count.display()));
        app.ff.ffprobe = probe;
        sample_files(&app.home);
        let app = Arc::new(app);
        let e = app.find("NA1_4000001310").unwrap();
        let hs: Vec<_> = (0..4).map(|_| { let (a, e) = (app.clone(), e.clone()); std::thread::spawn(move || a.audio_track_count(&e)) }).collect();
        for h in hs {
            assert_eq!(h.join().unwrap(), 3);
        }
        assert_eq!(app.audio_track_count(&e), 3);
        assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 1, "one ffprobe for five callers");
        // a failing probe is remembered too (answers 1 without running again)
        let (mut app2, root2) = test_app("probefail", fake_client(false));
        let count2 = root2.join("probe.count");
        let bad = root2.join("fake-ffprobe");
        script(&bad, &format!("echo x >> '{}'\nexit 1", count2.display()));
        app2.ff.ffprobe = bad;
        sample_files(&app2.home);
        let e2 = app2.find("NA1_4000001310").unwrap();
        assert_eq!(app2.audio_track_count(&e2), 1);
        assert_eq!(app2.audio_track_count(&e2), 1);
        assert_eq!(std::fs::read_to_string(&count2).unwrap().lines().count(), 1);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(root2);
    }

    #[cfg(unix)]
    #[test]
    fn the_same_track_is_never_extracted_twice_at_once() {
        let (mut app, root) = test_app("extract", fake_client(false));
        let runs = root.join("ffmpeg.count");
        let (probe, ffm) = (root.join("fake-ffprobe"), root.join("fake-ffmpeg"));
        script(&probe, "printf '1\\n2\\n'");
        // the output file is the last argument
        script(&ffm, &format!("echo x >> '{}'\nsleep 0.4\nfor last; do :; done\necho audio > \"$last\"", runs.display()));
        app.ff = Ff { ffmpeg: ffm, ffprobe: probe };
        sample_files(&app.home);
        let app = Arc::new(app);
        let e = app.find("NA1_4000001310").unwrap();
        let hs: Vec<_> = (0..4).map(|_| { let (a, e) = (app.clone(), e.clone()); std::thread::spawn(move || a.ensure_track(&e, 2)) }).collect();
        for h in hs {
            let p = h.join().unwrap().unwrap();
            assert!(p.is_file());
        }
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1, "ffmpeg ran once");
        assert!(matches!(app.ensure_track(&e, 3), Err((404, _))));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn closed_client_gives_nulls_and_no_cache() {
        let (app, root) = test_app("closed", fake_client(false));
        sample_files(&app.home);
        let e = scan(&app.home).remove(0);
        let g = app.load_game(&e);
        assert!(g.game.is_none() && g.timeline.is_none() && g.me.is_none());
        assert_eq!(g.lcu, "client-closed");
        assert!(app.summary_for(&e).is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn open_client_is_fetched_cached_then_served_offline() {
        let (app, root) = test_app("open", fake_client(true));
        sample_files(&app.home);
        let e = scan(&app.home).remove(0);
        let g = app.load_game(&e);
        assert_eq!(g.lcu, "ok");
        assert!(g.game.is_some() && g.timeline.is_some());
        assert_eq!(g.me.as_ref().unwrap().participant_id, 1);
        assert!(app.state.join("matches").join("NA1_4000001310.game.json").is_file());
        assert!(app.state.join("matches").join("NA1_4000001310.timeline.json").is_file());
        // the library now carries the summary
        let lib = app.library_json();
        assert_eq!(lib["games"][0]["match"]["k"], 5);
        assert_eq!(lib["games"][0]["match"]["win"], false);
        assert_eq!(lib["disk"]["capBytes"], 200_000_000_000u64);
        assert_eq!(lib["games"][0]["sidecar"]["champion"], "Rengar");
        // a second app with a closed client still serves everything from the cache
        let app2 = App::new(app.home.clone(), app.state.clone(), "t".repeat(32), app.ff.clone(), fake_client(false), Box::new(|_| true));
        let g2 = app2.load_game(&e);
        assert_eq!(g2.lcu, "ok");
        assert!(g2.game.is_some() && g2.me.is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn concurrent_loads_of_one_match_fetch_once() {
        let open = fake_client(true);
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n2 = n.clone();
        let fetch: Fetch = Box::new(move |p| {
            if p.contains("timeline") {
                n2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            open(p)
        });
        let (app, root) = test_app("coalesce", fetch);
        sample_files(&app.home);
        let app = Arc::new(app);
        let e = scan(&app.home).remove(0);
        let hs: Vec<_> = (0..3).map(|_| { let (a, e) = (app.clone(), e.clone()); std::thread::spawn(move || a.load_game(&e)) }).collect();
        for h in hs {
            let g = h.join().unwrap();
            assert!(g.game.is_some() && g.timeline.is_some());
        }
        assert_eq!(n.load(std::sync::atomic::Ordering::SeqCst), 1, "one timeline fetch");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn unknown_game_and_no_match_id() {
        let (app, root) = test_app("nf", fake_client(true));
        std::fs::write(app.home.join("a (NA1_1).mp4"), "x").unwrap();
        std::fs::write(app.home.join("plain.mp4"), "x").unwrap();
        for e in scan(&app.home) {
            let g = app.load_game(&e);
            assert_eq!(g.lcu, "not-found", "{}", e.id);
            assert!(g.game.is_none());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn fallback_me_by_champion_when_puuid_unknown() {
        let open = fake_client(true);
        let fetch: Fetch = Box::new(move |p| if p == lcu::SUMMONER_PATH { LcuResult::Ok(r#"{"puuid":"someone-else"}"#.into()) } else if p == lcu::CHAMPIONS_PATH { LcuResult::Ok(r#"[{"id":887,"name":"Gwen","alias":"Gwen"},{"id":107,"name":"Rengar","alias":"Rengar"}]"#.into()) } else { open(p) });
        let (app, root) = test_app("fb", fetch);
        sample_files(&app.home);
        let e = scan(&app.home).remove(0);
        // sidecar says Rengar (107): Rengar is p2 in this game, the only one playing him
        let g = app.load_game(&e);
        assert_eq!(g.me.unwrap().participant_id, 2);
        let _ = std::fs::remove_dir_all(root);
    }
}
