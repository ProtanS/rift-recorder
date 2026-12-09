//! rift-league (see docs rift-recorder.html#crates)
//!
//! Pure parsing for the League client (LCU), its websocket and the Live Client Data API, plus the start/stop
//! decision state machine that ports recorder.py's record(). No I/O and no clocks: every input carries its time.

pub mod detector;
pub mod fortnite;
pub mod fortnite_tail;
pub mod lcu;
pub mod live;
pub mod lockfile;
pub mod ws;

#[cfg(test)]
mod replay;
