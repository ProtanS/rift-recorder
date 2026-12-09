//! Blocking HTTP GET behind a trait: WinHTTP on Windows (http_win.rs), a plain-http loopback client elsewhere (http_plain.rs,
//! so the whole updater is testable on the server). The only header we send is User-Agent: rift-recorder/<version>.
use crate::error::{err, Error};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct GetOpts {
    /// Connect / send / receive timeout of each step (contract: 15 s).
    pub step_timeout: Duration,
    /// Give up after this long overall.
    pub total_timeout: Duration,
    /// Abort when the body gets larger than this.
    pub max_bytes: u64,
}

impl GetOpts {
    pub fn small() -> GetOpts {
        GetOpts { step_timeout: Duration::from_secs(15), total_timeout: Duration::from_secs(30), max_bytes: 1024 * 1024 }
    }
    pub fn download(max_bytes: u64) -> GetOpts {
        GetOpts { step_timeout: Duration::from_secs(15), total_timeout: Duration::from_secs(15 * 60), max_bytes }
    }
}

pub trait Http: Send + Sync + 'static {
    /// GET `url`, following redirects (https -> https only), feeding the body to `sink`. Returns the final HTTP status; the
    /// caller decides what to do with a non-200. `sink` returning Err aborts the transfer.
    fn get(&self, url: &str, ua: &str, opts: &GetOpts, sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>) -> Result<u16, Error>;
}

/// GET into memory; Err unless the status is 200.
pub fn get_bytes(http: &dyn Http, url: &str, ua: &str, opts: &GetOpts) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    let max = opts.max_bytes;
    let st = http.get(url, ua, opts, &mut |c| {
        if body.len() as u64 + c.len() as u64 > max {
            return err(format!("response larger than {max} bytes"));
        }
        body.extend_from_slice(c);
        Ok(())
    })?;
    if st != 200 {
        return err(format!("HTTP {st} from {}", host_of(url)));
    }
    Ok(body)
}

pub fn get_text(http: &dyn Http, url: &str, ua: &str, opts: &GetOpts) -> Result<String, Error> {
    String::from_utf8(get_bytes(http, url, ua, opts)?).map_err(|_| Error("response is not UTF-8".into()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    /// Path + query, starts with '/'.
    pub path: String,
}

pub fn is_loopback_host(h: &str) -> bool {
    h == "127.0.0.1" || h.eq_ignore_ascii_case("localhost") || h == "[::1]" || h == "::1"
}

/// https://host[:port]/path, or http:// ONLY for a loopback host (tests and the RIFT_UPDATE_URL override: a loopback
/// connection cannot be tampered with from outside). No userinfo, no fragments.
pub fn parse_url(u: &str) -> Result<Url, Error> {
    let (https, rest) = if let Some(r) = u.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = u.strip_prefix("http://") {
        (false, r)
    } else {
        return err(format!("unsupported URL scheme: {}", u.split(':').next().unwrap_or("")));
    };
    if u.bytes().any(|b| b <= b' ' || b == b'\\' || b == b'#' || b >= 0x7f) {
        return err("URL has forbidden characters");
    }
    let (auth, path) = match rest.find(['/', '?']) {
        Some(i) if rest.as_bytes()[i] == b'/' => (&rest[..i], rest[i..].to_string()),
        Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
        None => (rest, "/".to_string()),
    };
    if auth.contains('@') || auth.is_empty() {
        return err("URL has userinfo or no host");
    }
    let (host, port) = if let Some(r) = auth.strip_prefix('[') {
        let (h, p) = r.split_once(']').ok_or_else(|| Error("bad IPv6 host".into()))?;
        (format!("[{h}]"), p.strip_prefix(':'))
    } else {
        match auth.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (auth.to_string(), None),
        }
    };
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| Error("bad port".into()))?,
        None if https => 443,
        None => 80,
    };
    if host.is_empty() {
        return err("URL has no host");
    }
    if !https && !is_loopback_host(&host) {
        return err("plain http is only allowed to 127.0.0.1 / localhost");
    }
    Ok(Url { https, host, port, path })
}

pub fn host_of(url: &str) -> String {
    parse_url(url).map(|u| u.host).unwrap_or_else(|_| "?".into())
}

#[cfg(windows)]
pub use crate::http_win::SysHttp;
#[cfg(not(windows))]
pub use crate::http_plain::SysHttp;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let u = parse_url("https://api.github.com/repos/ProtanS/rift-recorder/releases/latest").unwrap();
        assert_eq!((u.https, u.host.as_str(), u.port, u.path.as_str()), (true, "api.github.com", 443, "/repos/ProtanS/rift-recorder/releases/latest"));
        let u = parse_url("http://127.0.0.1:8123/a/b?x=1").unwrap();
        assert_eq!((u.https, u.port, u.path.as_str()), (false, 8123, "/a/b?x=1"));
        assert_eq!(parse_url("http://localhost").unwrap().path, "/");
        assert_eq!(parse_url("https://h?q=1").unwrap().path, "/?q=1");
        assert_eq!(parse_url("http://[::1]:9/").unwrap().host, "[::1]");
        for bad in ["http://example.com/x", "ftp://127.0.0.1/", "file:///c", "https://u:p@h/", "https:///x", "https://h:99999/", "https://h/a b", "https://h/a\\b", "", "127.0.0.1"] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
    }
}
