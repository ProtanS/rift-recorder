//! HTTP Range header parsing for /media (one range; open-ended ranges are cut to OPEN_CAP).

/// Open-ended ranges ("bytes=N-") are answered in pieces of at most this many bytes.
pub const OPEN_CAP: u64 = 8 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum RangeResult {
    /// No (usable) Range header: 200 with the whole file (streamed).
    Full,
    /// 206 with bytes start..=end.
    Partial { start: u64, end: u64 },
    /// 416.
    Unsatisfiable,
}

pub fn parse_range(header: Option<&str>, len: u64, open_cap: u64) -> RangeResult {
    let Some(h) = header else { return RangeResult::Full };
    let Some(spec) = h.trim().strip_prefix("bytes=") else { return RangeResult::Full };
    let first = spec.split(',').next().unwrap_or("").trim();
    let Some((a, b)) = first.split_once('-') else { return RangeResult::Full };
    let (a, b) = (a.trim(), b.trim());
    if len == 0 {
        return RangeResult::Full;
    }
    if a.is_empty() {
        // suffix: the last n bytes
        let Ok(n) = b.parse::<u64>() else { return RangeResult::Full };
        if n == 0 {
            return RangeResult::Unsatisfiable;
        }
        return RangeResult::Partial { start: len.saturating_sub(n), end: len - 1 };
    }
    let Ok(start) = a.parse::<u64>() else { return RangeResult::Full };
    if start >= len {
        return RangeResult::Unsatisfiable;
    }
    let end = if b.is_empty() {
        start.saturating_add(open_cap).saturating_sub(1).min(len - 1)
    } else {
        match b.parse::<u64>() {
            Ok(e) if e >= start => e.min(len - 1),
            Ok(_) => return RangeResult::Full, // end before start: invalid, ignored (RFC 9110)
            Err(_) => return RangeResult::Full,
        }
    };
    RangeResult::Partial { start, end }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: u64 = 1000;

    #[test]
    fn closed_open_and_suffix() {
        assert_eq!(parse_range(Some("bytes=0-99"), 5000, C), RangeResult::Partial { start: 0, end: 99 });
        assert_eq!(parse_range(Some("bytes=100-"), 5000, C), RangeResult::Partial { start: 100, end: 1099 });
        assert_eq!(parse_range(Some("bytes=4500-"), 5000, C), RangeResult::Partial { start: 4500, end: 4999 });
        assert_eq!(parse_range(Some("bytes=-200"), 5000, C), RangeResult::Partial { start: 4800, end: 4999 });
        assert_eq!(parse_range(Some("bytes=-9999"), 5000, C), RangeResult::Partial { start: 0, end: 4999 });
    }

    #[test]
    fn end_is_clamped_to_the_file() {
        assert_eq!(parse_range(Some("bytes=10-99999"), 5000, C), RangeResult::Partial { start: 10, end: 4999 });
    }

    #[test]
    fn unsatisfiable_and_ignored() {
        assert_eq!(parse_range(Some("bytes=5000-"), 5000, C), RangeResult::Unsatisfiable);
        assert_eq!(parse_range(Some("bytes=-0"), 5000, C), RangeResult::Unsatisfiable);
        assert_eq!(parse_range(None, 5000, C), RangeResult::Full);
        assert_eq!(parse_range(Some("items=0-5"), 5000, C), RangeResult::Full);
        assert_eq!(parse_range(Some("bytes=9-3"), 5000, C), RangeResult::Full);
        assert_eq!(parse_range(Some("bytes=x-3"), 5000, C), RangeResult::Full);
        assert_eq!(parse_range(Some("bytes=0-5"), 0, C), RangeResult::Full);
    }

    #[test]
    fn multiple_ranges_use_the_first() {
        assert_eq!(parse_range(Some("bytes=0-9, 20-29"), 5000, C), RangeResult::Partial { start: 0, end: 9 });
    }

    #[test]
    fn huge_open_start_does_not_overflow() {
        assert_eq!(parse_range(Some("bytes=18446744073709551615-"), u64::MAX, C), RangeResult::Unsatisfiable);
    }
}
