//! fnreplay: read a finished Fortnite `.replay` (Unreal "local file" replay format) and return the
//! eliminations of the local player, WITHOUT decoding the replay data (the expensive part).
//!
//! Only the file meta, the header chunk and the (small, AES-256-ECB encrypted) event chunks are read;
//! replay-data and checkpoint chunks are skipped with a seek.
//!
//! Format knowledge ported from (read, re-implemented in Rust, no code copied):
//!  * FortniteReplayDecompressor, https://github.com/Shiqan/FortniteReplayDecompressor (MIT)
//!  * Unreal Engine LocalFileNetworkReplayStreaming (file layout)
//!  * layout of the 44.00 elimination event verified against real replays (see `elim` module docs).

mod aes;
mod parse;

pub use parse::{account_id_from_log, read_replay, read_replay_bytes, Elim, Error, Kind, ReplayInfo};

#[doc(hidden)]
pub use parse::debug_events;

#[cfg(test)]
mod tests;
