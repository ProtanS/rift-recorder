//! The Windows shell: single instance, job object, local server thread, frameless tao window with a wry WebView2.
use rift_review::app::App;
use rift_review::window::{WindowState, DEFAULT_H, DEFAULT_W, MIN_H, MIN_W};
use rift_review::{lcu, server, tracks, util};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Icon, ResizeDirection, Window, WindowBuilder};
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM};
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::WindowsAndMessaging::*;
use wry::{WebContext, WebViewBuilder};

/// Preferred loopback port of the review page (127.0.0.1 only; documented on network.html).
pub const REVIEW_PORT: u16 = 47830;

enum UserEvent {
    Action(String),
    /// WebView2 finished loading the page (NavigationCompleted)
    Loaded,
}

/// "resize-ne" -> the tao direction.
fn resize_dir(a: &str) -> Option<ResizeDirection> {
    Some(match a.strip_prefix("resize-")? {
        "n" => ResizeDirection::North,
        "s" => ResizeDirection::South,
        "e" => ResizeDirection::East,
        "w" => ResizeDirection::West,
        "ne" => ResizeDirection::NorthEast,
        "nw" => ResizeDirection::NorthWest,
        "se" => ResizeDirection::SouthEast,
        "sw" => ResizeDirection::SouthWest,
        _ => return None,
    })
}

fn state_dir() -> PathBuf {
    // %USERPROFILE%\.rift-recorder\review (never AppData: MSIX redirection, docs gotchas)
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_else(|| r"C:\Users\Public".into())).join(".rift-recorder").join("review")
}

struct Find {
    pid: u32,
    hwnd: HWND,
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let f = &mut *(lparam.0 as *mut Find);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == f.pid && IsWindowVisible(hwnd).as_bool() {
        f.hwnd = hwnd;
        return BOOL(0);
    }
    BOOL(1)
}

/// Second start: bring the first instance's window forward.
fn focus_first(state: &std::path::Path) {
    let Some(pid) = std::fs::read_to_string(state.join("review.pid")).ok().and_then(|t| t.trim().parse::<u32>().ok()) else { return };
    let mut f = Find { pid, hwnd: HWND::default() };
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut f as *mut Find as isize));
        if !f.hwnd.0.is_null() {
            if IsIconic(f.hwnd).as_bool() {
                let _ = ShowWindow(f.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(f.hwnd);
        }
    }
}

/// Every child (ffmpeg, WebView2) dies with this process, also on taskkill /f.
fn kill_on_close_job() {
    unsafe {
        let Ok(job) = CreateJobObjectW(None, PCWSTR::null()) else { return };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK; // breakaway: only the relaunch asks for it
        let ok = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const std::ffi::c_void, std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32).is_ok();
        if ok {
            let _ = AssignProcessToJobObject(job, GetCurrentProcess());
        }
        // the handle is deliberately never closed: Windows closes it when the process ends, which kills the job
    }
}

/// Work area of the monitor nearest to the saved position.
fn work_area(x: i32, y: i32) -> Option<(i32, i32, u32, u32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    unsafe {
        let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(m, &mut mi).as_bool() {
            return None;
        }
        let r = mi.rcWork;
        Some((r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32))
    }
}

fn save_window(w: &Window, normal: &Option<WindowState>, path: &std::path::Path) {
    let maximized = w.is_maximized();
    let cur = || {
        let (p, s) = (w.outer_position().unwrap_or(PhysicalPosition::new(0, 0)), w.inner_size());
        WindowState { x: p.x, y: p.y, w: s.width, h: s.height, maximized }
    };
    // the restored rect from the OS itself (rcNormalPosition), whatever the resize events said
    let placed = || {
        let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        unsafe { GetWindowPlacement(HWND(w.hwnd() as *mut _), &mut wp).ok()? };
        let r = wp.rcNormalPosition;
        // rcNormalPosition is the OUTER rect (incl. the invisible resize borders) but the window is built from w/h as its
        // INNER size, so take the frame off; else the saved size grows by the frame (16x9 px) every session (2026-12-03 check).
        let (o, i) = (w.outer_size(), w.inner_size());
        let (fw, fh) = (o.width.saturating_sub(i.width), o.height.saturating_sub(i.height));
        let st = WindowState { x: r.left, y: r.top, w: ((r.right - r.left).max(0) as u32).saturating_sub(fw), h: ((r.bottom - r.top).max(0) as u32).saturating_sub(fh), maximized };
        WindowState::parse(&st.to_text())
    };
    let mut st = placed().or(*normal).unwrap_or_else(cur);
    st.maximized = maximized;
    let _ = util::write_atomic(path, st.to_text().as_bytes());
}

/// `--wait-pid N` (a relaunch): wait until the old window's process is gone, so its single-instance mutex is free.
fn wait_for_pid(pid: u32) {
    use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, 15_000);
            let _ = windows::Win32::Foundation::CloseHandle(h);
        }
    }
}

/// Start this exe again (the NEW file on disk: a running exe that was swapped by an update is named `*.old` now) with the
/// same view, then the caller exits. The child leaves this process's kill-on-close job.
fn relaunch(hash: &str) {
    use std::os::windows::process::CommandExt;
    let Ok(me) = std::env::current_exe() else { return };
    let s = me.to_string_lossy().into_owned();
    let exe = PathBuf::from(s.strip_suffix(".old").unwrap_or(&s));
    let mut c = std::process::Command::new(exe);
    c.arg("--wait-pid").arg(std::process::id().to_string());
    if !hash.is_empty() {
        c.arg("--hash").arg(hash);
    }
    let _ = c.creation_flags(0x0100_0000 | 0x0000_0008).spawn(); // CREATE_BREAKAWAY_FROM_JOB | DETACHED_PROCESS
}

pub fn run() {
    let state = state_dir();
    let _ = std::fs::create_dir_all(&state);
    let args: Vec<String> = std::env::args().collect();
    let arg = |n: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1)).cloned();
    if let Some(p) = arg("--wait-pid").and_then(|p| p.parse().ok()) {
        wait_for_pid(p);
    }
    let start_hash = arg("--hash").unwrap_or_default();

    // single instance
    let name: Vec<u16> = "Local\\rift-review-single-instance\0".encode_utf16().collect();
    let mutex = unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) };
    if mutex.is_err() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        focus_first(&state);
        return;
    }
    let _ = std::fs::write(state.join("review.pid"), std::process::id().to_string());
    kill_on_close_job();

    let token = util::random_token();
    let ff = tracks::resolve_ff();
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = Mutex::new(event_loop.create_proxy());
    let reveal_proxy = event_loop.create_proxy();
    let window_cb: Box<dyn Fn(&str) -> bool + Send + Sync> = Box::new(move |a| {
        if !(a.starts_with("relaunch:") || matches!(a, "show" | "minimize" | "maximize" | "restore" | "close" | "drag" | "fullscreen" | "unfullscreen") || resize_dir(a).is_some()) {
            return false;
        }
        proxy.lock().unwrap().send_event(UserEvent::Action(a.to_string())).is_ok()
    });
    // the recordings home the recorder uses: settings recording.home, empty = %USERPROFILE%\Videos\Rift Recorder
    let up = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
    let home = rift_core::config::home_for(&rift_core::settings::load(&rift_core::settings::settings_path(&up)).recording.home, &up);
    let app = Arc::new(App::new(home, state.clone(), token.clone(), ff.clone(), lcu::real_fetch(), window_cb));
    {
        let a = app.clone();
        std::panic::set_hook(Box::new(move |i| a.log(&format!("PANIC {i}"))));
    }
    // A fixed loopback port keeps the page's origin (and so its localStorage: saved positions, timeline toggle, rail,
    // Data Dragon cache) the same on every launch; an ephemeral port changed it each run (2026-12-01). Fallback: any port.
    let listener = std::net::TcpListener::bind(("127.0.0.1", REVIEW_PORT))
        .or_else(|_| std::net::TcpListener::bind("127.0.0.1:0"))
        .expect("bind 127.0.0.1");
    let port = listener.local_addr().expect("addr").port();
    let url = format!("http://127.0.0.1:{port}/{token}/review/index.html{start_hash}");
    app.log(&rift_review::util::start_line(env!("CARGO_PKG_VERSION"), std::process::id(), rift_review::util::local_utc_offset_minutes()));
    app.log(&format!("ffmpeg {} ffprobe {}", ff.ffmpeg.display(), ff.ffprobe.display()));
    app.log(&format!("listening http://127.0.0.1:{port}/<token>/ (token not logged)"));
    {
        let a = app.clone();
        std::thread::Builder::new().name("review-accept".into()).spawn(move || server::serve(a, listener)).expect("server thread");
    }

    let saved = std::fs::read_to_string(state.join("window.json")).ok().and_then(|t| WindowState::parse(&t));
    // a "normal" rect as big as the work area is a maximised size that got saved as normal: use 80 % centred instead
    let saved = saved.map(|s| work_area(s.x, s.y).map_or(s, |wa| s.clamp_to_work(wa)));
    // window + taskbar icon: the diamond with a red star (assets/icons/app.svg, 64x64 RGBA; 2026-12-01)
    let icon = || Icon::from_rgba(include_bytes!("../../../assets/icons/app-64.rgba").to_vec(), 64, 64).ok();
    let mut wb = WindowBuilder::new()
        .with_title("rift-recorder")
        // hidden until the page has drawn its first view (it calls window/show; 3 s fallback below): no black box
        // followed by content popping in (2026-12-01, after Warcraft Recorder's show-on-ready-to-show)
        .with_visible(false)
        .with_window_icon(icon())
        .with_taskbar_icon(icon())
        .with_decorations(false)
        .with_min_inner_size(LogicalSize::new(MIN_W as f64, MIN_H as f64));
    wb = match saved {
        Some(s) => wb.with_inner_size(PhysicalSize::new(s.w, s.h)).with_position(PhysicalPosition::new(s.x, s.y)).with_maximized(s.maximized),
        None => wb.with_inner_size(LogicalSize::new(DEFAULT_W as f64, DEFAULT_H as f64)),
    };
    let window = wb.build(&event_loop).expect("window");
    // tao registers its window class with a NULL background brush, so the first frame after set_visible shows whatever
    // DWM has (the grey veil seen 2026-12-03). A dark class brush (the page's --well #07060B) makes it near-black instead.
    unsafe {
        let brush = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x000B_0607)); // 0x00BBGGRR
        SetClassLongPtrW(HWND(window.hwnd() as *mut _), GCLP_HBRBACKGROUND, brush.0 as isize);
    }
    let load_proxy = event_loop.create_proxy();
    let mut ctx = WebContext::new(Some(state.join("webview2")));
    let webview = WebViewBuilder::new_with_web_context(&mut ctx).with_url(&url).with_background_color((7, 6, 11, 255))
        .with_on_page_load_handler(move |ev, _| {
            if matches!(ev, wry::PageLoadEvent::Finished) {
                let _ = load_proxy.send_event(UserEvent::Loaded);
            }
        })
        .build(&window);
    let _webview = match webview {
        Ok(w) => w,
        Err(e) => {
            app.log(&format!("WebView2 failed: {e}"));
            return;
        }
    };

    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let _ = reveal_proxy.send_event(UserEvent::Action("show-now".into()));
    });
    let win_json = state.join("window.json");
    let mut normal = saved.map(|s| WindowState { maximized: false, ..s });
    let _keep_mutex = mutex;
    // "show" (from the page, after its first frames) only counts once WebView2 reported NavigationCompleted;
    // "show-now" is the 3 s fallback that can never leave the window invisible.
    let (mut loaded, mut want_show) = (false, false);
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event: WindowEvent::Resized(_) | WindowEvent::Moved(_), .. } => {
                if !window.is_maximized() && !window.is_minimized() {
                    let (p, s) = (window.outer_position().unwrap_or(PhysicalPosition::new(0, 0)), window.inner_size());
                    normal = Some(WindowState { x: p.x, y: p.y, w: s.width, h: s.height, maximized: false }).filter(|n| WindowState::parse(&n.to_text()).is_some()).or(normal);
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                save_window(&window, &normal, &win_json);
                app.log("closing (window closed)");
                *flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::Loaded) => {
                loaded = true;
                if want_show && !window.is_visible() {
                    window.set_visible(true);
                    window.set_focus();
                }
            }
            Event::UserEvent(UserEvent::Action(a)) => match a.as_str() {
                "show" | "show-now" => {
                    want_show = true;
                    if (loaded || a == "show-now") && !window.is_visible() {
                        window.set_visible(true);
                        window.set_focus();
                    }
                }
                "minimize" => window.set_minimized(true),
                "maximize" => window.set_maximized(true),
                "restore" => {
                    window.set_minimized(false);
                    window.set_maximized(false);
                }
                "drag" => {
                    let _ = window.drag_window();
                }
                // Page full screen only fills the frameless window; these make the OS window cover the whole monitor
                // too (taskbar hidden). The page calls them on fullscreenchange (fix wave 3, 2026-12-01).
                "fullscreen" => window.set_fullscreen(Some(tao::window::Fullscreen::Borderless(None))),
                "unfullscreen" => window.set_fullscreen(None),
                a if a.starts_with("relaunch:") => {
                    save_window(&window, &normal, &win_json);
                    app.log("closing (relaunch after an update)");
                    relaunch(&a["relaunch:".len()..]);
                    *flow = ControlFlow::Exit;
                }
                "close" => {
                    save_window(&window, &normal, &win_json);
                    app.log("closing (page close button, /api/window/close)");
                    *flow = ControlFlow::Exit;
                }
                other => {
                    if let Some(d) = resize_dir(other) {
                        let _ = window.drag_resize_window(d);
                    }
                }
            },
            _ => {}
        }
    });
}
