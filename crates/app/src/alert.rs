//! Alerts for errors that need the user (a recording failed, a disk is full, ...). Off unless settings
//! `integrations.alertCommand` names a command. Each alert runs that command once with ONE JSON line on stdin:
//!   {"event":"set","key":"rift-recorder:<key>","text":"rift-recorder: <what happened>"}
//!   {"event":"clear","key":"rift-recorder:<key>"}            (the problem is over)
//! The command decides where it goes (a Discord webhook through curl/PowerShell, ntfy, a script over ssh, ...); exit
//! code 0 = delivered. The same key is sent at most every 6 h, and `clear` only follows a `set` that was delivered.
//! Off in test mode unless `--alerts`.
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// the same alert key is sent at most this often (a failing finalise must not ping every minute)
const RESEND_AFTER: Duration = Duration::from_secs(6 * 3600);

/// The stdin line for one alert: `set` with text, `clear` without.
pub fn payload(key: &str, text: Option<&str>) -> String {
    let key = format!("rift-recorder:{key}");
    match text {
        Some(t) => serde_json::json!({"event": "set", "key": key, "text": format!("rift-recorder: {t}")}),
        None => serde_json::json!({"event": "clear", "key": key}),
    }
    .to_string()
        + "\n"
}

/// Which alerts are open, so the same one is not sent again and again. A key counts as sent only once the command has
/// succeeded (a failed send is tried again by the next raise), and one send per key is in flight at a time.
pub struct Dedup {
    resend: Duration,
    sent: HashMap<String, Instant>,
    inflight: HashSet<String>,
}

impl Dedup {
    pub fn new(resend: Duration) -> Dedup {
        Dedup { resend, sent: HashMap::new(), inflight: HashSet::new() }
    }
    /// May this key be sent now? If yes it is in flight until `finish`.
    pub fn begin(&mut self, key: &str, now: Instant) -> bool {
        if self.inflight.contains(key) {
            return false;
        }
        if self.sent.get(key).map_or(false, |t| now.saturating_duration_since(*t) < self.resend) {
            return false;
        }
        self.inflight.insert(key.to_string());
        true
    }
    pub fn finish(&mut self, key: &str, ok: bool, now: Instant) {
        self.inflight.remove(key);
        if ok {
            self.sent.insert(key.to_string(), now);
        }
    }
    /// The problem is over: was it ever sent (so there is an item to close)?
    pub fn take_sent(&mut self, key: &str) -> bool {
        self.sent.remove(key).is_some()
    }
    pub fn mark_sent(&mut self, key: &str, now: Instant) {
        self.sent.insert(key.to_string(), now);
    }
}

pub struct Alerter {
    /// off in test mode (without --alerts)
    allowed: bool,
    /// settings `integrations.alertCommand`, split; empty = off (changed at each game start)
    command: Mutex<Vec<String>>,
    dedup: Arc<Mutex<Dedup>>,
}

impl Alerter {
    /// `allowed`: may this instance alert at all (test mode: only with --alerts). `command`: the settings value.
    pub fn new(allowed: bool, command: &str) -> Alerter {
        let a = Alerter { allowed, command: Mutex::new(Vec::new()), dedup: Arc::new(Mutex::new(Dedup::new(RESEND_AFTER))) };
        a.set_command(command);
        a
    }

    /// The settings value changed (a bad one was already reset to "" by live.rs).
    pub fn set_command(&self, command: &str) {
        let argv = rift_core::settings::split_command(command).unwrap_or_default();
        *self.command.lock().unwrap_or_else(|e| e.into_inner()) = argv;
    }

    fn argv(&self) -> Option<Vec<String>> {
        let v = self.command.lock().unwrap_or_else(|e| e.into_inner()).clone();
        (self.allowed && !v.is_empty()).then_some(v)
    }

    /// Synchronous, for the `alert-test` command: sets and clears one test alert with `command`.
    pub fn test_roundtrip(command: &str) -> Result<(), String> {
        let argv = rift_core::settings::split_command(command)?;
        if argv.is_empty() {
            return Err("settings integrations.alertCommand is empty: alerts are off".into());
        }
        run_blocking(&argv, &payload("test", Some("alert path test (cleared at once)")))?;
        run_blocking(&argv, &payload("test", None))
    }

    pub fn raise(&self, key: &str, text: &str) {
        let Some(argv) = self.argv() else { return };
        if !self.dedup.lock().unwrap_or_else(|e| e.into_inner()).begin(key, Instant::now()) {
            return;
        }
        let (d, key, line) = (self.dedup.clone(), key.to_string(), payload(key, Some(text)));
        std::thread::spawn(move || {
            let r = run_blocking(&argv, &line);
            if let Err(e) = &r {
                crate::applog::warn(&format!("alert could not be sent: {e}"));
            }
            d.lock().unwrap_or_else(|e| e.into_inner()).finish(&key, r.is_ok(), Instant::now());
        });
    }

    /// Clear the alert of `key` if this process raised it.
    pub fn clear(&self, key: &str) {
        let Some(argv) = self.argv() else { return };
        if !self.dedup.lock().unwrap_or_else(|e| e.into_inner()).take_sent(key) {
            return;
        }
        let (d, key, line) = (self.dedup.clone(), key.to_string(), payload(key, None));
        std::thread::spawn(move || {
            if let Err(e) = run_blocking(&argv, &line) {
                crate::applog::warn(&format!("alert could not be cleared: {e}"));
                d.lock().unwrap_or_else(|e| e.into_inner()).mark_sent(&key, Instant::now()); // clear again next time
            }
        });
    }
}

/// Runs `argv` (no window) with `line` on stdin, waits at most 30 s; Err says why it failed.
pub fn run_blocking(argv: &[String], line: &str) -> Result<(), String> {
    let (prog, args) = argv.split_first().ok_or("no command")?;
    let mut c = Command::new(prog);
    c.args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = c.spawn().map_err(|e| format!("{prog}: {e}"))?;
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(line.as_bytes());
    }
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(()),
            Ok(Some(st)) => return Err(format!("{prog} exited with {st}")),
            Ok(None) if t0.elapsed() > Duration::from_secs(30) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{prog} took over 30 s"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("{prog}: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_is_one_json_line() {
        let s = payload("record-failed", Some("it said \"no\" \\ and\nnewline ü"));
        assert!(s.ends_with('\n') && s.matches('\n').count() == 1, "{s:?}");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v, serde_json::json!({"event": "set", "key": "rift-recorder:record-failed", "text": "rift-recorder: it said \"no\" \\ and\nnewline ü"}));
        let v: serde_json::Value = serde_json::from_str(&payload("k", None)).unwrap();
        assert_eq!(v, serde_json::json!({"event": "clear", "key": "rift-recorder:k"}));
    }

    #[cfg(unix)]
    #[test]
    fn the_command_gets_the_line_on_stdin() {
        let dir = std::env::temp_dir().join(format!("rift-alert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("got.txt");
        let argv: Vec<String> = vec!["sh".into(), "-c".into(), format!("cat > '{}'", out.display())];
        run_blocking(&argv, &payload("k", Some("x"))).unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), payload("k", Some("x")));
        assert!(run_blocking(&["false".to_string()], "x").is_err(), "exit code 1 = not delivered");
        assert!(run_blocking(&["/no/such/program".to_string()], "x").is_err());
        assert!(Alerter::test_roundtrip("").is_err(), "empty = off, said plainly");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_key_counts_as_sent_only_after_the_command_worked() {
        let t0 = Instant::now();
        let mut d = Dedup::new(Duration::from_secs(3600));
        assert!(d.begin("a", t0));
        assert!(!d.begin("a", t0), "one send per key in flight");
        d.finish("a", false, t0); // the command failed
        assert!(d.begin("a", t0), "so the next raise tries again");
        d.finish("a", true, t0);
        assert!(!d.begin("a", t0 + Duration::from_secs(60)), "sent: not again within the hour");
        assert!(d.begin("a", t0 + Duration::from_secs(3601)), "again after the resend time");
        d.finish("a", true, t0 + Duration::from_secs(3601));
        assert!(d.begin("b", t0), "keys are independent");
    }

    #[test]
    fn clear_only_closes_what_was_sent() {
        let t0 = Instant::now();
        let mut d = Dedup::new(Duration::from_secs(3600));
        assert!(!d.take_sent("a"), "never sent: nothing to close");
        assert!(d.begin("a", t0));
        d.finish("a", false, t0);
        assert!(!d.take_sent("a"), "a failed send is no open item");
        assert!(d.begin("a", t0));
        d.finish("a", true, t0);
        assert!(d.take_sent("a"));
        assert!(!d.take_sent("a"), "closed once");
        assert!(d.begin("a", t0), "and may be raised again");
    }

    #[test]
    fn disabled_sends_nothing() {
        for off in [Alerter::new(false, "cmd"), Alerter::new(true, ""), Alerter::new(true, "\"unclosed")] {
            off.raise("a", "x");
            off.clear("a");
            assert!(off.dedup.lock().unwrap().inflight.is_empty());
            assert!(off.argv().is_none());
        }
        let on = Alerter::new(true, "");
        on.set_command(r#""C:\Program Files\x\alert.exe" --to me"#);
        assert_eq!(on.argv().unwrap(), vec![r"C:\Program Files\x\alert.exe", "--to", "me"]);
        assert!(Alerter::new(false, "cmd").argv().is_none(), "test mode without --alerts never alerts");
    }
}
