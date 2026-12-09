//! End-to-end tests of the whole updater against an in-process fake release server on 127.0.0.1 (Linux: SysHttp is the plain
//! client; on Windows the same file runs through WinHTTP).
use super::sign::testkey;
use super::zipx::build::{good, make, Spec};
use super::*;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

struct Tmp(PathBuf);
impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!("rift-update-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

enum Route {
    Body(Vec<u8>),
    Redirect(String),
}

struct Server {
    port: u16,
    log: Arc<Mutex<Vec<(String, String)>>>, // (path, user-agent)
    stop: Arc<AtomicBool>,
}

impl Server {
    fn url(&self, p: &str) -> String {
        format!("http://127.0.0.1:{}{p}", self.port)
    }
    fn hits(&self) -> usize {
        self.log.lock().unwrap().len()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn read_head(s: &mut TcpStream) -> String {
    let mut buf = vec![];
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") && s.read(&mut b).map_or(false, |n| n == 1) {
        buf.push(b[0]);
    }
    String::from_utf8_lossy(&buf).to_string()
}

#[derive(Clone, Copy, PartialEq)]
enum Sig {
    Good,
    /// signed by test key N (key 1 is the trusted one)
    Key(u8),
    /// signature made for another version
    WrongVersion,
    Garbage,
    /// no .sig asset in the release at all
    Missing,
}

/// Routes for a release `tag` whose zip is `zip`. Zip is behind a redirect, like GitHub's asset CDN. The .sha256 file carries
/// `sha_override` if given; the signature always covers the hash that is PUBLISHED in the .sha256 (as the real signer's does).
fn release_routes(tag: &str, zip: Vec<u8>, sha_override: Option<&str>, sig: Sig) -> HashMap<String, Route> {
    let name = release::zip_name(tag);
    let sha = sha_override.map(str::to_string).unwrap_or_else(|| sha256::sha256_hex(&zip));
    let sig_text = match sig {
        Sig::Good => testkey::sign_release(1, tag, &name, &sha),
        Sig::Key(n) => testkey::sign_release(n, tag, &name, &sha),
        Sig::WrongVersion => testkey::sign_release(1, "9.9.9", &name, &sha),
        Sig::Garbage => "this is not a signature\n".to_string(),
        Sig::Missing => String::new(),
    };
    let mut r = HashMap::new();
    r.insert(format!("/dl/{name}"), Route::Redirect(format!("/cdn/{name}")));
    r.insert(format!("/cdn/{name}"), Route::Body(zip));
    r.insert(format!("/dl/{name}.sha256"), Route::Body(format!("{sha}  {name}\r\n").into_bytes()));
    r.insert(format!("/dl/{name}.sig"), Route::Body(sig_text.into_bytes()));
    r
}

fn serve(tag: &str, zip: Vec<u8>, sha_override: Option<&str>, extra_json: &str) -> Server {
    serve_sig(tag, zip, sha_override, extra_json, Sig::Good)
}

/// Start a server for release `tag`; the JSON needs the port, so routes are completed after binding.
fn serve_sig(tag: &str, zip: Vec<u8>, sha_override: Option<&str>, extra_json: &str, sig: Sig) -> Server {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    // bind a real server on that port number: tiny race is acceptable in tests, retry on failure
    for _ in 0..20 {
        let mut routes = release_routes(tag, zip.clone(), sha_override, sig);
        let name = release::zip_name(tag);
        let base = format!("http://127.0.0.1:{port}/dl");
        let sig_asset = if sig == Sig::Missing { String::new() } else { format!(r#",{{"name":"{name}.sig","size":89,"state":"uploaded","browser_download_url":"{base}/{name}.sig"}}"#) };
        let json = format!(
            r#"{{"tag_name":"v{tag}","draft":false,"prerelease":false,"body":"notes for {tag}",{extra_json}"assets":[
            {{"name":"{name}","size":{},"state":"uploaded","browser_download_url":"{base}/{name}"}},
            {{"name":"{name}.sha256","size":104,"state":"uploaded","browser_download_url":"{base}/{name}.sha256"}}{sig_asset}]}}"#,
            zip.len()
        );
        routes.insert("/latest".into(), Route::Body(json.into_bytes()));
        let l = match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => l,
            Err(_) => continue,
        };
        return Server::start_on(l, routes);
    }
    panic!("no port");
}

impl Server {
    fn start_on(l: TcpListener, routes: HashMap<String, Route>) -> Server {
        let port = l.local_addr().unwrap().port();
        let log: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (log2, stop2, routes) = (log.clone(), stop.clone(), Arc::new(routes));
        std::thread::spawn(move || {
            for s in l.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut s) = s else { continue };
                let (log, routes) = (log2.clone(), routes.clone());
                std::thread::spawn(move || {
                    let req = read_head(&mut s);
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let ua = req.lines().find_map(|l| l.strip_prefix("User-Agent: ")).unwrap_or("").to_string();
                    log.lock().unwrap().push((path.clone(), ua));
                    match routes.get(&path) {
                        Some(Route::Body(b)) => {
                            let _ = write!(s, "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n", b.len());
                            let _ = s.write_all(b);
                        }
                        Some(Route::Redirect(to)) => {
                            let _ = write!(s, "HTTP/1.0 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n");
                        }
                        None => {
                            let _ = write!(s, "HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                        }
                    }
                });
            }
        });
        Server { port, log, stop }
    }
}

struct Env {
    _t: Tmp,
    install: PathBuf,
    state: PathBuf,
}

fn env() -> Env {
    let t = Tmp::new();
    let install = t.0.join("install");
    let state = t.0.join("state");
    std::fs::create_dir_all(&install).unwrap();
    for (n, c) in [("rift-recorder.exe", "OLD recorder"), ("rift-review.exe", "OLD review"), ("WebView2Loader.dll", "OLD dll"), ("settings-neighbour.json", "{keep}")] {
        std::fs::write(install.join(n), c).unwrap();
    }
    Env { _t: t, install, state }
}

fn updater(e: &Env, srv: &Server, cur: &str, auto: bool) -> Updater {
    Updater::new(&e.install, &e.state, cur, &srv.url("/latest"), auto).with_trusted_keys(vec![testkey::pubkey(1)]).with_schedule(Duration::from_secs(120), Duration::from_secs(24 * 3600))
}

/// Drive ticks (virtual clock starts 3 min after the first tick) until the worker is done.
fn run_check(u: &mut Updater, idle: bool) -> (Option<Action>, Instant) {
    let base = Instant::now();
    u.tick(base, idle); // sets t0
    let mut now = base + Duration::from_secs(121);
    let mut act = u.tick(now, idle);
    let t = Instant::now();
    while u.busy() && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(5));
        now += Duration::from_secs(1);
        act = act.or(u.tick(now, idle));
    }
    now += Duration::from_secs(1);
    (act.or(u.tick(now, idle)), now)
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| format!("<{e}>"))
}

fn state_of(e: &Env) -> Value {
    state_json(&e.state)
}

#[test]
fn full_cycle_check_download_verify_stage_apply_cleanup() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "");
    let mut u = updater(&e, &srv, "0.3.0", true);
    assert_eq!(u.tick(Instant::now(), true), None, "first tick only records the start");
    assert_eq!(srv.hits(), 0, "nothing is requested before the 2 minute delay");
    let (act, _) = run_check(&mut u, true);
    assert_eq!(act, Some(Action::ApplyNow), "verified + idle + auto");
    assert_eq!(u.ready_version(), Some("0.3.1"));
    let s = state_of(&e);
    assert_eq!((s["state"].as_str(), s["latest"].as_str(), s["current"].as_str(), s["error"].is_null()), (Some("ready"), Some("0.3.1"), Some("0.3.0"), true));
    assert_eq!(s["notes"], "notes for 0.3.1");
    assert!(s["lastCheck"].as_u64().unwrap() > 1_700_000_000_000);
    // requests: feed + sha + zip (redirected: +1 cdn hit), every one with the plain User-Agent
    let log = srv.log.lock().unwrap().clone();
    assert_eq!(log.iter().filter(|(p, _)| p == "/latest").count(), 1);
    assert!(log.iter().all(|(_, ua)| ua == "rift-recorder/0.3.0"), "{log:?}");
    assert!(log.iter().any(|(p, _)| p.starts_with("/cdn/")), "followed the redirect");
    // apply
    assert!(e.install.join("rift-recorder.exe").exists());
    let r = u.apply().unwrap();
    assert_eq!((r.from.as_str(), r.to.as_str()), ("0.3.0", "0.3.1"));
    assert_eq!(r.exe, e.install.join("rift-recorder.exe"));
    assert_eq!(read(&e.install.join("rift-recorder.exe")), "recorder 0.3.1");
    assert_eq!(read(&e.install.join("rift-review.exe")), "review 0.3.1");
    assert_eq!(std::fs::read(e.install.join("WebView2Loader.dll")).unwrap(), vec![7u8; 5000]);
    assert_eq!(read(&e.install.join("rift-recorder.exe.old")), "OLD recorder");
    assert_eq!(read(&e.install.join("rift-review.exe.old")), "OLD review");
    assert_eq!(read(&e.install.join("settings-neighbour.json")), "{keep}", "other files untouched");
    let s = state_of(&e);
    assert_eq!((s["state"].as_str(), s["appliedFrom"].as_str(), s["latest"].as_str()), (Some("applied"), Some("0.3.0"), Some("0.3.1")));
    assert!(s["appliedAt"].as_u64().unwrap() > 0);
    assert!(!e.state.join("update/0.3.1").exists(), "staged copy removed after the swap");
    // next start
    assert_eq!(cleanup_old(&e.install), 3);
    assert!(!e.install.join("rift-recorder.exe.old").exists());
    // the new process (0.3.1) keeps "applied" for its toast and never re-offers the same version
    let mut u2 = updater(&e, &srv, "0.3.1", true);
    assert_eq!(state_of(&e)["state"], "applied");
    let (act, _) = run_check(&mut u2, true);
    assert_eq!(act, None);
    let s = state_of(&e);
    assert_eq!((s["state"].as_str(), s["current"].as_str(), s["appliedFrom"].as_str()), (Some("applied"), Some("0.3.1"), Some("0.3.0")));
}

#[test]
fn not_idle_never_applies_and_manual_mode_needs_a_fresh_request() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "");
    let mut u = updater(&e, &srv, "0.3.0", true);
    let (act, now) = run_check(&mut u, false);
    assert_eq!(act, None, "auto but not idle: staged, not applied");
    assert_eq!(u.ready_version(), Some("0.3.1"));
    for i in 0..50 {
        assert_eq!(u.tick(now + Duration::from_secs(i), false), None);
    }
    assert_eq!(read(&e.install.join("rift-recorder.exe")), "OLD recorder");
    assert_eq!(u.tick(now + Duration::from_secs(60), true), Some(Action::ApplyNow), "idle at last");
    // manual: auto=false
    u.set_auto(false);
    assert_eq!(u.tick(now + Duration::from_secs(61), true), None, "no request = no apply");
    write_request(&e.state).unwrap();
    assert_eq!(u.tick(now + Duration::from_secs(62), false), None, "request but not idle: waits (file kept)");
    assert!(e.state.join(REQUEST_FILE).exists());
    assert_eq!(state_of(&e)["state"], "waiting", "the UI can say: waiting for the game to end");
    // still remembered long after the old 60 s limit, even with an old file (2 h)
    let two_h = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
    std::fs::File::options().write(true).open(e.state.join(REQUEST_FILE)).unwrap().set_modified(two_h).unwrap();
    assert_eq!(u.tick(now + Duration::from_secs(62 + 3600), false), None);
    assert!(e.state.join(REQUEST_FILE).exists() && state_of(&e)["state"] == "waiting");
    assert_eq!(u.tick(now + Duration::from_secs(63 + 3700), true), Some(Action::ApplyNow));
    assert!(!e.state.join(REQUEST_FILE).exists(), "request consumed");
    assert_eq!(state_of(&e)["state"], "ready");
    assert_eq!(u.tick(now + Duration::from_secs(64 + 3700), true), None);
    // a stale request (older than 60 s) is ignored and deleted
    write_request(&e.state).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(7 * 3600);
    std::fs::File::options().write(true).open(e.state.join(REQUEST_FILE)).unwrap().set_modified(old).unwrap();
    assert_eq!(u.tick(now + Duration::from_secs(70 + 3700), true), None);
    assert!(!e.state.join(REQUEST_FILE).exists(), "older than 6 h: stale, deleted");
    // waiting + the user switches auto on: the request is dropped, state back to ready
    write_request(&e.state).unwrap();
    assert_eq!(u.tick(now + Duration::from_secs(72 + 3700), false), None);
    assert_eq!(state_of(&e)["state"], "waiting");
    u.set_auto(true);
    assert!(!e.state.join(REQUEST_FILE).exists());
    assert_eq!(state_of(&e)["state"], "ready");
}

#[test]
fn a_request_left_from_before_start_is_not_for_us() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "");
    std::fs::create_dir_all(&e.state).unwrap();
    write_request(&e.state).unwrap();
    let _u = updater(&e, &srv, "0.3.0", false);
    assert!(!e.state.join(REQUEST_FILE).exists());
}

#[test]
fn same_or_older_version_does_nothing() {
    for cur in ["0.3.1", "0.9.0"] {
        let e = env();
        let srv = serve("0.3.1", good("0.3.1"), None, "");
        let mut u = updater(&e, &srv, cur, true);
        let (act, _) = run_check(&mut u, true);
        assert_eq!(act, None);
        assert_eq!(u.ready_version(), None);
        assert_eq!(srv.hits(), 1, "only the one feed request, no download ({cur})");
        let s = state_of(&e);
        assert_eq!((s["state"].as_str(), s["latest"].is_null()), (Some("none"), true));
        assert!(!e.state.join("update").exists() || std::fs::read_dir(e.state.join("update")).unwrap().next().is_none());
        assert_eq!(read(&e.install.join("rift-recorder.exe")), "OLD recorder");
    }
}

#[test]
fn drafts_and_prereleases_are_invisible() {
    // duplicate keys in the fixture JSON: the later one (extra_json) wins
    for extra in ["\"draft\":true,", "\"prerelease\":true,"] {
        let e = env();
        let srv = serve("0.3.1", good("0.3.1"), None, extra);
        let mut u = updater(&e, &srv, "0.3.0", true);
        let (act, _) = run_check(&mut u, true);
        assert_eq!((act, u.ready_version(), srv.hits()), (None, None, 1), "{extra}: only the feed was read");
    }
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "\"x\":0,");
    let mut u = updater(&e, &srv, "0.3.0", true);
    assert_eq!(run_check(&mut u, true).0, Some(Action::ApplyNow), "control: the same feed as a plain release is offered");
}

#[test]
fn wrong_sha_applies_nothing() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), Some(&"0".repeat(64)), "");
    let mut u = updater(&e, &srv, "0.3.0", true);
    let (act, _) = run_check(&mut u, true);
    assert_eq!(act, None);
    assert_eq!(u.ready_version(), None);
    assert!(u.apply().is_err());
    let s = state_of(&e);
    assert_eq!(s["state"], "error");
    assert!(s["error"].as_str().unwrap().contains("SHA-256 mismatch"), "{s}");
    assert_eq!(read(&e.install.join("rift-recorder.exe")), "OLD recorder");
    assert!(!e.install.join("rift-recorder.exe.old").exists());
    let left: Vec<_> = std::fs::read_dir(e.state.join("update")).map(|r| r.flatten().map(|x| x.file_name()).collect()).unwrap_or_default();
    assert!(left.is_empty(), "no part file / staged folder left: {left:?}");
}

#[test]
fn zip_with_path_traversal_is_rejected_whole() {
    let e = env();
    let evil = make(&[
        Spec { name: "rift-recorder.exe", data: b"a", deflate: false },
        Spec { name: "rift-review.exe", data: b"b", deflate: false },
        Spec { name: "WebView2Loader.dll", data: b"c", deflate: false },
        Spec { name: "../evil.txt", data: b"pwn", deflate: false },
    ]);
    let srv = serve("0.3.1", evil, None, ""); // the hash is right: the zip itself is the problem
    let mut u = updater(&e, &srv, "0.3.0", true);
    let (act, _) = run_check(&mut u, true);
    assert_eq!(act, None);
    assert_eq!(u.ready_version(), None);
    let s = state_of(&e);
    assert!(s["error"].as_str().unwrap().contains("unsafe path"), "{s}");
    assert!(!e.state.join("evil.txt").exists() && !e.state.join("update/evil.txt").exists() && !e.state.parent().unwrap().join("evil.txt").exists());
    assert_eq!(read(&e.install.join("rift-recorder.exe")), "OLD recorder");
    assert!(std::fs::read_dir(e.state.join("update")).unwrap().next().is_none(), "nothing staged");
}

#[test]
fn zip_missing_a_required_file_is_rejected() {
    let e = env();
    let z = make(&[Spec { name: "rift-recorder.exe", data: b"a", deflate: false }, Spec { name: "rift-review.exe", data: b"b", deflate: false }]);
    let srv = serve("0.3.1", z, None, "");
    let mut u = updater(&e, &srv, "0.3.0", true);
    run_check(&mut u, true);
    assert_eq!(u.ready_version(), None);
    assert!(state_of(&e)["error"].as_str().unwrap().contains("WebView2Loader.dll"));
}

#[test]
fn a_failed_apply_changes_nothing_backs_off_and_retries() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "");
    let mut u = updater(&e, &srv, "0.3.0", true);
    let (act, _) = run_check(&mut u, true);
    assert_eq!(act, Some(Action::ApplyNow));
    // the install folder is unusable at that moment (the rollback of a failure in the middle is tested in swap.rs)
    let away = e.install.with_file_name("install-away");
    std::fs::rename(&e.install, &away).unwrap();
    let err = u.apply().unwrap_err();
    assert!(err.0.contains("copy"), "{err}");
    std::fs::rename(&away, &e.install).unwrap();
    assert_eq!(read(&e.install.join("rift-recorder.exe")), "OLD recorder");
    let s = state_of(&e);
    assert_eq!(s["state"], "ready", "still ready: the user can retry");
    assert!(s["error"].as_str().unwrap().contains("failed to apply"));
    assert_eq!(u.ready_version(), Some("0.3.1"));
    assert_eq!(u.tick(Instant::now() + Duration::from_secs(5), true), None, "backoff after a failure, though idle + auto");
    assert_eq!(u.tick(Instant::now() + Duration::from_secs(601), true), Some(Action::ApplyNow));
    let r = u.apply().unwrap();
    assert_eq!(read(&e.install.join("rift-review.exe")), "review 0.3.1");
    assert!(r.args.iter().any(|a| a == AFTER_UPDATE_FLAG), "relaunch carries --after-update: {:?}", r.args);
}

#[test]
fn staged_files_changed_after_verification_are_refused() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "");
    let mut u = updater(&e, &srv, "0.3.0", true);
    run_check(&mut u, true);
    std::fs::write(e.state.join("update/0.3.1/rift-recorder.exe"), "tampered").unwrap();
    assert!(u.apply().unwrap_err().0.contains("changed since"));
    assert_eq!(read(&e.install.join("rift-recorder.exe")), "OLD recorder");
}

#[test]
fn a_staged_update_survives_a_restart_without_downloading_again() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "");
    {
        let mut u = updater(&e, &srv, "0.3.0", false);
        run_check(&mut u, true);
        assert_eq!(u.ready_version(), Some("0.3.1"));
    }
    let hits = srv.hits();
    let u = updater(&e, &srv, "0.3.0", false);
    assert_eq!(u.ready_version(), Some("0.3.1"), "found on disk at start");
    assert_eq!(state_of(&e)["state"], "ready");
    assert_eq!(srv.hits(), hits);
    // once the installed version is that or newer, the staged folder is tidied away
    let _u2 = updater(&e, &srv, "0.3.1", false);
    assert!(!e.state.join("update/0.3.1").exists());
}

#[test]
fn feed_errors_back_off_and_the_next_day_retries() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "");
    let mut u = Updater::new(&e.install, &e.state, "0.3.0", &srv.url("/nope"), true);
    let base = Instant::now();
    u.tick(base, true);
    let mut now = base + Duration::from_secs(121);
    let mut waits = vec![];
    for _ in 0..4 {
        u.tick(now, true);
        let t = Instant::now();
        while u.busy() && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
            u.tick(now, true);
        }
        waits.push(u.next_check.unwrap() - now);
        now = u.next_check.unwrap();
    }
    assert_eq!(waits, [Duration::from_secs(1800), Duration::from_secs(3600), Duration::from_secs(7200), Duration::from_secs(14400)]);
    let s = state_of(&e);
    assert_eq!(s["state"], "error");
    assert!(s["error"].as_str().unwrap().contains("404"), "{s}");
    assert_eq!(srv.hits(), 4);
}

#[test]
fn ticks_are_nearly_free_while_waiting() {
    let e = env();
    let srv = serve("0.3.1", good("0.3.1"), None, "");
    let mut u = updater(&e, &srv, "0.3.0", false);
    let base = Instant::now();
    let t = Instant::now();
    for i in 0..100_000u64 {
        assert_eq!(u.tick(base + Duration::from_millis(i % 100_000), true), None);
        if i == 100 {
            assert!(!u.busy());
        }
    }
    assert_eq!(srv.hits(), 0);
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
}

#[test]
fn state_json_default_and_corrupt() {
    let t = Tmp::new();
    let s = state_json(&t.0);
    assert_eq!((s["v"].as_i64(), s["state"].as_str(), s["latest"].is_null()), (Some(1), Some("none"), true));
    std::fs::write(t.0.join(STATE_FILE), "{ not json").unwrap();
    assert_eq!(state_json(&t.0)["state"], "none");
}

/// Run one check against a release served with signature mode `sig`; nothing may be staged or applied.
fn refused(sig: Sig, want_in_error: &str) {
    let e = env();
    let srv = serve_sig("0.3.1", good("0.3.1"), None, "", sig);
    let mut u = updater(&e, &srv, "0.3.0", true);
    let (act, _) = run_check(&mut u, true);
    assert_eq!((act, u.ready_version()), (None, None));
    assert!(u.apply().is_err());
    let s = state_of(&e);
    assert_eq!(s["state"], "error");
    assert!(s["error"].as_str().unwrap().contains(want_in_error), "{s}");
    assert!(s["notes"].as_str() == Some(""), "notes of an unverified release never reach update.json: {s}");
    assert_eq!(read(&e.install.join("rift-recorder.exe")), "OLD recorder");
    assert!(!e.install.join("rift-recorder.exe.old").exists());
    assert!(std::fs::read_dir(e.state.join("update")).map_or(true, |mut r| r.next().is_none()), "nothing downloaded or staged");
    let log = srv.log.lock().unwrap();
    assert!(!log.iter().any(|(p, _)| p.starts_with("/cdn/")), "the zip was never downloaded");
}

#[test]
fn unsigned_or_badly_signed_releases_are_refused_before_any_download() {
    refused(Sig::Missing, "no asset");
    refused(Sig::Garbage, "base64");
    refused(Sig::Key(2), "does not verify");
    refused(Sig::WrongVersion, "does not verify");
}

#[test]
fn zip_that_does_not_match_the_signed_hash_is_refused() {
    // signature + .sha256 are for zip A; the server hands out zip B under the same name
    let e = env();
    let a = good("0.3.1");
    let b = good("0.3.1-evil");
    let srv = serve("0.3.1", b, Some(&sha256::sha256_hex(&a)), "");
    let mut u = updater(&e, &srv, "0.3.0", true);
    run_check(&mut u, true);
    assert_eq!(u.ready_version(), None);
    assert!(state_of(&e)["error"].as_str().unwrap().contains("SHA-256 mismatch"), "{}", state_of(&e));
}

#[test]
fn a_backup_key_signature_updates_and_an_unsigned_staged_update_is_not_applied() {
    let e = env();
    let srv = serve_sig("0.3.1", good("0.3.1"), None, "", Sig::Key(3));
    let mut u = Updater::new(&e.install, &e.state, "0.3.0", &srv.url("/latest"), true).with_trusted_keys(vec![testkey::pubkey(1), testkey::pubkey(3)]);
    assert_eq!(run_check(&mut u, true).0, Some(Action::ApplyNow), "second (backup) key accepted");
    // the same staged folder under a build that no longer trusts key 3 (rotation): not found, not applied
    let u2 = Updater::new(&e.install, &e.state, "0.3.0", &srv.url("/latest"), true).with_trusted_keys(vec![testkey::pubkey(1)]);
    assert_eq!(u2.ready_version(), None);
    assert!(u2.apply().is_err());
    // an old-format (unsigned) marker is refused too
    let m = e.state.join("update/0.3.1/.verified");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&m).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("sig");
    std::fs::write(&m, serde_json::to_vec(&v).unwrap()).unwrap();
    let u3 = Updater::new(&e.install, &e.state, "0.3.0", &srv.url("/latest"), true).with_trusted_keys(vec![testkey::pubkey(1), testkey::pubkey(3)]);
    assert_eq!(u3.ready_version(), None);
}
