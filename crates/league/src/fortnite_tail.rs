//! Reads new lines from a growing log file with one `stat` per poll and a read of only the new bytes: the cheap
//! once-a-second tail of FortniteGame.log. A file that shrank or was replaced (one file per launch) is read again from
//! its start. A line is handed over only once its newline is there.
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Most bytes read in one call of the read loop (memory stays small for a 40 MB log).
const CHUNK: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Polled {
    /// the file is a different one (or a shorter one) than last time: the caller should forget what it knew
    pub restarted: bool,
    /// the first read after attaching to a file that already existed with content (everything read is history)
    pub first_read: bool,
    pub lines: usize,
}

pub struct LogTail {
    path: PathBuf,
    pos: u64,
    created: Option<SystemTime>,
    attached: bool,
    partial: Vec<u8>,
}

impl LogTail {
    pub fn new(path: &Path) -> LogTail {
        LogTail { path: path.to_path_buf(), pos: 0, created: None, attached: false, partial: Vec::new() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Forget the position: the next poll reads the file from its start again (as a first read).
    pub fn detach(&mut self) {
        self.pos = 0;
        self.created = None;
        self.attached = false;
        self.partial.clear();
    }

    /// When the file was last written (for judging whether the history is current).
    pub fn modified(&self) -> Option<SystemTime> {
        std::fs::metadata(&self.path).and_then(|m| m.modified()).ok()
    }

    /// Calls `f` for every complete new line. A missing file is not an error (nothing to read yet).
    pub fn poll(&mut self, mut f: impl FnMut(&str)) -> std::io::Result<Polled> {
        let mut out = Polled::default();
        let meta = match std::fs::metadata(&self.path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if self.attached {
                    self.detach();
                }
                return Ok(out);
            }
            Err(e) => return Err(e),
        };
        let (len, created) = (meta.len(), meta.created().ok());
        if self.attached && (len < self.pos || (created.is_some() && self.created.is_some() && created != self.created)) {
            self.pos = 0;
            self.partial.clear();
            out.restarted = true;
        }
        if !self.attached {
            out.first_read = len > 0;
            self.attached = true;
        }
        self.created = created;
        if len == self.pos {
            return Ok(out);
        }
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(self.pos))?;
        let mut buf = vec![0u8; CHUNK.min((len - self.pos) as usize).max(1)];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            self.pos += n as u64;
            self.partial.extend_from_slice(&buf[..n]);
            let mut start = 0;
            while let Some(i) = self.partial[start..].iter().position(|&b| b == b'\n') {
                let raw = &self.partial[start..start + i];
                let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
                let text = String::from_utf8_lossy(raw);
                f(text.trim_start_matches('\u{feff}'));
                out.lines += 1;
                start += i + 1;
            }
            self.partial.drain(..start);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn dir(n: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("rift-fortnite-tail-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn collect(t: &mut LogTail) -> (Polled, Vec<String>) {
        let mut v = Vec::new();
        let p = t.poll(|l| v.push(l.to_string())).unwrap();
        (p, v)
    }

    #[test]
    fn reads_only_new_complete_lines_and_restarts_on_shrink() {
        let d = dir("tail");
        let p = d.join("FortniteGame.log");
        let mut t = LogTail::new(&p);
        assert_eq!(collect(&mut t).1, Vec::<String>::new(), "no file yet");
        std::fs::write(&p, "\u{feff}Log file open\r\nline one\r\npart").unwrap();
        let (pl, v) = collect(&mut t);
        assert!(pl.first_read && !pl.restarted);
        assert_eq!(v, vec!["Log file open", "line one"], "BOM and CR gone, the unfinished line waits");
        std::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"ial\nnext\n").unwrap();
        let (pl, v) = collect(&mut t);
        assert!(!pl.first_read && !pl.restarted);
        assert_eq!(v, vec!["partial", "next"]);
        assert_eq!(collect(&mut t).1, Vec::<String>::new(), "nothing new: nothing read");
        // a new launch: a shorter file
        std::fs::write(&p, "Log file open\nnew\n").unwrap();
        let (pl, v) = collect(&mut t);
        assert!(pl.restarted);
        assert_eq!(v, vec!["Log file open", "new"]);
        // the file goes away and comes back: read from its start as a first read
        std::fs::remove_file(&p).unwrap();
        assert_eq!(collect(&mut t).1.len(), 0);
        std::fs::write(&p, "again\n").unwrap();
        let (pl, v) = collect(&mut t);
        assert!(pl.first_read);
        assert_eq!(v, vec!["again"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
