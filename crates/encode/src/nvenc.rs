//! NVENC session over a D3D11 device: BGRA (ARGB) textures in, H.264 Annex-B access units out. Sync mode, no CPU readback
//! of pixels. See research 0b-nvenc.md §8 for the call order.
use crate::ffi::*;
use crate::{CodecConfig, EncTimes, EncodedPacket, Preset};
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use std::ffi::c_void;
use std::ptr::null_mut;
use windows::core::{Interface, PCSTR, PCWSTR};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub type Res<T> = Result<T, String>;

pub trait Encoder {
    /// Submit one frame. Returns the packets that became ready (B-frame delay: possibly none, possibly several).
    fn encode(&mut self, tex: &ID3D11Texture2D, pts: i64) -> Res<Vec<EncodedPacket>>;
    /// End of stream: drain everything still inside the encoder.
    fn flush(&mut self) -> Res<Vec<EncodedPacket>>;
    fn codec_config(&self) -> &CodecConfig;
}

#[derive(Clone, Debug)]
pub struct EncoderSettings {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// 90 kHz ticks per frame (1500 for 60 fps); used for dts
    pub frame_ticks: i64,
    pub target_quality: u8,
    pub max_bitrate: u32,
    pub gop: u32,
    pub b_frames: u32,
    /// the largest frame the session can be reconfigured to (nvEncInitializeEncoder maxEncodeWidth/Height); the capture size
    pub max_width: u32,
    pub max_height: u32,
    /// the preset the session starts with (P5 = the recorder's normal)
    pub preset: Preset,
}
impl EncoderSettings {
    pub fn recorder(width: u32, height: u32) -> Self {
        Self::with(width, height, 60, 22, 12, 1)
    }

    /// The settings-file values (video.fps, video.cq, video.maxMbps, video.keyframeSeconds); `recorder` is the defaults.
    pub fn with(width: u32, height: u32, fps: u32, cq: u8, max_mbps: u32, keyframe_seconds: u32) -> Self {
        let fps = fps.max(1);
        EncoderSettings { width, height, fps, frame_ticks: 90_000 / fps as i64, target_quality: cq, max_bitrate: max_mbps * 1_000_000, gop: fps * keyframe_seconds, b_frames: 2, max_width: width, max_height: height, preset: Preset::P5 }
    }
}

/// Input textures / bitstream buffers. With the output thread, a slot stays busy until its picture is locked and unmapped.
const POOL: usize = 8;

struct Slot {
    tex: ID3D11Texture2D,
    reg: Ptr,
}
/// The input textures of one encode size: POOL registered BGRA textures. Slot i of every pool pairs with bitstream buffer i, so
/// the free list and the output thread do not care which pool a slot belongs to. The pool of the size the session encodes
/// now is `pools[active]`; the others stay registered (a recording that flaps between two sizes creates each pool once).
struct Pool {
    w: u32,
    h: u32,
    slots: Vec<Slot>,
}
struct Pending {
    slot: usize,
    mapped: Ptr,
    /// input timestamp of this submission (submission order = display order)
    pts: i64,
}
/// What the output thread gets: handle values as usize so the message is Send.
struct Work {
    slot: usize,
    mapped: usize,
    pts: i64,
}

/// Output thread: nvEncLockBitstream blocks until the hardware has the picture (about 25 ms for a B-frame group at 1440p), so
/// it runs here and never on the tick thread. It touches no D3D11 context, so it cannot hold the multithread lock.
struct Worker {
    tx: Option<Sender<Work>>,
    out_rx: Receiver<Res<EncodedPacket>>,
    free_tx: Sender<usize>,
    free_rx: Receiver<usize>,
    handle: Option<JoinHandle<()>>,
}

pub struct NvEnc {
    fl: Box<FunctionList>,
    enc: Ptr,
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    /// `s.width/height` = the size the session encodes now (changed by `reconfigure`); max_width/height = the capture size
    s: EncoderSettings,
    pools: Vec<Pool>,
    active: usize,
    outs: Vec<Ptr>,
    /// Submitted, not yet confirmed ready by an NV_ENC_SUCCESS (B-frame delay).
    queue: VecDeque<Pending>,
    worker: Option<Worker>,
    submitted: u64,
    received: u64,
    /// the current sequence configuration (`codec_config`)
    cfg: CodecConfig,
    /// every sequence configuration so far, indexed by `EncodedPacket::config_gen`; the last is `cfg`
    configs: Vec<CodecConfig>,
    /// generation of the packets the output thread is delivering now (bumped by a reconfigure that changes the size)
    gen: u32,
    /// the newest generation whose first IDR was checked against its configuration (see `stamp`)
    verified_gen: u32,
    /// lines for the recorder's log (what `reconfigure` / `stamp` found worth saying); `take_notes` empties it
    notes: Vec<String>,
    /// the preset and frame rate the session is configured for now (`reconfigure` changes them)
    preset: Preset,
    cur_fps: u32,
    /// packets drained out of the encoder by `reconfigure` (it flushes B-frame delay first): returned by the next `encode`
    pending_out: Vec<EncodedPacket>,
    /// where the wall time of the last `encode` call went
    pub last: EncTimes,
    /// What the driver accepted for averageBitRate (0 = let CQ drive it).
    pub average_bitrate_used: u32,
    pub nvenc_version: (u32, u32),
}

type FnOpenEx = unsafe extern "system" fn(*mut OpenSessionExParams, *mut Ptr) -> i32;
type FnPresetEx = unsafe extern "system" fn(Ptr, Guid, Guid, u32, *mut PresetConfig) -> i32;
type FnInit = unsafe extern "system" fn(Ptr, *mut InitializeParams) -> i32;
type FnCreateBs = unsafe extern "system" fn(Ptr, *mut CreateBitstreamBuffer) -> i32;
type FnDestroyBs = unsafe extern "system" fn(Ptr, Ptr) -> i32;
type FnEncode = unsafe extern "system" fn(Ptr, *mut PicParams) -> i32;
type FnLock = unsafe extern "system" fn(Ptr, *mut LockBitstream) -> i32;
type FnUnlock = unsafe extern "system" fn(Ptr, Ptr) -> i32;
type FnSeq = unsafe extern "system" fn(Ptr, *mut SequenceParamPayload) -> i32;
type FnMap = unsafe extern "system" fn(Ptr, *mut MapInputResource) -> i32;
type FnUnmap = unsafe extern "system" fn(Ptr, Ptr) -> i32;
type FnReconf = unsafe extern "system" fn(Ptr, *mut ReconfigureParams) -> i32;
type FnDestroy = unsafe extern "system" fn(Ptr) -> i32;
type FnRegister = unsafe extern "system" fn(Ptr, *mut RegisterResource) -> i32;
type FnUnregister = unsafe extern "system" fn(Ptr, Ptr) -> i32;
type FnLastErr = unsafe extern "system" fn(Ptr) -> *const std::ffi::c_char;

fn bit(flags: &mut u32, b: u32, on: bool) {
    if on {
        *flags |= 1 << b;
    } else {
        *flags &= !(1 << b);
    }
}

impl NvEnc {
    fn f<T: Copy>(&self, idx: usize) -> T {
        debug_assert_eq!(std::mem::size_of::<T>(), 8);
        // SAFETY: slot `idx` of the function list holds a function pointer of exactly this signature (header order).
        unsafe { std::mem::transmute_copy(&self.fl.fns[idx]) }
    }

    fn last_error(&self) -> String {
        unsafe {
            let p = (self.f::<FnLastErr>(slot::GET_LAST_ERROR_STRING))(self.enc);
            if p.is_null() {
                String::new()
            } else {
                std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    fn chk(&self, what: &str, st: i32) -> Res<()> {
        if st == NV_ENC_SUCCESS {
            Ok(())
        } else {
            Err(format!("{what}: NVENC status {st} {}", self.last_error()))
        }
    }

    pub fn new(dev: &ID3D11Device, s: EncoderSettings) -> Res<NvEnc> {
        let n = layout::check().map_err(|e| format!("NVENC FFI layout check failed: {e}"))?;
        let _ = n;
        // load the driver DLL (installed with the display driver)
        let name: Vec<u16> = "nvEncodeAPI64.dll\0".encode_utf16().collect();
        let lib = unsafe { LoadLibraryW(PCWSTR(name.as_ptr())) }.map_err(|e| format!("LoadLibrary nvEncodeAPI64.dll: {e}"))?;
        let get = |n: &[u8]| unsafe { GetProcAddress(lib, PCSTR(n.as_ptr())) };
        let get_max = get(b"NvEncodeAPIGetMaxSupportedVersion\0").ok_or("NvEncodeAPIGetMaxSupportedVersion not found")?;
        let create = get(b"NvEncodeAPICreateInstance\0").ok_or("NvEncodeAPICreateInstance not found")?;
        let mut ver = 0u32;
        let st = unsafe { std::mem::transmute::<_, unsafe extern "system" fn(*mut u32) -> i32>(get_max)(&mut ver) };
        if st != 0 {
            return Err(format!("NvEncodeAPIGetMaxSupportedVersion: {st}"));
        }
        let (maj, min) = (ver >> 4, ver & 0xF);
        if (maj, min) < (NVENCAPI_MAJOR, NVENCAPI_MINOR) {
            return Err(format!("driver supports NVENC API {maj}.{min}, need {NVENCAPI_MAJOR}.{NVENCAPI_MINOR}"));
        }
        let mut fl = zeroed::<FunctionList>();
        fl.version = FUNCTION_LIST_VER;
        let st = unsafe { std::mem::transmute::<_, unsafe extern "system" fn(*mut FunctionList) -> i32>(create)(&mut *fl) };
        if st != 0 {
            return Err(format!("NvEncodeAPICreateInstance: status {st}"));
        }
        let dctx = unsafe { dev.GetImmediateContext() }.map_err(|e| format!("GetImmediateContext: {e}"))?;

        let mut me = NvEnc {
            fl,
            enc: null_mut(),
            dev: dev.clone(),
            ctx: dctx,
            s: s.clone(),
            pools: Vec::new(),
            active: 0,
            outs: Vec::new(),
            queue: VecDeque::new(),
            worker: None,
            submitted: 0,
            received: 0,
            cfg: CodecConfig { width: s.width, height: s.height, sps: Vec::new(), pps: Vec::new() },
            configs: Vec::new(),
            gen: 0,
            verified_gen: 0,
            notes: Vec::new(),
            preset: s.preset,
            cur_fps: s.fps,
            pending_out: Vec::new(),
            last: EncTimes::default(),
            average_bitrate_used: 0,
            nvenc_version: (maj, min),
        };
        // session + init; if the driver rejects averageBitRate = 0 with VBR+CQ, retry on a fresh session with 9 Mbps
        let mut last_err = String::new();
        let mut ok = false;
        for avg in [0u32, 9_000_000.min(me.s.max_bitrate)] {
            match me.open_and_init(dev, avg) {
                Ok(()) => {
                    me.average_bitrate_used = avg;
                    ok = true;
                    break;
                }
                Err(e) => {
                    last_err = format!("averageBitRate {avg}: {e}");
                    me.destroy_session();
                }
            }
        }
        if !ok {
            return Err(last_err);
        }
        me.create_buffers(dev)?;
        me.read_sequence_params()?;
        me.configs.push(me.cfg.clone());
        me.start_worker();
        Ok(me)
    }

    fn open_and_init(&mut self, dev: &ID3D11Device, avg_bitrate: u32) -> Res<()> {
        let mut op = zeroed::<OpenSessionExParams>();
        op.version = OPEN_SESSION_EX_VER;
        op.device_type = DEVICE_TYPE_DIRECTX;
        op.device = dev.as_raw();
        op.api_version = NVENCAPI_VERSION;
        let mut enc: Ptr = null_mut();
        let st = unsafe { (self.f::<FnOpenEx>(slot::OPEN_ENCODE_SESSION_EX))(&mut *op, &mut enc) };
        if st != 0 {
            return Err(format!("nvEncOpenEncodeSessionEx: status {st}"));
        }
        self.enc = enc;

        let mut pc = self.make_config(self.preset, avg_bitrate, self.s.fps)?;
        let mut ip = zeroed::<InitializeParams>();
        self.fill_init(&mut ip, self.preset, self.s.fps, (self.s.width, self.s.height), &mut pc.preset_cfg);
        let st = unsafe { (self.f::<FnInit>(slot::INITIALIZE_ENCODER))(self.enc, &mut *ip) };
        self.chk("nvEncInitializeEncoder", st)
    }

    /// Seconds between keyframes (video.keyframeSeconds), recovered from the settings' gop.
    fn keyframe_seconds(&self) -> u32 {
        (self.s.gop / self.s.fps.max(1)).max(1)
    }

    /// The encoder config for `preset`: the driver's preset values with what the design fixes laid over them (the same for
    /// the first init and for every reconfigure, so a preset change changes the preset and nothing else).
    fn make_config(&self, preset: Preset, avg_bitrate: u32, fps: u32) -> Res<Box<PresetConfig>> {
        let mut pc = zeroed::<PresetConfig>();
        pc.version = PRESET_CONFIG_VER;
        pc.preset_cfg.version = CONFIG_VER;
        let st = unsafe {
            (self.f::<FnPresetEx>(slot::GET_ENCODE_PRESET_CONFIG_EX))(self.enc, CODEC_H264_GUID, preset.guid(), TUNING_HIGH_QUALITY, &mut *pc)
        };
        self.chk("nvEncGetEncodePresetConfigEx", st)?;
        let gop = fps * self.keyframe_seconds();
        let cfg = &mut pc.preset_cfg; // start from the preset, override what the design fixes
        cfg.version = CONFIG_VER;
        cfg.profile_guid = PROFILE_H264_HIGH_GUID;
        cfg.gop_length = gop;
        cfg.frame_interval_p = self.s.b_frames as i32 + 1;
        cfg.frame_field_mode = FRAME_FIELD_MODE_FRAME;
        let rc = &mut cfg.rc_params;
        rc.rate_control_mode = RC_VBR;
        rc.target_quality = self.s.target_quality;
        rc.target_quality_lsb = 0;
        // The session always tells the driver the capture frame rate (frameRateNum feeds the SPS timing info, and the
        // muxer's avc1 entry has one SPS), so at a lower real rate (the dynamic framerate step) the bitrate cap is scaled
        // up by the same factor: per-frame budget = cap / assumed fps, so this keeps the real cap at video.maxMbps.
        let k = (self.s.fps.max(1) / fps.max(1)).max(1);
        rc.max_bit_rate = self.s.max_bitrate.saturating_mul(k);
        rc.average_bit_rate = avg_bitrate.saturating_mul(k);
        rc.vbv_buffer_size = self.s.max_bitrate.saturating_mul(k);
        rc.multi_pass = MULTI_PASS_DISABLED;
        bit(&mut rc.flags, RC_BIT_ENABLE_AQ, false);
        bit(&mut rc.flags, RC_BIT_ENABLE_TEMPORAL_AQ, false);
        bit(&mut rc.flags, RC_BIT_ENABLE_LOOKAHEAD, false);
        let h = &mut cfg.codec.h264;
        h.idr_period = gop;
        bit(&mut h.flags, H264_BIT_REPEAT_SPSPPS, true);
        // BT.601 / SMPTE 170M, limited range, signalled in the VUI
        h.vui.video_signal_type_present_flag = 1;
        h.vui.video_format = 5; // unspecified
        h.vui.video_full_range_flag = 0;
        h.vui.colour_description_present_flag = 1;
        h.vui.colour_primaries = 6;
        h.vui.transfer_characteristics = 6;
        h.vui.colour_matrix = 6;
        Ok(pc)
    }

    /// NV_ENC_INITIALIZE_PARAMS for `preset` / `fps` (used by init and as the body of a reconfigure).
    fn fill_init(&self, ip: &mut InitializeParams, preset: Preset, fps: u32, size: (u32, u32), cfg: *mut Config) {
        ip.version = INITIALIZE_PARAMS_VER;
        ip.encode_guid = CODEC_H264_GUID;
        ip.preset_guid = preset.guid();
        ip.encode_width = size.0;
        ip.encode_height = size.1;
        ip.dar_width = size.0;
        ip.dar_height = size.1;
        let _ = fps; // the GOP length and the bitrate cap follow `fps` (make_config); the SPS timing info stays at the capture rate
        ip.frame_rate_num = self.s.fps;
        ip.frame_rate_den = 1;
        ip.enable_encode_async = 0;
        ip.enable_ptd = 1;
        ip.encode_config = cfg;
        ip.max_encode_width = self.s.max_width;
        ip.max_encode_height = self.s.max_height;
        ip.tuning_info = TUNING_HIGH_QUALITY;
    }

    /// Change preset, frame rate and/or coded size of the running session with nvEncReconfigureEncoder, starting a new IDR.
    /// The B-frame pipeline is drained first (EOS), so every picture submitted before the change is output under the old
    /// settings and the next picture begins a clean GOP; the drained packets come back from the next `encode`.
    /// `size`: the new coded size, at most the capture size the session was created for (maxEncodeWidth/Height), even, and
    /// BGRA textures of exactly that size must be passed to `encode` from the next call on (`size()` says what the session
    /// expects; the input pool of that size is created on first use, or ahead of time with `prepare_size`). A size change
    /// changes the SPS/PPS: the new configuration gets the next generation number (`EncodedPacket::config_gen`, `config_of`),
    /// and the muxer must `switch_video` before it writes the first packet of that generation (an IDR).
    /// `fps_hint` = the real frame rate from now on: sets the GOP length (keyframeSeconds * fps) and scales the bitrate cap; the
    /// driver keeps being told the capture rate, because frameRateNum is in the SPS timing info (that change failed on 610.88).
    /// For a preset / frame-rate change the SPS/PPS must stay the same: if they differ afterwards the change is reverted and Err
    /// is returned (the muxer's avc1 entry has one SPS). Err leaves the session usable on its old settings unless the drain
    /// itself failed.
    pub fn reconfigure(&mut self, preset: Option<Preset>, size: Option<(u32, u32)>, fps_hint: Option<u32>) -> Res<()> {
        let old_size = (self.s.width, self.s.height);
        let new_size = size.unwrap_or(old_size);
        let resize = new_size != old_size;
        if resize {
            let (w, h) = new_size;
            if w < 64 || h < 64 || w & 1 != 0 || h & 1 != 0 || w > self.s.max_width || h > self.s.max_height {
                return Err(format!("reconfigure to {w}x{h}: not an even size from 64 up to the session's {}x{}", self.s.max_width, self.s.max_height));
            }
        }
        let (old_preset, old_fps) = (self.preset, self.cur_fps);
        let (new_preset, new_fps) = (preset.unwrap_or(old_preset), fps_hint.unwrap_or(old_fps).max(1));
        // the input pool of the new size first: a failure here leaves the session untouched
        let new_pool = if resize { self.ensure_pool(new_size.0, new_size.1)? } else { self.active };
        self.drain()?;
        self.reconf_inner(new_preset, new_fps, new_size)?;
        let (sps, pps) = match self.sequence_params() {
            Ok(v) => v,
            Err(e) => {
                let _ = self.reconf_inner(old_preset, old_fps, old_size);
                return Err(e);
            }
        };
        if resize {
            // the driver's SPS for the new size; `stamp` re-checks it against the first IDR's in-band copy
            self.active = new_pool;
            self.gen += 1;
            self.cfg = CodecConfig { width: new_size.0, height: new_size.1, sps, pps };
            self.configs.push(self.cfg.clone());
        } else if sps != self.cfg.sps || pps != self.cfg.pps {
            let why = format!("SPS/PPS changed after reconfigure to {} / {new_fps} fps", new_preset.name());
            let _ = self.reconf_inner(old_preset, old_fps, old_size);
            return Err(why);
        }
        Ok(())
    }

    /// The size the session encodes now: `encode` wants textures of exactly this size.
    pub fn size(&self) -> (u32, u32) {
        (self.s.width, self.s.height)
    }

    /// The sequence configuration of packets with this `config_gen` (None for a generation that does not exist).
    pub fn config_of(&self, gen: u32) -> Option<&CodecConfig> {
        self.configs.get(gen as usize)
    }

    /// Lines worth logging that `reconfigure` / the packet stamping produced since the last call.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    /// Create and register the input pool of this size ahead of time (so the first `reconfigure` to it does not allocate
    /// while the recorder is overloaded). Costs POOL BGRA textures: 8 x 8.3 MB at 1080p, 8 x 14.7 MB at 1440p. Idempotent.
    pub fn prepare_size(&mut self, w: u32, h: u32) -> Res<()> {
        self.ensure_pool(w, h).map(|_| ())
    }

    fn ensure_pool(&mut self, w: u32, h: u32) -> Res<usize> {
        if let Some(i) = self.pools.iter().position(|p| (p.w, p.h) == (w, h)) {
            return Ok(i);
        }
        let dev = self.dev.clone();
        let pool = self.create_pool(&dev, w, h)?;
        self.pools.push(pool);
        Ok(self.pools.len() - 1)
    }

    fn reconf_inner(&mut self, preset: Preset, fps: u32, size: (u32, u32)) -> Res<()> {
        let mut pc = self.make_config(preset, self.average_bitrate_used, fps)?;
        let mut rp = zeroed::<ReconfigureParams>();
        rp.version = RECONFIGURE_PARAMS_VER;
        self.fill_init(&mut rp.re_init, preset, fps, size, &mut pc.preset_cfg);
        // resetEncoder (rate-control state) + forceIDR: the next picture is an IDR under the new settings
        bit(&mut rp.flags, RECONF_BIT_RESET_ENCODER, true);
        bit(&mut rp.flags, RECONF_BIT_FORCE_IDR, true);
        let st = unsafe { (self.f::<FnReconf>(slot::RECONFIGURE_ENCODER))(self.enc, &mut *rp) };
        self.chk(&format!("nvEncReconfigureEncoder({} {fps} fps {}x{})", preset.name(), size.0, size.1), st)?;
        self.preset = preset;
        self.cur_fps = fps;
        self.s.width = size.0;
        self.s.height = size.1;
        Ok(())
    }

    /// Tag a packet that left the output thread with the configuration generation it belongs to. Everything the thread
    /// delivers before a reconfigure is drained (`drain`) before `gen` changes, so the current `gen` is right for whatever
    /// arrives now. The first IDR of a generation also carries SPS/PPS in-band (repeatSPSPPS): they are compared with what
    /// nvEncGetSequenceParams gave after the reconfigure, and the in-band ones win if they differ (they are what a decoder
    /// will really see).
    fn stamp(&mut self, mut p: EncodedPacket) -> EncodedPacket {
        p.config_gen = self.gen;
        if p.keyframe && self.gen > self.verified_gen {
            self.verified_gen = self.gen;
            let (sps, pps) = rift_mux::annexb::param_sets(&p.annexb);
            if let (Some(s0), Some(p0)) = (sps.first(), pps.first()) {
                let last = self.gen as usize + 1 == self.configs.len();
                if let Some(c) = self.configs.get_mut(self.gen as usize) {
                    if *s0 != c.sps || *p0 != c.pps {
                        self.notes.push(format!("nvenc: the first IDR of generation {} carries a different SPS/PPS than nvEncGetSequenceParams gave; using the in-band ones", self.gen));
                        c.sps = s0.clone();
                        c.pps = p0.clone();
                        if last {
                            self.cfg = c.clone();
                        }
                    }
                }
            }
        }
        p
    }

    /// End-of-stream the encoder and collect everything it still holds into `pending_out`; the session stays usable.
    fn drain(&mut self) -> Res<()> {
        if self.submitted == self.received && self.queue.is_empty() {
            return Ok(());
        }
        let mut pp = zeroed::<PicParams>();
        pp.version = PIC_PARAMS_VER;
        pp.encode_pic_flags = PIC_FLAG_EOS;
        let st = unsafe { (self.f::<FnEncode>(slot::ENCODE_PICTURE))(self.enc, &mut *pp) };
        self.chk("nvEncEncodePicture(EOS)", st)?;
        self.release_queue()?;
        while self.received < self.submitted {
            let r = self.worker.as_ref().ok_or("no worker")?.out_rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "drain: output thread did not deliver".to_string())?;
            self.received += 1;
            let p = self.stamp(r?);
            self.pending_out.push(p);
        }
        Ok(())
    }

    /// The first pool (the capture size) and the bitstream buffers (one per slot, shared by every pool).
    fn create_buffers(&mut self, dev: &ID3D11Device) -> Res<()> {
        for _ in 0..POOL {
            let mut cb = zeroed::<CreateBitstreamBuffer>();
            cb.version = CREATE_BITSTREAM_BUFFER_VER;
            cb.size = 4 << 20; // not used by recent drivers but harmless
            cb.memory_heap = MEMORY_HEAP_AUTOSELECT;
            let st = unsafe { (self.f::<FnCreateBs>(slot::CREATE_BITSTREAM_BUFFER))(self.enc, &mut *cb) };
            self.chk("nvEncCreateBitstreamBuffer", st)?;
            self.outs.push(cb.bitstream_buffer);
        }
        let pool = self.create_pool(dev, self.s.width, self.s.height)?;
        self.pools.push(pool);
        self.active = 0;
        Ok(())
    }

    /// POOL BGRA textures of this size, registered with the session.
    fn create_pool(&mut self, dev: &ID3D11Device, w: u32, h: u32) -> Res<Pool> {
        let mut slots = Vec::with_capacity(POOL);
        for _ in 0..POOL {
            let d = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut t: Option<ID3D11Texture2D> = None;
            unsafe { dev.CreateTexture2D(&d, None, Some(&mut t)) }.map_err(|e| format!("CreateTexture2D(pool {w}x{h}): {e}"))?;
            let tex = t.ok_or("CreateTexture2D(pool): none")?;
            let mut rr = zeroed::<RegisterResource>();
            rr.version = REGISTER_RESOURCE_VER;
            rr.resource_type = INPUT_RESOURCE_TYPE_DIRECTX;
            rr.width = w;
            rr.height = h;
            rr.pitch = 0;
            rr.sub_resource_index = 0;
            rr.resource_to_register = tex.as_raw();
            rr.buffer_format = BUFFER_FORMAT_ARGB;
            rr.buffer_usage = BUFFER_USAGE_INPUT_IMAGE;
            let st = unsafe { (self.f::<FnRegister>(slot::REGISTER_RESOURCE))(self.enc, &mut *rr) };
            if let Err(e) = self.chk("nvEncRegisterResource", st) {
                // do not leak the ones registered so far
                for s in slots.drain(..) {
                    let s: Slot = s;
                    unsafe { (self.f::<FnUnregister>(slot::UNREGISTER_RESOURCE))(self.enc, s.reg) };
                }
                return Err(e);
            }
            slots.push(Slot { tex, reg: rr.registered_resource });
        }
        Ok(Pool { w, h, slots })
    }

    fn read_sequence_params(&mut self) -> Res<()> {
        let (sps, pps) = self.sequence_params()?;
        self.cfg.sps = sps;
        self.cfg.pps = pps;
        Ok(())
    }

    fn sequence_params(&mut self) -> Res<(Vec<u8>, Vec<u8>)> {
        let mut buf = vec![0u8; 1024];
        let mut got = 0u32;
        let mut sp = zeroed::<SequenceParamPayload>();
        sp.version = SEQUENCE_PARAM_PAYLOAD_VER;
        sp.in_buffer_size = buf.len() as u32;
        sp.sps_pps_buffer = buf.as_mut_ptr() as *mut c_void;
        sp.out_sps_pps_payload_size = &mut got;
        let st = unsafe { (self.f::<FnSeq>(slot::GET_SEQUENCE_PARAMS))(self.enc, &mut *sp) };
        self.chk("nvEncGetSequenceParams", st)?;
        let blob = &buf[..got as usize];
        let (sps, pps) = rift_mux::annexb::param_sets(blob);
        if sps.is_empty() || pps.is_empty() {
            return Err(format!("nvEncGetSequenceParams: no SPS/PPS found in {got} bytes: {:02x?}", &blob[..blob.len().min(32)]));
        }
        Ok((sps[0].clone(), pps[0].clone()))
    }

    fn destroy_session(&mut self) {
        if self.enc.is_null() {
            return;
        }
        unsafe {
            for p in std::mem::take(&mut self.queue) {
                let _ = (self.f::<FnUnmap>(slot::UNMAP_INPUT_RESOURCE))(self.enc, p.mapped);
            }
            for pool in std::mem::take(&mut self.pools) {
                for s in pool.slots {
                    let _ = (self.f::<FnUnregister>(slot::UNREGISTER_RESOURCE))(self.enc, s.reg);
                }
            }
            for o in std::mem::take(&mut self.outs) {
                let _ = (self.f::<FnDestroyBs>(slot::DESTROY_BITSTREAM_BUFFER))(self.enc, o);
            }
            let _ = (self.f::<FnDestroy>(slot::DESTROY_ENCODER))(self.enc);
        }
        self.enc = null_mut();
    }

    fn start_worker(&mut self) {
        let (tx, rx) = channel::<Work>();
        let (out_tx, out_rx) = channel::<Res<EncodedPacket>>();
        let (free_tx, free_rx) = channel::<usize>();
        for i in 0..POOL {
            let _ = free_tx.send(i);
        }
        let fns = self.fl.fns;
        let enc = self.enc as usize;
        let outs: Vec<usize> = self.outs.iter().map(|p| *p as usize).collect();
        let ftx = free_tx.clone();
        let handle = std::thread::Builder::new()
            .name("nvenc-output".into())
            .spawn(move || {
                let call = |idx: usize| fns[idx];
                // SAFETY (all transmutes): slot idx of the function list holds a pointer of exactly this signature.
                let lock: FnLock = unsafe { std::mem::transmute(call(slot::LOCK_BITSTREAM)) };
                let unlock: FnUnlock = unsafe { std::mem::transmute(call(slot::UNLOCK_BITSTREAM)) };
                let unmap: FnUnmap = unsafe { std::mem::transmute(call(slot::UNMAP_INPUT_RESOURCE)) };
                for w in rx {
                    let encp = enc as Ptr;
                    let res: Res<EncodedPacket> = (|| unsafe {
                        let mut lb = zeroed::<LockBitstream>();
                        lb.version = LOCK_BITSTREAM_VER;
                        lb.output_bitstream = outs[w.slot] as Ptr;
                        let st = lock(encp, &mut *lb); // doNotWait = 0: blocks until the hardware is done
                        if st != NV_ENC_SUCCESS {
                            return Err(format!("nvEncLockBitstream: NVENC status {st}"));
                        }
                        let data = std::slice::from_raw_parts(lb.bitstream_buffer_ptr as *const u8, lb.bitstream_size_in_bytes as usize).to_vec();
                        let (pts, key) = (lb.output_timestamp as i64, lb.picture_type == PIC_TYPE_IDR);
                        let st = unlock(encp, outs[w.slot] as Ptr);
                        if st != NV_ENC_SUCCESS {
                            return Err(format!("nvEncUnlockBitstream: NVENC status {st}"));
                        }
                        // dts of the n-th coded picture = the input time of the n-th submission. With a gapless input this is
                        // n * frame duration (as before); when the tick loop skips ticks (encoder behind, 2026-12-09: Discord
                        // Go Live sharing NVENC) the gap shows in dts too, so pts - dts stays within the B-frame delay instead
                        // of growing by every skipped tick (it reached 384 s and the review player froze).
                        let p = EncodedPacket { pts, dts: w.pts, keyframe: key, annexb: data, config_gen: 0 }; // stamped by NvEnc
                        Ok(p)
                    })();
                    // unmap on every path, then give the slot back
                    let um = unsafe { unmap(encp, w.mapped as Ptr) };
                    let res = match (res, um) {
                        (Ok(p), NV_ENC_SUCCESS) => Ok(p),
                        (Ok(_), st) => Err(format!("nvEncUnmapInputResource: NVENC status {st}")),
                        (Err(e), _) => Err(e),
                    };
                    let _ = ftx.send(w.slot);
                    if out_tx.send(res).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn nvenc-output");
        self.worker = Some(Worker { tx: Some(tx), out_rx, free_tx, free_rx, handle: Some(handle) });
    }

    /// Hand every picture the encoder has confirmed to the output thread.
    fn release_queue(&mut self) -> Res<()> {
        let w = self.worker.as_ref().ok_or("no worker")?;
        while let Some(p) = self.queue.pop_front() {
            w.tx.as_ref().ok_or("worker stopped")?.send(Work { slot: p.slot, mapped: p.mapped as usize, pts: p.pts }).map_err(|_| "output thread gone")?;
        }
        Ok(())
    }

    fn collect(&mut self, out: &mut Vec<EncodedPacket>) -> Res<()> {
        let w = self.worker.as_ref().ok_or("no worker")?;
        let ready: Vec<Res<EncodedPacket>> = w.out_rx.try_iter().collect();
        for r in ready {
            self.received += 1;
            let p = self.stamp(r?);
            out.push(p);
        }
        Ok(())
    }
}

impl Encoder for NvEnc {
    fn encode(&mut self, tex: &ID3D11Texture2D, pts: i64) -> Res<Vec<EncodedPacket>> {
        let t_start = Instant::now();
        let si = self
            .worker
            .as_ref()
            .ok_or("no worker")?
            .free_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "NVENC input pool exhausted for 5 s (encoder not producing output)".to_string())?;
        let t_slot = Instant::now();
        {
            // a texture of another size than the session's would be a CopyResource of mismatched sizes (undefined)
            let mut d = D3D11_TEXTURE2D_DESC::default();
            unsafe { tex.GetDesc(&mut d) };
            if (d.Width, d.Height) != (self.s.width, self.s.height) {
                let _ = self.worker.as_ref().map(|w| w.free_tx.send(si));
                return Err(format!("encode: texture is {}x{}, the session encodes {}x{}", d.Width, d.Height, self.s.width, self.s.height));
            }
        }
        unsafe { self.ctx.CopyResource(&self.pools[self.active].slots[si].tex, tex) };
        let t_copy = Instant::now();
        let mut mr = zeroed::<MapInputResource>();
        mr.version = MAP_INPUT_RESOURCE_VER;
        mr.registered_resource = self.pools[self.active].slots[si].reg;
        let st = unsafe { (self.f::<FnMap>(slot::MAP_INPUT_RESOURCE))(self.enc, &mut *mr) };
        let t_map = Instant::now();
        if st != NV_ENC_SUCCESS {
            let _ = self.worker.as_ref().map(|w| w.free_tx.send(si));
            return self.chk("nvEncMapInputResource", st).map(|_| Vec::new());
        }
        let mut pp = zeroed::<PicParams>();
        pp.version = PIC_PARAMS_VER;
        pp.input_width = self.s.width;
        pp.input_height = self.s.height;
        pp.input_pitch = self.s.width;
        pp.input_timestamp = pts as u64;
        pp.input_buffer = mr.mapped_resource;
        pp.output_bitstream = self.outs[si];
        pp.buffer_fmt = BUFFER_FORMAT_ARGB;
        pp.picture_struct = PIC_STRUCT_FRAME;
        let st = unsafe { (self.f::<FnEncode>(slot::ENCODE_PICTURE))(self.enc, &mut *pp) };
        let t_enc = Instant::now();
        let ms = |a: Instant, b: Instant| b.duration_since(a).as_secs_f64() * 1000.0;
        self.last = EncTimes { wait: ms(t_start, t_slot), copy: ms(t_slot, t_copy), map: ms(t_copy, t_map), encode: ms(t_map, t_enc) };
        let mut out = std::mem::take(&mut self.pending_out);
        match st {
            NV_ENC_SUCCESS | NV_ENC_ERR_NEED_MORE_INPUT => {
                self.queue.push_back(Pending { slot: si, mapped: mr.mapped_resource, pts });
                self.submitted += 1;
                if st == NV_ENC_SUCCESS {
                    self.release_queue()?;
                }
            }
            _ => {
                // the picture was not accepted: unmap it here and free the slot
                unsafe { (self.f::<FnUnmap>(slot::UNMAP_INPUT_RESOURCE))(self.enc, mr.mapped_resource) };
                let _ = self.worker.as_ref().map(|w| w.free_tx.send(si));
                return Err(format!("nvEncEncodePicture: NVENC status {st} {}", self.last_error()));
            }
        }
        self.collect(&mut out)?;
        Ok(out)
    }

    fn flush(&mut self) -> Res<Vec<EncodedPacket>> {
        let mut pp = zeroed::<PicParams>();
        pp.version = PIC_PARAMS_VER;
        pp.encode_pic_flags = PIC_FLAG_EOS;
        let st = unsafe { (self.f::<FnEncode>(slot::ENCODE_PICTURE))(self.enc, &mut *pp) };
        self.chk("nvEncEncodePicture(EOS)", st)?;
        self.release_queue()?;
        let mut out = std::mem::take(&mut self.pending_out);
        while self.received < self.submitted {
            let r = self.worker.as_ref().ok_or("no worker")?.out_rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "flush: output thread did not deliver".to_string())?;
            self.received += 1;
            let p = self.stamp(r?);
            out.push(p);
        }
        Ok(out)
    }

    fn codec_config(&self) -> &CodecConfig {
        &self.cfg
    }
}

impl Drop for NvEnc {
    fn drop(&mut self) {
        if let Some(mut w) = self.worker.take() {
            w.tx = None; // ends the output thread after it finished what it was given
            if let Some(h) = w.handle.take() {
                let _ = h.join();
            }
        }
        self.destroy_session();
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn recorder_is_the_default_settings() {
        let r = EncoderSettings::recorder(2560, 1440);
        assert_eq!((r.fps, r.frame_ticks, r.target_quality, r.max_bitrate, r.gop, r.b_frames), (60, 1500, 22, 12_000_000, 60, 2));
        let s = EncoderSettings::with(1920, 1080, 30, 18, 20, 2);
        assert_eq!((s.fps, s.frame_ticks, s.target_quality, s.max_bitrate, s.gop), (30, 3000, 18, 20_000_000, 60));
    }
}
