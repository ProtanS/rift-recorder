//! The log file (recorder.py: RotatingFileHandler 1 MB x 3 backups) plus an optional echo to stdout.
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Log {
    path: PathBuf,
    max_bytes: u64,
    backups: usize,
    echo: bool,
}

static GLOBAL: Mutex<Option<Log>> = Mutex::new(None);

impl Log {
    pub fn new(path: &Path, max_bytes: u64, backups: usize, echo: bool) -> Log {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        Log { path: path.to_path_buf(), max_bytes, backups, echo }
    }

    fn rotate(&self) {
        // recorder.log.3 is dropped, .2 -> .3, .1 -> .2, recorder.log -> .1
        let name = |i: usize| PathBuf::from(format!("{}.{i}", self.path.display()));
        let _ = fs::remove_file(name(self.backups));
        for i in (1..self.backups).rev() {
            let _ = fs::rename(name(i), name(i + 1));
        }
        let _ = fs::rename(&self.path, name(1));
    }

    pub fn write(&self, line: &str) {
        if self.echo {
            println!("{line}");
        }
        if fs::metadata(&self.path).map(|m| m.len() >= self.max_bytes).unwrap_or(false) {
            self.rotate();
        }
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

pub fn init(path: &Path, echo: bool) {
    *GLOBAL.lock().unwrap_or_else(|e| e.into_inner()) = Some(Log::new(path, 1_000_000, 3, echo));
}

pub fn line(level: &str, msg: &str) {
    let l = format!("{} {} {}", crate::clock::stamp(crate::clock::local()), level, msg);
    match GLOBAL.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        Some(log) => log.write(&l),
        None => eprintln!("{l}"),
    }
}

/// For the crash filter: never waits for the log lock (the crashing thread may be the one holding it).
pub fn error_nowait(msg: &str) {
    let l = format!("{} ERROR {}", crate::clock::stamp(crate::clock::local()), msg);
    match GLOBAL.try_lock() {
        Ok(g) => match g.as_ref() {
            Some(log) => log.write(&l),
            None => eprintln!("{l}"),
        },
        Err(_) => eprintln!("{l}"),
    }
}

pub fn info(msg: &str) {
    line("INFO", msg)
}
pub fn warn(msg: &str) {
    line("WARNING", msg)
}
pub fn error(msg: &str) {
    line("ERROR", msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_keeping_three_backups() {
        let dir = std::env::temp_dir().join(format!("rift-app-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("r.log");
        let log = Log::new(&path, 100, 3, false);
        for i in 0..40 {
            log.write(&format!("line number {i:03} ................"));
        }
        for name in ["r.log", "r.log.1", "r.log.2", "r.log.3"] {
            assert!(dir.join(name).exists(), "{name}");
        }
        assert!(!dir.join("r.log.4").exists());
        // newest lines are in r.log, older ones in the backups
        assert!(fs::read_to_string(&path).unwrap().contains("039"));
        assert!(fs::read_to_string(dir.join("r.log.1")).unwrap().contains("0"));
        let _ = fs::remove_dir_all(&dir);
    }
}
