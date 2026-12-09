//! A small STRICT zip reader (stored + deflate only). Why our own and not tar.exe / the `zip` crate: the update must be rejected
//! as a whole on any unsafe entry BEFORE a byte touches the disk, with caps against zip bombs; miniz_oxide (pure Rust, one tiny
//! dependency) does the inflate and this file does the rest (~200 lines) with no dependency tree and no child process.
use crate::error::{err, Ctx, Error};
use crate::sha256::crc32;
use std::path::Path;

pub const MAX_ENTRIES: usize = 256;
pub const MAX_FILE: u64 = 128 * 1024 * 1024;
pub const MAX_TOTAL: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Entry {
    /// Forward-slash relative path, already validated (see `safe_name`).
    pub name: String,
    pub is_dir: bool,
    method: u16,
    crc: u32,
    csize: u64,
    pub size: u64,
    data_off: usize,
}

fn u16le(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}
fn u32le(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// Reject anything that could land outside the folder or confuse Windows: absolute paths, drive letters / ADS (':'),
/// backslashes, "." / ".." / empty components, hidden-name components (the staging marker is a dotfile), control characters,
/// device names (CON, NUL, COM1 ...), trailing dot/space. A trailing '/' marks a directory entry (returned stripped).
pub fn safe_name(raw: &str) -> Result<(String, bool), Error> {
    let bad = |why: &str| Error(format!("unsafe path in the update zip ({why}): {raw:?}"));
    if raw.is_empty() || raw.len() > 240 {
        return Err(bad("empty or too long"));
    }
    if raw.chars().any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return Err(bad("forbidden character"));
    }
    if raw.starts_with('/') {
        return Err(bad("absolute"));
    }
    let (body, is_dir) = match raw.strip_suffix('/') {
        Some(b) => (b, true),
        None => (raw, false),
    };
    for c in body.split('/') {
        if c.is_empty() || c == "." || c == ".." {
            return Err(bad("empty, . or .. component"));
        }
        if c.starts_with('.') || c.ends_with('.') || c.ends_with(' ') {
            return Err(bad("hidden or trailing dot/space"));
        }
        let stem = c.split('.').next().unwrap_or("").to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
        if reserved {
            return Err(bad("device name"));
        }
    }
    Ok((body.to_string(), is_dir))
}

/// Parse and validate the whole archive (central directory + local headers). Err on the first problem: the update is
/// rejected as a whole. `required` names must exist as files (case-sensitive, exact path).
pub fn validate(zip: &[u8], required: &[&str]) -> Result<Vec<Entry>, Error> {
    let eocd = (0..=zip.len().saturating_sub(22))
        .rev()
        .take(65_557)
        .find(|&i| zip.get(i..i + 4) == Some(&[0x50, 0x4b, 0x05, 0x06]))
        .ok_or_else(|| Error("not a zip (no end-of-directory record)".into()))?;
    let (disk, cd_disk, n_here, n_all, cd_size, cd_off, clen) = (
        u16le(zip, eocd + 4), u16le(zip, eocd + 6), u16le(zip, eocd + 8), u16le(zip, eocd + 10), u32le(zip, eocd + 12), u32le(zip, eocd + 16), u16le(zip, eocd + 20),
    );
    let (Some(disk), Some(cd_disk), Some(n_here), Some(n_all), Some(cd_size), Some(cd_off), Some(clen)) = (disk, cd_disk, n_here, n_all, cd_size, cd_off, clen) else {
        return err("truncated zip");
    };
    if eocd + 22 + clen as usize != zip.len() {
        return err("zip has trailing bytes after its end record");
    }
    if disk != 0 || cd_disk != 0 || n_here != n_all {
        return err("multi-disk zips are not supported");
    }
    if n_all == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_off == 0xFFFF_FFFF {
        return err("zip64 is not supported");
    }
    let (n, cd_size, cd_off) = (n_all as usize, cd_size as usize, cd_off as usize);
    if n > MAX_ENTRIES {
        return err(format!("too many entries ({n})"));
    }
    if cd_off.checked_add(cd_size).map_or(true, |e| e > eocd) {
        return err("central directory out of range");
    }
    let mut out: Vec<Entry> = Vec::with_capacity(n);
    let mut p = cd_off;
    let mut total = 0u64;
    for _ in 0..n {
        if u32le(zip, p) != Some(0x0201_4b50) {
            return err("bad central directory entry");
        }
        let g = |o| u16le(zip, p + o).ok_or_else(|| Error("truncated central directory".into()));
        let g4 = |o| u32le(zip, p + o).ok_or_else(|| Error("truncated central directory".into()));
        let (made_by, flags, method) = (g(4)?, g(8)?, g(10)?);
        let (crc, csize, size) = (g4(16)?, g4(20)?, g4(24)?);
        let (nl, el, cl) = (g(28)? as usize, g(30)? as usize, g(32)? as usize);
        let (eattr, lho) = (g4(38)?, g4(42)?);
        let name_raw = zip.get(p + 46..p + 46 + nl).ok_or_else(|| Error("truncated central directory".into()))?;
        p += 46 + nl + el + cl;
        if p > cd_off + cd_size {
            return err("central directory entry overruns the directory");
        }
        let name = std::str::from_utf8(name_raw).map_err(|_| Error("non-UTF-8 name in the update zip".into()))?;
        let (name, is_dir) = safe_name(name)?;
        if flags & 0x41 != 0 {
            return err(format!("encrypted entry {name:?}"));
        }
        if method != 0 && method != 8 {
            return err(format!("unsupported compression method {method} for {name:?}"));
        }
        if csize == 0xFFFF_FFFF || size == 0xFFFF_FFFF || lho == 0xFFFF_FFFF {
            return err("zip64 is not supported");
        }
        if made_by >> 8 == 3 && (eattr >> 16) & 0o170000 == 0o120000 {
            return err(format!("symlink entry {name:?}"));
        }
        if size as u64 > MAX_FILE {
            return err(format!("{name:?} is too large"));
        }
        total += size as u64;
        if total > MAX_TOTAL {
            return err("the update unpacks to too much data");
        }
        let lho = lho as usize;
        if u32le(zip, lho) != Some(0x0403_4b50) {
            return err(format!("bad local header for {name:?}"));
        }
        let (lnl, lel) = (u16le(zip, lho + 26).unwrap_or(0) as usize, u16le(zip, lho + 28).unwrap_or(0) as usize);
        // the local header must name the same file as the directory (a classic confusion trick otherwise)
        if zip.get(lho + 30..lho + 30 + lnl) != Some(name_raw) {
            return err(format!("local header name differs from the directory for {name:?}"));
        }
        let data_off = lho + 30 + lnl + lel;
        if data_off.checked_add(csize as usize).map_or(true, |e| e > cd_off) {
            return err(format!("data of {name:?} out of range"));
        }
        if method == 0 && csize != size {
            return err(format!("stored entry {name:?} has different sizes"));
        }
        if is_dir && size != 0 {
            return err(format!("directory entry {name:?} has data"));
        }
        if out.iter().any(|e| e.name.eq_ignore_ascii_case(&name)) {
            return err(format!("duplicate entry {name:?}"));
        }
        out.push(Entry { name, is_dir, method, crc, csize: csize as u64, size: size as u64, data_off });
    }
    for r in required {
        if !out.iter().any(|e| !e.is_dir && e.name == *r) {
            return err(format!("the update zip lacks {r}"));
        }
    }
    // a file name must not also be used as a folder of another entry (a/b and a/b/c)
    for e in &out {
        if out.iter().any(|o| o.name.len() > e.name.len() && o.name.starts_with(&e.name) && o.name.as_bytes()[e.name.len()] == b'/' && !e.is_dir) {
            return err(format!("{:?} is both a file and a folder", e.name));
        }
    }
    Ok(out)
}

/// Decompressed and CRC-checked bytes of one entry (inflate is capped at the declared size: no bombs).
pub fn read_entry(zip: &[u8], e: &Entry) -> Result<Vec<u8>, Error> {
    let raw = zip.get(e.data_off..e.data_off + e.csize as usize).ok_or_else(|| Error(format!("data of {:?} out of range", e.name)))?;
    let data = if e.method == 0 {
        raw.to_vec()
    } else {
        miniz_oxide::inflate::decompress_to_vec_with_limit(raw, e.size as usize).map_err(|s| Error(format!("cannot inflate {:?}: {:?}", e.name, s.status)))?
    };
    if data.len() as u64 != e.size {
        return err(format!("{:?} unpacks to {} bytes, directory says {}", e.name, data.len(), e.size));
    }
    if crc32(&data) != e.crc {
        return err(format!("CRC mismatch in {:?}", e.name));
    }
    Ok(data)
}

/// Write every file entry under `dest` (created if missing). Call `validate` first; paths are re-checked here anyway.
/// Returns the relative names written.
pub fn extract(zip: &[u8], entries: &[Entry], dest: &Path) -> Result<Vec<String>, Error> {
    std::fs::create_dir_all(dest).ctx(format!("create {}", dest.display()))?;
    let mut written = vec![];
    for e in entries {
        safe_name(&e.name)?;
        let target = dest.join(e.name.replace('/', std::path::MAIN_SEPARATOR_STR));
        if e.is_dir {
            std::fs::create_dir_all(&target).ctx(format!("create {}", target.display()))?;
            continue;
        }
        let data = read_entry(zip, e)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).ctx(format!("create {}", parent.display()))?;
        }
        std::fs::write(&target, &data).ctx(format!("write {}", target.display()))?;
        written.push(e.name.clone());
    }
    Ok(written)
}

/// Test helper: build a zip (stored or deflated) with arbitrary raw names. Also used by the example fake-release maker.
#[cfg(test)]
pub(crate) mod build {
    use crate::sha256::crc32;
    pub struct Spec<'a> {
        pub name: &'a str,
        pub data: &'a [u8],
        pub deflate: bool,
    }
    pub fn make(files: &[Spec]) -> Vec<u8> {
        let mut out = vec![];
        let mut cd = vec![];
        for f in files {
            let comp = if f.deflate { miniz_oxide::deflate::compress_to_vec(f.data, 6) } else { f.data.to_vec() };
            let method: u16 = if f.deflate { 8 } else { 0 };
            let off = out.len() as u32;
            let crc = crc32(f.data);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0, 0, 0x21, 0]);
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(f.name.len() as u16).to_le_bytes());
            out.extend_from_slice(&[0, 0]);
            out.extend_from_slice(f.name.as_bytes());
            out.extend_from_slice(&comp);
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&[0, 0, 0x21, 0]);
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(f.name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&[0; 12]);
            cd.extend_from_slice(&off.to_le_bytes());
            cd.extend_from_slice(f.name.as_bytes());
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out
    }
    /// The three-file zip a release has (plus README).
    pub fn good(tag: &str) -> Vec<u8> {
        let a = format!("recorder {tag}");
        let b = format!("review {tag}");
        make(&[
            Spec { name: "LICENSE", data: b"MIT", deflate: true },
            Spec { name: "rift-recorder.exe", data: a.as_bytes(), deflate: true },
            Spec { name: "rift-review.exe", data: b.as_bytes(), deflate: false },
            Spec { name: "WebView2Loader.dll", data: &[7u8; 5000], deflate: true },
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::build::*;
    use super::*;

    const REQ: &[&str] = &["rift-recorder.exe", "rift-review.exe", "WebView2Loader.dll"];

    #[test]
    fn good_zip_validates_and_extracts() {
        let z = good("0.3.1");
        let es = validate(&z, REQ).unwrap();
        assert_eq!(es.len(), 4);
        let d = std::env::temp_dir().join(format!("rift-update-zipx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let w = extract(&z, &es, &d).unwrap();
        assert_eq!(w.len(), 4);
        assert_eq!(std::fs::read_to_string(d.join("rift-recorder.exe")).unwrap(), "recorder 0.3.1");
        assert_eq!(std::fs::read(d.join("WebView2Loader.dll")).unwrap(), vec![7u8; 5000]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn path_traversal_and_friends_reject_the_whole_update() {
        for bad in [
            "../evil.exe", "a/../../evil.exe", "/abs.exe", "C:/x.exe", "C:evil", "..\\evil.exe", "a\\b.exe", "./x.exe", "a//b", "x.exe:stream",
            "nul", "COM1.txt", "dir/con.dll", ".verified", "a/.hidden", "trail.", "sp ace ", "ctrl\u{1}x", "",
        ] {
            let z = make(&[
                Spec { name: "rift-recorder.exe", data: b"a", deflate: false },
                Spec { name: "rift-review.exe", data: b"b", deflate: false },
                Spec { name: "WebView2Loader.dll", data: b"c", deflate: false },
                Spec { name: bad, data: b"x", deflate: false },
            ]);
            let e = validate(&z, REQ).expect_err(bad);
            assert!(e.0.contains("unsafe path") || e.0.contains("empty"), "{bad}: {e}");
        }
    }

    #[test]
    fn missing_required_file_rejects() {
        let z = make(&[Spec { name: "rift-recorder.exe", data: b"a", deflate: false }, Spec { name: "rift-review.exe", data: b"b", deflate: false }]);
        assert!(validate(&z, REQ).unwrap_err().0.contains("WebView2Loader.dll"));
        // a required file only as a folder / in a subfolder does not count
        let z = make(&[
            Spec { name: "x/rift-recorder.exe", data: b"a", deflate: false },
            Spec { name: "rift-review.exe", data: b"b", deflate: false },
            Spec { name: "WebView2Loader.dll", data: b"c", deflate: false },
        ]);
        assert!(validate(&z, REQ).unwrap_err().0.contains("rift-recorder.exe"));
    }

    #[test]
    fn corrupt_and_hostile_archives() {
        assert!(validate(b"", REQ).is_err());
        assert!(validate(b"PK\x03\x04 not really", REQ).is_err());
        let z = good("1.0.0");
        assert!(validate(&z[..z.len() - 5], REQ).is_err(), "truncated");
        let mut t = z.clone();
        t.push(0);
        assert!(validate(&t, REQ).is_err(), "trailing byte");
        // flipped data byte: CRC mismatch on extract
        let mut c = z.clone();
        let i = c.windows(12).position(|w| w == b"review 1.0.0").unwrap();
        c[i] ^= 0xff;
        let es = validate(&c, REQ).unwrap();
        let d = std::env::temp_dir().join(format!("rift-update-crc-{}", std::process::id()));
        assert!(extract(&c, &es, &d).unwrap_err().0.contains("CRC"));
        let _ = std::fs::remove_dir_all(&d);
        // duplicate names (case-insensitive)
        let dup = make(&[Spec { name: "a.txt", data: b"1", deflate: false }, Spec { name: "A.TXT", data: b"2", deflate: false }]);
        assert!(validate(&dup, &[]).unwrap_err().0.contains("duplicate"));
        // file and folder with the same name
        let ff = make(&[Spec { name: "a", data: b"1", deflate: false }, Spec { name: "a/b", data: b"2", deflate: false }]);
        assert!(validate(&ff, &[]).is_err());
    }

    #[test]
    fn declared_size_caps_inflate() {
        // a deflate stream that inflates to 5000 bytes but whose directory claims 10: must not be accepted
        let mut z = good("1.0.0");
        let es = validate(&z, REQ).unwrap();
        let dll = es.iter().find(|e| e.name == "WebView2Loader.dll").unwrap().clone();
        // patch the central directory size field of that entry (find by name in the CD, size at -22 bytes before name)
        let pos = z.windows(18).rposition(|w| w == b"WebView2Loader.dll").unwrap();
        z[pos - 46 + 24..pos - 46 + 28].copy_from_slice(&10u32.to_le_bytes());
        let es2 = validate(&z, REQ).unwrap();
        assert!(read_entry(&z, es2.iter().find(|e| e.name == dll.name).unwrap()).is_err());
    }

    #[test]
    fn real_release_zip_if_present() {
        // RR_REAL_ZIP=/path/to/rift-recorder-v0.2.0-windows-x64.zip (a Compress-Archive zip from GitHub); skipped otherwise
        let Ok(p) = std::env::var("RR_REAL_ZIP") else { return };
        let z = std::fs::read(p).unwrap();
        let es = validate(&z, REQ).unwrap();
        for e in &es {
            read_entry(&z, e).unwrap();
        }
        assert_eq!(es.len(), 5);
    }
}
