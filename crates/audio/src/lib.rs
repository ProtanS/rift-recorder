//! rift-audio (see docs rift-recorder.html#crates): per-app WASAPI process loopback + mic, one shared 48 kHz timeline,
//! a mix, and AAC-LC through the Windows Media Foundation encoder. Pure logic (timeline, mixer, ADTS) is platform-free
//! and unit-tested on Linux; the Windows parts are under `#[cfg(windows)]`.
pub mod adts;
pub mod mix;
pub mod timeline;

#[cfg(windows)]
mod capture;
#[cfg(windows)]
pub mod encoder;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod finder;
#[cfg(windows)]
pub mod qpc;

#[cfg(windows)]
pub use engine::AudioCapture;
pub use timeline::TimelineStats;

pub const SAMPLE_RATE: u32 = 48_000;
/// The League voice chat source: its name is the track label (the muxer capitalises the first letter; the tree also holds
/// the League client, so "Voice + client"), the exe that plays
/// it (vivoxsdk.dll is loaded by RiotClientServices.exe), and its track number.
pub const VOICE_NAME: &str = "Voice + client";
pub const VOICE_EXE: &str = "RiotClientServices.exe";
pub const VOICE_TRACK: u8 = 5;
pub const CHANNELS: u16 = 2;
/// Samples per AAC frame.
pub const AAC_FRAME: i64 = 1024;
/// AAC bitrate per track (bits/s): 160 kbps is one of the four rates the Microsoft encoder accepts.
pub const BITRATE: u32 = 160_000;

/// One raw AAC frame (no ADTS) for one track.
#[derive(Clone, Debug)]
pub struct AacPacket {
    pub track: u8,
    /// Presentation time in 48 kHz samples from `start_qpc`. Already shifted by the encoder delay
    /// (`AudioTrackConfig::priming`), so the first packets are slightly negative: a decoder's output position
    /// k*1024 of packet k plays at pts k*1024 - priming. Mux with an edit list / clamp, or drop pts < 0 content.
    pub pts: i64,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct AudioTrackConfig {
    pub track: u8,
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    /// AudioSpecificConfig for the esds box (2 bytes for AAC-LC).
    pub asc: Vec<u8>,
    pub bitrate: u32,
    /// Encoder delay in samples that `pts` already compensates (see AacPacket::pts).
    pub priming: u32,
}

#[derive(Clone, Debug)]
pub enum SourceKind {
    /// Process loopback of an app (process tree). The app is found by exe name (audio sessions on every active
    /// render device, every ~5 s); `window_class` adds a 1 s FindWindowW check (League: RiotWindowClass);
    /// `window_scan` adds a top-level window enumeration (finds an app with no audio session yet, e.g. Discord).
    /// `process_scan` adds a lookup of any running process of that exe (Toolhelp snapshot, already taken every ~5 s while
    /// a slot is unattached): for an app that has neither a window nor a session until it makes a sound (the Riot Client,
    /// which plays League voice chat).
    App { exe: String, window_class: Option<String>, window_scan: bool, process_scan: bool },
    /// The default capture endpoint (eCapture, eConsole).
    Mic,
    /// Process loopback of this very process (debug, for the probe's tone).
    SelfLoopback,
}

#[derive(Clone, Debug)]
pub struct SourceConfig {
    pub name: String,
    pub kind: SourceKind,
    /// Own AAC track number, or None (the mic is only in the Mix).
    pub track: Option<u8>,
    pub in_mix: bool,
}

#[derive(Clone, Debug)]
pub struct AudioConfig {
    /// QPC (100 ns units, as GetBuffer reports it and `qpc::now_100ns()` returns) of the instant that is audio PTS 0.
    pub start_qpc: u64,
    pub sources: Vec<SourceConfig>,
}

impl AudioConfig {
    /// Tracks: 1 Mix (game + Spotify + Discord + mic), 2 Game, 3 Spotify, 4 Discord, 5 League voice.
    pub fn standard(start_qpc: u64) -> Self {
        Self::standard_with(start_qpc, "Spotify.exe", "Discord.exe", true)
    }

    /// `standard` with the settings-file values (audio.spotifyExe, audio.discordExe, audio.micInMix).
    pub fn standard_with(start_qpc: u64, spotify_exe: &str, discord_exe: &str, mic_in_mix: bool) -> Self {
        let app = |name: &str, exe: &str, track: u8, class: Option<&str>, scan: bool| SourceConfig {
            name: name.into(),
            kind: SourceKind::App { exe: exe.into(), window_class: class.map(|c| c.into()), window_scan: scan, process_scan: false },
            track: Some(track),
            in_mix: true,
        };
        AudioConfig {
            start_qpc,
            sources: vec![
                app("game", "League of Legends.exe", 2, Some("RiotWindowClass"), false),
                app("spotify", spotify_exe, 3, None, true),
                app("discord", discord_exe, 4, None, true),
                SourceConfig { name: "mic".into(), kind: SourceKind::Mic, track: None, in_mix: mic_in_mix },
                // League voice chat (party + team voice) is played by the Riot Client's Vivox engine, not the game:
                // docs rift-recorder.html#voice. Found by process name (it has no window and no session before voice starts).
                SourceConfig {
                    name: VOICE_NAME.into(),
                    kind: SourceKind::App { exe: VOICE_EXE.into(), window_class: None, window_scan: false, process_scan: true },
                    track: Some(VOICE_TRACK),
                    // its own track only: a process-tree loopback of the Riot Client carried the game only intermittently in the
                    // first real game (2026-12-03), so it stays out of the Mix until a voice test shows what it holds
                    in_mix: false,
                },
            ],
        }
    }
}

impl AudioConfig {
    /// Fortnite: tracks 1 Mix, 2 Game (FortniteClient-Win64-Shipping.exe, found by process name: its party voice is
    /// in-process so it lands here), 3 Spotify, 4 Discord. No track 5.
    pub fn fortnite_with(start_qpc: u64, spotify_exe: &str, discord_exe: &str, mic_in_mix: bool) -> Self {
        let app = |name: &str, exe: &str, track: u8, scan: bool, process: bool| SourceConfig {
            name: name.into(),
            kind: SourceKind::App { exe: exe.into(), window_class: None, window_scan: scan, process_scan: process },
            track: Some(track),
            in_mix: true,
        };
        AudioConfig {
            start_qpc,
            sources: vec![
                app("game", FORTNITE_EXE, 2, false, true),
                app("spotify", spotify_exe, 3, true, false),
                app("discord", discord_exe, 4, true, false),
                SourceConfig { name: "mic".into(), kind: SourceKind::Mic, track: None, in_mix: mic_in_mix },
            ],
        }
    }
}

/// The Fortnite game process (the launcher and EAC have other names).
pub const FORTNITE_EXE: &str = "FortniteClient-Win64-Shipping.exe";

#[derive(Clone, Debug, Default)]
pub struct TrackStats {
    pub track: u8,
    pub name: String,
    pub aac_packets: u64,
    /// PCM frames fed to the encoder.
    pub pcm_frames: u64,
    pub sum_sq: f64,
    pub peak: f32,
}

#[derive(Clone, Debug, Default)]
pub struct SourceStats {
    pub name: String,
    pub track: Option<u8>,
    pub attached: bool,
    pub pid: u32,
    /// Parent process of `pid` when the source is an app (0 if unknown).
    pub parent_pid: u32,
    pub exe: String,
    /// Times the source attached (app appeared / mic opened).
    pub attach_count: u32,
    /// Friendly name of the capture device (mic) or "process loopback".
    pub device: String,
    pub last_error: String,
    /// Raw capture packets received from WASAPI.
    pub capture_packets: u64,
    /// Mean delivery lag (QPC at read - packet end stamp) over the first and the latest 200 packets, ms.
    pub lag_first_ms: f64,
    pub lag_last_ms: f64,
    pub timeline: TimelineStats,
    /// Frames the mixer took from this source, and their level.
    pub frames: u64,
    pub sum_sq: f64,
    pub peak: f32,
}

#[derive(Clone, Debug, Default)]
pub struct AudioStats {
    pub tracks: Vec<TrackStats>,
    pub sources: Vec<SourceStats>,
    /// Finder cost: number of session/window scans, their total and worst time in microseconds.
    pub scans: u64,
    pub scan_us_total: u64,
    pub scan_us_max: u64,
    /// Packets still queued when `stop` was called (the channel is consumed by stop): write these too.
    pub tail: Vec<AacPacket>,
    /// Encoder delay measured/used, samples.
    pub priming: u32,
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn standard_is_the_default_audio_settings() {
        let d = AudioConfig::standard(5);
        assert_eq!(format!("{:?}", d.sources), format!("{:?}", AudioConfig::standard_with(5, "Spotify.exe", "Discord.exe", true).sources));
        let c = AudioConfig::standard_with(5, "Spotify.exe", "Vesktop.exe", false);
        assert!(matches!(&c.sources[1].kind, SourceKind::App { exe, .. } if exe == "Spotify.exe"));
        assert!(matches!(&c.sources[2].kind, SourceKind::App { exe, .. } if exe == "Vesktop.exe"));
        assert!(!c.sources[3].in_mix && d.sources[3].in_mix);
        // League voice: own track 5, NOT in the Mix, found by process name
        let v = &d.sources[4];
        assert_eq!((v.name.as_str(), v.track, v.in_mix), ("Voice + client", Some(5), false));
        assert!(matches!(&v.kind, SourceKind::App { exe, window_class: None, process_scan: true, .. } if exe == "RiotClientServices.exe"));
        // every track number is used once, and track 1 (the mix) is not one of them
        let mut t: Vec<u8> = d.sources.iter().filter_map(|s| s.track).collect();
        t.sort_unstable();
        assert_eq!(t, vec![2, 3, 4, 5]);
    }

    #[test]
    fn fortnite_has_tracks_2_3_4_and_no_voice_track() {
        let f = AudioConfig::fortnite_with(5, "Spotify.exe", "Discord.exe", true);
        let mut t: Vec<u8> = f.sources.iter().filter_map(|s| s.track).collect();
        t.sort_unstable();
        assert_eq!(t, vec![2, 3, 4]);
        assert!(matches!(&f.sources[0].kind, SourceKind::App { exe, window_class: None, process_scan: true, .. } if exe == "FortniteClient-Win64-Shipping.exe"));
        assert!(f.sources.iter().all(|s| s.name != VOICE_NAME));
        assert!(f.sources[3].in_mix, "mic only in the mix");
        // League's own list is untouched
        assert_eq!(AudioConfig::standard(5).sources.len(), 5);
    }
}
