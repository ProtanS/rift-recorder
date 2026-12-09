//! Semver compare for the update decision: only a STRICTLY newer release ever updates; pre-release / dev tags never.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// Dot-separated pre-release identifiers ("rc.1", "dev"); empty = a release.
    pub pre: Vec<String>,
}

fn num(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 9 || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
        return None;
    }
    s.parse().ok()
}

impl Version {
    /// "1.2.3", "v1.2.3", "1.2.3-rc.1", "1.2.3+build" (build metadata ignored). None for anything else.
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
        let s = s.split('+').next()?;
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut it = core.split('.');
        let (major, minor, patch) = (num(it.next()?)?, num(it.next()?)?, num(it.next()?)?);
        if it.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => vec![],
            Some(p) => {
                let ids: Vec<String> = p.split('.').map(str::to_string).collect();
                if ids.iter().any(|i| i.is_empty() || !i.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
                    return None;
                }
                ids
            }
        };
        Some(Version { major, minor, patch, pre })
    }

    pub fn is_release(&self) -> bool {
        self.pre.is_empty()
    }
}

/// True only if `candidate` is a RELEASE whose major.minor.patch is strictly higher than `current`'s. A candidate with a
/// pre-release tag never wins, whatever its number. A running dev/pre-release build with the same or a higher number is left
/// alone (contract: "a dev build with a higher or equal version is left alone"), so the pre-release part of `current` is
/// ignored. An unparsable tag on either side = false (never update on a guess).
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (Version::parse(candidate), Version::parse(current)) {
        (Some(c), Some(cur)) => c.is_release() && (c.major, c.minor, c.patch) > (cur.major, cur.minor, cur.patch),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strictly_newer_only() {
        assert!(is_newer("v0.3.0", "0.2.0"));
        assert!(is_newer("0.2.1", "0.2.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(is_newer("0.10.0", "0.9.0"), "numeric, not lexical");
        assert!(!is_newer("0.2.0", "0.2.0"), "same version = nothing");
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"), "never downgrade");
        assert!(!is_newer("0.2.0", "0.3.0-dev"), "older than a dev build with a higher number");
    }

    #[test]
    fn prerelease_never_beats_a_release() {
        assert!(!is_newer("0.3.0-rc.1", "0.2.0"), "a pre-release tag is never installed");
        assert!(!is_newer("1.0.0-beta", "0.2.0"));
        assert!(!is_newer("0.2.1-dev", "0.2.0"));
    }

    #[test]
    fn dev_build_with_equal_or_higher_number_is_left_alone() {
        assert!(!is_newer("0.3.0", "0.3.0-dev"), "equal number");
        assert!(!is_newer("0.2.9", "0.3.0-dev"), "higher number");
        assert!(is_newer("0.3.1", "0.3.0-dev"));
    }

    #[test]
    fn parse_forms() {
        assert_eq!(Version::parse("v1.2.3+meta").unwrap().patch, 3);
        assert_eq!(Version::parse("1.2.3-rc.1").unwrap().pre, vec!["rc", "1"]);
        for bad in ["", "1", "1.2", "1.2.3.4", "a.b.c", "1.2.x", "01.2.3", "1.2.3-", "1.2.3-a..b", "1.2.3-\u{e9}", "9999999999.0.0"] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
        assert!(!is_newer("garbage", "0.2.0") && !is_newer("0.3.0", "garbage"));
    }
}
