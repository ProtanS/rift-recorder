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
}
