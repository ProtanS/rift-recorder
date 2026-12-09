//! Where the supervisor's facts come from: the real machine (window checks, League client and Live Client over HTTPS)
//! or a simulated game (`--simulate`). Both answer the same questions.
use crate::http::{self, Get};
use crate::simscript::SimGame;
use rift_league::lcu::{self, GameflowPhase, Session};
use rift_league::live::{self, LiveEvent};
use rift_league::lockfile;
use std::sync::Arc;
use std::time::Instant;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};

pub const GAME_EXE: &str = "League of Legends.exe";
pub const CLIENT_EXE: &str = "LeagueClientUx.exe";

pub trait Inputs: Send {
    fn game_pid(&mut self) -> Option<u32>;
    /// recorder.py `psutil.pid_exists(pid)`: the game is over when its process is gone, whatever its window does.
    fn game_alive(&mut self, pid: u32) -> bool;
    fn client_open(&mut self) -> bool;
    fn gameflow_phase(&mut self) -> Option<GameflowPhase>;
    fn session(&mut self) -> Option<Session>;
    fn game_time(&mut self) -> Option<f64>;
    fn events(&mut self) -> Vec<LiveEvent>;
    fn champion(&mut self) -> Option<String>;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// PID of the process owning a top-level window of this class, checked against its exe name (recorder.py window_pid):
/// FindWindow is microseconds, no process scan.
pub fn window_pid(class: &str, exe: &str) -> Option<u32> {
    unsafe {
        let c = wide(class);
        let hwnd = FindWindowW(PCWSTR(c.as_ptr()), PCWSTR::null()).ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let name = path.rsplit('\\').next().unwrap_or("");
        name.eq_ignore_ascii_case(exe).then_some(pid)
    }
}

/// Is a process with this pid still running? Access denied counts as running (it exists).
pub fn process_alive(pid: u32) -> bool {
    use windows::Win32::System::Threading::GetExitCodeProcess;
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let mut code = 0u32;
                let ok = GetExitCodeProcess(h, &mut code).is_ok();
                let _ = CloseHandle(h);
                !ok || code == STILL_ACTIVE
            }
            Err(e) => e.code().0 as u32 == 0x8007_0005,
        }
    }
}

/// The lowest pid of a running process with this exe name (case-insensitive), from one Toolhelp snapshot. Used by the
/// Fortnite watcher at most every few seconds while Fortnite is not known; never per tick.
pub fn find_process_pid(exe: &str) -> Option<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut found: Option<u32> = None;
    unsafe {
        let Ok(h) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return None };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(h, &mut e).is_ok();
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            if String::from_utf16_lossy(&e.szExeFile[..n]).eq_ignore_ascii_case(exe) {
                found = Some(found.map_or(e.th32ProcessID, |f| f.min(e.th32ProcessID)));
            }
            ok = Process32NextW(h, &mut e).is_ok();
        }
        let _ = CloseHandle(h);
    }
    found
}

/// When a process started, unix seconds (None if it can't be asked).
pub fn process_start_unix(pid: u32) -> Option<f64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::GetProcessTimes;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        let r = GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u);
        let _ = CloseHandle(h);
        r.ok()?;
        let ticks = (c.dwHighDateTime as u64) << 32 | c.dwLowDateTime as u64; // 100 ns since 1601
        Some((ticks as f64 - 116_444_736_000_000_000.0) / 1e7)
    }
}

pub struct RealInputs {
    class: String,
}

impl RealInputs {
    pub fn new(class: &str) -> RealInputs {
        RealInputs { class: class.to_string() }
    }
}

/// League client API (port + password from its lockfile). None on any failure, like recorder.py lcu().
fn lcu_get(path: &str) -> Option<String> {
    // settings recording.leagueFolder (empty = the default folder, then the Riot Client's RiotClientInstalls.json)
    let folder = crate::live::get().map(|a| a.s.recording.league_folder.clone()).unwrap_or_default();
    let lf = lockfile::find(&folder, &|p| std::fs::read_to_string(p).ok())?;
    let r = http::get(&Get {
        https: lf.protocol == "https",
        host: "127.0.0.1",
        port: lf.port,
        path,
        basic: Some(("riot", &lf.password)),
        insecure: true,
        direct: true,
        timeout_ms: 3000,
    })?;
    (200..300).contains(&r.status).then_some(r.body)
}

/// In-game Live Client Data API; only up once the game has loaded.
pub fn live_get(path: &str) -> Option<String> {
    let r = http::get(&Get {
        https: true,
        host: "127.0.0.1",
        port: 2999,
        path: &format!("/liveclientdata/{path}"),
        basic: None,
        insecure: true,
        direct: true,
        timeout_ms: 2000,
    })?;
    (200..300).contains(&r.status).then_some(r.body)
}

pub fn live_game_time() -> Option<f64> {
    live::game_time(&live_get("gamestats")?)
}

/// recorder.py lookup_game_id(): waits up to 3 min for the client (36 tries, 5 s apart).
pub fn lookup_game_id(started_ts: f64, quit: &dyn Fn() -> bool) -> Option<u64> {
    for _ in 0..36 {
        let h = lcu_get("/lol-match-history/v1/products/lol/current-summoner/matches?begIndex=0&endIndex=2");
        if let Some(body) = &h {
            return lcu::find_game_id(&lcu::parse_match_history(body), started_ts);
        }
        if quit() {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_secs(5));
    }
    None
}

impl Inputs for RealInputs {
    fn game_pid(&mut self) -> Option<u32> {
        window_pid(&self.class, GAME_EXE)
    }
    fn game_alive(&mut self, pid: u32) -> bool {
        process_alive(pid)
    }
    fn client_open(&mut self) -> bool {
        window_pid("RCLIENT", CLIENT_EXE).is_some()
    }
    fn gameflow_phase(&mut self) -> Option<GameflowPhase> {
        lcu::parse_phase(&lcu_get("/lol-gameflow/v1/gameflow-phase")?)
    }
    fn session(&mut self) -> Option<Session> {
        lcu::parse_session(&lcu_get("/lol-gameflow/v1/session")?)
    }
    fn game_time(&mut self) -> Option<f64> {
        live_game_time()
    }
    fn events(&mut self) -> Vec<LiveEvent> {
        live_get("eventdata").map(|b| live::events(&b)).unwrap_or_default()
    }
    fn champion(&mut self) -> Option<String> {
        live::my_champion(&live_get("allgamedata")?)
    }
}

// ---------------------------------------------------------------- simulation

/// The simulated game timeline, shared with the switch and mark threads.
pub struct SimClock {
    pub games: Vec<SimGame>,
    start: Instant,
}

impl SimClock {
    pub fn new(games: Vec<SimGame>) -> SimClock {
        SimClock { games, start: Instant::now() }
    }
    pub fn t(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }
    /// the game being played now or the next one
    pub fn current(&self) -> Option<(usize, &SimGame)> {
        let t = self.t();
        self.games.iter().enumerate().find(|(_, g)| t < g.window_close_at)
    }
    pub fn over(&self) -> bool {
        self.current().is_none()
    }
    /// the switch as Regimen would answer it now
    pub fn switch_on(&self) -> bool {
        let t = self.t();
        !self.games.iter().any(|g| g.switch_off_at.map_or(false, |s| t >= s))
    }
    pub fn game_time(&self) -> Option<f64> {
        let (_, g) = self.current()?;
        g.game_time(self.t())
    }
}

pub struct SimInputs {
    pub clock: Arc<SimClock>,
    spawned: Option<usize>,
}

impl SimInputs {
    pub fn new(clock: Arc<SimClock>) -> SimInputs {
        SimInputs { clock, spawned: None }
    }
}

impl Inputs for SimInputs {
    fn game_pid(&mut self) -> Option<u32> {
        let t = self.clock.t();
        let (i, g) = self.clock.current()?;
        if !g.window_open(t) {
            return None;
        }
        if self.spawned != Some(i) {
            self.spawned = Some(i);
            let (tx, rx) = std::sync::mpsc::channel();
            let secs = g.window_close_at - t;
            std::thread::spawn(move || {
                if let Err(e) = crate::testsrc::run_window(secs, Some(tx), true) {
                    crate::applog::error(&format!("simulation: test window: {e}"));
                }
            });
            let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        }
        // a new fake pid for every game, as League has (the detector handles one pid once)
        Some(std::process::id() + 1000 * (i as u32 + 1))
    }
    fn game_alive(&mut self, pid: u32) -> bool {
        // the fake pid of game i is process id + 1000 * (i + 1)
        let t = self.clock.t();
        let idx = pid.wrapping_sub(std::process::id()) / 1000;
        idx >= 1 && self.clock.games.get(idx as usize - 1).map_or(false, |g| g.window_open(t))
    }
    fn client_open(&mut self) -> bool {
        true
    }
    fn gameflow_phase(&mut self) -> Option<GameflowPhase> {
        match self.clock.current() {
            Some((_, g)) => g.session(self.clock.t()).map(|s| s.phase),
            None => Some(GameflowPhase::None),
        }
    }
    fn session(&mut self) -> Option<Session> {
        let (_, g) = self.clock.current()?;
        g.session(self.clock.t())
    }
    fn game_time(&mut self) -> Option<f64> {
        self.clock.game_time()
    }
    fn events(&mut self) -> Vec<LiveEvent> {
        match self.clock.current() {
            Some((_, g)) => g.events(self.clock.t()),
            None => Vec::new(),
        }
    }
    fn champion(&mut self) -> Option<String> {
        let (_, g) = self.clock.current()?;
        g.champion(self.clock.t())
    }
}
