//! Windows shell helpers for clips: put a FILE on the clipboard (so Ctrl+V in Discord or Explorer attaches it) and open
//! Explorer with a file selected. Off Windows both return an error (the pure part, `dropfiles`, is tested everywhere).
use std::path::Path;

/// The CF_HDROP payload: a DROPFILES header (20 bytes: pFiles = 20, pt = 0,0, fNC = 0, fWide = 1) followed by the
/// UTF-16 path and a double NUL.
pub fn dropfiles(path: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(20 + path.len() * 2 + 4);
    v.extend_from_slice(&20u32.to_le_bytes());
    v.extend_from_slice(&0i32.to_le_bytes());
    v.extend_from_slice(&0i32.to_le_bytes());
    v.extend_from_slice(&0u32.to_le_bytes());
    v.extend_from_slice(&1u32.to_le_bytes());
    for u in path.encode_utf16() {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v.extend_from_slice(&[0, 0, 0, 0]);
    v
}

/// DROPEFFECT_COPY: the paste copies the file (never moves or deletes the original).
pub const DROPEFFECT_COPY: u32 = 1;
/// Clipboard format number of CF_HDROP.
pub const CF_HDROP: u32 = 15;

/// Copy `path` to the clipboard as a file (CF_HDROP + "Preferred DropEffect" = copy).
#[cfg(windows)]
pub fn copy_file_to_clipboard(path: &Path) -> Result<(), String> {
    use windows::core::w;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT};

    let abs = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s = shell_path(&abs); // canonicalize adds the verbatim prefix; the shell does not want it
    let drop = dropfiles(&s);
    let effect = DROPEFFECT_COPY.to_le_bytes();

    // a global memory block of the bytes; the clipboard owns it after a successful SetClipboardData
    unsafe fn alloc(bytes: &[u8]) -> Result<HGLOBAL, String> {
        let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len().max(1)).map_err(|e| format!("GlobalAlloc: {e}"))?;
        let p = GlobalLock(h);
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(h)
    }

    unsafe {
        // another program may hold the clipboard for a moment
        let mut opened = false;
        for _ in 0..20 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if !opened {
            return Err("the clipboard is busy (another program holds it)".into());
        }
        let res = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard: {e}"))?;
            let h1 = alloc(&drop)?;
            if let Err(e) = SetClipboardData(CF_HDROP, Some(HANDLE(h1.0))) {
                let _ = GlobalFree(Some(h1));
                return Err(format!("SetClipboardData(CF_HDROP): {e}"));
            }
            let fmt = RegisterClipboardFormatW(w!("Preferred DropEffect"));
            if fmt == 0 {
                return Ok(()); // CF_HDROP is set: good enough
            }
            // the file is on the clipboard already; without the DropEffect a paste defaults to copy, so this is best effort
            if let Ok(h2) = alloc(&effect) {
                if SetClipboardData(fmt, Some(HANDLE(h2.0))).is_err() {
                    let _ = GlobalFree(Some(h2));
                }
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

#[cfg(not(windows))]
pub fn copy_file_to_clipboard(_path: &Path) -> Result<(), String> {
    Err("copying a file to the clipboard only works on Windows".into())
}

/// The argument line that opens Explorer with `path` selected: `/select,"C:\a b\x.mp4"`.
pub fn select_arg(path: &str) -> String {
    format!("/select,\"{path}\"")
}

/// Open Explorer with `path` selected (`explorer /select,"<path>"`).
#[cfg(windows)]
pub fn reveal(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let abs = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let s = shell_path(&abs);
    // raw_arg: Explorer wants /select,"C:\path with spaces\x.mp4" exactly, not std's quoting of the whole argument
    std::process::Command::new("explorer.exe").raw_arg(select_arg(&s)).spawn().map(|_| ()).map_err(|e| format!("explorer: {e}"))
}

#[cfg(not(windows))]
pub fn reveal(_path: &Path) -> Result<(), String> {
    Err("showing a file in Explorer only works on Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_select_argument() {
        assert_eq!(select_arg(r"G:\LeagueReview\Clips\2026-12-08 20-14 Talon a b.mp4"), r#"/select,"G:\LeagueReview\Clips\2026-12-08 20-14 Talon a b.mp4""#);
    }

    #[test]
    fn dropfiles_layout_is_what_explorer_reads() {
        let d = dropfiles(r"G:\LeagueReview\Clips\a b.mp4");
        assert_eq!(u32::from_le_bytes(d[0..4].try_into().unwrap()), 20, "pFiles = size of the header");
        assert_eq!(u32::from_le_bytes(d[16..20].try_into().unwrap()), 1, "fWide");
        assert_eq!(u32::from_le_bytes(d[12..16].try_into().unwrap()), 0, "fNC");
        let wide: Vec<u16> = d[20..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(wide.len(), r"G:\LeagueReview\Clips\a b.mp4".len() + 2);
        assert_eq!(&wide[wide.len() - 2..], &[0, 0], "double NUL");
        assert_eq!(String::from_utf16(&wide[..wide.len() - 2]).unwrap(), r"G:\LeagueReview\Clips\a b.mp4");
        assert_eq!(d.len() % 2, 0);
    }
}

/// A canonicalized path as the shell wants it: `\\?\C:\x` -> `C:\x`, `\\?\UNC\srv\share\x` -> `\\srv\share\x`.
pub fn shell_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        s.into_owned()
    }
}

#[cfg(test)]
mod shell_path_tests {
    use super::shell_path;
    use std::path::Path;
    #[test]
    fn verbatim_prefixes_become_shell_paths() {
        assert_eq!(shell_path(Path::new(r"\\?\C:\a b\x.mp4")), r"C:\a b\x.mp4");
        assert_eq!(shell_path(Path::new(r"\\?\UNC\nas\share\Clips\x.mp4")), r"\\nas\share\Clips\x.mp4");
        assert_eq!(shell_path(Path::new(r"D:\x.mp4")), r"D:\x.mp4");
    }
}
