//! A crash (access violation in a native crate, a stack overflow) leaves one line in the log with the faulting module,
//! the offset inside it and a short stack of module+offset pairs, then the process ends as it would anyway. Without
//! it a native crash leaves nothing but an exit code. The .part of a crashed recording is recovered at the next start.
use std::fmt::Write as _;
use windows::core::PCWSTR;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::Diagnostics::Debug::{RtlCaptureStackBackTrace, SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};

fn where_is(addr: usize) -> String {
    unsafe {
        let mut h = HMODULE::default();
        let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        if GetModuleHandleExW(flags, PCWSTR(addr as *const u16), &mut h).is_err() {
            return format!("{addr:#x}");
        }
        let mut buf = [0u16; 260];
        let n = GetModuleFileNameW(Some(h), &mut buf) as usize;
        let path = String::from_utf16_lossy(&buf[..n.min(260)]);
        let name = path.rsplit('\\').next().unwrap_or("?");
        format!("{name}+{:#x}", addr - h.0 as usize)
    }
}

unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
    let mut line = String::from("CRASH (native exception)");
    if let Some(rec) = info.as_ref().and_then(|i| i.ExceptionRecord.as_ref()) {
        let _ = write!(line, " code {:#x} at {}", rec.ExceptionCode.0 as u32, where_is(rec.ExceptionAddress as usize));
        if rec.ExceptionCode.0 as u32 == 0xC000_0005 && rec.NumberParameters >= 2 {
            let _ = write!(line, " ({} of {:#x})", if rec.ExceptionInformation[0] == 1 { "write" } else { "read" }, rec.ExceptionInformation[1]);
        }
    }
    let mut frames = [std::ptr::null_mut::<core::ffi::c_void>(); 24];
    let n = RtlCaptureStackBackTrace(0, &mut frames, None) as usize;
    let _ = write!(line, "; stack:");
    for f in &frames[..n] {
        let _ = write!(line, " {}", where_is(*f as usize));
    }
    let _ = write!(line, "; thread {}", std::thread::current().name().unwrap_or("?"));
    crate::applog::error_nowait(&line);
    0 // EXCEPTION_CONTINUE_SEARCH: Windows ends the process as usual
}

pub fn install() {
    unsafe {
        SetUnhandledExceptionFilter(Some(filter));
    }
}
