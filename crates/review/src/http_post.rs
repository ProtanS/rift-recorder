//! One blocking JSON POST, for the feedback relay: WinHTTP on Windows (system proxy and certificate store), plain
//! `http://` over a TcpStream elsewhere (tests talk to a local server; there is no TLS on the Linux side).

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub status: u16,
    pub body: String,
}

/// `(https, host, port, path)` of an http(s) URL; None for anything else.
pub fn parse_url(u: &str) -> Option<(bool, String, u16, String)> {
    let (https, rest) = if let Some(r) = u.strip_prefix("https://") {
        (true, r)
    } else {
        (false, u.strip_prefix("http://")?)
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (hostport, if https { 443 } else { 80 }),
    };
    (!host.is_empty()).then(|| (https, host.to_string(), port, path))
}

#[cfg(not(windows))]
pub fn post_json(url: &str, body: &str, timeout_ms: u64) -> Result<Reply, String> {
    use std::io::{Read, Write};
    let (https, host, port, path) = parse_url(url).ok_or("not an http(s) URL")?;
    if https {
        return Err("https is only supported on Windows".into());
    }
    let mut s = std::net::TcpStream::connect((host.as_str(), port)).map_err(|e| e.to_string())?;
    let t = Some(std::time::Duration::from_millis(timeout_ms));
    let _ = s.set_read_timeout(t);
    let _ = s.set_write_timeout(t);
    let req = format!("POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("no HTTP status in the answer")?;
    Ok(Reply { status, body: body.to_string() })
}

#[cfg(windows)]
pub fn post_json(url: &str, body: &str, timeout_ms: u64) -> Result<Reply, String> {
    use std::ffi::c_void;
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::*;
    struct H(*mut c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }
    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let (https, host, port, path) = parse_url(url).ok_or("not an http(s) URL")?;
    let ms = timeout_ms.min(i32::MAX as u64) as i32;
    unsafe {
        let agent = w("rift-review");
        let session = H(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(|e| e.to_string())?;
        let h = w(&host);
        let conn = H(WinHttpConnect(session.0, PCWSTR(h.as_ptr()), port, 0));
        if conn.0.is_null() {
            return Err("could not connect".into());
        }
        let (verb, p) = (w("POST"), w(&path));
        let flags = if https { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let req = H(WinHttpOpenRequest(conn.0, PCWSTR(verb.as_ptr()), PCWSTR(p.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags));
        if req.0.is_null() {
            return Err("WinHttpOpenRequest failed".into());
        }
        let headers = w("Content-Type: application/json\r\n");
        let bytes = body.as_bytes();
        WinHttpSendRequest(req.0, Some(&headers[..headers.len() - 1]), Some(bytes.as_ptr() as *const c_void), bytes.len() as u32, bytes.len() as u32, 0).map_err(|e| format!("send: {e}"))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|e| format!("no answer: {e}"))?;
        let mut status: u32 = 0;
        let mut len = 4u32;
        WinHttpQueryHeaders(req.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&mut status as *mut u32 as *mut c_void), &mut len, std::ptr::null_mut()).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let mut n = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr() as *mut c_void, buf.len() as u32, &mut n).map_err(|e| e.to_string())?;
            if n == 0 || out.len() > 1 << 20 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
        Ok(Reply { status: status as u16, body: String::from_utf8_lossy(&out).into_owned() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(parse_url("https://a.b.workers.dev/v1/report"), Some((true, "a.b.workers.dev".into(), 443, "/v1/report".into())));
        assert_eq!(parse_url("http://127.0.0.1:8080/x"), Some((false, "127.0.0.1".into(), 8080, "/x".into())));
        assert_eq!(parse_url("http://h"), Some((false, "h".into(), 80, "/".into())));
        assert_eq!(parse_url("ftp://h/x"), None);
        assert_eq!(parse_url("http:///x"), None);
    }
}
