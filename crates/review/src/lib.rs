//! rift-review: the League recording review window's local server and data logic (docs: rift-recorder.html).
//! Everything here is plain std + serde and tested on Linux; the window (wry/tao) and WinHTTP live behind cfg(windows).
pub mod app;
pub mod lcu;
pub mod library;
pub mod notes;
pub mod range;
pub mod server;
pub mod summary;
pub mod tracks;
pub mod util;
pub mod window;
#[cfg(windows)]
pub mod winhttp;
