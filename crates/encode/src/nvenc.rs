//! NVENC session over a D3D11 device: BGRA (ARGB) textures in, H.264 Annex-B access units out. Sync mode, no CPU readback
//! of pixels. See research 0b-nvenc.md §8 for the call order.
use crate::ffi::*;
use crate::{CodecConfig, EncodedPacket};
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;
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
}
impl EncoderSettings {
    pub fn recorder(width: u32, height: u32) -> Self {
        Self::with(width, height, 60, 22, 12, 1)
    }

    /// The settings-file values (video.fps, video.cq, video.maxMbps, video.keyframeSeconds); `recorder` is the defaults.
    pub fn with(width: u32, height: u32, fps: u32, cq: u8, max_mbps: u32, keyframe_seconds: u32) -> Self {
        let fps = fps.max(1);
        EncoderSettings { width, height, fps, frame_ticks: 90_000 / fps as i64, target_quality: cq, max_bitrate: max_mbps * 1_000_000, gop: fps * keyframe_seconds, b_frames: 2 }
    }
}

/// Input textures / bitstream buffers. With the output thread, a slot stays busy until its picture is locked and unmapped.
const POOL: usize = 8;

struct Slot {
    tex: ID3D11Texture2D,
    reg: Ptr,
}
struct Pending {
    slot: usize,
    mapped: Ptr,
}
/// What the output thread gets: handle values as usize so the message is Send.
struct Work {
    slot: usize,
    mapped: usize,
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
    ctx: ID3D11DeviceContext,
    s: EncoderSettings,
    slots: Vec<Slot>,
    outs: Vec<Ptr>,
    /// Submitted, not yet confirmed ready by an NV_ENC_SUCCESS (B-frame delay).
    queue: VecDeque<Pending>,
    worker: Option<Worker>,
    submitted: u64,
    received: u64,
    cfg: CodecConfig,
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
            ctx: dctx,
            s: s.clone(),
            slots: Vec::new(),
            outs: Vec::new(),
            queue: VecDeque::new(),
            worker: None,
            submitted: 0,
            received: 0,
            cfg: CodecConfig { width: s.width, height: s.height, sps: Vec::new(), pps: Vec::new() },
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

        let mut pc = zeroed::<PresetConfig>();
        pc.version = PRESET_CONFIG_VER;
        pc.preset_cfg.version = CONFIG_VER;
        let st = unsafe {
            (self.f::<FnPresetEx>(slot::GET_ENCODE_PRESET_CONFIG_EX))(self.enc, CODEC_H264_GUID, PRESET_P5_GUID, TUNING_HIGH_QUALITY, &mut *pc)
        };
        self.chk("nvEncGetEncodePresetConfigEx", st)?;
        let mut cfg = pc.preset_cfg; // start from the preset, override what the design fixes
        cfg.version = CONFIG_VER;
        cfg.profile_guid = PROFILE_H264_HIGH_GUID;
        cfg.gop_length = self.s.gop;
        cfg.frame_interval_p = self.s.b_frames as i32 + 1;
        cfg.frame_field_mode = FRAME_FIELD_MODE_FRAME;
        let rc = &mut cfg.rc_params;
        rc.rate_control_mode = RC_VBR;
        rc.target_quality = self.s.target_quality;
        rc.target_quality_lsb = 0;
        rc.max_bit_rate = self.s.max_bitrate;
        rc.average_bit_rate = avg_bitrate;
        rc.vbv_buffer_size = self.s.max_bitrate;
        rc.multi_pass = MULTI_PASS_DISABLED;
        bit(&mut rc.flags, RC_BIT_ENABLE_AQ, false);
        bit(&mut rc.flags, RC_BIT_ENABLE_TEMPORAL_AQ, false);
        bit(&mut rc.flags, RC_BIT_ENABLE_LOOKAHEAD, false);
        let h = &mut cfg.codec.h264;
        h.idr_period = self.s.gop;
        bit(&mut h.flags, H264_BIT_REPEAT_SPSPPS, true);
        // BT.601 / SMPTE 170M, limited range, signalled in the VUI
        h.vui.video_signal_type_present_flag = 1;
        h.vui.video_format = 5; // unspecified
        h.vui.video_full_range_flag = 0;
        h.vui.colour_description_present_flag = 1;
        h.vui.colour_primaries = 6;
        h.vui.transfer_characteristics = 6;
        h.vui.colour_matrix = 6;

        let mut ip = zeroed::<InitializeParams>();
        ip.version = INITIALIZE_PARAMS_VER;
        ip.encode_guid = CODEC_H264_GUID;
        ip.preset_guid = PRESET_P5_GUID;
        ip.encode_width = self.s.width;
        ip.encode_height = self.s.height;
        ip.dar_width = self.s.width;
        ip.dar_height = self.s.height;
        ip.frame_rate_num = self.s.fps;
        ip.frame_rate_den = 1;
        ip.enable_encode_async = 0;
        ip.enable_ptd = 1;
        ip.encode_config = &mut cfg;
        ip.tuning_info = TUNING_HIGH_QUALITY;
        let st = unsafe { (self.f::<FnInit>(slot::INITIALIZE_ENCODER))(self.enc, &mut *ip) };
        self.chk("nvEncInitializeEncoder", st)
    }

    fn create_buffers(&mut self, dev: &ID3D11Device) -> Res<()> {
        for _ in 0..POOL {
            let d = D3D11_TEXTURE2D_DESC {
                Width: self.s.width,
                Height: self.s.height,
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
            unsafe { dev.CreateTexture2D(&d, None, Some(&mut t)) }.map_err(|e| format!("CreateTexture2D(pool): {e}"))?;
            let tex = t.ok_or("CreateTexture2D(pool): none")?;
            let mut rr = zeroed::<RegisterResource>();
            rr.version = REGISTER_RESOURCE_VER;
            rr.resource_type = INPUT_RESOURCE_TYPE_DIRECTX;
            rr.width = self.s.width;
            rr.height = self.s.height;
            rr.pitch = 0;
            rr.sub_resource_index = 0;
            rr.resource_to_register = tex.as_raw();
            rr.buffer_format = BUFFER_FORMAT_ARGB;
            rr.buffer_usage = BUFFER_USAGE_INPUT_IMAGE;
            let st = unsafe { (self.f::<FnRegister>(slot::REGISTER_RESOURCE))(self.enc, &mut *rr) };
            self.chk("nvEncRegisterResource", st)?;
            self.slots.push(Slot { tex, reg: rr.registered_resource });

            let mut cb = zeroed::<CreateBitstreamBuffer>();
            cb.version = CREATE_BITSTREAM_BUFFER_VER;
            cb.size = 4 << 20; // not used by recent drivers but harmless
            cb.memory_heap = MEMORY_HEAP_AUTOSELECT;
            let st = unsafe { (self.f::<FnCreateBs>(slot::CREATE_BITSTREAM_BUFFER))(self.enc, &mut *cb) };
            self.chk("nvEncCreateBitstreamBuffer", st)?;
            self.outs.push(cb.bitstream_buffer);
        }
        Ok(())
    }

    fn read_sequence_params(&mut self) -> Res<()> {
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
        self.cfg.sps = sps[0].clone();
        self.cfg.pps = pps[0].clone();
        Ok(())
    }

    fn destroy_session(&mut self) {
        if self.enc.is_null() {
            return;
        }
        unsafe {
            for p in std::mem::take(&mut self.queue) {
                let _ = (self.f::<FnUnmap>(slot::UNMAP_INPUT_RESOURCE))(self.enc, p.mapped);
            }
            for s in std::mem::take(&mut self.slots) {
                let _ = (self.f::<FnUnregister>(slot::UNREGISTER_RESOURCE))(self.enc, s.reg);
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
        let ft = self.s.frame_ticks;
        let ftx = free_tx.clone();
        let handle = std::thread::Builder::new()
            .name("nvenc-output".into())
            .spawn(move || {
                let call = |idx: usize| fns[idx];
                // SAFETY (all transmutes): slot idx of the function list holds a pointer of exactly this signature.
                let lock: FnLock = unsafe { std::mem::transmute(call(slot::LOCK_BITSTREAM)) };
                let unlock: FnUnlock = unsafe { std::mem::transmute(call(slot::UNLOCK_BITSTREAM)) };
                let unmap: FnUnmap = unsafe { std::mem::transmute(call(slot::UNMAP_INPUT_RESOURCE)) };
                let mut out_count = 0i64;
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
                        let p = EncodedPacket { pts, dts: out_count * ft, keyframe: key, annexb: data };
                        out_count += 1;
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
            w.tx.as_ref().ok_or("worker stopped")?.send(Work { slot: p.slot, mapped: p.mapped as usize }).map_err(|_| "output thread gone")?;
        }
        Ok(())
    }

    fn collect(&mut self, out: &mut Vec<EncodedPacket>) -> Res<()> {
        let w = self.worker.as_ref().ok_or("no worker")?;
        while let Ok(r) = w.out_rx.try_recv() {
            self.received += 1;
            out.push(r?);
        }
        Ok(())
    }
}

impl Encoder for NvEnc {
    fn encode(&mut self, tex: &ID3D11Texture2D, pts: i64) -> Res<Vec<EncodedPacket>> {
        let si = self
            .worker
            .as_ref()
            .ok_or("no worker")?
            .free_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "NVENC input pool exhausted for 5 s (encoder not producing output)".to_string())?;
        unsafe { self.ctx.CopyResource(&self.slots[si].tex, tex) };
        let mut mr = zeroed::<MapInputResource>();
        mr.version = MAP_INPUT_RESOURCE_VER;
        mr.registered_resource = self.slots[si].reg;
        let st = unsafe { (self.f::<FnMap>(slot::MAP_INPUT_RESOURCE))(self.enc, &mut *mr) };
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
        let mut out = Vec::new();
        match st {
            NV_ENC_SUCCESS | NV_ENC_ERR_NEED_MORE_INPUT => {
                self.queue.push_back(Pending { slot: si, mapped: mr.mapped_resource });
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
        let mut out = Vec::new();
        while self.received < self.submitted {
            let r = self.worker.as_ref().ok_or("no worker")?.out_rx.recv_timeout(Duration::from_secs(10)).map_err(|_| "flush: output thread did not deliver".to_string())?;
            self.received += 1;
            out.push(r?);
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
