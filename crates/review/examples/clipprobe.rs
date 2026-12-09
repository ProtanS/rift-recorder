//! Windows test tool for the clip clipboard (run it in the desktop session; SSH is session 0 and has no clipboard):
//!   clipprobe copy FILE   remember the clipboard's text, copy FILE as a file with rift_review::shell
//!   clipprobe read        print what is on the clipboard now (CF_HDROP path, Preferred DropEffect, all formats)
//!   clipprobe restore     put the remembered text back (and clear the file)
//! The state file is clipprobe-saved.txt next to the exe.
#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;

    const CF_UNICODETEXT: u32 = 13;

    unsafe fn open() -> bool {
        for _ in 0..40 {
            if OpenClipboard(None).is_ok() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        false
    }

    unsafe fn bytes_of(fmt: u32) -> Option<Vec<u8>> {
        let h = GetClipboardData(fmt).ok()?;
        let g = HGLOBAL(h.0);
        let n = GlobalSize(g);
        let p = GlobalLock(g);
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p as *const u8, n).to_vec();
        let _ = GlobalUnlock(g);
        Some(v)
    }

    fn wide(b: &[u8]) -> Vec<u16> {
        b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
    }

    pub fn run(args: &[String]) -> i32 {
        let state = std::env::current_exe().unwrap().with_file_name("clipprobe-saved.txt");
        match args.first().map(|s| s.as_str()) {
            Some("copy") => unsafe {
                // remember the current text so the owner's clipboard can be put back
                let mut saved = String::new();
                if open() {
                    if let Some(b) = bytes_of(CF_UNICODETEXT) {
                        let w = wide(&b);
                        saved = String::from_utf16_lossy(&w[..w.iter().position(|&c| c == 0).unwrap_or(w.len())]);
                    }
                    let _ = CloseClipboard();
                }
                let _ = std::fs::write(&state, &saved);
                match rift_review::shell::copy_file_to_clipboard(std::path::Path::new(&args[1])) {
                    Ok(()) => {
                        println!("copied {}", args[1]);
                        0
                    }
                    Err(e) => {
                        println!("COPY FAILED: {e}");
                        1
                    }
                }
            },
            Some("read") => unsafe {
                if !open() {
                    println!("clipboard busy");
                    return 1;
                }
                let mut fmts = Vec::new();
                let mut f = 0u32;
                loop {
                    f = EnumClipboardFormats(f);
                    if f == 0 {
                        break;
                    }
                    let mut name = [0u16; 64];
                    let n = GetClipboardFormatNameW(f, &mut name);
                    fmts.push(if n > 0 { String::from_utf16_lossy(&name[..n as usize]) } else { format!("{f}") });
                }
                println!("formats: {fmts:?}");
                match bytes_of(15) {
                    Some(b) => {
                        let off = u32::from_le_bytes(b[0..4].try_into().unwrap()) as usize;
                        let wide_flag = u32::from_le_bytes(b[16..20].try_into().unwrap());
                        let w = wide(&b[off..]);
                        let files: Vec<String> = w.split(|&c| c == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf16_lossy(s)).collect();
                        println!("CF_HDROP: pFiles={off} fWide={wide_flag} bytes={} files={files:?}", b.len());
                    }
                    None => println!("CF_HDROP: absent"),
                }
                let fmt = RegisterClipboardFormatW(windows::core::w!("Preferred DropEffect"));
                match bytes_of(fmt) {
                    Some(b) if b.len() >= 4 => println!("Preferred DropEffect: {} (1 = copy, 2 = move)", u32::from_le_bytes(b[0..4].try_into().unwrap())),
                    _ => println!("Preferred DropEffect: absent"),
                }
                let _ = CloseClipboard();
                0
            },
            Some("restore") => unsafe {
                let text = std::fs::read_to_string(&state).unwrap_or_default();
                if !open() {
                    println!("clipboard busy");
                    return 1;
                }
                let _ = EmptyClipboard();
                if !text.is_empty() {
                    let mut w: Vec<u16> = text.encode_utf16().collect();
                    w.push(0);
                    if let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2) {
                        let p = GlobalLock(h) as *mut u16;
                        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                        let _ = GlobalUnlock(h);
                        let _ = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0)));
                    }
                }
                let _ = CloseClipboard();
                let _ = std::fs::remove_file(&state);
                println!("restored {} chars", text.chars().count());
                0
            },
            _ => {
                println!("usage: clipprobe copy FILE | read | restore");
                2
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    std::process::exit(imp::run(&args));
    #[cfg(not(windows))]
    {
        let _ = args;
        eprintln!("clipprobe is a Windows test tool");
    }
}
