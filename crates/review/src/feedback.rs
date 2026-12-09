//! The bug / suggestion box: the diagnostics text the user previews and the relay POST (contract: Feedback box).
//! The diagnostics are built here, from files on this PC, never taken from the page; nothing is sent until the user's POST.
use crate::http_post;
use serde_json::{json, Value};
use std::path::Path;

pub const DEFAULT_RELAY: &str = "https://rift-feedback.rift-feedback.workers.dev/v1/report";
pub const MAX_TEXT: usize = 4000;
pub const MAX_NAME: usize = 80;
pub const MAX_DIAG_BYTES: usize = 64 * 1024;
const RECORDER_LOG_LINES: usize = 300;
const REVIEW_LOG_LINES: usize = 100;

pub fn relay_url() -> String {
    std::env::var("RIFT_FEEDBACK_URL").ok().filter(|u| !u.trim().is_empty()).unwrap_or_else(|| DEFAULT_RELAY.to_string())
}

/// Everything the diagnostics are made of (so the builder is a pure function).
pub struct Sources {
    pub userprofile: String,
    pub review_version: String,
    pub recorder_version: String,
    pub os: String,
    pub gpu: String,
    pub settings_json: Option<String>,
    pub update_json: Option<String>,
    pub recorder_log: Vec<String>,
    pub review_log: Vec<String>,
}

/// The settings keys a bug report may carry (values are sent as they are, apart from the redaction below). Everything else in
/// the file - unknown keys, `integrations.alertCommand` (it can hold a webhook token) - is left out.
const SETTINGS_WHITELIST: &[(&str, &[&str])] = &[
    ("recording", &["enabled", "games", "home", "leagueFolder", "championCapGB", "fortniteCapGB", "unrankedKeep", "recordQueues", "markKey", "trimLoadingScreen"]),
    ("video", &["cq", "maxMbps", "fps", "keyframeSeconds", "captureCursor"]),
    ("audio", &["spotifyExe", "discordExe", "micInMix"]),
    ("integrations", &["streamConsolePing", "fpsLog"]),
    ("updates", &["auto"]),
];
const SECRETISH: &[&str] = &["://", "token", "secret", "webhook", "password"];

/// Any string that looks like a URL, token or secret becomes "(removed)", wherever it sits.
fn blank_secretish(v: &mut Value) {
    match v {
        Value::String(t) => {
            let l = t.to_ascii_lowercase();
            if SECRETISH.iter().any(|k| l.contains(k)) {
                *t = "(removed)".into();
            }
        }
        Value::Array(a) => a.iter_mut().for_each(blank_secretish),
        Value::Object(o) => o.values_mut().for_each(blank_secretish),
        _ => {}
    }
}

/// The settings part of the attachment: only the known keys above, whether a command is set (not what it is), and no
/// string that looks like a URL or secret. Not parseable = said so.
pub fn scrub_settings(text: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else { return "(settings.json does not parse as JSON)".to_string() };
    let mut out = serde_json::Map::new();
    for (section, keys) in SETTINGS_WHITELIST {
        let Some(sec) = v.get(section).and_then(Value::as_object) else { continue };
        let mut o = serde_json::Map::new();
        for k in *keys {
            if let Some(x) = sec.get(*k) {
                o.insert((*k).to_string(), x.clone());
            }
        }
        out.insert((*section).to_string(), Value::Object(o));
    }
    let cmd_set = v.get("integrations").and_then(|i| i.get("alertCommand")).and_then(Value::as_str).map_or(false, |c| !c.trim().is_empty());
    out.entry("integrations").or_insert_with(|| json!({})).as_object_mut().map(|o| o.insert("alertCommand".into(), json!(if cmd_set { "(set)" } else { "(empty)" })));
    let mut out = Value::Object(out);
    blank_secretish(&mut out);
    serde_json::to_string_pretty(&out).unwrap_or_default()
}

fn user_name(profile: &str) -> &str {
    profile.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or("")
}

/// Case-insensitive replace of `from` by `to` (ASCII-lowercase compare; both sides of a Windows path are plain).
fn replace_ci(text: &str, from: &str, to: &str) -> String {
    if from.is_empty() {
        return text.to_string();
    }
    let (lt, lf) = (text.to_ascii_lowercase(), from.to_ascii_lowercase());
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(p) = lt[i..].find(&lf) {
        out.push_str(&text[i..i + p]);
        out.push_str(to);
        i += p + from.len();
    }
    out.push_str(&text[i..]);
    out
}

/// `name` as a whole path segment only (between separators, quotes or the ends): for names too short to replace anywhere.
fn replace_segment_ci(text: &str, name: &str, to: &str) -> String {
    let (lt, ln) = (text.to_ascii_lowercase(), name.to_ascii_lowercase());
    let sep = |c: Option<char>| c.map_or(true, |c| matches!(c, '\\' | '/' | '"' | '\'' | ' ' | ',' | ';' | ':' | '=' | '(' | ')' | '[' | ']'));
    let mut out = String::new();
    let mut i = 0;
    while let Some(p) = lt[i..].find(&ln) {
        let (a, b) = (i + p, i + p + ln.len());
        let (before, after) = (text[..a].chars().next_back(), text[b..].chars().next());
        let path_like = matches!(before, Some('\\') | Some('/')) || matches!(after, Some('\\') | Some('/'));
        out.push_str(&text[i..a]);
        out.push_str(if sep(before) && sep(after) && path_like { to } else { &text[a..b] });
        i = b;
    }
    out.push_str(&text[i..]);
    out
}

/// The user's profile path becomes `%USERPROFILE%`; their folder name, Windows login name (it can differ from the folder) and
/// the PC's name become `<user>` / `<pc>`. Names of 1-2 characters only where they are a whole path segment.
pub fn redact(text: &str, profile: &str) -> String {
    let mut t = text.to_string();
    if !profile.is_empty() {
        t = replace_ci(&t, profile, "%USERPROFILE%");
        // the same path with forward slashes or doubled backslashes (JSON)
        t = replace_ci(&t, &profile.replace('\\', "/"), "%USERPROFILE%");
        t = replace_ci(&t, &profile.replace('\\', "\\\\"), "%USERPROFILE%");
    }
    if let Ok(pc) = std::env::var("COMPUTERNAME") {
        if !pc.is_empty() {
            t = if pc.len() >= 3 { replace_ci(&t, &pc, "<pc>") } else { replace_segment_ci(&t, &pc, "<pc>") };
        }
    }
    let mut users = vec![user_name(profile).to_string()];
    users.extend(std::env::var("USERNAME").ok().or_else(|| std::env::var("USER").ok()));
    for n in users.iter().filter(|n| !n.is_empty()) {
        t = if n.len() >= 3 { replace_ci(&t, n, "<user>") } else { replace_segment_ci(&t, n, "<user>") };
    }
    t
}

fn tail(lines: &[String], n: usize) -> &[String] {
    &lines[lines.len().saturating_sub(n)..]
}

/// The exact text that is attached, at most `MAX_DIAG_BYTES`: the oldest log lines go first when it is too long.
pub fn build(s: &Sources) -> String {
    let head = format!(
        "== versions ==\nrecorder: {}\nreview: {}\nwindows: {}\ngpu: {}\n\n== settings.json (integrations.alertCommand blanked) ==\n{}\n\n== update.json ==\n{}\n",
        s.recorder_version,
        s.review_version,
        s.os,
        s.gpu,
        s.settings_json.as_deref().map(scrub_settings).unwrap_or_else(|| "(no settings.json: defaults)".into()),
        s.update_json.as_deref().unwrap_or("(none)").trim(),
    );
    let (mut rec, mut rev): (Vec<String>, Vec<String>) = (tail(&s.recorder_log, RECORDER_LOG_LINES).to_vec(), tail(&s.review_log, REVIEW_LOG_LINES).to_vec());
    let join = |rec: &[String], rev: &[String]| {
        redact(&format!("{head}\n== rift-recorder.log (last {}) ==\n{}\n\n== review.log (last {}) ==\n{}\n", rec.len(), rec.join("\n"), rev.len(), rev.join("\n")), &s.userprofile)
    };
    let mut text = join(&rec, &rev);
    // too long: drop the oldest line of the longer log until it fits
    while text.len() > MAX_DIAG_BYTES && (!rec.is_empty() || !rev.is_empty()) {
        let (a, b): (usize, usize) = (rec.iter().map(|l| l.len() + 1).sum(), rev.iter().map(|l| l.len() + 1).sum());
        if a >= b && !rec.is_empty() {
            rec.remove(0);
        } else if !rev.is_empty() {
            rev.remove(0);
        } else {
            rec.remove(0);
        }
        text = join(&rec, &rev);
    }
    if text.len() > MAX_DIAG_BYTES {
        // only the fixed part is over (a huge settings file): cut at a character boundary
        let mut n = MAX_DIAG_BYTES;
        while !text.is_char_boundary(n) {
            n -= 1;
        }
        text.truncate(n);
    }
    text
}

fn read_lines(p: &Path, keep: usize) -> Vec<String> {
    let t = std::fs::read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let lines: Vec<String> = t.lines().map(str::to_string).collect();
    tail(&lines, keep).to_vec()
}

/// "Windows version" and "GPU name" from one hidden PowerShell call: the system's own powershell.exe by full path, killed
/// after 10 s, cached for the process (a failed or timed-out look is cached too, so a slow machine is not asked twice).
#[cfg(windows)]
fn machine() -> (String, String) {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    static CACHE: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let unknown = || ("unknown".to_string(), "unknown".to_string());
            let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let exe = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
            let script = "[Environment]::OSVersion.VersionString; (Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name }) -join ', '";
            let Ok(mut child) = std::process::Command::new(exe)
                .args(["-NoProfile", "-NonInteractive", "-Command", script])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .spawn()
            else {
                return unknown();
            };
            let mut out = child.stdout.take();
            let reader = std::thread::spawn(move || {
                let mut t = String::new();
                if let Some(o) = out.as_mut() {
                    let _ = std::io::Read::read_to_string(o, &mut t);
                }
                t
            });
            let t0 = std::time::Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if t0.elapsed() < std::time::Duration::from_secs(10) => std::thread::sleep(std::time::Duration::from_millis(100)),
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
            let t = reader.join().unwrap_or_default();
            let mut l = t.lines();
            match (l.next().map(str::trim).filter(|s| !s.is_empty()), l.next().map(str::trim).filter(|s| !s.is_empty())) {
                (Some(os), Some(gpu)) => (os.to_string(), gpu.to_string()),
                (os, gpu) => (os.unwrap_or("unknown").to_string(), gpu.unwrap_or("unknown").to_string()),
            }
        })
        .clone()
}

#[cfg(not(windows))]
fn machine() -> (String, String) {
    ("not Windows".into(), "unknown".into())
}

/// Reads the real files. `settings_dir` is `%USERPROFILE%\.rift-recorder`, `review_state` its `review` folder.
pub fn gather(settings_dir: &Path, review_state: &Path, review_version: &str) -> Sources {
    let profile = settings_dir.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let update_text = std::fs::read_to_string(settings_dir.join(crate::update::STATE_FILE)).ok();
    let recorder_version = update_text
        .as_deref()
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|v| v.get("current").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let (os, gpu) = machine();
    Sources {
        userprofile: profile.clone(),
        review_version: review_version.to_string(),
        recorder_version,
        os,
        gpu,
        settings_json: std::fs::read_to_string(settings_dir.join(rift_core::settings::FILE_NAME)).ok(),
        update_json: update_text,
        recorder_log: read_lines(&Path::new(&profile).join(rift_core::config::STATE_DIR_NAME).join("rift-recorder.log"), RECORDER_LOG_LINES),
        review_log: read_lines(&review_state.join("review.log"), REVIEW_LOG_LINES),
    }
}

#[derive(Debug, PartialEq)]
pub struct Report {
    pub kind: String,
    pub text: String,
    pub name: Option<String>,
    pub diagnostics: bool,
}

/// The page's POST body, checked. Err = what to tell the user (HTTP 400).
pub fn parse_report(b: &Value) -> Result<Report, String> {
    let kind = b.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind != "bug" && kind != "suggestion" {
        return Err("kind must be \"bug\" or \"suggestion\"".into());
    }
    let text = b.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if text.is_empty() {
        return Err("write something first".into());
    }
    if text.chars().count() > MAX_TEXT {
        return Err(format!("the text is over {MAX_TEXT} characters"));
    }
    let name = b.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    if name.as_ref().map_or(false, |n| n.chars().count() > MAX_NAME) {
        return Err(format!("the name is over {MAX_NAME} characters"));
    }
    Ok(Report { kind: kind.into(), text, name, diagnostics: b.get("diagnostics").and_then(Value::as_bool).unwrap_or(false) })
}

/// The relay's own words for a failure: its JSON `error` / `reason` / `message`, else its plain text, else the status.
pub fn relay_error(status: u16, body: &str) -> String {
    let from_json = serde_json::from_str::<Value>(body).ok().and_then(|v| ["error", "reason", "message"].iter().find_map(|k| v.get(*k).and_then(Value::as_str).map(str::to_string)));
    let t = from_json.unwrap_or_else(|| body.trim().chars().take(300).collect());
    if !t.is_empty() {
        t
    } else if status == 429 {
        "too many reports from this connection; try again later".into()
    } else {
        format!("the feedback service answered HTTP {status}")
    }
}

/// POST one report to the relay. Ok(()) only for a 2xx answer; Err = the text to show.
pub fn send(url: &str, r: &Report, app_version: &str, diagnostics: Option<&str>) -> Result<(), String> {
    let mut body = json!({"v": 1, "kind": r.kind, "text": r.text, "appVersion": app_version});
    if let Some(n) = &r.name {
        body["name"] = json!(n);
    }
    if let (true, Some(d)) = (r.diagnostics, diagnostics) {
        body["diagnostics"] = json!(d);
    }
    match http_post::post_json(url, &body.to_string(), 20_000) {
        Ok(rep) if (200..300).contains(&rep.status) => Ok(()),
        Ok(rep) => Err(relay_error(rep.status, &rep.body)),
        Err(e) => Err(format!("couldn't reach the feedback service: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn src() -> Sources {
        Sources {
            userprofile: r"C:\Users\Someone".into(),
            review_version: "0.3.0".into(),
            recorder_version: "0.3.0".into(),
            os: "Microsoft Windows NT 10.0.26100.0".into(),
            gpu: "NVIDIA GeForce".into(),
            settings_json: Some(r#"{"integrations":{"alertCommand":"curl https://hooks.example.invalid/notify/1/SECRET","fpsLog":false},"video":{"cq":22}}"#.into()),
            update_json: Some(r#"{"state":"none"}"#.into()),
            recorder_log: (0..400).map(|i| format!("2026 INFO line {i} C:\\Users\\Someone\\Videos\\x")).collect(),
            review_log: vec!["PANIC at C:/Users/Someone/x".into()],
        }
    }

    #[test]
    fn the_secret_the_path_and_the_user_name_never_leave() {
        let t = build(&src());
        assert!(!t.contains("SECRET") && !t.contains("webhooks"), "alertCommand blanked");
        assert!(!t.contains("Someone"), "{}", t.lines().filter(|l| l.contains("Someone")).collect::<Vec<_>>().join("|"));
        assert!(t.contains("%USERPROFILE%\\Videos\\x") && t.contains("%USERPROFILE%/x"));
        assert!(t.contains("\"alertCommand\": \"(set)\""), "only whether a command is set");
        assert!(t.contains("\"fpsLog\": false") && t.contains("== versions ==") && t.contains("review: 0.3.0"));
        // the last 300 of the recorder log
        assert!(t.contains("line 399") && t.contains("line 100 ") && !t.contains("line 99 "));
    }

    #[test]
    fn settings_are_a_whitelist_and_anything_url_or_secret_like_is_removed() {
        let t = scrub_settings(r#"{"futureKey":"x","recording":{"home":"https://example/x","leagueFolder":"D:\\Riot","enabled":false,"newThing":1,"games":{"fortnite":true}},"integrations":{"alertCommand":"","fpsLog":true,"extra":"y"},"review":{"leadDeath":8},"updates":{"auto":true,"apiToken":"abc"},"audio":{"discordExe":"My Webhook.exe"}}"#);
        let v: Value = serde_json::from_str(&t).unwrap();
        assert!(v.get("futureKey").is_none() && v.get("review").is_none() && v["recording"].get("newThing").is_none() && v["integrations"].get("extra").is_none() && v["updates"].get("apiToken").is_none());
        assert_eq!((v["recording"]["enabled"].clone(), v["recording"]["games"]["fortnite"].clone(), v["integrations"]["alertCommand"].clone()), (false.into(), true.into(), "(empty)".into()));
        assert_eq!((v["recording"]["home"].clone(), v["audio"]["discordExe"].clone(), v["recording"]["leagueFolder"].clone()), ("(removed)".into(), "(removed)".into(), "D:\\Riot".into()));
    }

    #[test]
    fn short_and_other_names_are_redacted_as_whole_segments() {
        std::env::set_var("USERNAME", "plogin");
        std::env::set_var("COMPUTERNAME", "PLOGIN-COMPUTER");
        // folder name and login name can differ (profile folder "pfold", login "plogin")
        let t = redact(r"C:\Users\pfold\x and C:\Users\plogin\y, plogin-computer logged in as plogin", r"C:\Users\pfold");
        assert!(!t.to_lowercase().contains("pfold") && !t.to_lowercase().contains("plogin"), "{t}");
        assert!(t.contains("<pc>") && t.contains("%USERPROFILE%\\x"));
        // a 2-letter name is only replaced where it is a path segment
        let t = redact(r"C:\Users\jb\Videos and jb said abjbcd; also C:\Users\jb", r"C:\Users\jb");
        assert!(t.contains("jb said") && t.contains("abjbcd"), "free text and substrings stay: {t}");
        assert!(!t.contains(r"Users\jb"), "{t}");
        std::env::remove_var("USERNAME");
        std::env::remove_var("COMPUTERNAME");
    }

    #[test]
    fn too_long_drops_the_oldest_log_lines_first_and_never_passes_64_kb() {
        let mut s = src();
        s.recorder_log = (0..300).map(|i| format!("line {i} {}", "x".repeat(400))).collect();
        let t = build(&s);
        assert!(t.len() <= MAX_DIAG_BYTES, "{}", t.len());
        assert!(t.contains("line 299 ") && !t.contains("line 0 "), "newest kept, oldest dropped");
        let mut s = src();
        s.settings_json = Some(format!("{{\"a\":\"{}\"}}", "é".repeat(80_000)));
        assert!(build(&s).len() <= MAX_DIAG_BYTES);
    }

    #[test]
    fn report_validation() {
        let ok = parse_report(&json!({"kind": "bug", "text": " it broke ", "name": " me ", "diagnostics": true})).unwrap();
        assert_eq!(ok, Report { kind: "bug".into(), text: "it broke".into(), name: Some("me".into()), diagnostics: true });
        assert!(parse_report(&json!({"kind": "x", "text": "a"})).is_err());
        assert!(parse_report(&json!({"kind": "bug", "text": "  "})).is_err());
        assert!(parse_report(&json!({"kind": "bug", "text": "a".repeat(4001)})).is_err());
        assert!(parse_report(&json!({"kind": "bug", "text": "a", "name": "n".repeat(81)})).is_err());
        assert_eq!(parse_report(&json!({"kind": "suggestion", "text": "a"})).unwrap().diagnostics, false);
    }

    #[test]
    fn relay_error_text() {
        assert_eq!(relay_error(429, r#"{"ok":false,"error":"rate limit: 5 per hour"}"#), "rate limit: 5 per hour");
        assert_eq!(relay_error(400, "text too long"), "text too long");
        assert!(relay_error(429, "").contains("too many"));
        assert!(relay_error(502, "").contains("502"));
    }

    /// A one-shot local relay answering `status` + `body`; returns its URL and the request it got.
    fn relay(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/v1/report", l.local_addr().unwrap().port());
        let h = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = s.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&got).into_owned();
                if let Some((h, b)) = t.split_once("\r\n\r\n") {
                    let want: usize = h.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if b.len() >= want {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let _ = write!(s, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            String::from_utf8_lossy(&got).into_owned()
        });
        (url, h)
    }

    #[test]
    fn sends_the_contract_json_and_maps_every_failure_to_the_relays_words() {
        let r = Report { kind: "bug".into(), text: "hello".into(), name: Some("Jay".into()), diagnostics: true };
        let (url, h) = relay(200, r#"{"ok":true}"#);
        send(&url, &r, "0.3.0", Some("DIAG TEXT")).unwrap();
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /v1/report HTTP/1.1") && req.to_ascii_lowercase().contains("content-type: application/json"));
        let body: Value = serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body, json!({"v": 1, "kind": "bug", "text": "hello", "name": "Jay", "appVersion": "0.3.0", "diagnostics": "DIAG TEXT"}));
        // diagnostics unticked: not in the body even if the page offered some
        let (url, h) = relay(200, "{}");
        send(&url, &Report { diagnostics: false, name: None, ..r }, "0.3.0", Some("DIAG TEXT")).unwrap();
        let req = h.join().unwrap();
        assert!(!req.contains("DIAG TEXT") && !req.contains("\"name\""));
        let r = Report { kind: "suggestion".into(), text: "x".into(), name: None, diagnostics: false };
        for (st, body, want) in [(429u16, r#"{"ok":false,"error":"5 reports per hour"}"#, "5 reports per hour"), (400, r#"{"error":"bad kind"}"#, "bad kind"), (500, "oops", "oops")] {
            let (url, h) = relay(st, body);
            assert_eq!(send(&url, &r, "0.3.0", None), Err(want.to_string()));
            h.join().unwrap();
        }
        assert!(send("http://127.0.0.1:1/x", &r, "0.3.0", None).unwrap_err().starts_with("couldn't reach"));
    }
}
