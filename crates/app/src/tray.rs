//! The tray: a hidden window that owns the notification icon, the menu, the mark hotkey (RegisterHotKey, delivered as
//! WM_HOTKEY) and the shutdown messages (WM_ENDSESSION). Runs the message loop on the main thread; every other thread
//! talks to it through `Shared` and PostMessage.
use crate::applog;
use crate::config::{AppConfig, CONSOLE_UDP};
use crate::logic::Phase;
use crate::shared::Shared;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetDoubleClickTime, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const CLASS: &str = "RiftRecorderTray";
const WM_TRAY: u32 = WM_APP + 1;
const WM_UPDATE: u32 = WM_APP + 2;
const WM_EXIT: u32 = WM_APP + 3;
const WM_REHOTKEY: u32 = WM_APP + 4;
pub const ID_OPEN_REC: usize = 1001;
pub const ID_OPEN_LOG: usize = 1002;
pub const ID_QUIT: usize = 1003;
pub const ID_OPEN_REVIEW: usize = 1004;
pub const ID_ENABLED: usize = 1005;
pub const ID_LEAGUE: usize = 1006;
pub const ID_FORTNITE: usize = 1007;
pub const ID_UPDATE: usize = 1008;

/// rift-review.exe next to this exe (phase 5, its own single-instance window), if it is installed.
fn review_exe() -> Option<std::path::PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name("rift-review.exe");
    p.is_file().then_some(p)
}

fn open_review() {
    if let Some(p) = review_exe() {
        open(&p.to_string_lossy(), None)
    }
}

/// Left click waits one double-click time before showing the menu, so a double-click opens the review app instead
/// (Jason 2026-12-01); the shell sends DOWN, UP, DBLCLK, UP, and the UP after DBLCLK is skipped.
const MENU_TIMER: usize = 1;
static SKIP_NEXT_UP: AtomicBool = AtomicBool::new(false);
const HOTKEY_ID: i32 = 1;

struct Ctx {
    sh: Arc<Shared>,
    cfg: AppConfig,
    marks_tx: Mutex<Sender<()>>,
    icons: [isize; 4],
}

static CTX: OnceLock<Ctx> = OnceLock::new();
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// the virtual key registered as the mark hotkey now (0 = none)
static CUR_VK: AtomicU32 = AtomicU32::new(0);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn window_title(port: u16) -> String {
    format!("rift-recorder:{port}")
}

#[derive(Clone, Copy)]
enum Look {
    Idle,
    Recording,
    Busy,
    Off,
}

/// 32x32 BGRA (premultiplied): the app's diamond with a star, coloured by state: lavender idle, red recording, amber
/// finishing, grey off. Drawn from assets/icons/tray-*.svg (rsvg-convert -w 32, ffmpeg -pix_fmt bgra; 2026-12-01).
fn icon_pixels(look: Look) -> Vec<u8> {
    let raw: &[u8] = match look {
        Look::Idle => include_bytes!("../../../assets/icons/tray-idle.bgra"),
        Look::Recording => include_bytes!("../../../assets/icons/tray-recording.bgra"),
        Look::Busy => include_bytes!("../../../assets/icons/tray-busy.bgra"),
        Look::Off => include_bytes!("../../../assets/icons/tray-off.bgra"),
    };
    let mut px = raw.to_vec();
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        for c in &mut p[..3] {
            *c = (*c as u32 * a / 255) as u8;
        }
    }
    px
}

fn make_icon(look: Look) -> isize {
    unsafe {
        let px = icon_pixels(look);
        let color = CreateBitmap(32, 32, 1, 32, Some(px.as_ptr() as *const _));
        let mask = CreateBitmap(32, 32, 1, 1, None);
        let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(color.into());
        let _ = DeleteObject(mask.into());
        icon.map(|i| i.0 as isize).unwrap_or(0)
    }
}

fn icon_for(c: &Ctx) -> isize {
    if (!c.sh.switch_on.load(Ordering::SeqCst) || !c.sh.enabled.load(Ordering::SeqCst)) && c.sh.phase() != Phase::Recording {
        return c.icons[3];
    }
    match c.sh.phase() {
        Phase::Recording => c.icons[1],
        Phase::Finalising | Phase::PostGame => c.icons[2],
        _ => c.icons[0],
    }
}

fn tip_text(c: &Ctx) -> Vec<u16> {
    let mut t: Vec<u16> = c.sh.status().encode_utf16().take(127).collect();
    t.push(0);
    t
}

unsafe fn notify(hwnd: HWND, msg: NOTIFY_ICON_MESSAGE, c: &Ctx) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = HICON(icon_for(c) as *mut _);
    let tip = tip_text(c);
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    let _ = Shell_NotifyIconW(msg, &nid);
}

/// Ask the tray to refresh icon + tooltip (callable from any thread).
pub fn poke(sh: &Shared) {
    let h = sh.hwnd.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_UPDATE, WPARAM(0), LPARAM(0));
        }
    }
}

/// The mark key setting may have changed (a game is starting): have the tray window re-register the hotkey.
pub fn rehotkey(sh: &Shared) {
    let h = sh.hwnd.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_REHOTKEY, WPARAM(0), LPARAM(0));
        }
    }
}

/// On the tray thread (a hotkey belongs to the thread of its window): move the hotkey to `recording.markKey`. If the new
/// key is taken by another app, the old one is put back.
unsafe fn apply_hotkey(hwnd: HWND, c: &Ctx) {
    let Some(want) = crate::live::get().map(|a| a.hotkey_vk) else { return };
    let cur = CUR_VK.load(Ordering::SeqCst);
    if want == cur {
        return;
    }
    let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
    match RegisterHotKey(Some(hwnd), HOTKEY_ID, HOT_KEY_MODIFIERS(c.cfg.hotkey_mods), want) {
        Ok(()) => {
            CUR_VK.store(want, Ordering::SeqCst);
            applog::info(&format!("mark hotkey is now {}", c.cfg.hotkey_label(want)));
        }
        Err(e) => {
            applog::error(&format!("couldn't register the {} mark hotkey from the settings (another app has it?): {e}; keeping {}", c.cfg.hotkey_label(want), c.cfg.hotkey_label(cur)));
            if cur != 0 {
                let _ = RegisterHotKey(Some(hwnd), HOTKEY_ID, HOT_KEY_MODIFIERS(c.cfg.hotkey_mods), cur);
            }
        }
    }
}

/// Ask the tray window to close (the process then exits).
pub fn post_exit(sh: &Shared) {
    let h = sh.hwnd.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_EXIT, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe fn show_menu(hwnd: HWND, c: &Ctx) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let status = wide(&c.sh.status());
    let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, PCWSTR(status.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    // the on/off switches: the settings file is the truth (the review window writes it too), read now
    // an unreadable file shows what the recorder has in force (never "everything on" because a read failed)
    let (enabled, league, fortnite) = match rift_core::settings::read(&c.cfg.settings_file) {
        Ok(s) => (s.recording.enabled, s.recording.games.league, s.recording.games.fortnite),
        Err(_) => (c.sh.enabled.load(Ordering::SeqCst), c.sh.league_on.load(Ordering::SeqCst), c.sh.fortnite_on.load(Ordering::SeqCst)),
    };
    let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };
    let grey = if enabled { MENU_ITEM_FLAGS(0) } else { MF_GRAYED };
    let (e, l, f) = (wide("Recording on"), wide("Record League"), wide("Record Fortnite"));
    let _ = AppendMenuW(menu, MF_STRING | check(enabled), ID_ENABLED, PCWSTR(e.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING | check(league) | grey, ID_LEAGUE, PCWSTR(l.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING | check(fortnite) | grey, ID_FORTNITE, PCWSTR(f.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    if let Some(v) = c.sh.update_ready.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        let u = wide(&format!("Update now (v{v})"));
        let _ = AppendMenuW(menu, MF_STRING, ID_UPDATE, PCWSTR(u.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    }
    let a = wide("Open recordings folder");
    let b = wide("Open log");
    let r = wide(if review_exe().is_some() { "Open review" } else { "Open review (not installed yet)" });
    let q = wide("Quit");
    let _ = AppendMenuW(menu, MF_STRING, ID_OPEN_REC, PCWSTR(a.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, ID_OPEN_LOG, PCWSTR(b.as_ptr()));
    // phase 5: starts rift-review.exe from this exe's folder (it focuses its open window on a second start); grey if absent
    let rflags = if review_exe().is_some() { MF_STRING } else { MF_STRING | MF_GRAYED };
    let _ = AppendMenuW(menu, rflags, ID_OPEN_REVIEW, PCWSTR(r.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, PCWSTR(q.as_ptr()));
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    let _ = SetForegroundWindow(hwnd); // else the menu does not close when clicking elsewhere
    let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, p.x, p.y, None, hwnd, None);
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

fn open(file: &str, params: Option<&str>) {
    unsafe {
        let f = wide(file);
        let p = params.map(wide);
        let _ = ShellExecuteW(None, PCWSTR(wide("open").as_ptr()), PCWSTR(f.as_ptr()), p.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// A click on one of the three switches: flip it in the settings file (re-read right now, one key changed, atomic write).
/// The recorder notices within about a second.
fn toggle(c: &Ctx, id: usize) {
    let cur = match rift_core::settings::read(&c.cfg.settings_file) {
        Ok(s) => s.recording,
        Err(e) => {
            applog::error(&format!("tray: not changing the switch, the settings file can't be read now: {e:?}"));
            return;
        }
    };
    let (keys, new, what): (&[&str], bool, &str) = match id {
        ID_ENABLED => (&["recording", "enabled"], !cur.enabled, "recording"),
        ID_LEAGUE => (&["recording", "games", "league"], !cur.games.league, "League"),
        _ => (&["recording", "games", "fortnite"], !cur.games.fortnite, "Fortnite"),
    };
    match rift_core::settings::set_bool(&c.cfg.settings_file, keys, new) {
        Ok(()) => applog::info(&format!("tray: {what} switched {}", if new { "on" } else { "off" })),
        Err(e) => applog::error(&format!("tray: couldn't change {what} in {}: {e}", c.cfg.settings_file.display())),
    }
}

/// Quit as the menu does it: stop recording, finish the pending work, exit.
pub fn request_quit(sh: &Shared, fast: bool) {
    if fast {
        sh.quit_fast.store(true, Ordering::SeqCst);
    }
    if !sh.quit.swap(true, Ordering::SeqCst) {
        crate::applog::info(if fast { "shutdown asked by Windows" } else { "quit asked" });
        sh.set_status("rift-recorder: quitting (finishing the recording)".to_string());
    }
    poke(sh);
}

/// recorder.py: each press goes to Stream Console as one UDP datagram (production only), then the mark is taken.
fn on_hotkey(c: &Ctx) {
    if c.cfg.udp_ping && crate::live::get().map_or(false, |a| a.s.integrations.stream_console_ping) {
        if let Ok(s) = std::net::UdpSocket::bind(("127.0.0.1", 0)) {
            let _ = s.send_to(b"clip", CONSOLE_UDP);
        }
    }
    let _ = c.marks_tx.lock().map(|tx| tx.send(()));
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let Some(c) = CTX.get() else { return DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_TRAY => {
            let ev = (lp.0 as u32) & 0xFFFF;
            if ev == WM_RBUTTONUP {
                let _ = KillTimer(Some(hwnd), MENU_TIMER);
                show_menu(hwnd, c);
            } else if ev == WM_LBUTTONUP {
                if !SKIP_NEXT_UP.swap(false, Ordering::SeqCst) {
                    SetTimer(Some(hwnd), MENU_TIMER, GetDoubleClickTime(), None);
                }
            } else if ev == WM_LBUTTONDBLCLK {
                let _ = KillTimer(Some(hwnd), MENU_TIMER);
                SKIP_NEXT_UP.store(true, Ordering::SeqCst);
                open_review();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match wp.0 & 0xFFFF {
                ID_OPEN_REC => open(&crate::live::paths(&c.cfg.paths).originals.to_string_lossy(), None),
                ID_OPEN_REVIEW => open_review(),
                ID_OPEN_LOG => open("notepad.exe", Some(&format!("\"{}\"", c.cfg.log_file.display()))),
                ID_QUIT => request_quit(&c.sh, false),
                ID_UPDATE => {
                    // the recorder applies it as soon as it is idle (the same request file the review window writes)
                    let dir = c.cfg.settings_file.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    match rift_update::write_request(&dir) {
                        Ok(()) => applog::info("tray: update requested"),
                        Err(e) => applog::error(&format!("tray: couldn't request the update: {e}")),
                    }
                }
                id @ (ID_ENABLED | ID_LEAGUE | ID_FORTNITE) => toggle(c, id),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == MENU_TIMER => {
            let _ = KillTimer(Some(hwnd), MENU_TIMER);
            show_menu(hwnd, c);
            LRESULT(0)
        }
        WM_HOTKEY => {
            on_hotkey(c);
            LRESULT(0)
        }
        WM_UPDATE => {
            notify(hwnd, NIM_MODIFY, c);
            LRESULT(0)
        }
        WM_REHOTKEY => {
            apply_hotkey(hwnd, c);
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wp.0 != 0 {
                // Windows is shutting down: stop recording now (the .part stays recoverable) and wait for it briefly
                request_quit(&c.sh, true);
                let t = std::time::Instant::now();
                while !c.sh.stopped.load(Ordering::SeqCst) && t.elapsed().as_secs() < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            LRESULT(0)
        }
        WM_EXIT => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            notify(hwnd, NIM_DELETE, c);
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        m if m != 0 && m == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            notify(hwnd, NIM_ADD, c); // Explorer restarted
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Create the window + icon + hotkey and run the message loop until the window is destroyed.
pub fn run(sh: Arc<Shared>, cfg: AppConfig, marks_tx: Sender<()>) -> Result<(), String> {
    unsafe {
        let icons = [make_icon(Look::Idle), make_icon(Look::Recording), make_icon(Look::Busy), make_icon(Look::Off)];
        let port = cfg.lock_port;
        let first = crate::live::get().map_or(cfg.hotkey_vk, |a| a.hotkey_vk); // recording.markKey (test mode: the test chord)
        let (mods, vks) = (cfg.hotkey_mods, std::iter::once(first).chain(Some(cfg.hotkey_vk).filter(|v| *v != first)).chain(cfg.hotkey_fallbacks.clone()).collect::<Vec<u32>>());
        let labels: Vec<String> = vks.iter().map(|&v| cfg.hotkey_label(v)).collect();
        if CTX.set(Ctx { sh: sh.clone(), cfg, marks_tx: Mutex::new(marks_tx), icons }).is_err() {
            return Err("tray already running".into());
        }
        let c = CTX.get().expect("just set");
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let cls = wide(CLASS);
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: PCWSTR(cls.as_ptr()), ..Default::default() };
        if RegisterClassW(&wc) == 0 {
            return Err("RegisterClassW failed".into());
        }
        let title = wide(&window_title(port));
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW, PCWSTR(cls.as_ptr()), PCWSTR(title.as_ptr()), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst.into()), None)
            .map_err(|e| format!("CreateWindowExW: {e}"))?;
        sh.hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
        TASKBAR_CREATED.store(RegisterWindowMessageW(PCWSTR(wide("TaskbarCreated").as_ptr())), Ordering::Relaxed);
        notify(hwnd, NIM_ADD, c);
        let mut registered = false;
        for (vk, name) in vks.iter().zip(&labels) {
            match RegisterHotKey(Some(hwnd), HOTKEY_ID, HOT_KEY_MODIFIERS(mods), *vk) {
                Ok(()) => {
                    applog::info(&format!("mark hotkey {name} ready"));
                    CUR_VK.store(*vk, Ordering::SeqCst);
                    registered = true;
                    break;
                }
                Err(e) => applog::error(&format!("couldn't register the {name} mark hotkey (another app has it?): {e}")),
            }
        }
        if !registered {
            applog::error("no mark hotkey could be registered: marks are off");
        }
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    Ok(())
}

/// `rift-recorder ctl quit`: press the tray menu's Quit of the instance on this port (the same WM_COMMAND the menu sends).
pub fn ctl_quit(port: u16) -> Result<(), String> {
    unsafe {
        let cls = wide(CLASS);
        let title = wide(&window_title(port));
        let hwnd = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR(title.as_ptr())).map_err(|_| format!("no rift-recorder on port {port}"))?;
        PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(ID_QUIT), LPARAM(0)).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_diamonds_with_a_coloured_star() {
        let mid = (17 * 32 + 16) * 4; // the star's centre (BGRA)
        for look in [Look::Idle, Look::Recording, Look::Busy, Look::Off] {
            let px = icon_pixels(look);
            assert_eq!(px.len(), 32 * 32 * 4);
            assert_eq!(px[3], 0, "corner transparent");
            assert_eq!(px[mid + 3], 255, "star opaque");
        }
        let rec = icon_pixels(Look::Recording);
        assert!(rec[mid + 2] > 200 && rec[mid + 1] < 100, "recording star is red");
        let off = icon_pixels(Look::Off);
        assert!(off[mid + 2] < 180, "off star is dim");
    }
}
