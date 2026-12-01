//! Minimal blocking HTTPS GET over WinHTTP for the League client (self-signed certificate, 127.0.0.1 only).
//! Same approach as crates/app/src/http.rs (kept separate so rift-review does not depend on the recorder app).
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::*;

pub struct Response {
    pub status: u16,
    pub body: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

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

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// GET https://127.0.0.1:<port><path> with Basic riot:<password>. None on any failure (client closed, timeout, TLS).
pub fn get_local_https(port: u16, path: &str, password: &str, timeout_ms: i32) -> Option<Response> {
    unsafe {
        let agent = wide("rift-review");
        let session = Handle(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms).ok()?;
        let host = wide("127.0.0.1");
        let conn = Handle(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), port, 0));
        if conn.0.is_null() {
            return None;
        }
        let verb = wide("GET");
        let path = wide(path);
        let req = Handle(WinHttpOpenRequest(conn.0, PCWSTR(verb.as_ptr()), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if req.0.is_null() {
            return None;
        }
        // SECURITY_FLAG_IGNORE_UNKNOWN_CA | _CERT_DATE_INVALID | _CERT_CN_INVALID | _CERT_WRONG_USAGE
        let f: u32 = 0x100 | 0x2000 | 0x1000 | 0x200;
        WinHttpSetOption(Some(req.0), WINHTTP_OPTION_SECURITY_FLAGS, Some(&f.to_ne_bytes())).ok()?;
        let headers = wide(&format!("Authorization: Basic {}\r\n", b64(format!("riot:{password}").as_bytes())));
        WinHttpSendRequest(req.0, Some(&headers[..headers.len() - 1]), None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).ok()?;
        let mut status: u32 = 0;
        let mut len = 4u32;
        WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut c_void), &mut len, std::ptr::null_mut()).ok()?;
        let mut body = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut n = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n).ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n as usize]);
            if body.len() > 32 * 1024 * 1024 {
                return None;
            }
        }
        Some(Response { status: status as u16, body: String::from_utf8_lossy(&body).into_owned() })
    }
}
