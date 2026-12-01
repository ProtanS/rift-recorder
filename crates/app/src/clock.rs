//! Local wall-clock time without a time crate: GetLocalTime on Windows, UTC elsewhere (tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tm {
    pub y: i32,
    pub mo: u32,
    pub d: u32,
    pub h: u32,
    pub mi: u32,
    pub s: u32,
    pub ms: u32,
}

#[cfg(windows)]
pub fn local() -> Tm {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    Tm { y: t.wYear as i32, mo: t.wMonth as u32, d: t.wDay as u32, h: t.wHour as u32, mi: t.wMinute as u32, s: t.wSecond as u32, ms: t.wMilliseconds as u32 }
}

#[cfg(not(windows))]
pub fn local() -> Tm {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    from_unix(d.as_secs() as i64, d.subsec_millis())
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
pub fn from_unix(secs: i64, ms: u32) -> Tm {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = (yoe + era * 400) as i32 + if mo <= 2 { 1 } else { 0 };
    Tm { y, mo, d, h: (rem / 3600) as u32, mi: (rem % 3600 / 60) as u32, s: (rem % 60) as u32, ms }
}

/// "2026-11-30 14:05:01,123" (recorder.py's log format)
pub fn stamp(t: Tm) -> String {
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02},{:03}", t.y, t.mo, t.d, t.h, t.mi, t.s, t.ms)
}

/// "2026-11-30 14-05" (recorder.py `started`)
pub fn started_text(t: Tm) -> String {
    format!("{:04}-{:02}-{:02} {:02}-{:02}", t.y, t.mo, t.d, t.h, t.mi)
}

pub fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_to_civil() {
        assert_eq!(from_unix(0, 0), Tm { y: 1970, mo: 1, d: 1, h: 0, mi: 0, s: 0, ms: 0 });
        // 2026-11-30 14:05:01 UTC
        assert_eq!(stamp(from_unix(1_796_047_501, 7)), "2026-11-30 14:05:01,007");
        assert_eq!(started_text(from_unix(1_796_047_501, 0)), "2026-11-30 14-05");
        assert_eq!(from_unix(951_782_400, 0).mo, 2, "2000-02-29 exists");
    }
}
