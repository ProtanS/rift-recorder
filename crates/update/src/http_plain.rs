//! Non-Windows stand-in for WinHTTP: HTTP/1.0 GET over std::net, loopback http only (parse_url refuses everything else, https
//! included). It exists so the full updater (check, download, verify, stage, apply) runs in the Linux tests against an
//! in-process fake release server. The recorder only ever ships on Windows.
use crate::error::{err, Error};
use crate::http::{parse_url, GetOpts, Http};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Instant;

#[derive(Default, Clone)]
pub struct SysHttp;

impl Http for SysHttp {
    fn get(&self, url: &str, ua: &str, opts: &GetOpts, sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>) -> Result<u16, Error> {
        let t0 = Instant::now();
        let mut url = url.to_string();
        for _ in 0..10 {
            let u = parse_url(&url)?;
            if u.https {
                return err("https is only available on Windows (WinHTTP)");
            }
            let addr = (u.host.trim_matches(['[', ']']), u.port).to_socket_addrs()?.next().ok_or_else(|| Error("no address".into()))?;
            let mut s = TcpStream::connect_timeout(&addr, opts.step_timeout)?;
            s.set_read_timeout(Some(opts.step_timeout))?;
            s.set_write_timeout(Some(opts.step_timeout))?;
            write!(s, "GET {} HTTP/1.0\r\nHost: {}:{}\r\nUser-Agent: {}\r\nConnection: close\r\n\r\n", u.path, u.host, u.port, ua)?;
            let mut buf = Vec::new();
            let mut chunk = vec![0u8; 16 * 1024];
            let head_end = loop {
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i;
                }
                let n = s.read(&mut chunk)?;
                if n == 0 || buf.len() > 64 * 1024 {
                    return err("bad HTTP response header");
                }
                buf.extend_from_slice(&chunk[..n]);
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let status: u16 = head.split_whitespace().nth(1).and_then(|x| x.parse().ok()).ok_or_else(|| Error("bad HTTP status line".into()))?;
            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                let loc = head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("location")).map(|(_, v)| v.trim().to_string()));
                url = match loc {
                    Some(l) if l.starts_with('/') => format!("http://{}:{}{}", u.host, u.port, l),
                    Some(l) => l,
                    None => return err("redirect without Location"),
                };
                continue;
            }
            let mut total = (buf.len() - head_end - 4) as u64;
            if status == 200 {
                sink(&buf[head_end + 4..])?;
            }
            loop {
                if t0.elapsed() > opts.total_timeout {
                    return err("download timed out");
                }
                let n = s.read(&mut chunk)?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > opts.max_bytes {
                    return err(format!("response larger than {} bytes", opts.max_bytes));
                }
                if status == 200 {
                    sink(&chunk[..n])?;
                }
            }
            return Ok(status);
        }
        err("too many redirects")
    }
}
