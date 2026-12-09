//! rift-mux: hand-written fragmented-MP4 writer for N tracks, finalisation into a normal progressive MP4
//! (moov before mdat, co64 past 4 GiB) and crash recovery. Pure Rust, no dependencies.
//!
//! File life: `<name>.mp4.part` = ftyp + moov (empty sample tables, mvex) + one moof+mdat per ~1 s fragment, each cut at a
//! video keyframe. `finish()` / `recover()` parse that file back (so both use the same code path) and write
//! `<name>.mp4` = ftyp + moov (full tables) + mdat, then delete the .part.
//!
//! Timestamps: all packets use the track timescale. For B-frame video give dts = decode index * frame duration and
//! pts = display time; the composition offset (pts - dts) is stored as a signed value (trun / ctts version 1), so the
//! first pts is 0 and no edit list is needed.

pub mod annexb;
pub mod clip;
mod boxes;
pub mod demux;
mod finalize;
mod frag;
mod init;

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub use finalize::{fragment_count, recover, recover_cut, recover_with, trim_plausible};

/// mp4a + esds sample entry for an AAC-LC track (use as `AudioConfig::sample_entry`).
pub fn aac_sample_entry(channels: u16, sample_rate: u32, asc: &[u8], bitrate: u32) -> Vec<u8> {
    init::aac_entry(channels, sample_rate, asc, bitrate)
}

#[derive(Clone, Debug)]
pub struct Colr {
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub full_range: bool,
}

#[derive(Clone, Debug)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    /// SPS / PPS NAL units without start code.
    pub sps: Vec<u8>,
    pub pps: Vec<u8>,
    pub colr: Option<Colr>,
}

#[derive(Clone, Debug)]
pub struct AudioConfig {
    /// Complete sample entry box (e.g. `mp4a` with its `esds`), built by the caller.
    pub sample_entry: Vec<u8>,
}

#[derive(Clone, Debug)]
pub enum TrackKind {
    Video(VideoConfig),
    Audio(AudioConfig),
}

#[derive(Clone, Debug)]
pub struct TrackConfig {
    /// Track name (hdlr name): Video, Mix, Game, ...
    pub name: String,
    /// Encoder delay in samples skipped by an edit list (AAC: 1024; its dts must then start at 0), 0 for video.
    pub priming: u32,
    /// Ticks per second for this track's pts/dts/duration (video: 90000).
    pub timescale: u32,
    pub kind: TrackKind,
}

/// One sample. `data` is in file format: AVCC (length-prefixed) for H.264 (see `annexb::to_avcc`), raw frames for AAC.
#[derive(Clone, Debug)]
pub struct Packet {
    pub pts: i64,
    pub dts: i64,
    pub duration: u32,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

pub struct Muxer {
    path: PathBuf,
    file: Option<File>,
    /// End of the last completely written fragment; a failed write is rolled back to here.
    good_end: u64,
    inits: Vec<init::TrackInit>,
    pending: Vec<Vec<Packet>>,
    lead: usize,
    seq: u32,
    since_sync: u32,
    min_frag_ticks: i64,
    pub start_at: Option<f64>,
    pub bytes_written: u64,
}

impl Muxer {
    /// `path` should end in `.mp4.part`; track ids are the slice index + 1.
    pub fn create(path: &Path, tracks: &[TrackConfig]) -> io::Result<Muxer> {
        Self::create_with_meta(path, tracks, "")
    }

    /// Like `create`, with a JSON string stored in moov/udta/rrjs (the recorder keeps the QPC time of tick 0 there).
    pub fn create_with_meta(path: &Path, tracks: &[TrackConfig], meta_json: &str) -> io::Result<Muxer> {
        if tracks.is_empty() {
            return Err(boxes::err("no tracks"));
        }
        let inits = init::inits_from_config(tracks);
        let mut file = File::create(path)?;
        let head = [init::ftyp(false), init::build_moov(&inits, &init::udta_json(meta_json), None)].concat();
        file.write_all(&head)?;
        file.sync_data()?;
        let lead = inits.iter().position(|t| t.video).unwrap_or(0);
        let min_frag_ticks = inits[lead].timescale as i64 / 2;
        Ok(Muxer {
            path: path.to_path_buf(),
            file: Some(file),
            good_end: head.len() as u64,
            pending: vec![Vec::new(); inits.len()],
            inits,
            lead,
            seq: 0,
            since_sync: 0,
            min_frag_ticks,
            start_at: None,
            bytes_written: head.len() as u64,
        })
    }

    /// Queue one sample. Samples of one track must arrive in decode order. Video keyframes start new fragments.
    pub fn write(&mut self, track: usize, p: Packet) -> io::Result<()> {
        if track == self.lead && !self.pending[track].is_empty() {
            let first = &self.pending[track][0];
            let elapsed = p.dts - first.dts;
            let cut = if self.inits[track].video { p.keyframe && elapsed >= self.min_frag_ticks } else { elapsed >= self.inits[track].timescale as i64 };
            if cut {
                self.flush_fragment()?;
            }
        }
        self.pending[track].push(p);
        Ok(())
    }

    fn flush_fragment(&mut self) -> io::Result<()> {
        if self.pending.iter().all(|p| p.is_empty()) {
            return Ok(());
        }
        let file = self.file.as_mut().ok_or_else(|| boxes::err("muxer already finished"))?;
        let buf = frag::build_fragment(self.seq + 1, &self.inits, &self.pending);
        if let Err(e) = file.write_all(&buf).and_then(|_| file.flush()) {
            // short/failed write (disk full ...): cut the file back to the last complete fragment so it stays recoverable
            let _ = file.set_len(self.good_end);
            let _ = file.seek(SeekFrom::Start(self.good_end));
            return Err(e);
        }
        self.seq += 1;
        self.good_end += buf.len() as u64;
        self.bytes_written += buf.len() as u64;
        self.since_sync += 1;
        if self.since_sync >= 5 {
            file.sync_data()?;
            self.since_sync = 0;
        }
        for p in &mut self.pending {
            p.clear();
        }
        Ok(())
    }

    /// Flush the last fragment and write the final progressive MP4 next to the .part; removes the .part.
    pub fn finish(mut self) -> io::Result<PathBuf> {
        self.flush_fragment()?;
        if let Some(f) = self.file.take() {
            f.sync_all()?;
        }
        finalize::finalize_part(&self.path, self.start_at)
    }
}

impl Drop for Muxer {
    /// Dropped without `finish` (error path, panic): write what is pending and sync, leaving a recoverable .part.
    fn drop(&mut self) {
        if self.file.is_some() {
            let _ = self.flush_fragment();
            if let Some(f) = self.file.take() {
                let _ = f.sync_all();
            }
        }
    }
}
