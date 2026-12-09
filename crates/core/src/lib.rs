//! rift-core: config, naming, folders and caps, sidecar, post-game queue (ported from recorder.py). Docs: rift-recorder.html#crates
pub mod config;
pub mod naming;
pub mod postgame;
pub mod queue;
pub mod retention;
pub mod settings;
pub mod sidecar;
pub mod status;
pub mod switch;

/// Writes JSON the way recorder.py does on Windows: json.dumps(indent=1) (ensure_ascii, so non-ASCII is \uXXXX),
/// then text-mode write_text, so every line break is CRLF and there is no trailing newline.
pub fn json_file_text<T: serde::Serialize>(value: &T) -> serde_json::Result<String> {
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    value.serialize(&mut ser)?;
    let text = String::from_utf8(buf).expect("serde_json writes UTF-8");
    let mut out = String::with_capacity(text.len() + 64);
    for ch in text.chars() {
        match ch {
            '\n' => out.push_str("\r\n"),
            c if (c as u32) < 0x80 => out.push(c),
            c => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units).iter() {
                    out.push_str(&format!("\\u{:04x}", unit));
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, UNIX_EPOCH};

    /// A fresh directory under std::env::temp_dir(), removed on drop. Only ever deletes its own folder.
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("rift-core-test-{}-{}", std::process::id(), name));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Creates `path` (and its parents) with `size` bytes and modification time `mtime` (seconds since the epoch).
    pub fn file_at(path: &Path, size: usize, mtime: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; size]).unwrap();
        let f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::from_secs(mtime)).unwrap();
    }
}
