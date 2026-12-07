//! audio-sessions: lists every WASAPI audio session on every active render device (exe, pid, state, peak meter).
//! Used to find which process plays a sound (e.g. League voice chat). Read-only, plays and changes nothing.
//!   audio-sessions [--seconds N]   (repeats once a second, default 1 pass)
#[cfg(not(windows))]
fn main() {
    eprintln!("audio-sessions is Windows only");
}

#[cfg(windows)]
fn main() {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION};
    let exe_of = |pid: u32| -> String {
        unsafe {
            let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return "?".into() };
            let mut buf = [0u16; 520];
            let mut len = buf.len() as u32;
            let r = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len);
            let _ = CloseHandle(h);
            if r.is_err() {
                return "?".into();
            }
            String::from_utf16_lossy(&buf[..len as usize]).rsplit('\\').next().unwrap_or("").to_string()
        }
    };
    let secs: u32 = std::env::args().skip_while(|a| a != "--seconds").nth(1).and_then(|v| v.parse().ok()).unwrap_or(1);
    let _ = wasapi::initialize_mta();
    for pass in 0..secs {
        let en = wasapi::DeviceEnumerator::new().expect("enumerator");
        let coll = en.get_device_collection(wasapi::Direction::Render).expect("collection");
        for dev in &coll {
            let Ok(dev) = dev else { continue };
            let name = dev.get_friendlyname().unwrap_or_default();
            let Ok(mgr) = dev.get_iaudiosessionmanager() else { continue };
            let Ok(enumr) = mgr.get_audiosessionenumerator() else { continue };
            for s in &enumr {
                let Ok(s) = s else { continue };
                let pid = s.get_process_id().unwrap_or(0);
                let state = s.get_state().map(|x| format!("{x:?}")).unwrap_or_else(|e| format!("err {e}"));
                println!("pass={pass} dev=\"{name}\" pid={pid} exe={} state={state}", exe_of(pid));
            }
        }
        if pass + 1 < secs {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}
