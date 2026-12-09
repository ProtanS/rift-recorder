//! Blocking HTTPS GET over WinHTTP (same style as crates/review/src/winhttp.rs). System proxy settings are honoured, TLS
//! 1.2/1.3 only, certificates validated normally, redirects followed by WinHTTP (https -> http downgrades are refused by
//! its default policy), User-Agent is the only header we choose.
use crate::error::{err, Error};
use crate::http::{parse_url, GetOpts, Http};
use std::ffi::c_void;
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::*;

#[derive(Default, Clone)]
pub struct SysHttp;

struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn werr(what: &str, e: windows::core::Error) -> Error {
    Error(format!("{what}: {e}"))
}

impl Http for SysHttp {
    fn get(&self, url: &str, ua: &str, opts: &GetOpts, sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>) -> Result<u16, Error> {
        let u = parse_url(url)?;
        let t0 = Instant::now();
        unsafe {
            let agent = wide(ua);
            let mut session = Handle(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
            if session.0.is_null() {
                // before Windows 8.1: no automatic proxy type
                session = Handle(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
            }
            if session.0.is_null() {
                return err("WinHttpOpen failed");
            }
            let ms = opts.step_timeout.as_millis().min(i32::MAX as u128) as i32;
            WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(|e| werr("WinHttpSetTimeouts", e))?;
            let protos: u32 = 0x800 | 0x2000; // TLS 1.2 | TLS 1.3 (an older Windows without 1.3 ignores/refuses the bit: not fatal)
            if WinHttpSetOption(Some(session.0), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&protos.to_ne_bytes())).is_err() {
                let p12: u32 = 0x800;
                let _ = WinHttpSetOption(Some(session.0), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&p12.to_ne_bytes()));
            }
            let host = wide(u.host.trim_matches(['[', ']']));
            let conn = Handle(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), u.port, 0));
            if conn.0.is_null() {
                return err("WinHttpConnect failed");
            }
            let verb = wide("GET");
            let path = wide(&u.path);
            let flags = if u.https { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
            let req = Handle(WinHttpOpenRequest(conn.0, PCWSTR(verb.as_ptr()), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags));
            if req.0.is_null() {
                return err("WinHttpOpenRequest failed");
            }
            WinHttpSendRequest(req.0, None, None, 0, 0, 0).map_err(|e| werr("request", e))?;
            WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|e| werr("response", e))?;
            let mut status: u32 = 0;
            let mut len = 4u32;
            WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut c_void), &mut len, std::ptr::null_mut())
                .map_err(|e| werr("status", e))?;
            if status != 200 {
                return Ok(status as u16);
            }
            let mut buf = vec![0u8; 64 * 1024];
            let mut total = 0u64;
            loop {
                if t0.elapsed() > opts.total_timeout {
                    return err("download timed out");
                }
                let mut n = 0u32;
                WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n).map_err(|e| werr("read", e))?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > opts.max_bytes {
                    return err(format!("response larger than {} bytes", opts.max_bytes));
                }
                sink(&buf[..n as usize])?;
            }
            Ok(200)
        }
    }
}
