//! rift-mux: hand-written fragmented-MP4 writer for N tracks, finalisation into a normal progressive MP4
//! (moov before mdat, co64 past 4 GiB) and crash recovery. Pure Rust, no dependencies.
//!
//! File life: `<name>.mp4.part` = ftyp + moov (empty sample tables, mvex) + one moof+mdat per ~1 s fragment, each cut at a
//! video keyframe. `finish()` / `recover()` parse that file back (so both use the same code path) and write
//! `<name>.mp4` = ftyp + moov (full tables) + mdat, then delete the .part.
//!
//! Size switch (`Muxer::switch_video`, dynamic quality 1440p -> 1080p -> 1440p inside one recording): the new SPS/PPS and
//! size become a second `avc1` sample entry of the video track. In the .part the entry travels in a private `rrsd` box
//! right before the first fragment that uses it (the moov of a fragmented file cannot grow), the fragment's tfhd carries
//! the sample_description_index; finalising writes every entry into the stsd and the index into the stsc, one chunk
//! per fragment, so no chunk mixes sizes. The first video packet after a switch starts a new fragment and is an IDR.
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

/// SPS + PPS as two length-prefixed NAL units (the sample format of `Packet::data`).
fn ps_prefixed(v: &VideoConfig) -> Vec<u8> {
    let mut d = Vec::new();
    for n in [&v.sps, &v.pps] {
        d.extend_from_slice(&(n.len() as u32).to_be_bytes());
        d.extend_from_slice(n);
    }
    d
}

/// True if a length-prefixed sample carries an SPS before its first slice.
fn has_sps(d: &[u8]) -> bool {
    let mut i = 0;
    while i + 5 <= d.len() {
        let len = u32::from_be_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]) as usize;
        match d[i + 4] & 0x1f {
            7 => return true,
            1 | 5 => return false,
            _ => i += 4 + len,
        }
    }
    false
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
    /// Current sample_description_index of every track (1 until `switch_video`).
    sd: Vec<u32>,
    /// Length-prefixed SPS+PPS of each video sample entry (index = sample_description_index - 1), put in front of every
    /// video IDR that lacks them (see `write`).
    video_ps: Vec<Vec<u8>>,
    /// `switch_video` was called and the first packet of the new size has not arrived yet.
    next_cfg: Option<VideoConfig>,
    /// `rrsd` box for the next fragment (a new sample entry), written in front of it.
    pending_rrsd: Vec<u8>,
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
        let pending_len = inits.len();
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
            sd: vec![1; pending_len],
            video_ps: tracks
                .iter()
                .find_map(|t| match &t.kind {
                    TrackKind::Video(v) => Some(vec![ps_prefixed(v)]),
                    _ => None,
                })
                .unwrap_or_default(),
            next_cfg: None,
            pending_rrsd: Vec::new(),
            start_at: None,
            bytes_written: head.len() as u64,
        })
    }

    /// From now on the video is `cfg` (a new size and SPS/PPS): the next video packet written must be an IDR of the new
    /// stream; it and every later one belong to a new sample entry (a new fragment starts there). Packets already
    /// written stay with the old entry. A `cfg` equal to the current entry changes nothing; one equal to an earlier
    /// entry (back to the first size) reuses that entry, so a recording that flaps keeps two or three entries, not one
    /// per switch.
    pub fn switch_video(&mut self, cfg: &VideoConfig) -> io::Result<()> {
        let v = self.inits.iter().position(|t| t.video).ok_or_else(|| boxes::err("no video track"))?;
        if cfg.sps.len() < 4 || cfg.pps.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "switch_video: empty SPS/PPS"));
        }
        let cur = self.sd[v] as usize - 1;
        if self.inits[v].stsd_entries.get(cur) == Some(&init::avc1_entry(cfg)) {
            self.next_cfg = None;
        } else {
            self.next_cfg = Some(cfg.clone());
        }
        Ok(())
    }

    /// Queue one sample. Samples of one track must arrive in decode order. Video keyframes start new fragments.
    ///
    /// Every video IDR that does not already start with an SPS gets the SPS+PPS of its sample entry in front of it
    /// (about 40 bytes a second), besides the entry's avcC. Reason (dynamic quality): a player that seeks into a
    /// recording with a size switch, or whose demuxer keeps the first entry's decoder configuration, can only start
    /// the right decoder at an IDR when the parameter sets are in the stream (in a first Edge run on the desktop the
    /// new size appeared only when the SPS was in-band; the second entry alone was not followed).
    pub fn write(&mut self, track: usize, mut p: Packet) -> io::Result<()> {
        if self.inits[track].video && self.next_cfg.is_some() {
            if !p.keyframe {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "the first video packet after switch_video must be an IDR"));
            }
            // close the old size's last sample against this one's decode time, write everything pending with the old
            // entry, then open the new entry
            if let Some(last) = self.pending[track].last_mut() {
                let gap = p.dts - last.dts;
                if gap > 0 && gap <= u32::MAX as i64 {
                    last.duration = gap as u32;
                }
            }
            self.flush_fragment()?;
            let cfg = self.next_cfg.take().unwrap();
            let entry = init::avc1_entry(&cfg);
            // going back to a size seen before (1440p -> 1080p -> 1440p) reuses its entry: no new entry, no rrsd
            match self.inits[track].stsd_entries.iter().position(|e| *e == entry) {
                Some(i) => self.sd[track] = i as u32 + 1,
                None => {
                    self.video_ps.push(ps_prefixed(&cfg));
                    self.inits[track].stsd_entries.push(entry.clone());
                    self.sd[track] = self.inits[track].stsd_entries.len() as u32;
                    self.pending_rrsd = init::rrsd(self.inits[track].id, self.sd[track], &entry);
                }
            }
        }
        // Video: a sample lasts until the next one's decode time. The sample tables keep only durations (trun, stts), so a
        // fixed duration would erase a gap in the timestamps (skipped ticks) and squeeze the rest of the video earlier.
        if self.inits[track].video {
            if let Some(last) = self.pending[track].last_mut() {
                let gap = p.dts - last.dts;
                if gap > 0 && gap <= u32::MAX as i64 {
                    last.duration = gap as u32;
                }
            }
        }
        if track == self.lead && !self.pending[track].is_empty() {
            let first = &self.pending[track][0];
            let elapsed = p.dts - first.dts;
            let cut = if self.inits[track].video { p.keyframe && elapsed >= self.min_frag_ticks } else { elapsed >= self.inits[track].timescale as i64 };
            if cut {
                self.flush_fragment()?;
            }
        }
        if self.inits[track].video && p.keyframe && !has_sps(&p.data) {
            if let Some(ps) = self.video_ps.get(self.sd[track] as usize - 1) {
                let mut d = Vec::with_capacity(ps.len() + p.data.len());
                d.extend_from_slice(ps);
                d.extend_from_slice(&p.data);
                p.data = d;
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
        let mut buf = std::mem::take(&mut self.pending_rrsd);
        let keep_rrsd = buf.clone();
        buf.extend(frag::build_fragment(self.seq + 1, &self.inits, &self.pending, &self.sd));
        if let Err(e) = file.write_all(&buf).and_then(|_| file.flush()) {
            // short/failed write (disk full ...): cut the file back to the last complete fragment so it stays recoverable
            let _ = file.set_len(self.good_end);
            let _ = file.seek(SeekFrom::Start(self.good_end));
            self.pending_rrsd = keep_rrsd; // the entry still has to precede the retried fragment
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
