//! Small helpers: time text, hex, percent-decoding, atomic writes, random token.
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn now_millis() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// Unix seconds -> "YYYY-MM-DDTHH:MM:SSZ" (days-to-civil, proleptic Gregorian).
pub fn iso_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 32 random hex chars from the OS random generator.
pub fn random_token() -> String {
    let mut b = [0u8; 16];
    fill_random(&mut b);
    hex(&b)
}

#[cfg(windows)]
fn fill_random(buf: &mut [u8]) {
    use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let st = unsafe { BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    assert!(st.is_ok(), "BCryptGenRandom failed");
}

#[cfg(not(windows))]
fn fill_random(buf: &mut [u8]) {
    use std::io::Read;
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(buf)).expect("/dev/urandom");
}

/// Percent-decoding for URL path segments (invalid escapes are kept as typed). None if the result is not UTF-8.
pub fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(Ok(v)) = std::str::from_utf8(&b[i + 1..i + 3]).ok().map(|h| u8::from_str_radix(h, 16)) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `data` to a temp file next to `path`, then renames over it (atomic on the same volume).
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}-{n}.tmp", std::process::id()));
    let tmp = path.with_file_name(name);
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// "UTC-05:00" / "UTC+05:30" / "UTC+00:00" from minutes east of UTC.
pub fn format_utc_offset(minutes_east: i32) -> String {
    let m = minutes_east.abs();
    format!("UTC{}{:02}:{:02}", if minutes_east < 0 { '-' } else { '+' }, m / 60, m % 60)
}

/// Local offset from UTC in minutes (east positive), DST included; None if the OS call fails (or off Windows).
#[cfg(windows)]
pub fn local_utc_offset_minutes() -> Option<i32> {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut tz = TIME_ZONE_INFORMATION::default();
    // 0 unknown, 1 standard, 2 daylight, 0xFFFFFFFF failed. Bias: UTC = local + bias (minutes).
    let r = unsafe { GetTimeZoneInformation(&mut tz) };
    let extra = match r {
        0 | 1 => tz.StandardBias,
        2 => tz.DaylightBias,
        _ => return None,
    };
    Some(-(tz.Bias + extra))
}

#[cfg(not(windows))]
pub fn local_utc_offset_minutes() -> Option<i32> {
    None
}

/// The first log line's note: stamps are UTC; says what local time is.
pub fn start_line(version: &str, pid: u32, offset_minutes: Option<i32>) -> String {
    let local = offset_minutes.map(format_utc_offset).unwrap_or_else(|| "unknown".into());
    format!("start pid {pid} v{version} (times in this log are UTC; local is {local})")
}

/// Outcome line of one track extraction. `ms` = wall time, `result` = Ok(bytes of the file) or Err(message).
pub fn track_outcome_line(n: usize, id: &str, ms: u128, result: &Result<u64, String>) -> String {
    let secs = ms as f64 / 1000.0;
    match result {
        Ok(bytes) => format!("track {n} of {id} done in {secs:.1} s, {bytes} bytes"),
        Err(e) => format!("track {n} of {id} failed after {secs:.1} s: {e}"),
    }
}

/// One LCU fetch: `status` = Some(http code) when the client answered, else `err` says why not.
pub fn lcu_line(path: &str, status: Option<u16>, err: &str, ms: u128) -> String {
    match status {
        Some(c) => format!("LCU {path}: {c} in {ms} ms"),
        None => format!("LCU {path}: {err} after {ms} ms"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_offset_text() {
        assert_eq!(format_utc_offset(-300), "UTC-05:00");
        assert_eq!(format_utc_offset(330), "UTC+05:30");
        assert_eq!(format_utc_offset(0), "UTC+00:00");
        assert_eq!(format_utc_offset(-570), "UTC-09:30");
    }

    #[test]
    fn log_lines() {
        assert_eq!(start_line("0.1.0", 7, Some(-300)), "start pid 7 v0.1.0 (times in this log are UTC; local is UTC-05:00)");
        assert!(start_line("0.1.0", 7, None).ends_with("local is unknown)"));
        assert_eq!(track_outcome_line(2, "NA1_5", 10_340, &Ok(33435085)), "track 2 of NA1_5 done in 10.3 s, 33435085 bytes");
        assert_eq!(track_outcome_line(2, "NA1_5", 4_100, &Err("ffmpeg failed: x".into())), "track 2 of NA1_5 failed after 4.1 s: ffmpeg failed: x");
        assert_eq!(lcu_line("/p", Some(200), "", 412), "LCU /p: 200 in 412 ms");
        assert_eq!(lcu_line("/p", None, "client closed", 3), "LCU /p: client closed after 3 ms");
    }
    #[test]
    fn iso_known_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(1_796_016_217), "2026-11-30T05:23:37Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn token_is_32_hex() {
        let t = random_token();
        assert_eq!(t.len(), 32);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(t, random_token());
    }

    #[test]
    fn write_atomic_concurrent_writers_do_not_collide() {
        let dir = std::env::temp_dir().join(format!("rift-review-wa-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("x.game.json");
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let t = target.clone();
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        write_atomic(&t, format!("{{\"w\":{i},\"pad\":\"{}\"}}", "x".repeat(5000)).as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert!(v["w"].is_number());
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, vec!["x.game.json".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode() {
        assert_eq!(percent_decode("a%20b%28c%29").as_deref(), Some("a b(c)"));
        assert_eq!(percent_decode("100%").as_deref(), Some("100%"));
        assert_eq!(percent_decode("%zz").as_deref(), Some("%zz"));
        assert_eq!(percent_decode("%C3%A9").as_deref(), Some("\u{e9}"));
        assert_eq!(percent_decode("%ff"), None);
    }
}
