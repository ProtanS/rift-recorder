//! Cheap app discovery (no full process scan): audio sessions on every active render device, FindWindowW for a window
//! class, and an optional top-level window enumeration. PIDs are turned into exe names with OpenProcess +
//! QueryFullProcessImageNameW only for pids that own a session/window, and the cache is rebuilt per scan.
use std::collections::HashMap;
use std::time::Instant;
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
};

/// A process handle used to notice an app exiting (signalled = exited). Keeping it also stops pid reuse.
pub struct ProcHandle(HANDLE);
unsafe impl Send for ProcHandle {}
impl ProcHandle {
    pub fn open(pid: u32) -> Option<ProcHandle> {
        unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok().map(ProcHandle)
    }
    pub fn exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}
impl Drop for ProcHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn exe_of(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        Some(full.rsplit('\\').next().unwrap_or("").to_string())
    }
}

#[derive(Default)]
pub struct Finder {
    /// lowercase exe -> pid, from audio sessions (last scan)
    sessions: HashMap<String, Vec<u32>>,
    /// pid -> (parent pid, lowercase exe), from a Toolhelp snapshot (taken only when needed, at most every scan)
    parents: HashMap<u32, (u32, String)>,
    /// lowercase exe -> pid, from top-level windows (last scan; titled visible windows preferred)
    windows: HashMap<String, u32>,
    pub scans: u64,
    pub scan_us_total: u64,
    pub scan_us_max: u64,
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let v = &mut *(lparam.0 as *mut Vec<(u32, bool)>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    let titled = IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0;
    v.push((pid, titled));
    BOOL(1)
}

impl Finder {
    /// Refresh the session map (and the window map when `windows`). Returns the elapsed microseconds.
    pub fn scan(&mut self, windows: bool) -> u64 {
        let t0 = Instant::now();
        let mut names: HashMap<u32, String> = HashMap::new();
        let mut name = |pid: u32| -> Option<String> {
            if pid == 0 {
                return None;
            }
            if let Some(n) = names.get(&pid) {
                return Some(n.clone());
            }
            let n = exe_of(pid)?;
            names.insert(pid, n.clone());
            Some(n)
        };
        let mut sessions: HashMap<String, Vec<u32>> = HashMap::new();
        if let Ok(en) = wasapi::DeviceEnumerator::new() {
            if let Ok(coll) = en.get_device_collection(wasapi::Direction::Render) {
                for dev in &coll {
                    let Ok(dev) = dev else { continue };
                    let Ok(mgr) = dev.get_iaudiosessionmanager() else { continue };
                    let Ok(enumr) = mgr.get_audiosessionenumerator() else { continue };
                    for s in &enumr {
                        let Ok(s) = s else { continue };
                        let Ok(pid) = s.get_process_id() else { continue };
                        if let Some(n) = name(pid) {
                            {
                                let v: &mut Vec<u32> = sessions.entry(n.to_lowercase()).or_default();
                                if !v.contains(&pid) {
                                    v.push(pid);
                                }
                            }
                        }
                    }
                }
            }
        }
        self.sessions = sessions;
        if windows {
            let mut v: Vec<(u32, bool)> = Vec::new();
            unsafe {
                let _ = EnumWindows(Some(enum_cb), LPARAM(&mut v as *mut _ as isize));
            }
            let mut map: HashMap<String, (u32, bool)> = HashMap::new();
            for (pid, titled) in v {
                if let Some(n) = name(pid) {
                    let e = map.entry(n.to_lowercase()).or_insert((pid, titled));
                    if titled && !e.1 {
                        *e = (pid, titled);
                    }
                }
            }
            self.windows = map.into_iter().map(|(k, (p, _))| (k, p)).collect();
        }
        let us = t0.elapsed().as_micros() as u64;
        self.scans += 1;
        self.scan_us_total += us;
        self.scan_us_max = self.scan_us_max.max(us);
        us
    }

    /// FindWindowW for a window class (cheap, run every second); the owner must be `exe`.
    pub fn find_class(&self, class: &str, exe: &str) -> Option<u32> {
        let hwnd = unsafe { FindWindowW(&HSTRING::from(class), PCWSTR::null()) }.ok()?;
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != 0 && exe_of(pid).map_or(false, |n| n.eq_ignore_ascii_case(exe)) {
            Some(pid)
        } else {
            None
        }
    }

    /// Toolhelp snapshot of pid -> (parent, exe). One call, only when a slot needs a tree root (every 5 s at most).
    pub fn load_parents(&mut self) {
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        };
        let t0 = Instant::now();
        let mut map = HashMap::new();
        unsafe {
            if let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
                let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
                let mut ok = Process32FirstW(h, &mut e).is_ok();
                while ok {
                    let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                    map.insert(e.th32ProcessID, (e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase()));
                    ok = Process32NextW(h, &mut e).is_ok();
                }
                let _ = CloseHandle(h);
            }
        }
        self.parents = map;
        let us = t0.elapsed().as_micros() as u64;
        self.scan_us_total += us;
        self.scan_us_max = self.scan_us_max.max(us);
    }

    pub fn parent_of(&self, pid: u32) -> Option<u32> {
        self.parents.get(&pid).map(|p| p.0)
    }

    /// Walk up while the parent is the same exe: the root of that app's process tree.
    fn root_of(&self, pid: u32) -> u32 {
        let Some((_, exe)) = self.parents.get(&pid) else { return pid };
        let mut cur = pid;
        for _ in 0..16 {
            match self.parents.get(&cur) {
                Some((pp, _)) if self.parents.get(pp).map_or(false, |(_, e)| e == exe) => cur = *pp,
                _ => break,
            }
        }
        cur
    }

    /// Tree roots of every pid of `exe` that owns a session (or, with `window_scan`, a window) in the last scan.
    pub fn roots(&self, exe: &str, window_scan: bool) -> Vec<u32> {
        let k = exe.to_lowercase();
        let mut v: Vec<u32> = self.sessions.get(&k).cloned().unwrap_or_default();
        if v.is_empty() && window_scan {
            v.extend(self.windows.get(&k).copied());
        }
        let mut r: Vec<u32> = v.into_iter().map(|p| self.root_of(p)).collect();
        r.sort_unstable();
        r.dedup();
        r
    }

    /// Tree root of a running process of `exe` from the last `load_parents` snapshot (no session or window needed).
    /// `root_of` only climbs through the same exe, so a copy started by another Riot/League process (parent
    /// LeagueClient*, RiotClient*) is its own root and Windows may give it a lower pid than the real one: roots
    /// whose parent is such a process lose to the others; then the lowest pid.
    pub fn find_process(&self, exe: &str) -> Option<u32> {
        let k = exe.to_lowercase();
        let mut roots: Vec<u32> = self.parents.iter().filter(|(_, (_, e))| *e == k).map(|(&p, _)| self.root_of(p)).collect();
        roots.sort_unstable();
        roots.dedup();
        let nested = |r: &u32| {
            self.parents.get(r).and_then(|(pp, _)| self.parents.get(pp)).map_or(false, |(_, pe)| pe.starts_with("leagueclient") || pe.starts_with("riotclient"))
        };
        roots.iter().copied().find(|r| !nested(r)).or_else(|| roots.first().copied())
    }

    #[cfg(test)]
    pub(crate) fn set_parents_for_test(&mut self, v: &[(u32, u32, &str)]) {
        self.parents = v.iter().map(|&(p, pp, e)| (p, (pp, e.to_lowercase()))).collect();
    }

    pub fn has_sessions(&self, exe: &str) -> bool {
        self.sessions.get(&exe.to_lowercase()).map_or(false, |v| !v.is_empty())
    }

    /// From the last scan: the tree root of `exe` (needs `load_parents` for multi-process apps, else the session pid).
    pub fn find(&self, exe: &str, window_scan: bool) -> Option<u32> {
        self.roots(exe, window_scan).first().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tree on jason-computer (2026-12-03): RiotClientServices > LeagueClient > LeagueClientUx; the game is started by the client.
    fn tree() -> Finder {
        let mut f = Finder::default();
        f.set_parents_for_test(&[
            (100, 1, "explorer.exe"),
            (200, 100, "RiotClientServices.exe"),
            (210, 200, "LeagueClient.exe"),
            (220, 210, "LeagueClientUx.exe"),
            (300, 210, "League of Legends.exe"),
            (400, 100, "Discord.exe"),
            (410, 400, "Discord.exe"),
        ]);
        f
    }

    #[test]
    fn finds_a_process_by_exe_without_window_or_session() {
        let f = tree();
        assert_eq!(f.find_process("riotclientservices.exe"), Some(200));
        assert_eq!(f.find_process("RiotClientServices.exe"), Some(200));
        assert_eq!(f.find_process("Spotify.exe"), None);
        assert_eq!(f.find_process("Discord.exe"), Some(400), "the tree root of a multi-process app");
    }

    #[test]
    fn a_copy_started_by_the_client_is_not_preferred() {
        let mut f = tree();
        // a second RiotClientServices below LeagueClient with a LOWER pid (pid reuse)
        f.set_parents_for_test(&[
            (50, 210, "RiotClientServices.exe"),
            (100, 1, "explorer.exe"),
            (200, 100, "RiotClientServices.exe"),
            (210, 200, "LeagueClient.exe"),
        ]);
        assert_eq!(f.find_process("RiotClientServices.exe"), Some(200));
    }
}
