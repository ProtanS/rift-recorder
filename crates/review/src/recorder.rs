//! GET /api/recorder: what the recorder says it is doing (status.json, written by rift-recorder) plus whether it runs.
use serde_json::{json, Value};
use std::path::Path;

/// A status older than this and with no live recorder process is "not running".
pub const FRESH_MS: u64 = 90_000;

/// The status file's JSON plus `running`, or `{"running": false}` when the file is missing or unreadable.
/// `pid_ok(pid)`: is that pid alive and a rift-recorder process.
pub fn recorder_json(status_file: &Path, now_ms: u64, pid_ok: &dyn Fn(u32) -> bool) -> Value {
    let Ok(text) = std::fs::read_to_string(status_file) else { return json!({"running": false}) };
    let Ok(mut v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else { return json!({"running": false}) };
    let Some(obj) = v.as_object_mut() else { return json!({"running": false}) };
    let pid = obj.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
    let updated = obj.get("updated").and_then(Value::as_u64).unwrap_or(0);
    let fresh = now_ms.saturating_sub(updated) < FRESH_MS && updated != 0;
    let running = (pid != 0 && pid_ok(pid)) || fresh;
    obj.insert("running".into(), Value::Bool(running));
    v
}

/// Is `pid` a running rift-recorder.exe?
#[cfg(windows)]
pub fn pid_is_recorder(pid: u32) -> bool {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.is_ok() && String::from_utf16_lossy(&buf[..len as usize]).to_lowercase().ends_with("rift-recorder.exe")
    }
}

#[cfg(not(windows))]
pub fn pid_is_recorder(_pid: u32) -> bool {
    false
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(n: &str, body: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rift-recjson-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("status.json");
        std::fs::write(&f, body).unwrap();
        f
    }

    const S: &str = r#"{"v":1,"pid":77,"updated":1000000,"state":"idle","game":null,"since":999000,"enabled":true,"games":{"league":true,"fortnite":true},"fortniteFound":true}"#;

    #[test]
    fn running_when_the_pid_is_a_recorder_or_the_file_is_fresh() {
        let f = file("a", S);
        let v = recorder_json(&f, 1_000_000 + 10_000, &|_| false);
        assert_eq!((v["running"].clone(), v["state"].clone(), v["fortniteFound"].clone()), (true.into(), "idle".into(), true.into()), "fresh");
        assert_eq!(recorder_json(&f, 1_000_000 + 200_000, &|p| p == 77)["running"], true, "old but the process lives");
        assert_eq!(recorder_json(&f, 1_000_000 + 200_000, &|_| false)["running"], false, "old and gone");
        assert_eq!(recorder_json(&f, 1_000_000 + 200_000, &|_| false)["games"]["fortnite"], true, "the rest of the file is passed on");
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }

    #[test]
    fn missing_or_broken_file_is_just_not_running() {
        let gone = std::env::temp_dir().join("rift-recjson-nothere").join("status.json");
        assert_eq!(recorder_json(&gone, 1, &|_| true), json!({"running": false}));
        let f = file("b", "{ nope");
        assert_eq!(recorder_json(&f, 1, &|_| true), json!({"running": false}));
        let _ = std::fs::remove_dir_all(f.parent().unwrap());
    }
}
