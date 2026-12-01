//! Minimal blocking HTTP GET over WinHTTP (no extra dependency): League's two local APIs (self-signed certificate,
//! so certificate errors are ignored, 127.0.0.1 only) and Regimen's switch (normal HTTPS, Tailscale DNS).
use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::*;

pub struct Response {
    pub status: u16,
    pub body: String,
}

pub struct Get<'a> {
    pub https: bool,
    pub host: &'a str,
    pub port: u16,
    /// path and query, starting with /
    pub path: &'a str,
    pub basic: Option<(&'a str, &'a str)>,
    /// accept any certificate (League's local APIs only)
    pub insecure: bool,
    /// no proxy (local APIs)
    pub direct: bool,
    pub timeout_ms: i32,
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

/// None on any failure (connection refused, timeout, TLS): callers treat that like recorder.py's RequestException.
pub fn get(g: &Get) -> Option<Response> {
    unsafe {
        let agent = wide("rift-recorder");
        let access = if g.direct { WINHTTP_ACCESS_TYPE_NO_PROXY } else { WINHTTP_ACCESS_TYPE_DEFAULT_PROXY };
        let session = Handle(WinHttpOpen(PCWSTR(agent.as_ptr()), access, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session.0, g.timeout_ms, g.timeout_ms, g.timeout_ms, g.timeout_ms).ok()?;
        let host = wide(g.host);
        let conn = Handle(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), g.port, 0));
        if conn.0.is_null() {
            return None;
        }
        let verb = wide("GET");
        let path = wide(g.path);
        let flags = if g.https { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let req = Handle(WinHttpOpenRequest(conn.0, PCWSTR(verb.as_ptr()), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags));
        if req.0.is_null() {
            return None;
        }
        if g.insecure {
            // SECURITY_FLAG_IGNORE_UNKNOWN_CA | _CERT_DATE_INVALID | _CERT_CN_INVALID | _CERT_WRONG_USAGE
            let f: u32 = 0x100 | 0x2000 | 0x1000 | 0x200;
            WinHttpSetOption(Some(req.0), WINHTTP_OPTION_SECURITY_FLAGS, Some(&f.to_ne_bytes())).ok()?;
        }
        let headers = g.basic.map(|(u, p)| wide(&format!("Authorization: Basic {}\r\n", b64(format!("{u}:{p}").as_bytes()))));
        let hdr = headers.as_ref().map(|h| &h[..h.len() - 1]);
        WinHttpSendRequest(req.0, hdr, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).ok()?;
        let mut status: u32 = 0;
        let mut len = 4u32;
        WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut c_void), &mut len, std::ptr::null_mut()).ok()?;
        let mut body = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let mut n = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n).ok()?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n as usize]);
            if body.len() > 8 * 1024 * 1024 {
                return None;
            }
        }
        Some(Response { status: status as u16, body: String::from_utf8_lossy(&body).into_owned() })
    }
}
