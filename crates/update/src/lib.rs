//! rift-update: automatic updates for the recorder (contract: briefs/CONTRACT-fortnite-onoff.md "Auto-update").
//!
//! Every update must carry an Ed25519 signature (`<zip>.sig`, sign.rs) from one of the keys built into the binary; the signature
//! is checked before the zip is downloaded and again before it is applied.
//!
//! One HTTPS GET of GitHub's releases/latest two minutes after start and then every 24 h (backoff on errors), on its own
//! low-priority thread; a strictly newer release is downloaded, SHA-256 verified, unzipped into
//! `<state_dir>\update\<version>\` and re-verified; `tick` then says `ApplyNow` when idle (auto, or the review window's
//! update-request file is fresh). `apply` swaps the files with a full rollback on any failure and says what to relaunch.
//! `tick` itself does nothing but compare two instants (plus one stat of the request file per second while an update is
//! waiting for a click). No work happens on any other thread than the check/download thread.
//!
//! Wiring (done by the integration step, not here): `cleanup_old(install)` at start; `Updater::new(..)`; `tick(now, idle)`
//! once a second; on `Some(Action::ApplyNow)` call `apply()` then `Relaunch::spawn_after_exit()` and quit; the review
//! window serves `state_json` / `write_request`.
mod error;
mod http;
#[cfg(not(windows))]
mod http_plain;
#[cfg(windows)]
mod http_win;
pub mod release;
pub mod sha256;
pub mod sign;
mod state;
mod swap;
pub mod version;
pub mod zipx;

pub use error::Error;
pub use http::{GetOpts, Http, SysHttp};
pub use state::{request_pending, state_json, write_request, REQUEST_FILE, STATE_FILE};
pub use swap::cleanup_old;

use error::{err, Ctx};
use serde_json::{json, Value};
use state::{unix_ms, Store};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_FEED: &str = "https://api.github.com/repos/ProtanS/rift-recorder/releases/latest";
/// Files every release zip must carry at its root.
pub const REQUIRED: &[&str] = &["rift-recorder.exe", "rift-review.exe", "WebView2Loader.dll"];
pub(crate) const MARKER: &str = ".verified";
/// Appended to the relaunch arguments: "I was started by an update, the old instance may still be exiting".
pub const AFTER_UPDATE_FLAG: &str = "--after-update";
const MAX_ZIP: u64 = 64 * 1024 * 1024;

/// The feed URL: env RIFT_UPDATE_URL (tests; same JSON shape, asset URLs may be http://127.0.0.1) or GitHub's.
pub fn feed_url() -> String {
    match std::env::var("RIFT_UPDATE_URL") {
        Ok(u) if !u.trim().is_empty() => u.trim().to_string(),
        _ => DEFAULT_FEED.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// A verified update is staged, the recorder is idle and the user (or auto) wants it: call `apply()`.
    ApplyNow,
}

/// What `apply` did and how to start the new recorder.
#[derive(Debug, Clone)]
pub struct Relaunch {
    /// <install_dir>\rift-recorder.exe (the new file; the running one is now rift-recorder.exe.old).
    pub exe: PathBuf,
    /// This process's arguments (without argv[0]): the new recorder starts the same way.
    pub args: Vec<OsString>,
    pub from: String,
    pub to: String,
}

impl Relaunch {
    /// Start the new recorder detached and return at once. The recorder's single-instance guard is a TCP port, so only use
    /// this when the old process has already released it; otherwise use `spawn_after_exit`.
    pub fn spawn(&self) -> std::io::Result<()> {
        let mut c = std::process::Command::new(&self.exe);
        c.args(&self.args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if let Some(d) = self.exe.parent() {
            c.current_dir(d);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        }
        c.spawn().map(|_| ())
    }

    /// Start the new recorder once THIS process has exited (so its single-instance TCP port is free), through a hidden PowerShell
    /// that blocks in `Wait-Process -Id <our pid> -Timeout 30` (no polling), then sleeps `grace_secs` and `Start-Process`es the
    /// exe with the same arguments (including --after-update). The command travels as -EncodedCommand: no quoting problems with
    /// any argument. Call it, then quit the recorder promptly.
    #[cfg(windows)]
    pub fn spawn_after_exit(&self, grace_secs: u32) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        let q = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let args: Vec<String> = self.args.iter().map(|a| a.to_string_lossy().to_string()).map(|a| if a.is_empty() || a.chars().any(char::is_whitespace) || a.contains('"') { format!("\"{}\"", a.replace('"', "\\\"")) } else { a }).collect();
        let dir = self.exe.parent().map(|p| p.display().to_string()).unwrap_or_default();
        let mut script = format!("$ErrorActionPreference='SilentlyContinue'; Wait-Process -Id {} -Timeout 30; Start-Sleep -Seconds {}; ", std::process::id(), grace_secs.min(10));
        script += &format!("Start-Process -FilePath {} -WorkingDirectory {}", q(&self.exe.display().to_string()), q(&dir));
        if !args.is_empty() {
            script += &format!(" -ArgumentList @({})", args.iter().map(|a| q(a)).collect::<Vec<_>>().join(","));
        }
        let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-EncodedCommand", &sign::b64_encode(&utf16)])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000 | 0x0000_0200) // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(windows))]
    pub fn spawn_after_exit(&self, _secs: u32) -> std::io::Result<()> {
        self.spawn()
    }
}

#[derive(Debug)]
enum Outcome {
    Staged,
    UpToDate,
    Failed,
}

struct Staged {
    version: String,
    dir: PathBuf,
}

pub struct Updater {
    install_dir: PathBuf,
    state_dir: PathBuf,
    current: String,
    feed: String,
    auto: bool,
    http: Arc<dyn Http>,
    store: Store,
    keys: Vec<sign::Key>,
    first_delay: Duration,
    interval: Duration,
    t0: Option<Instant>,
    next_check: Option<Instant>,
    failures: u32,
    rx: Option<Receiver<Outcome>>,
    staged: Option<Staged>,
    next_req_stat: Option<Instant>,
    apply_fail: Mutex<(u32, Option<Instant>)>,
    /// A manual request is waiting for the recorder to become idle (update.json state "waiting").
    waiting: AtomicBool,
}

impl Updater {
    /// `install_dir` = folder of the running exe; `state_dir` = %USERPROFILE%\.rift-recorder; `current_version` =
    /// env!("CARGO_PKG_VERSION") of the recorder; `feed_url` = `feed_url()`; `auto` = settings.updates.auto.
    /// Cheap: one small read/write of update.json, a stale update-request is deleted, finished versions are tidied up.
    pub fn new(install_dir: &Path, state_dir: &Path, current_version: &str, feed_url: &str, auto: bool) -> Updater {
        Updater::with_http(install_dir, state_dir, current_version, feed_url, auto, Arc::new(SysHttp::default()))
    }

    pub fn with_http(install_dir: &Path, state_dir: &Path, current_version: &str, feed_url: &str, auto: bool, http: Arc<dyn Http>) -> Updater {
        let store = Store::new(state_dir, current_version);
        // a request left from before this start is not for us (same as quit-request)
        let _ = std::fs::remove_file(state_dir.join(REQUEST_FILE));
        tidy_staging(state_dir, current_version);
        store.patch(|m| {
            m.insert("current".into(), json!(current_version));
            // a previous run's "checking"/"downloading" died with it
            if matches!(m.get("state").and_then(Value::as_str), Some("checking") | Some("downloading")) {
                m.insert("state".into(), json!("none"));
            }
            // "applied" is for the version now running; once it is not (a newer one appeared) it is history
            if m.get("state").and_then(Value::as_str) == Some("applied") && m.get("latest").and_then(Value::as_str) != Some(current_version) {
                m.insert("state".into(), json!("none"));
            }
        });
        let mut u = Updater {
            install_dir: install_dir.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
            current: current_version.to_string(),
            feed: feed_url.to_string(),
            auto,
            http,
            store,
            keys: sign::trusted_keys_from_env(),
            first_delay: Duration::from_secs(120),
            interval: Duration::from_secs(24 * 3600),
            t0: None,
            next_check: None,
            failures: 0,
            rx: None,
            staged: None,
            next_req_stat: None,
            apply_fail: Mutex::new((0, None)),
            waiting: AtomicBool::new(false),
        };
        u.staged = find_staged(state_dir, current_version, &u.keys); // downloaded and verified in an earlier run
        if let Some(s) = &u.staged {
            let v = s.version.clone();
            u.store.patch(|m| {
                m.insert("state".into(), json!("ready"));
                m.insert("latest".into(), json!(v));
            });
        }
        u
    }

    /// Test/ops knobs: delay before the first check (default 120 s) and the normal interval (default 24 h).
    pub fn with_schedule(mut self, first: Duration, interval: Duration) -> Updater {
        self.first_delay = first;
        self.interval = interval;
        self
    }

    /// Replace the trusted signing keys (tests). Normal use: the two built-in keys (+ RIFT_UPDATE_TEST_PUBKEY if set).
    pub fn with_trusted_keys(mut self, keys: Vec<sign::Key>) -> Updater {
        self.keys = keys;
        self.staged = find_staged(&self.state_dir, &self.current, &self.keys);
        self
    }

    pub fn set_auto(&mut self, auto: bool) {
        let changed = self.auto != auto;
        self.auto = auto;
        if auto && changed {
            // the setting changed: a pending manual request is moot (auto applies at the next idle moment anyway)
            let _ = std::fs::remove_file(self.state_dir.join(REQUEST_FILE));
            self.set_waiting(false);
        }
    }

    /// update.json state "waiting" = the user pressed Update now but the recorder is busy (recording / game); back to "ready" after.
    fn set_waiting(&self, w: bool) {
        if self.waiting.swap(w, Ordering::SeqCst) != w {
            self.store.patch(|m| {
                let cur = m.get("state").and_then(Value::as_str).unwrap_or("");
                if w && cur == "ready" {
                    m.insert("state".into(), json!("waiting"));
                } else if !w && cur == "waiting" {
                    m.insert("state".into(), json!("ready"));
                }
            });
        }
    }

    /// Version of the update that is downloaded, verified and waiting ("Update ready (v0.3.1)" in the tray), if any.
    pub fn ready_version(&self) -> Option<&str> {
        self.staged.as_ref().map(|s| s.version.as_str())
    }

    /// True while the check/download thread is running.
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// Called once a second by the recorder loop. Does nothing but compare two instants unless something is due.
    pub fn tick(&mut self, now: Instant, idle: bool) -> Option<Action> {
        let t0 = *self.t0.get_or_insert(now);
        let next = *self.next_check.get_or_insert(t0 + self.first_delay);
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(out) => {
                    self.rx = None;
                    match out {
                        Outcome::Staged => {
                            self.failures = 0;
                            self.staged = find_staged(&self.state_dir, &self.current, &self.keys);
                        }
                        Outcome::UpToDate => {
                            self.failures = 0;
                            self.next_check = Some(now + self.interval);
                        }
                        Outcome::Failed => self.fail(now),
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.store.patch(|m| {
                        m.insert("state".into(), json!("error"));
                        m.insert("error".into(), json!("the update thread died"));
                    });
                    self.fail(now);
                }
            }
        } else if self.staged.is_none() && now >= next {
            self.start_check();
        }
        if self.staged.is_some() {
            let blocked = self.apply_fail.lock().map_or(false, |g| g.1.map_or(false, |until| now < until)); // a failed apply backs off
            if self.auto {
                if idle && !blocked {
                    return Some(Action::ApplyNow);
                }
            } else if self.next_req_stat.map_or(true, |t| now >= t) {
                // manual mode: one stat per second, busy or not, so a click made during a game is remembered (not dropped after a minute)
                self.next_req_stat = Some(now + Duration::from_secs(1));
                let go = idle && !blocked;
                if request_pending(&self.state_dir, go) {
                    if go {
                        self.set_waiting(false);
                        return Some(Action::ApplyNow);
                    }
                    self.set_waiting(true);
                } else {
                    self.set_waiting(false); // expired (6 h) or taken back
                }
            }
        }
        None
    }

    fn fail(&mut self, now: Instant) {
        self.failures += 1;
        let back = Duration::from_secs(30 * 60) * 2u32.pow((self.failures - 1).min(6));
        self.next_check = Some(now + back.min(self.interval));
    }

    fn start_check(&mut self) {
        let (tx, rx) = channel();
        let job = Job { state_dir: self.state_dir.clone(), install_dir: self.install_dir.clone(), current: self.current.clone(), feed: self.feed.clone(), http: self.http.clone(), store: self.store.clone(), keys: self.keys.clone() };
        let spawned = std::thread::Builder::new().name("rift-update".into()).stack_size(1024 * 1024).spawn(move || {
            lower_priority();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()));
            let _ = tx.send(r.unwrap_or(Outcome::Failed));
        });
        match spawned {
            Ok(_) => self.rx = Some(rx),
            Err(e) => {
                self.store.patch(|m| {
                    m.insert("state".into(), json!("error"));
                    m.insert("error".into(), json!(format!("cannot start the update thread: {e}")));
                });
                self.fail(self.next_check.unwrap_or_else(Instant::now));
            }
        }
    }

    /// Swap the staged update into `install_dir` (see swap.rs), write update.json state "applied", say what to relaunch.
    /// On any failure everything is rolled back, update.json keeps state "ready" with the error text, and `tick` backs off
    /// before offering `ApplyNow` again (10 min, doubling, at most 24 h). Never call while a recording is running.
    pub fn apply(&self) -> Result<Relaunch, Error> {
        let r = self.apply_inner();
        if let (Err(e), true) = (&r, self.staged.is_some()) {
            let n = {
                let mut g = self.apply_fail.lock().unwrap_or_else(|p| p.into_inner());
                g.0 += 1;
                g.1 = Some(Instant::now() + (Duration::from_secs(600) * 2u32.pow((g.0 - 1).min(8))).min(Duration::from_secs(24 * 3600)));
                g.0
            };
            let msg = format!("update failed to apply (attempt {n}): {e}");
            self.waiting.store(false, Ordering::SeqCst);
            self.store.patch(|m| {
                if m.get("state").and_then(Value::as_str) == Some("waiting") {
                    m.insert("state".into(), json!("ready"));
                }
                m.insert("error".into(), json!(msg));
            });
        }
        r
    }

    fn apply_inner(&self) -> Result<Relaunch, Error> {
        let Some(s) = &self.staged else { return err("no update is staged") };
        if !version::is_newer(&s.version, &self.current) {
            return err(format!("staged {} is not newer than {}", s.version, self.current));
        }
        let files = verify_staged(&s.dir, &s.version, &self.keys)?; // hashes of what we are about to install, re-checked now
        swap::swap_in(&self.install_dir, &s.dir, &files)?;
        let (from, to) = (self.current.clone(), s.version.clone());
        self.store.patch(|m| {
            m.insert("state".into(), json!("applied"));
            m.insert("latest".into(), json!(to));
            m.insert("error".into(), Value::Null);
            m.insert("appliedFrom".into(), json!(from));
            m.insert("appliedAt".into(), json!(unix_ms()));
        });
        let _ = std::fs::remove_dir_all(&s.dir);
        let mut args: Vec<OsString> = std::env::args_os().skip(1).collect();
        if !args.iter().any(|a| a == AFTER_UPDATE_FLAG) {
            args.push(AFTER_UPDATE_FLAG.into()); // the new instance may start before the old one has released its single-instance port: it retries the bind
        }
        Ok(Relaunch { exe: self.install_dir.join("rift-recorder.exe"), args, from, to })
    }
}

/// Windows: THREAD_MODE_BACKGROUND_BEGIN lowers CPU, I/O and memory priority of this thread only.
fn lower_priority() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
}

struct Job {
    state_dir: PathBuf,
    install_dir: PathBuf,
    current: String,
    feed: String,
    http: Arc<dyn Http>,
    store: Store,
    keys: Vec<sign::Key>,
}

impl Job {
    fn run(&self) -> Outcome {
        cleanup_old(&self.install_dir); // the previous exe may have been locked when we started
        let was_applied = self.store.state() == "applied";
        if !was_applied {
            self.store.patch(|m| {
                m.insert("state".into(), json!("checking"));
            });
        }
        match self.check() {
            Ok(Some(version)) => {
                self.store.patch(|m| {
                    m.insert("state".into(), json!("ready"));
                    m.insert("latest".into(), json!(version));
                    m.insert("error".into(), Value::Null);
                    m.insert("lastCheck".into(), json!(unix_ms()));
                });
                Outcome::Staged
            }
            Ok(None) => {
                self.store.patch(|m| {
                    if !was_applied {
                        m.insert("state".into(), json!("none"));
                        m.insert("latest".into(), Value::Null);
                    }
                    m.insert("error".into(), Value::Null);
                    m.insert("lastCheck".into(), json!(unix_ms()));
                });
                Outcome::UpToDate
            }
            Err(e) => {
                let msg = e.to_string();
                self.store.patch(|m| {
                    m.insert("state".into(), json!("error"));
                    m.insert("error".into(), json!(msg));
                    m.insert("lastCheck".into(), json!(unix_ms()));
                });
                Outcome::Failed
            }
        }
    }

    /// Ok(Some(version)) = staged and verified; Ok(None) = nothing newer.
    fn check(&self) -> Result<Option<String>, Error> {
        let ua = format!("rift-recorder/{}", self.current);
        let json = http::get_text(&*self.http, &self.feed, &ua, &GetOpts::small())?;
        let Some(rel) = release::parse_release(&json)? else { return Ok(None) };
        if !version::is_newer(&rel.version, &self.current) {
            return Ok(None);
        }
        http::parse_url(&rel.zip.url)?;
        http::parse_url(&rel.sha.url)?;
        http::parse_url(&rel.sig.url)?;
        let dest = self.state_dir.join("update").join(&rel.version);
        let notes = rel.notes.clone();
        let set_notes = |m: &mut serde_json::Map<String, Value>| {
            m.insert("latest".into(), json!(rel.version));
            m.insert("notes".into(), json!(notes));
        };
        if verify_staged(&dest, &rel.version, &self.keys).is_ok() {
            self.store.patch(set_notes); // downloaded by an earlier run
            return Ok(Some(rel.version));
        }
        if rel.zip.size.map_or(false, |s| s > MAX_ZIP) {
            return err("the update zip is unreasonably large");
        }
        // Signature FIRST (before the big download and before the release notes reach update.json): it covers version, file
        // name and the zip's SHA-256 from the .sha256 file; the downloaded zip must then hash to exactly that value.
        let sha_text = http::get_text(&*self.http, &rel.sha.url, &ua, &GetOpts::small())?;
        let want = release::parse_sha256_line(&sha_text, &rel.zip.name)?;
        let sig_text = http::get_text(&*self.http, &rel.sig.url, &ua, &GetOpts { max_bytes: 4096, ..GetOpts::small() })?;
        sign::verify_release(&self.keys, &rel.version, &rel.zip.name, &want, &sig_text)?;
        self.store.patch(|m| {
            set_notes(m);
            m.insert("state".into(), json!("downloading"));
        });

        let upd = self.state_dir.join("update");
        std::fs::create_dir_all(&upd).ctx(format!("create {}", upd.display()))?;
        let part = upd.join(format!("{}.zip.part", rel.version));
        let stage = upd.join(format!("{}.stage", rel.version));
        let result = (|| -> Result<(), Error> {
            let mut f = std::fs::File::create(&part).ctx(format!("create {}", part.display()))?;
            let mut h = sha256::Sha256::new();
            let mut got = 0u64;
            let st = {
                use std::io::Write;
                self.http.get(&rel.zip.url, &ua, &GetOpts::download(MAX_ZIP), &mut |c| {
                    h.update(c);
                    got += c.len() as u64;
                    f.write_all(c).map_err(Error::from)
                })?
            };
            if st != 200 {
                return err(format!("HTTP {st} downloading the update"));
            }
            drop(f);
            if let Some(sz) = rel.zip.size {
                if sz != got {
                    return err(format!("downloaded {got} bytes, expected {sz}"));
                }
            }
            let have = sha256::hex(&h.finalize());
            if have != want {
                return err(format!("SHA-256 mismatch (expected {want}, got {have}): update discarded"));
            }
            let data = std::fs::read(&part).ctx("read the downloaded zip")?;
            let entries = zipx::validate(&data, REQUIRED)?;
            let _ = std::fs::remove_dir_all(&stage);
            zipx::extract(&data, &entries, &stage)?;
            drop(data);
            let files = swap::list_files(&stage)?;
            let mut hashes = serde_json::Map::new();
            for rel_name in &files {
                let b = std::fs::read(stage.join(rel_name.replace('/', std::path::MAIN_SEPARATOR_STR))).ctx(format!("read {rel_name}"))?;
                hashes.insert(rel_name.clone(), json!(sha256::sha256_hex(&b)));
            }
            for r in REQUIRED {
                if !hashes.contains_key(*r) {
                    return err(format!("{r} missing after unpacking"));
                }
            }
            std::fs::write(stage.join(MARKER), serde_json::to_vec(&json!({"version": rel.version, "zip": rel.zip.name, "zipSha": want, "sig": sig_text, "files": hashes})).unwrap_or_default()).ctx("write marker")?;
            let _ = std::fs::remove_dir_all(&dest);
            std::fs::rename(&stage, &dest).ctx("move the unpacked update into place")?;
            Ok(())
        })();
        let _ = std::fs::remove_file(&part);
        if result.is_err() {
            let _ = std::fs::remove_dir_all(&stage);
        }
        result?;
        Ok(Some(rel.version))
    }
}

/// Check a staged folder against its marker: right version, every listed file present with the recorded SHA-256, no extra
/// files, the three required files there. Returns the relative file names to install.
fn verify_staged(dir: &Path, version: &str, keys: &[sign::Key]) -> Result<Vec<String>, Error> {
    let m: Value = serde_json::from_slice(&std::fs::read(dir.join(MARKER)).ctx("staged update has no marker")?).map_err(|e| Error(format!("marker: {e}")))?;
    if m.get("version").and_then(Value::as_str) != Some(version) {
        return err("staged marker is for another version");
    }
    // the signature is re-checked every time against the CURRENT trusted keys: an update staged before a key was retired, or by an
    // updater that did not check signatures, is never applied
    let field = |k: &str| m.get(k).and_then(Value::as_str).ok_or_else(|| Error(format!("staged update has no {k}: not signed")));
    sign::verify_release(keys, version, field("zip")?, field("zipSha")?, field("sig")?)?;
    let files = m.get("files").and_then(Value::as_object).ok_or_else(|| Error("marker has no files".into()))?;
    let on_disk = swap::list_files(dir)?;
    if on_disk.len() != files.len() {
        return err("staged folder does not match its marker");
    }
    for name in &on_disk {
        zipx::safe_name(name)?;
        let want = files.get(name).and_then(Value::as_str).ok_or_else(|| Error(format!("{name} is not in the marker")))?;
        let b = std::fs::read(dir.join(name.replace('/', std::path::MAIN_SEPARATOR_STR))).ctx(format!("read staged {name}"))?;
        if sha256::sha256_hex(&b) != want {
            return err(format!("staged {name} changed since it was verified"));
        }
    }
    for r in REQUIRED {
        if !files.contains_key(*r) {
            return err(format!("staged update lacks {r}"));
        }
    }
    Ok(on_disk)
}

/// A verified staged update newer than `current` under <state_dir>\update\, the highest one.
fn find_staged(state_dir: &Path, current: &str, keys: &[sign::Key]) -> Option<Staged> {
    let rd = std::fs::read_dir(state_dir.join("update")).ok()?;
    let mut best: Option<(version::Version, Staged)> = None;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !e.file_type().map_or(false, |t| t.is_dir()) || !version::is_newer(&name, current) {
            continue;
        }
        if verify_staged(&e.path(), &name, keys).is_err() {
            continue;
        }
        let v = version::Version::parse(&name)?;
        if best.as_ref().map_or(true, |(b, _)| (v.major, v.minor, v.patch) > (b.major, b.minor, b.patch)) {
            best = Some((v, Staged { version: name, dir: e.path() }));
        }
    }
    best.map(|(_, s)| s)
}

/// Remove what an earlier run left: half downloads/unpacks, and staged versions that are not newer than what runs now.
fn tidy_staging(state_dir: &Path, current: &str) {
    let Ok(rd) = std::fs::read_dir(state_dir.join("update")) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let p = e.path();
        let is_dir = e.file_type().map_or(false, |t| t.is_dir());
        let junk = name.ends_with(".part") || name.ends_with(".stage") || !is_dir || !version::is_newer(&name, current);
        if junk {
            if is_dir {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

#[cfg(test)]
mod tests;
