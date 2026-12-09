//! The HTTP side: a small std-only HTTP/1.1 server on 127.0.0.1 (keep-alive, Range, JSON), routes under /<token>.
use crate::app::App;
use crate::clips::{self, ClipError};
use crate::library;
use crate::notes;
use crate::range::{parse_range, RangeResult, OPEN_CAP};
use crate::tracks;
use crate::util::{now_secs, percent_decode};
use include_dir::{include_dir, Dir};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

static UI: Dir<'static> = include_dir!("$OUT_DIR/ui");

const MAX_HEAD: usize = 32 * 1024;
const MAX_BODY: usize = 1024 * 1024;

pub struct Request {
    pub method: String,
    pub target: String,
    /// lower-case names
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

pub enum Body {
    Bytes(Vec<u8>),
    /// `len` bytes of the file starting at `start`, streamed
    File { path: PathBuf, start: u64, len: u64 },
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

impl Response {
    fn bytes(status: u16, ctype: &str, body: Vec<u8>) -> Response {
        Response { status, headers: vec![("Content-Type", ctype.to_string())], body: Body::Bytes(body) }
    }

    pub fn json(status: u16, v: &Value) -> Response {
        Response::bytes(status, "application/json; charset=utf-8", v.to_string().into_bytes())
    }

    pub fn err(status: u16, msg: &str) -> Response {
        Response::json(status, &json!({"error": msg}))
    }

    pub fn empty(status: u16) -> Response {
        Response::bytes(status, "text/plain", Vec::new())
    }

    pub fn body_bytes(&self) -> Option<&[u8]> {
        match &self.body {
            Body::Bytes(b) => Some(b),
            _ => None,
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

pub fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "m4a" => "audio/mp4",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// `/<token>/rest` -> Some("rest" without the leading slash); `/<token>` -> Some(""); anything else None.
pub fn strip_token<'a>(path: &'a str, token: &str) -> Option<&'a str> {
    let rest = path.strip_prefix('/')?;
    let (first, tail) = rest.split_once('/').unwrap_or((rest, ""));
    // compare without early exit
    let ok = first.len() == token.len() && first.bytes().zip(token.bytes()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
    ok.then_some(tail)
}

pub fn parse_head(head: &str) -> Option<(String, String, Vec<(String, String)>)> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (m, t, v) = (first.next()?, first.next()?, first.next()?);
    if !v.starts_with("HTTP/1.") {
        return None;
    }
    let headers = lines.filter(|l| !l.is_empty()).filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
    Some((m.to_string(), t.to_string(), headers))
}

fn file_response(path: PathBuf, ctype: &str, range: Option<&str>) -> Response {
    let len = match std::fs::metadata(&path) {
        Ok(m) if m.is_file() => m.len(),
        _ => return Response::err(404, "file not found"),
    };
    let mut r = Response { status: 200, headers: vec![("Content-Type", ctype.to_string()), ("Accept-Ranges", "bytes".into())], body: Body::File { path, start: 0, len } };
    match parse_range(range, len, OPEN_CAP) {
        RangeResult::Full => {}
        RangeResult::Partial { start, end } => {
            r.status = 206;
            r.headers.push(("Content-Range", format!("bytes {start}-{end}/{len}")));
            if let Body::File { start: s, len: l, .. } = &mut r.body {
                *s = start;
                *l = end - start + 1;
            }
        }
        RangeResult::Unsatisfiable => {
            return Response { status: 416, headers: vec![("Content-Range", format!("bytes */{len}")), ("Accept-Ranges", "bytes".into())], body: Body::Bytes(Vec::new()) };
        }
    }
    r
}

fn static_file(rest: &str) -> Response {
    let mut p = rest.to_string();
    if p.is_empty() || p.ends_with('/') {
        p.push_str("index.html");
    }
    if p.split('/').any(|s| s == ".." || s.contains('\\')) {
        return Response::empty(404);
    }
    match UI.get_file(&p) {
        Some(f) => {
            let mut r = Response::bytes(200, content_type(&p), f.contents().to_vec());
            r.headers.push(("Cache-Control", "no-cache".into()));
            r
        }
        None => Response::empty(404),
    }
}

pub fn handle(app: &App, req: &Request) -> Response {
    let target = req.target.split('?').next().unwrap_or("");
    let Some(rest) = strip_token(target, &app.token) else { return Response::empty(404) };
    let segs: Vec<String> = match rest.split('/').map(percent_decode).collect::<Option<Vec<_>>>() {
        Some(s) => s,
        None => return Response::err(400, "bad path"),
    };
    if segs.iter().any(|s| s == ".." || s.contains('/') || s.contains('\\') || s.contains('\0')) {
        return Response::err(400, "bad path");
    }
    let s: Vec<&str> = segs.iter().map(String::as_str).collect();
    let (m, get) = (req.method.as_str(), matches!(req.method.as_str(), "GET" | "HEAD"));
    let mut resp = match (s.as_slice(), m) {
        (["review", tail @ ..], _) if get => static_file(&tail.join("/")),
        (["api", "library"], _) if get => Response::json(200, &app.library_json()),
        (["api", "feedback", "diagnostics"], _) if get => {
            let t = crate::feedback::build(&app.diagnostic_sources());
            Response::json(200, &json!({"bytes": t.len(), "text": t}))
        }
        (["api", "feedback"], "POST") => post_feedback(app, req),
        (["api", "update"], _) if get => Response::json(200, &crate::update::update_json(&app.settings_dir(), env!("CARGO_PKG_VERSION"))),
        (["api", "update", "apply"], "POST") => match crate::update::request_apply(&app.settings_dir()) {
            Ok(()) => {
                app.log("update: apply requested");
                Response::json(200, &json!({"ok": true}))
            }
            Err(e) => Response::err(500, &format!("could not write the request: {e}")),
        },
        (["api", "update", "relaunch"], "POST") => {
            let hash = req.json().and_then(|b| b.get("hash").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
            if (app.window)(&crate::update::relaunch_action(&hash)) {
                app.log("update: relaunching the review window");
                Response::json(200, &json!({"ok": true}))
            } else {
                Response::err(500, "the window could not restart itself")
            }
        }
        (["api", "recorder"], _) if get => {
            let status = app.settings_path().with_file_name(rift_core::status::FILE_NAME);
            Response::json(200, &crate::recorder::recorder_json(&status, crate::recorder::now_ms(), &crate::recorder::pid_is_recorder))
        }
        (["api", "status"], _) if get => Response::json(200, &json!({"recorder": "unknown", "version": env!("CARGO_PKG_VERSION")})),
        (["api", "settings"], _) if get => Response::json(200, &app.settings_json(&app.load_settings())),
        (["api", "settings"], "PUT") => put_settings(app, req),
        (["api", "game", id], _) if get => with_entry(app, id, |e| {
            app.prewarm_tracks(e);
            let g = app.load_game(e);
            let notes = notes::list(&app.state, &e.id);
            Response::json(200, &json!({"library": app.entry_json(e), "game": g.game, "timeline": g.timeline, "me": g.me.as_ref().map(|m| m.to_json()), "notes": notes, "lcu": g.lcu}))
        }),
        (["api", "notes", id], _) if get => with_entry(app, id, |e| Response::json(200, &Value::Array(notes::list(&app.state, &e.id)))),
        (["api", "notes", id], "POST") => with_entry(app, id, |e| {
            let Some(b) = req.json() else { return Response::err(400, "body must be JSON {t, text}") };
            let (Some(t), Some(text)) = (b.get("t").and_then(Value::as_f64), b.get("text").and_then(Value::as_str)) else { return Response::err(400, "need t (number) and text (string)") };
            let _g = app.notes_lock.lock().unwrap();
            match notes::add(&app.state, &e.id, t, text, &|m| app.log(m)) {
                Ok(n) => Response::json(200, &n),
                Err(er) => Response::err(500, &er.to_string()),
            }
        }),
        (["api", "notes", id, nid], "PUT") => with_entry(app, id, |e| {
            let Some(text) = req.json().and_then(|b| b.get("text").and_then(Value::as_str).map(str::to_string)) else { return Response::err(400, "need text (string)") };
            let _g = app.notes_lock.lock().unwrap();
            match notes::update(&app.state, &e.id, nid, &text, &|m| app.log(m)) {
                Ok(Some(n)) => Response::json(200, &n),
                Ok(None) => Response::err(404, "no such note"),
                Err(er) => Response::err(500, &er.to_string()),
            }
        }),
        (["api", "notes", id, nid], "DELETE") => with_entry(app, id, |e| {
            let _g = app.notes_lock.lock().unwrap();
            match notes::delete(&app.state, &e.id, nid, &|m| app.log(m)) {
                Ok(true) => Response::json(200, &json!({"ok": true})),
                Ok(false) => Response::err(404, "no such note"),
                Err(er) => Response::err(500, &er.to_string()),
            }
        }),
        (["api", "keep", id], "POST") => with_entry(app, id, |e| {
            let Some(kept) = req.json().and_then(|b| b.get("kept").and_then(Value::as_bool)) else { return Response::err(400, "body must be {\"kept\": true|false}") };
            let _g = app.keep_lock.lock().unwrap();
            match library::set_kept(&app.home, e, kept, app.cached_queue(e), now_secs()) {
                Ok(_) => match { app.rescan(); app.find(&e.id) } {
                    Some(n) => {
                        app.log(&format!("keep {} = {kept}", e.id));
                        Response::json(200, &app.entry_json(&n))
                    }
                    None => Response::err(500, "moved, but the game vanished from the scan"),
                },
                Err(library::KeepError::Busy(m)) | Err(library::KeepError::Exists(m)) => Response::err(409, &m),
                Err(library::KeepError::Io(m)) => {
                    app.log(&format!("keep {}: {m}", e.id));
                    Response::err(500, &m)
                }
            }
        }),
        (["api", "tracks", id], _) if get => with_entry(app, id, |e| Response::json(200, &tracks::track_list_for(app.audio_track_count(e), &e.abs))),
        (["api", "window", "resize", dir], "POST") => {
            if matches!(*dir, "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw") && (app.window)(&format!("resize-{dir}")) {
                Response::json(200, &json!({"ok": true}))
            } else {
                Response::err(400, "unknown resize direction")
            }
        }
        (["api", "window", action], "POST") => {
            if (app.window)(action) {
                Response::json(200, &json!({"ok": true}))
            } else {
                Response::err(400, "unknown window action")
            }
        }
        (["api", "clip", id, "estimate"], _) if get => with_entry(app, id, |e| clip_estimate(e, req)),
        (["api", "clip", id], "POST") => with_entry(app, id, |e| clip_save(app, e, req)),
        (["api", "clips"], _) if get => Response::json(200, &Value::Array(clips::list(&app.home))),
        (["api", "clips", name, "copy"], "POST") => clip_file_action(app, name, "copy"),
        (["api", "clips", name, "reveal"], "POST") => clip_file_action(app, name, "reveal"),
        (["api", "clips", name], "DELETE") => match clips::delete(&app.home, name, &|m| app.log(m)) {
            Ok(()) => Response::json(200, &json!({"ok": true})),
            Err(e) => clip_err(app, e),
        },
        (["media", "clip", name], _) if get => match clips::path_for(&app.home, name) {
            Ok(p) => file_response(p, "video/mp4", req.header("range")),
            Err(e) => clip_err(app, e),
        },
        (["media", id], _) if get => with_entry(app, id, |e| file_response(e.abs.clone(), "video/mp4", req.header("range"))),
        (["media", id, "track", file], _) if get => with_entry(app, id, |e| {
            let Some(n) = file.strip_suffix(".m4a").and_then(|n| n.parse::<usize>().ok()).filter(|n| *n >= 1) else { return Response::err(404, "no such track") };
            if n == 1 {
                return Response::err(400, "track 1 (Mix) is the video's own audio");
            }
            match app.ensure_track(e, n) {
                Ok(p) => file_response(p, "audio/mp4", req.header("range")),
                Err((code, msg)) => Response::err(code, &msg),
            }
        }),
        (["api", ..], _) | (["media", ..], _) | (["review", ..], _) => Response::err(404, "no such route"),
        _ => Response::empty(404),
    };
    if !matches!(s.first(), Some(&"review")) {
        resp.headers.push(("Cache-Control", "no-store".into()));
    }
    resp
}

fn post_feedback(app: &App, req: &Request) -> Response {
    let Some(b) = req.json() else { return Response::err(400, "body must be JSON {kind, text, name?, diagnostics}") };
    let report = match crate::feedback::parse_report(&b) {
        Ok(r) => r,
        Err(e) => return Response::err(400, &e),
    };
    // the diagnostics are built here from this PC's files, never taken from the page
    let diag = report.diagnostics.then(|| crate::feedback::build(&app.diagnostic_sources()));
    let url = crate::feedback::relay_url();
    app.log(&format!("feedback: sending a {} ({} chars, diagnostics {})", report.kind, report.text.chars().count(), diag.is_some()));
    match crate::feedback::send(&url, &report, env!("CARGO_PKG_VERSION"), diag.as_deref()) {
        Ok(()) => Response::json(200, &json!({"ok": true})),
        Err(e) => {
            app.log(&format!("feedback: not sent: {e}"));
            Response::json(200, &json!({"ok": false, "error": e}))
        }
    }
}

fn put_settings(app: &App, req: &Request) -> Response {
    use rift_core::settings::{self, Settings};
    let Some(b) = req.json() else { return Response::err(400, "body must be the full settings JSON") };
    let mut new: Settings = match serde_json::from_value(b.clone()) {
        Ok(s) => s,
        Err(e) => return Response::json(400, &json!({"error": format!("bad settings: {e}"), "field": null})),
    };
    let bad = |field: &str, msg: &str| Response::json(400, &json!({"error": msg, "field": field}));
    if let Err((field, msg)) = settings::validate(&new) {
        return bad(&field, &msg);
    }
    // empty = the default folder (created by the recorder); anything else must exist already
    if !new.recording.home.trim().is_empty() && !std::path::Path::new(new.recording.home.trim()).is_dir() {
        return bad("recording.home", "must be an existing folder (or empty for the default)");
    }
    if !new.recording.league_folder.trim().is_empty() && !std::path::Path::new(new.recording.league_folder.trim()).is_dir() {
        return bad("recording.leagueFolder", "must be an existing folder (or empty to find it by itself)");
    }
    let _g = app.settings_lock.lock().unwrap();
    let path = app.settings_path();
    // The recording switches are also written by the tray menu. A page that saves something else must not put them back:
    // a live key the body does not carry keeps the value on disk right now (a key the body does carry is a deliberate change).
    if let Ok(disk) = settings::read(&path) {
        let has = |p: &[&str]| p.iter().try_fold(&b, |v, k| v.get(*k)).is_some();
        if !has(&["recording", "enabled"]) {
            new.recording.enabled = disk.recording.enabled;
        }
        if !has(&["recording", "games", "league"]) {
            new.recording.games.league = disk.recording.games.league;
        }
        if !has(&["recording", "games", "fortnite"]) {
            new.recording.games.fortnite = disk.recording.games.fortnite;
        }
    }
    if let Err(e) = settings::save(&path, &new) {
        app.log(&format!("settings save failed: {e}"));
        return Response::err(500, &format!("could not save settings: {e}"));
    }
    Response::json(200, &app.settings_json(&new))
}

/// `?a=1&b=x` of the request target, percent-decoded.
fn query(req: &Request) -> Vec<(String, String)> {
    let q = req.target.split_once('?').map_or("", |(_, q)| q);
    q.split('&').filter(|p| !p.is_empty()).filter_map(|p| {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        Some((percent_decode(&k.replace('+', " "))?, percent_decode(&v.replace('+', " "))?))
    }).collect()
}

fn clip_err(app: &App, e: ClipError) -> Response {
    match e {
        ClipError::Bad(m) => Response::err(400, &m),
        ClipError::Busy => Response::err(409, "a clip is already being cut, try again in a moment"),
        ClipError::NotFound => Response::err(404, "no such clip"),
        ClipError::Io(m) => {
            app.log(&format!("clip: {m}"));
            Response::err(500, &m)
        }
    }
}

fn clip_estimate(e: &library::Entry, req: &Request) -> Response {
    let q = query(req);
    let get = |k: &str| q.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let (Some(start), Some(end)) = (get("start").and_then(|v| v.parse::<f64>().ok()), get("end").and_then(|v| v.parse::<f64>().ok())) else {
        return Response::err(400, "need start and end (seconds)");
    };
    let audio = match clips::parse_audio(get("audio").map(|a| Value::String(a.to_string())).as_ref()) {
        Ok(a) => a,
        Err(m) => return Response::err(400, &m),
    };
    match clips::estimate(e, start, end, audio) {
        Ok(i) => Response::json(200, &json!({"bytes": i.bytes, "videoStart": i.video_start, "start": i.start, "end": i.end, "tracks": i.tracks})),
        Err(ClipError::Bad(m)) => Response::err(400, &m),
        Err(ClipError::Io(m)) => Response::err(500, &m),
        Err(_) => Response::err(500, "could not estimate"),
    }
}

fn clip_save(app: &App, e: &library::Entry, req: &Request) -> Response {
    let Some(b) = req.json() else { return Response::err(400, "body must be JSON {start, end, audio, title}") };
    let (Some(start), Some(end)) = (b.get("start").and_then(Value::as_f64), b.get("end").and_then(Value::as_f64)) else { return Response::err(400, "need start and end (numbers, seconds)") };
    let audio = match clips::parse_audio(b.get("audio")) {
        Ok(a) => a,
        Err(m) => return Response::err(400, &m),
    };
    let title = b.get("title").and_then(Value::as_str).unwrap_or("");
    match clips::save(&app.home, e, start, end, audio, title, &|m| app.log(m)) {
        Ok(clip) => Response::json(200, &json!({"ok": true, "clip": clip})),
        Err(er) => clip_err(app, er),
    }
}

/// copy (file to the clipboard) and reveal (Explorer) of a clip, by bare name.
fn clip_file_action(app: &App, name: &str, what: &str) -> Response {
    let p = match clips::path_for(&app.home, name) {
        Ok(p) => p,
        Err(e) => return clip_err(app, e),
    };
    let r = if what == "copy" { crate::shell::copy_file_to_clipboard(&p) } else { crate::shell::reveal(&p) };
    match r {
        Ok(()) => {
            app.log(&format!("clip: {what} \"{name}\""));
            Response::json(200, &json!({"ok": true}))
        }
        Err(m) => {
            app.log(&format!("clip: {what} \"{name}\" failed: {m}"));
            Response::err(500, &m)
        }
    }
}

fn with_entry(app: &App, id: &str, f: impl FnOnce(&library::Entry) -> Response) -> Response {
    match app.find(id) {
        Some(e) => f(&e),
        None => Response::err(404, "no such game"),
    }
}

/// Writes status line, headers and body. `head_only` (HEAD) sends the headers with the real Content-Length.
pub fn write_response(w: &mut impl Write, resp: &Response, head_only: bool, close: bool) -> std::io::Result<()> {
    let len = match &resp.body {
        Body::Bytes(b) => b.len() as u64,
        Body::File { len, .. } => *len,
    };
    let mut head = format!("HTTP/1.1 {} {}\r\nContent-Length: {len}\r\nConnection: {}\r\n", resp.status, reason(resp.status), if close { "close" } else { "keep-alive" });
    for (k, v) in &resp.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    w.write_all(head.as_bytes())?;
    if head_only {
        return w.flush();
    }
    match &resp.body {
        Body::Bytes(b) => w.write_all(b)?,
        Body::File { path, start, len } => {
            let mut f = std::fs::File::open(path)?;
            f.seek(SeekFrom::Start(*start))?;
            let mut left = *len;
            let mut buf = vec![0u8; 256 * 1024];
            while left > 0 {
                let want = left.min(buf.len() as u64) as usize;
                let n = f.read(&mut buf[..want])?;
                if n == 0 {
                    break; // the file shrank: the client sees a short body
                }
                w.write_all(&buf[..n])?;
                left -= n as u64;
            }
        }
    }
    w.flush()
}

fn read_request(r: &mut BufReader<&TcpStream>) -> Option<Request> {
    let mut head = String::new();
    loop {
        let mut line = String::new();
        let n = r.by_ref().take(MAX_HEAD as u64 + 1).read_line(&mut line).ok()?;
        if n == 0 {
            return None;
        }
        head.push_str(&line);
        if head.len() > MAX_HEAD {
            return None;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
    }
    let (method, target, headers) = parse_head(&head)?;
    let len: usize = headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    let mut body = Vec::new();
    if len > 0 {
        if len > MAX_BODY {
            return Some(Request { method: "TOOBIG".into(), target, headers, body });
        }
        body = vec![0u8; len];
        r.read_exact(&mut body).ok()?;
    }
    Some(Request { method, target, headers, body })
}

fn serve_conn(app: Arc<App>, stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(&stream);
    let mut out = &stream;
    while let Some(req) = read_request(&mut reader) {
        // after a 413 the unread body would be parsed as the next request: answer and close
        let close = req.method == "TOOBIG" || req.header("connection").map_or(false, |c| c.eq_ignore_ascii_case("close"));
        let resp = if req.method == "TOOBIG" { Response::err(413, "body too large") } else { handle(&app, &req) };
        if write_response(&mut out, &resp, req.method == "HEAD", close).is_err() || close {
            break;
        }
    }
}

/// Accept loop (blocks). One thread per connection (a handful: the page's few keep-alive connections).
pub fn serve(app: Arc<App>, listener: TcpListener) {
    let _ = app.self_ref.set(Arc::downgrade(&app));
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        let app = app.clone();
        let _ = std::thread::Builder::new().name("review-conn".into()).stack_size(1 << 20).spawn(move || serve_conn(app, stream));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::test_app;
    use crate::lcu::{Fetch, LcuResult};

    fn closed() -> Fetch {
        Box::new(|_| LcuResult::ClientClosed)
    }

    fn req(method: &str, target: &str, body: &str) -> Request {
        Request { method: method.into(), target: target.into(), headers: vec![], body: body.as_bytes().to_vec() }
    }

    fn j(r: &Response) -> Value {
        serde_json::from_slice(r.body_bytes().unwrap()).unwrap()
    }

    #[test]
    fn token_check() {
        assert_eq!(strip_token("/abc/review/x", "abc"), Some("review/x"));
        assert_eq!(strip_token("/abc", "abc"), Some(""));
        assert_eq!(strip_token("/abc/", "abc"), Some(""));
        assert_eq!(strip_token("/abd/review", "abc"), None);
        assert_eq!(strip_token("/abcd/review", "abc"), None);
        assert_eq!(strip_token("/ab/review", "abc"), None);
        assert_eq!(strip_token("/", "abc"), None);
        assert_eq!(strip_token("abc/x", "abc"), None);
    }

    #[test]
    fn head_parsing() {
        let (m, t, h) = parse_head("GET /a/b?x=1 HTTP/1.1\r\nHost: 127.0.0.1:5\r\nRange: bytes=0-9\r\n").unwrap();
        assert_eq!((m.as_str(), t.as_str()), ("GET", "/a/b?x=1"));
        assert_eq!(h[1], ("range".to_string(), "bytes=0-9".to_string()));
        assert!(parse_head("garbage").is_none());
        assert!(parse_head("GET / SPDY/3\r\n").is_none());
    }

    #[test]
    fn api_recorder_reads_the_status_file_next_to_settings_and_needs_the_token() {
        let (app, root) = test_app("recorder", closed());
        let t = &app.token;
        assert_eq!(handle(&app, &req("GET", "/api/recorder", "")).status, 404);
        // no status file yet
        assert_eq!(j(&handle(&app, &req("GET", &format!("/{t}/api/recorder"), ""))), json!({"running": false}));
        let f = app.settings_path().with_file_name("status.json");
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        let now = crate::recorder::now_ms();
        std::fs::write(&f, format!(r#"{{"v":1,"pid":1,"updated":{now},"state":"recording","game":"fortnite","since":{now},"enabled":true,"games":{{"league":true,"fortnite":true}},"fortniteFound":true}}"#)).unwrap();
        let v = j(&handle(&app, &req("GET", &format!("/{t}/api/recorder"), "")));
        assert_eq!((v["running"].clone(), v["state"].clone(), v["game"].clone()), (true.into(), "recording".into(), "fortnite".into()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn update_endpoints_read_the_state_and_write_only_the_request_file() {
        let (app, root) = test_app("update", closed());
        let t = &app.token;
        let v = j(&handle(&app, &req("GET", &format!("/{t}/api/update"), "")));
        assert_eq!((v["state"].clone(), v["reviewVersion"].clone()), ("none".into(), env!("CARGO_PKG_VERSION").into()));
        assert_eq!(handle(&app, &req("GET", "/api/update", "")).status, 404, "token needed");
        assert!(!app.settings_dir().join("update-request").exists());
        assert_eq!(handle(&app, &req("POST", &format!("/{t}/api/update/apply"), "")).status, 200);
        assert!(app.settings_dir().join("update-request").exists());
        // the test window callback accepts everything: the relaunch asks for the same view
        assert_eq!(j(&handle(&app, &req("POST", &format!("/{t}/api/update/relaunch"), r##"{"hash":"#/game/x"}"##))), json!({"ok": true}));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn feedback_endpoints_diagnostics_validation_and_the_relay_answer() {
        let (app, root) = test_app("feedback", closed());
        let t = &app.token;
        std::fs::create_dir_all(app.settings_dir()).unwrap();
        std::fs::write(app.settings_dir().join("settings.json"), r#"{"integrations":{"alertCommand":"hook https://x/SECRET"}}"#).unwrap();
        let d = j(&handle(&app, &req("GET", &format!("/{t}/api/feedback/diagnostics"), "")));
        let text = d["text"].as_str().unwrap();
        assert!(text.contains("== versions ==") && !text.contains("SECRET"));
        assert_eq!(d["bytes"].as_u64().unwrap() as usize, text.len());
        let post = |b: &str| handle(&app, &req("POST", &format!("/{t}/api/feedback"), b));
        assert_eq!(post("nope").status, 400);
        assert_eq!(post(r#"{"kind":"bug","text":""}"#).status, 400);
        // one local relay (RIFT_FEEDBACK_URL), this is the only test that sets it
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("RIFT_FEEDBACK_URL", format!("http://127.0.0.1:{}/v1/report", l.local_addr().unwrap().port()));
        let srv = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for status in [200u16, 429] {
                let (mut s, _) = l.accept().unwrap();
                let mut got = vec![0u8; 65536];
                let mut n = 0;
                loop {
                    n += std::io::Read::read(&mut s, &mut got[n..]).unwrap();
                    let txt = String::from_utf8_lossy(&got[..n]).into_owned();
                    if let Some((h, b)) = txt.split_once("\r\n\r\n") {
                        let want: usize = h.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                        if b.len() >= want {
                            bodies.push(b.to_string());
                            break;
                        }
                    }
                }
                let body = if status == 200 { r#"{"ok":true}"# } else { r#"{"ok":false,"error":"too many reports, try later"}"# };
                std::io::Write::write_all(&mut s, format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
            }
            bodies
        });
        assert_eq!(j(&post(r#"{"kind":"bug","text":"it broke","name":"Jay","diagnostics":true,"attachment":"FROM THE PAGE"}"#)), json!({"ok": true}));
        assert_eq!(j(&post(r#"{"kind":"suggestion","text":"idea"}"#)), json!({"ok": false, "error": "too many reports, try later"}));
        let bodies = srv.join().unwrap();
        std::env::remove_var("RIFT_FEEDBACK_URL");
        let first: Value = serde_json::from_str(&bodies[0]).unwrap();
        assert_eq!((first["kind"].clone(), first["name"].clone(), first["v"].clone(), first["appVersion"].clone()), ("bug".into(), "Jay".into(), 1.into(), env!("CARGO_PKG_VERSION").into()));
        assert!(first["diagnostics"].as_str().unwrap().contains("== versions =="), "built here");
        assert!(!bodies[0].contains("FROM THE PAGE") && !bodies[0].contains("SECRET"));
        assert!(serde_json::from_str::<Value>(&bodies[1]).unwrap().get("diagnostics").is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_fortnite_game_makes_no_league_client_call_and_settings_accept_the_new_keys() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let c2 = calls.clone();
        let (app, root) = test_app("fnlcu", Box::new(move |_| { c2.fetch_add(1, std::sync::atomic::Ordering::SeqCst); LcuResult::ClientClosed }));
        let t = &app.token;
        let dir = app.home.join("Fortnite");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("2026-12-08 20-14 Fortnite.mp4"), "x").unwrap();
        std::fs::write(dir.join("2026-12-08 20-14 Fortnite.json"), r#"{"match_id":"","champion":"Fortnite","recorded":"x","duration_s":1,"loading_trimmed":false,"queue":0,"game":"fortnite","fortnite":{"elims":2,"placement":8},"original":"x","marks":[],"events":[{"t":1.0,"kind":"kill"}]}"#).unwrap();
        let lib = j(&handle(&app, &req("GET", &format!("/{t}/api/library"), "")));
        assert_eq!(lib["games"][0]["game"], "fortnite");
        assert_eq!(lib["games"][0]["sidecar"]["fortnite"]["elims"], 2);
        let g = j(&handle(&app, &req("GET", &format!("/{t}/api/game/2026-12-08%2020-14%20Fortnite"), "")));
        assert_eq!(g["lcu"], "not-found");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0, "no League client call for a Fortnite game");
        let tr = j(&handle(&app, &req("GET", &format!("/{t}/api/tracks/2026-12-08%2020-14%20Fortnite"), "")));
        assert!(tr.as_array().map_or(false, |a| !a.is_empty() && a.iter().all(|x| x["silent"] == false)), "tracks carry a silent flag (Mix never silent): {tr}");
        // PUT accepts the on/off keys, the Fortnite cap and updates.auto, and keeps them
        let mut s = j(&handle(&app, &req("GET", &format!("/{t}/api/settings"), "")))["settings"].clone();
        s["recording"]["enabled"] = json!(false);
        s["recording"]["games"]["fortnite"] = json!(false);
        s["recording"]["fortniteCapGB"] = json!(250);
        s["updates"]["auto"] = json!(false);
        let r = handle(&app, &req("PUT", &format!("/{t}/api/settings"), &s.to_string()));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(r.body_bytes().unwrap()));
        let back = j(&handle(&app, &req("GET", &format!("/{t}/api/settings"), "")));
        assert_eq!((back["settings"]["recording"]["enabled"].clone(), back["settings"]["recording"]["games"]["fortnite"].clone(), back["settings"]["recording"]["fortniteCapGB"].clone(), back["settings"]["updates"]["auto"].clone()), (false.into(), false.into(), 250.into(), false.into()));
        s["recording"]["fortniteCapGB"] = json!(5);
        assert_eq!(handle(&app, &req("PUT", &format!("/{t}/api/settings"), &s.to_string())).status, 400);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saving_an_unrelated_setting_never_turns_recording_back_on() {
        let (app, root) = test_app("putmerge", closed());
        let t = &app.token;
        let put = |b: &Value| handle(&app, &req("PUT", &format!("/{t}/api/settings"), &b.to_string()));
        let get = || j(&handle(&app, &req("GET", &format!("/{t}/api/settings"), "")))["settings"].clone();
        // the tray switched recording and Fortnite off (it wrote the file)
        std::fs::create_dir_all(app.settings_dir()).unwrap();
        rift_core::settings::set_bool(&app.settings_path(), &["recording", "enabled"], false).unwrap();
        rift_core::settings::set_bool(&app.settings_path(), &["recording", "games", "fortnite"], false).unwrap();
        // a page that sends only what it changed (no live keys) leaves them as they are
        let mut s = get();
        s["video"]["cq"] = json!(25);
        s["recording"].as_object_mut().unwrap().remove("enabled");
        s["recording"]["games"].as_object_mut().unwrap().remove("fortnite");
        assert_eq!(put(&s).status, 200);
        let back = get();
        assert_eq!((back["video"]["cq"].clone(), back["recording"]["enabled"].clone(), back["recording"]["games"]["fortnite"].clone(), back["recording"]["games"]["league"].clone()), (25.into(), false.into(), false.into(), true.into()));
        // a body that names them is a deliberate change
        let mut s = get();
        s["recording"]["enabled"] = json!(true);
        s["recording"]["games"]["fortnite"] = json!(true);
        assert_eq!(put(&s).status, 200);
        let back = get();
        assert_eq!((back["recording"]["enabled"].clone(), back["recording"]["games"]["fortnite"].clone()), (true.into(), true.into()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn routes_need_the_token() {
        let (app, root) = test_app("tok", closed());
        let t = &app.token;
        assert_eq!(handle(&app, &req("GET", "/api/library", "")).status, 404);
        assert_eq!(handle(&app, &req("GET", "/wrongtoken/api/library", "")).status, 404);
        assert_eq!(handle(&app, &req("GET", &format!("/{t}/api/library"), "")).status, 200);
        assert_eq!(handle(&app, &req("GET", &format!("/{t}/api/nope"), "")).status, 404);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn embedded_ui_is_served() {
        let (app, root) = test_app("ui", closed());
        let t = &app.token;
        let r = handle(&app, &req("GET", &format!("/{t}/review/index.html"), ""));
        assert_eq!(r.status, 200);
        assert!(r.body_bytes().unwrap().len() > 100);
        assert_eq!(handle(&app, &req("GET", &format!("/{t}/review/"), "")).status, 200);
        assert_eq!(handle(&app, &req("GET", &format!("/{t}/review/nothing.js"), "")).status, 404);
        assert_eq!(handle(&app, &req("GET", &format!("/{t}/review/..%2Fsecret"), "")).status, 400);
        assert_eq!(handle(&app, &req("GET", &format!("/{t}/review/shots/x.png"), "")).status, 404);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn notes_and_keep_over_the_api() {
        let (app, root) = test_app("api", closed());
        let t = app.token.clone();
        std::fs::create_dir_all(app.home.join("Rengar")).unwrap();
        let mp4 = app.home.join("Rengar").join("g (NA1_77).mp4");
        std::fs::write(&mp4, "data").unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&mp4).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1000)).unwrap();
        drop(f);
        let r = handle(&app, &req("POST", &format!("/{t}/api/notes/NA1_77"), r#"{"t":5.5,"text":"hi"}"#));
        assert_eq!(r.status, 200);
        let n = j(&r);
        let nid = n["id"].as_str().unwrap().to_string();
        let r = handle(&app, &req("PUT", &format!("/{t}/api/notes/NA1_77/{nid}"), r#"{"text":"yo"}"#));
        assert_eq!(j(&r)["text"], "yo");
        assert_eq!(j(&handle(&app, &req("GET", &format!("/{t}/api/notes/NA1_77"), ""))).as_array().unwrap().len(), 1);
        assert_eq!(handle(&app, &req("POST", &format!("/{t}/api/notes/NA1_77"), "nope")).status, 400);
        assert_eq!(handle(&app, &req("POST", &format!("/{t}/api/notes/NA1_404"), r#"{"t":1,"text":"x"}"#)).status, 404);
        assert_eq!(handle(&app, &req("DELETE", &format!("/{t}/api/notes/NA1_77/{nid}"), "")).status, 200);
        // keep
        let r = handle(&app, &req("POST", &format!("/{t}/api/keep/NA1_77"), r#"{"kept":true}"#));
        assert_eq!(r.status, 200);
        assert_eq!(j(&r)["kept"], true);
        assert_eq!(j(&r)["path"], "Kept/g (NA1_77).mp4");
        let r = handle(&app, &req("POST", &format!("/{t}/api/keep/NA1_77"), r#"{"kept":false}"#));
        assert_eq!(j(&r)["folder"], "Unranked"); // no sidecar: unknown champion
        assert_eq!(handle(&app, &req("POST", &format!("/{t}/api/keep/NA1_77"), "{}")).status, 400);
        // game with a closed client: nulls
        let g = j(&handle(&app, &req("GET", &format!("/{t}/api/game/NA1_77"), "")));
        assert_eq!(g["lcu"], "client-closed");
        assert!(g["game"].is_null() && g["me"].is_null());
        assert_eq!(g["library"]["id"], "NA1_77");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn settings_over_the_api() {
        let (app, root) = test_app("settings", closed());
        let t = app.token.clone();
        let url = format!("/{t}/api/settings");
        let g = j(&handle(&app, &req("GET", &url, "")));
        assert_eq!(g["settings"]["video"]["cq"], 22);
        assert_eq!(g["defaults"]["video"]["cq"], 22);
        assert_eq!(g["recorderReads"], json!([]));
        assert!(g["path"].as_str().unwrap().ends_with("settings.json"));
        // PUT: invalid field -> 400 with field
        let mut s = g["settings"].clone();
        s["recording"]["home"] = json!(app.home.to_string_lossy());
        s["video"]["cq"] = json!(99);
        let r = handle(&app, &req("PUT", &url, &s.to_string()));
        assert_eq!(r.status, 400);
        assert_eq!(j(&r)["field"], "video.cq");
        // missing home folder
        s["video"]["cq"] = json!(18);
        s["recording"]["home"] = json!(root.join("nope").to_string_lossy());
        let r = handle(&app, &req("PUT", &url, &s.to_string()));
        assert_eq!((r.status, j(&r)["field"].clone()), (400, json!("recording.home")));
        assert_eq!(handle(&app, &req("PUT", &url, "nope")).status, 400);
        // a League folder that does not exist
        s["recording"]["home"] = json!("");
        s["recording"]["leagueFolder"] = json!(root.join("nope").to_string_lossy());
        let r = handle(&app, &req("PUT", &url, &s.to_string()));
        assert_eq!((r.status, j(&r)["field"].clone()), (400, json!("recording.leagueFolder")));
        // empty home and League folder = the defaults: allowed
        s["recording"]["leagueFolder"] = json!("");
        assert_eq!(handle(&app, &req("PUT", &url, &s.to_string())).status, 200);
        // valid, with an unknown key kept
        s["recording"]["home"] = json!(app.home.to_string_lossy());
        s["future"] = json!(7);
        let r = handle(&app, &req("PUT", &url, &s.to_string()));
        assert_eq!(r.status, 200);
        assert_eq!(j(&r)["settings"]["video"]["cq"], 18);
        let g = j(&handle(&app, &req("GET", &url, "")));
        assert_eq!(g["settings"]["video"]["cq"], 18);
        assert_eq!(g["settings"]["future"], 7);
        // recorder-published supported keys
        std::fs::write(root.join("settings-supported.json"), r#"{"version":"1","keys":["video.cq"]}"#).unwrap();
        let g = j(&handle(&app, &req("GET", &url, "")));
        assert_eq!(g["recorderReads"], json!(["video.cq"]));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn media_range_responses() {
        let (app, root) = test_app("media", closed());
        let t = app.token.clone();
        std::fs::write(app.home.join("v (NA1_5).mp4"), (0..=255u8).cycle().take(1000).collect::<Vec<u8>>()).unwrap();
        let mut rq = req("GET", &format!("/{t}/media/NA1_5"), "");
        let r = handle(&app, &rq);
        assert_eq!(r.status, 200);
        assert!(r.headers.iter().any(|(k, v)| *k == "Accept-Ranges" && v == "bytes"));
        rq.headers.push(("range".into(), "bytes=10-19".into()));
        let r = handle(&app, &rq);
        assert_eq!(r.status, 206);
        assert!(r.headers.iter().any(|(k, v)| *k == "Content-Range" && v == "bytes 10-19/1000"));
        let mut out = Vec::new();
        write_response(&mut out, &r, false, false).unwrap();
        let text = String::from_utf8_lossy(&out).into_owned();
        assert!(text.starts_with("HTTP/1.1 206 Partial Content\r\nContent-Length: 10\r\n"));
        assert_eq!(&out[out.len() - 10..], &(10..20u8).collect::<Vec<u8>>()[..]);
        rq.headers[0].1 = "bytes=5000-".into();
        assert_eq!(handle(&app, &rq).status, 416);
        assert_eq!(handle(&app, &req("GET", &format!("/{t}/media/NA1_6"), "")).status, 404);
        // track 1 is never extracted; track 2 of a file ffprobe cannot read is not served
        assert_eq!(handle(&app, &req("GET", &format!("/{t}/media/NA1_5/track/1.m4a"), "")).status, 400);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn window_actions_go_to_the_callback() {
        let (mut app, root) = test_app("win", closed());
        app.window = Box::new(|a| matches!(a, "minimize" | "close" | "resize-se"));
        let t = app.token.clone();
        assert_eq!(handle(&app, &req("POST", &format!("/{t}/api/window/close"), "")).status, 200);
        assert_eq!(handle(&app, &req("POST", &format!("/{t}/api/window/explode"), "")).status, 400);
        assert_eq!(handle(&app, &req("POST", &format!("/{t}/api/window/resize/se"), "")).status, 200);
        assert_eq!(handle(&app, &req("POST", &format!("/{t}/api/window/resize/up"), "")).status, 400);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn real_socket_round_trip_with_range_and_keep_alive() {
        let (app, root) = test_app("sock", closed());
        let t = app.token.clone();
        std::fs::write(app.home.join("v (NA1_5).mp4"), vec![7u8; 100]).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let app = Arc::new(app);
        std::thread::spawn(move || serve(app, l));
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(s, "GET /{t}/media/NA1_5 HTTP/1.1\r\nHost: x\r\nRange: bytes=90-\r\n\r\nGET /{t}/api/status HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
        let mut all = String::new();
        s.read_to_string(&mut all).unwrap();
        assert!(all.starts_with("HTTP/1.1 206 Partial Content\r\n"), "{all}");
        assert!(all.contains("Content-Range: bytes 90-99/100"));
        assert_eq!(all.matches("HTTP/1.1 ").count(), 2, "two answers on one connection: {all}");
        assert!(all.contains("\"recorder\":\"unknown\""));
        let _ = std::fs::remove_dir_all(root);
    }

    // ---- clips ------------------------------------------------------------------------------------------------------

    fn game_app(name: &str) -> (App, PathBuf) {
        let (app, root) = test_app(name, closed());
        let g = app.home.join("Talon").join("2026-12-08 20-14 Talon (NA1_77).mp4");
        crate::clips::testkit::make_recording(&g, 2, 1);
        std::fs::write(g.with_extension("json"), r#"{"match_id":"NA1_77","champion":"Talon","recorded":"x","duration_s":4,"loading_trimmed":true,"original":"x","marks":[]}"#).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(10));
        (app, root)
    }

    fn u(app: &App, rest: &str) -> String {
        format!("/{}/{rest}", app.token)
    }

    #[test]
    fn clip_estimate_save_list_play_copy_delete() {
        let (app, root) = game_app("clips-flow");
        let est = j(&handle(&app, &req("GET", &u(&app, "api/clip/NA1_77/estimate?start=1.5&end=3&audio=mix"), "")));
        assert!(est["bytes"].as_u64().unwrap() > 1000);
        assert!((est["videoStart"].as_f64().unwrap() - 1.0).abs() < 1e-9, "the keyframe before 1.5 s");
        // save
        let body = r#"{"start":1.5,"end":3,"audio":"mix","title":"flash: *outplay*"}"#;
        let r = handle(&app, &req("POST", &u(&app, "api/clip/NA1_77"), body));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(r.body_bytes().unwrap()));
        let v = j(&r);
        assert_eq!(v["ok"], true);
        let c = &v["clip"];
        assert_eq!(c["name"], "2026-12-08 20-14 Talon flash outplay.mp4");
        assert_eq!((c["title"].clone(), c["source"].clone(), c["game"].clone(), c["champion"].clone()), (json!("flash: *outplay*"), json!("NA1_77"), json!("league"), json!("Talon")));
        assert!((c["seconds"].as_f64().unwrap() - 1.5).abs() < 1e-6);
        let file = app.home.join("Clips").join("2026-12-08 20-14 Talon flash outplay.mp4");
        assert_eq!(c["bytes"].as_u64().unwrap(), std::fs::metadata(&file).unwrap().len());
        assert_eq!(est["bytes"].as_u64().unwrap(), c["bytes"].as_u64().unwrap(), "the estimate is the real size");
        // sidecar = the contract's keys
        let sc: Value = serde_json::from_str(&std::fs::read_to_string(file.with_extension("json")).unwrap()).unwrap();
        for k in ["source", "sourceFile", "start", "end", "audio", "created", "title"] {
            assert!(sc.get(k).is_some(), "sidecar key {k}");
        }
        assert_eq!((sc["source"].clone(), sc["sourceFile"].clone(), sc["audio"].clone()), (json!("NA1_77"), json!("Talon/2026-12-08 20-14 Talon (NA1_77).mp4"), json!("mix")));
        // same title again: (2)
        let r2 = j(&handle(&app, &req("POST", &u(&app, "api/clip/NA1_77"), body)));
        assert_eq!(r2["clip"]["name"], "2026-12-08 20-14 Talon flash outplay (2).mp4");
        // the library does not show the clips as games
        let lib = j(&handle(&app, &req("GET", &u(&app, "api/library"), "")));
        assert_eq!(lib["games"].as_array().unwrap().len(), 1);
        // the list: newest first
        let list = j(&handle(&app, &req("GET", &u(&app, "api/clips"), "")));
        assert_eq!(list.as_array().unwrap().len(), 2);
        // playback with Range
        let name = "2026-12-08%2020-14%20Talon%20flash%20outplay.mp4";
        let mut rq = req("GET", &u(&app, &format!("media/clip/{name}")), "");
        rq.headers.push(("range".into(), "bytes=0-99".into()));
        let m = handle(&app, &rq);
        assert_eq!(m.status, 206);
        assert!(m.headers.iter().any(|(k, v)| *k == "Content-Range" && v.starts_with("bytes 0-99/")));
        assert_eq!(handle(&app, &req("GET", &u(&app, "media/clip/nothere.mp4"), "")).status, 404);
        // copy / reveal: names are checked first; off Windows the shell call itself is an error
        assert_eq!(handle(&app, &req("POST", &u(&app, "api/clips/x.txt/copy"), "")).status, 400);
        assert_eq!(handle(&app, &req("POST", &u(&app, "api/clips/nothere.mp4/reveal"), "")).status, 404);
        let cp = handle(&app, &req("POST", &u(&app, &format!("api/clips/{name}/copy")), ""));
        assert_eq!(cp.status, if cfg!(windows) { 200 } else { 500 });
        // delete
        let d = handle(&app, &req("DELETE", &u(&app, &format!("api/clips/{name}")), ""));
        assert_eq!(d.status, 200);
        assert!(!file.exists() && !file.with_extension("json").exists());
        assert_eq!(handle(&app, &req("DELETE", &u(&app, &format!("api/clips/{name}")), "")).status, 404);
        assert!(app.home.join("Talon").join("2026-12-08 20-14 Talon (NA1_77).mp4").exists(), "the game is untouched");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clip_save_rejects_bad_ranges_and_audio_with_plain_messages() {
        let (app, root) = game_app("clips-bad");
        let post = |b: &str| handle(&app, &req("POST", &u(&app, "api/clip/NA1_77"), b));
        for (b, want) in [
            (r#"{"start":2,"end":2}"#, "after its start"),
            (r#"{"start":3,"end":2}"#, "after its start"),
            (r#"{"start":1,"end":1.4}"#, "at least 1 second"),
            (r#"{"start":0,"end":601}"#, "10 minutes"),
            (r#"{"start":1,"end":9}"#, "ends after the recording"),
            (r#"{"start":-1,"end":2}"#, "before the recording"),
            (r#"{"start":1,"end":2,"audio":"nope"}"#, "audio must be"),
            (r#"{"start":1,"end":2,"audio":9}"#, "no audio track 9"),
            (r#"{"start":"x","end":2}"#, "need start and end"),
            ("not json", "body must be JSON"),
        ] {
            let r = post(b);
            assert_eq!(r.status, 400, "{b}");
            let msg = j(&r)["error"].as_str().unwrap().to_string();
            assert!(msg.contains(want), "{b}: {msg}");
        }
        assert!(!app.home.join("Clips").exists() || std::fs::read_dir(app.home.join("Clips")).unwrap().next().is_none(), "a rejected cut leaves nothing");
        assert_eq!(handle(&app, &req("POST", &u(&app, "api/clip/NA1_404"), r#"{"start":1,"end":3}"#)).status, 404);
        let q = |s: &str| handle(&app, &req("GET", &u(&app, &format!("api/clip/NA1_77/estimate{s}")), "")).status;
        assert_eq!((q("?start=1&end=3"), q("?start=2&end=2"), q("?end=3"), q("?start=1&end=3&audio=zzz"), q("?start=1&end=3&audio=all")), (200, 400, 400, 400, 200));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_second_cut_while_one_runs_is_a_409() {
        let (app, root) = game_app("clips-409");
        let g = crate::clips::CutGuard::try_new(&app.home).unwrap();
        let r = handle(&app, &req("POST", &u(&app, "api/clip/NA1_77"), r#"{"start":1,"end":3}"#));
        assert_eq!(r.status, 409);
        assert!(j(&r)["error"].as_str().unwrap().contains("already being cut"));
        drop(g);
        assert_eq!(handle(&app, &req("POST", &u(&app, "api/clip/NA1_77"), r#"{"start":1,"end":3}"#)).status, 200);
        // two real cuts racing from two threads: exactly the ones that started while the other ran get 409, never a broken file
        let app = std::sync::Arc::new(app);
        let results: Vec<u16> = (0..4).map(|k| { let a = app.clone(); std::thread::spawn(move || handle(&a, &req("POST", &u(&a, "api/clip/NA1_77"), &format!(r#"{{"start":0,"end":4,"title":"race {k}"}}"#))).status) }).collect::<Vec<_>>().into_iter().map(|h| h.join().unwrap()).collect();
        assert!(results.iter().all(|s| *s == 200 || *s == 409) && results.contains(&200), "{results:?}");
        let ok = results.iter().filter(|s| **s == 200).count();
        let n = std::fs::read_dir(app.home.join("Clips")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".mp4")).count();
        assert_eq!(n, 1 + ok, "one clip per successful cut");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clip_delete_cannot_leave_clips_or_touch_other_files() {
        let (app, root) = game_app("clips-del");
        let game = app.home.join("Talon").join("2026-12-08 20-14 Talon (NA1_77).mp4");
        std::fs::create_dir_all(app.home.join("Clips")).unwrap();
        std::fs::write(app.home.join("x.mp4"), "a game one level up").unwrap();
        std::fs::write(app.home.join("Clips").join("note.txt"), "t").unwrap();
        for t in ["api/clips/..%5Cx.mp4", "api/clips/..%2Fx.mp4", "api/clips/..", "api/clips/note.txt", "api/clips/x.json", "api/clips/%2E%2E%5CTalon%5Cg.mp4", "api/clips/C%3A%5Cx.mp4", "api/clips/a%00.mp4"] {
            let r = handle(&app, &req("DELETE", &u(&app, t), ""));
            assert!(r.status == 400 || r.status == 404, "{t}: {}", r.status);
        }
        assert!(game.exists() && app.home.join("x.mp4").exists() && app.home.join("Clips").join("note.txt").exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
