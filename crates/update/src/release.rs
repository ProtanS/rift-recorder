//! Parsing of GitHub's `releases/latest` JSON and of the `<zip>.sha256` file. Pure: no I/O.
use crate::error::{err, Error};
use crate::version::Version;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// "0.3.1" (tag without the leading v).
    pub version: String,
    /// Release body (markdown), cut to 64 KB.
    pub notes: String,
    pub zip: Asset,
    pub sha: Asset,
    /// <zip>.sig: base64 Ed25519 signature(s), see sign.rs.
    pub sig: Asset,
}

pub const ZIP_PREFIX: &str = "rift-recorder-";
pub const ZIP_SUFFIX: &str = "-windows-x64.zip";
const NOTES_MAX: usize = 64 * 1024;

/// The asset name for a version: rift-recorder-v0.3.1-windows-x64.zip
pub fn zip_name(version: &str) -> String {
    format!("{ZIP_PREFIX}v{version}{ZIP_SUFFIX}")
}

/// Parse a releases/latest document. Ok(None) = a draft or pre-release (never offered). Err = a published release that
/// lacks what we need (bad tag, no zip for that version, no .sha256: we never install without a checksum).
pub fn parse_release(json: &str) -> Result<Option<Release>, Error> {
    let v: Value = serde_json::from_str(json).map_err(|e| Error(format!("release JSON: {e}")))?;
    if v.get("draft").and_then(Value::as_bool).unwrap_or(false) || v.get("prerelease").and_then(Value::as_bool).unwrap_or(false) {
        return Ok(None);
    }
    let tag = v.get("tag_name").and_then(Value::as_str).ok_or_else(|| Error("release JSON: no tag_name".into()))?;
    let ver = Version::parse(tag).ok_or_else(|| Error(format!("release tag {tag:?} is not a version")))?;
    if !ver.is_release() {
        return Ok(None); // v0.3.0-rc.1 published without the pre-release box ticked: still never offered
    }
    let version = format!("{}.{}.{}", ver.major, ver.minor, ver.patch);
    let want = zip_name(&version);
    let assets = v.get("assets").and_then(Value::as_array).ok_or_else(|| Error("release JSON: no assets".into()))?;
    let find = |name: &str| -> Option<Asset> {
        assets.iter().find_map(|a| {
            if a.get("name")?.as_str()? != name {
                return None;
            }
            if let Some(st) = a.get("state").and_then(Value::as_str) {
                if st != "uploaded" {
                    return None;
                }
            }
            Some(Asset { name: name.to_string(), url: a.get("browser_download_url")?.as_str()?.to_string(), size: a.get("size").and_then(Value::as_u64) })
        })
    };
    let zip = find(&want).ok_or_else(|| Error(format!("release {tag}: no asset {want}")))?;
    let sha = find(&format!("{want}.sha256")).ok_or_else(|| Error(format!("release {tag}: no asset {want}.sha256 (never installing without a checksum)")))?;
    let sig = find(&format!("{want}.sig")).ok_or_else(|| Error(format!("release {tag}: no asset {want}.sig (updates must be signed: update refused)")))?;
    let mut notes = v.get("body").and_then(Value::as_str).unwrap_or("").to_string();
    if notes.len() > NOTES_MAX {
        let mut cut = NOTES_MAX;
        while !notes.is_char_boundary(cut) {
            cut -= 1;
        }
        notes.truncate(cut);
    }
    Ok(Some(Release { version, notes, zip, sha, sig }))
}

/// "<64 hex>  <name>" as Get-FileHash / sha256sum write it. Also accepts a bare hash, "*name" (binary marker), CRLF, a BOM,
/// upper-case hex. If a name is present it must be `zip_name`. Returns the lower-case hash.
pub fn parse_sha256_line(text: &str, zip_name: &str) -> Result<String, Error> {
    let text = text.trim_start_matches('\u{feff}');
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).ok_or_else(|| Error("empty .sha256 file".into()))?;
    let mut it = line.split_whitespace();
    let hash = it.next().unwrap();
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return err("the .sha256 file does not start with a 64-digit hex hash");
    }
    if let Some(name) = it.next() {
        let name = name.strip_prefix('*').unwrap_or(name);
        if name != zip_name {
            return err(format!("the .sha256 file is for {name:?}, not {zip_name:?}"));
        }
    }
    if it.next().is_some() {
        return err("the .sha256 file has extra text");
    }
    Ok(hash.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = r#"{"url":"x","tag_name":"v0.3.1","draft":false,"prerelease":false,"body":"What's new\n- auto update",
      "assets":[{"name":"rift-recorder-v0.3.1-windows-x64.zip.sha256","size":104,"state":"uploaded","browser_download_url":"https://github.com/o/r/releases/download/v0.3.1/rift-recorder-v0.3.1-windows-x64.zip.sha256"},
                {"name":"rift-recorder-v0.3.1-windows-x64.zip.sig","size":89,"state":"uploaded","browser_download_url":"https://github.com/o/r/releases/download/v0.3.1/rift-recorder-v0.3.1-windows-x64.zip.sig"},
                {"name":"source.tar.gz","browser_download_url":"https://x/y"},
                {"name":"rift-recorder-v0.3.1-windows-x64.zip","size":1898893,"state":"uploaded","browser_download_url":"https://github.com/o/r/releases/download/v0.3.1/rift-recorder-v0.3.1-windows-x64.zip"}]}"#;

    #[test]
    fn picks_zip_and_sha_by_name_not_position() {
        let r = parse_release(REAL).unwrap().unwrap();
        assert_eq!(r.version, "0.3.1");
        assert_eq!(r.zip.name, "rift-recorder-v0.3.1-windows-x64.zip");
        assert!(r.zip.url.ends_with("/v0.3.1/rift-recorder-v0.3.1-windows-x64.zip"));
        assert_eq!(r.zip.size, Some(1898893));
        assert!(r.sha.url.ends_with(".zip.sha256"));
        assert!(r.sig.url.ends_with(".zip.sig"));
        assert!(r.notes.starts_with("What's new"));
    }

    #[test]
    fn drafts_prereleases_and_prerelease_tags_are_not_offered() {
        assert_eq!(parse_release(&REAL.replace("\"draft\":false", "\"draft\":true")).unwrap(), None);
        assert_eq!(parse_release(&REAL.replace("\"prerelease\":false", "\"prerelease\":true")).unwrap(), None);
        assert_eq!(parse_release(&REAL.replace("\"v0.3.1\"", "\"v0.3.1-rc.1\"")).unwrap(), None);
    }

    #[test]
    fn missing_or_wrong_assets_are_errors() {
        // zip for another version than the tag
        assert!(parse_release(&REAL.replace("\"tag_name\":\"v0.3.1\"", "\"tag_name\":\"v0.4.0\"")).is_err());
        // no sha256 asset
        let no_sha = REAL.replace("rift-recorder-v0.3.1-windows-x64.zip.sha256", "other.txt");
        assert!(parse_release(&no_sha).unwrap_err().0.contains("sha256"));
        // no .sig asset: unsigned releases are refused
        let no_sig = REAL.replace(".zip.sig\"", ".zip.other\"");
        assert!(parse_release(&no_sig).unwrap_err().0.contains(".sig"));
        // asset not fully uploaded
        assert!(parse_release(&REAL.replace("\"uploaded\"", "\"starter\"")).is_err());
        assert!(parse_release("not json").is_err());
        assert!(parse_release("{}").is_err());
        assert!(parse_release(r#"{"tag_name":"latest","assets":[]}"#).is_err());
    }

    #[test]
    fn body_may_be_null_and_is_capped() {
        let r = parse_release(&REAL.replace("\"body\":\"What's new\\n- auto update\"", "\"body\":null")).unwrap().unwrap();
        assert_eq!(r.notes, "");
        let big = REAL.replace("What's new", &"é".repeat(100_000));
        assert!(parse_release(&big).unwrap().unwrap().notes.len() <= NOTES_MAX);
    }

    #[test]
    fn sha_lines() {
        let h = "dadacd76e186167ba366f9a7525bce7ea10d543f74e8b47b56964ca5734a4175";
        let z = "rift-recorder-v0.2.0-windows-x64.zip";
        assert_eq!(parse_sha256_line(&format!("{h}  {z}\r\n"), z).unwrap(), h);
        assert_eq!(parse_sha256_line(&format!("\u{feff}{}  *{z}", h.to_uppercase()), z).unwrap(), h);
        assert_eq!(parse_sha256_line(h, z).unwrap(), h);
        assert!(parse_sha256_line("", z).is_err());
        assert!(parse_sha256_line("abc  x.zip", z).is_err());
        assert!(parse_sha256_line(&format!("{}zz  {z}", &h[..62]), z).is_err());
        assert!(parse_sha256_line(&format!("{h}  other.zip"), z).is_err());
        assert!(parse_sha256_line(&format!("{h}  {z} extra"), z).is_err());
    }
}
