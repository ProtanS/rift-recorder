//! window.json: size, position and maximised flag remembered between runs.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub maximized: bool,
}

pub const DEFAULT_W: u32 = 1600;
pub const DEFAULT_H: u32 = 960;
pub const MIN_W: u32 = 1280;
pub const MIN_H: u32 = 760;

impl WindowState {
    /// Parses window.json; None if missing/corrupt or the saved size is below the minimum or absurd (minimised: -32000).
    pub fn parse(text: &str) -> Option<WindowState> {
        let s: WindowState = serde_json::from_str(text).ok()?;
        let sane = s.w >= MIN_W && s.h >= MIN_H && s.w <= 20_000 && s.h <= 20_000 && s.x > -20_000 && s.y > -20_000 && s.x < 20_000 && s.y < 20_000;
        sane.then_some(s)
    }

    /// The restored ("normal") rect must be smaller than the monitor work area `(x, y, w, h)`. A saved one that is as big as the
    /// work area in either dimension (a maximised size saved as "normal", 2026-12-03) or sticks out of it is replaced by 80 % of
    /// the work area, centred; `maximized` is kept.
    pub fn clamp_to_work(self, work: (i32, i32, u32, u32)) -> WindowState {
        let (wx, wy, ww, wh) = work;
        let too_big = self.w >= ww || self.h >= wh;
        let out = self.x < wx - 16 || self.y < wy - 16 || self.x as i64 + self.w as i64 > wx as i64 + ww as i64 + 16 || self.y as i64 + self.h as i64 > wy as i64 + wh as i64 + 16;
        if !(too_big || out) {
            return self;
        }
        let (w, h) = (((ww as f64 * 0.8) as u32).max(MIN_W).min(ww), ((wh as f64 * 0.8) as u32).max(MIN_H).min(wh));
        WindowState { x: wx + ((ww - w) / 2) as i32, y: wy + ((wh - h) / 2) as i32, w, h, maximized: self.maximized }
    }

    pub fn to_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_sanity() {
        let s = WindowState { x: 10, y: 20, w: 1700, h: 900, maximized: true };
        assert_eq!(WindowState::parse(&s.to_text()), Some(s));
        assert_eq!(WindowState::parse("{}"), None);
        assert_eq!(WindowState::parse(&WindowState { x: -32000, y: -32000, w: 160, h: 28, maximized: false }.to_text()), None);
        assert_eq!(WindowState::parse(&WindowState { x: 0, y: 0, w: 1000, h: 900, maximized: false }.to_text()), None);
    }

    #[test]
    fn maximised_size_saved_as_normal_is_replaced() {
        let work = (0, 0, 2560, 1392);
        // the real window.json: -8,-8 2560x1392 maximised
        let c = WindowState { x: -8, y: -8, w: 2560, h: 1392, maximized: true }.clamp_to_work(work);
        assert_eq!((c.w, c.h, c.x, c.y, c.maximized), (2048, 1113, 256, 139, true));
        // a normal rect inside the work area is untouched
        let ok = WindowState { x: 300, y: 200, w: 1400, h: 850, maximized: false };
        assert_eq!(ok.clamp_to_work(work), ok);
        // off-screen goes back to the default
        let off = WindowState { x: 2400, y: 200, w: 1400, h: 850, maximized: false }.clamp_to_work(work);
        assert!(off.x + off.w as i32 <= 2560);
    }
}
