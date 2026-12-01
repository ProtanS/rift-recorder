#![cfg_attr(windows, windows_subsystem = "windows")]
//! rift-review.exe: the review window (frameless WebView2 on a local token-guarded HTTP server).
#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    win::run();
    #[cfg(not(windows))]
    eprintln!("rift-review only runs on Windows (the library parts are tested on Linux)");
}
