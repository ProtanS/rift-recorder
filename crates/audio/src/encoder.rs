//! Windows Media Foundation AAC-LC encoder (CLSID_AACMFTEncoder): 48 kHz stereo 16-bit PCM in, raw AAC frames out.
//! Facts: recorder-plan/research/0b-aac-fmp4.md section A. Call `mf_startup` on the thread first (COM MTA).
use std::mem::ManuallyDrop;
use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

const CLSID_AAC_MFT_ENCODER: GUID = GUID::from_u128(0x93af0c51_2275_45d2_a35b_f2ba21caed00);
const MF_E_TRANSFORM_NEED_MORE_INPUT: u32 = 0xC00D6D72;
const MF_E_NOTACCEPTING: u32 = 0xC00D36B5;

/// Encoder delay in samples (measured with `audio-probe --click-test`): input sample n is at decoder output n + PRIMING.
pub const PRIMING: u32 = 1024;

fn he(step: &str) -> impl Fn(windows::core::Error) -> String + '_ {
    move |e| format!("{step}: 0x{:08X} {}", e.code().0 as u32, e.message())
}

/// Per-thread Media Foundation start (also initialises COM as MTA).
pub fn mf_startup() -> Result<(), String> {
    let _ = wasapi::initialize_mta();
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(he("MFStartup"))
}

pub fn mf_shutdown() {
    unsafe {
        let _ = MFShutdown();
    }
}

pub struct AacEncoder {
    mft: IMFTransform,
    provides: bool,
    out_sample: Option<IMFSample>,
    /// PCM waiting for a whole 1024-frame block (one ProcessInput per AAC frame keeps the call count low).
    pending: Vec<i16>,
    in_frames: u64,
    pub asc: Vec<u8>,
    pub bitrate: u32,
}

impl AacEncoder {
    pub fn new(bitrate: u32) -> Result<Self, String> {
        unsafe {
            let mft: IMFTransform =
                CoCreateInstance(&CLSID_AAC_MFT_ENCODER, None, CLSCTX_INPROC_SERVER).map_err(he("CoCreateInstance(AAC encoder)"))?;
            // Output type first (the encoder wants it before the input type).
            let out = MFCreateMediaType().map_err(he("MFCreateMediaType"))?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(he("out major"))?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC).map_err(he("out subtype"))?;
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(he("out bits"))?;
            out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000).map_err(he("out rate"))?;
            out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(he("out channels"))?;
            out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bitrate / 8).map_err(he("out bytes/s"))?;
            out.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 1).map_err(he("out align"))?;
            out.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0).map_err(he("out payload"))?; // 0 = raw AAC
            out.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29).map_err(he("out profile"))?;
            mft.SetOutputType(0, &out, 0).map_err(he("SetOutputType"))?;

            let inp = MFCreateMediaType().map_err(he("MFCreateMediaType"))?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(he("in major"))?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(he("in subtype"))?;
            inp.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).map_err(he("in bits"))?;
            inp.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000).map_err(he("in rate"))?;
            inp.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2).map_err(he("in channels"))?;
            inp.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4).map_err(he("in align"))?;
            inp.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 48000 * 4).map_err(he("in bytes/s"))?;
            mft.SetInputType(0, &inp, 0).map_err(he("SetInputType"))?;

            // AudioSpecificConfig = MF_MT_USER_DATA minus the 12-byte HEAACWAVEINFO tail.
            let cur = mft.GetOutputCurrentType(0).map_err(he("GetOutputCurrentType"))?;
            let n = cur.GetBlobSize(&MF_MT_USER_DATA).map_err(he("user data size"))? as usize;
            let mut blob = vec![0u8; n];
            cur.GetBlob(&MF_MT_USER_DATA, &mut blob, None).map_err(he("user data"))?;
            if blob.len() < 14 {
                return Err(format!("MF_MT_USER_DATA too short: {} bytes", blob.len()));
            }
            let asc = blob[12..].to_vec();

            let info = mft.GetOutputStreamInfo(0).map_err(he("GetOutputStreamInfo"))?;
            let provides = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(he("BEGIN_STREAMING"))?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(he("START_OF_STREAM"))?;
            // one output sample, reused for every ProcessOutput (its bytes are copied out right away)
            let out_sample = if provides {
                None
            } else {
                let b = MFCreateMemoryBuffer(info.cbSize.max(8192)).map_err(he("out MFCreateMemoryBuffer"))?;
                let s = MFCreateSample().map_err(he("out MFCreateSample"))?;
                s.AddBuffer(&b).map_err(he("out AddBuffer"))?;
                Some(s)
            };
            Ok(AacEncoder { mft, provides, out_sample, pending: Vec::with_capacity(4096), in_frames: 0, asc, bitrate })
        }
    }

    /// Feed interleaved 16-bit stereo; returns every raw AAC frame that became ready. Input is buffered into whole
    /// 1024-frame blocks, so a frame can come out one call later.
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<Vec<u8>>, String> {
        let mut out = Vec::new();
        self.pending.extend_from_slice(pcm);
        let block = 1024 * 2;
        let mut used = 0;
        while self.pending.len() - used >= block {
            let chunk: Vec<i16> = self.pending[used..used + block].to_vec();
            self.feed(&chunk, &mut out)?;
            used += block;
        }
        self.pending.drain(..used);
        Ok(out)
    }

    fn feed(&mut self, pcm: &[i16], out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        let frames = (pcm.len() / 2) as u64;
        if frames == 0 {
            return Ok(());
        }
        unsafe {
            let bytes = pcm.len() * 2;
            let buf = MFCreateMemoryBuffer(bytes as u32).map_err(he("MFCreateMemoryBuffer"))?;
            let mut p: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut p, None, None).map_err(he("buffer Lock"))?;
            std::ptr::copy_nonoverlapping(pcm.as_ptr() as *const u8, p, bytes);
            buf.Unlock().map_err(he("buffer Unlock"))?;
            buf.SetCurrentLength(bytes as u32).map_err(he("SetCurrentLength"))?;
            let s = MFCreateSample().map_err(he("MFCreateSample"))?;
            s.AddBuffer(&buf).map_err(he("AddBuffer"))?;
            s.SetSampleTime((self.in_frames as i128 * 10_000_000 / 48000) as i64).map_err(he("SetSampleTime"))?;
            s.SetSampleDuration((frames as i128 * 10_000_000 / 48000) as i64).map_err(he("SetSampleDuration"))?;
            let mut tries = 0;
            loop {
                match self.mft.ProcessInput(0, &s, 0) {
                    Ok(()) => break,
                    Err(e) if e.code().0 as u32 == MF_E_NOTACCEPTING && tries < 4 => {
                        tries += 1;
                        self.collect(out)?;
                    }
                    Err(e) => return Err(he("ProcessInput")(e)),
                }
            }
            self.in_frames += frames;
            self.collect(out)?;
        }
        Ok(())
    }

    /// End of stream: drain what the encoder still holds.
    pub fn finish(&mut self) -> Result<Vec<Vec<u8>>, String> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let rest = std::mem::take(&mut self.pending);
            self.feed(&rest, &mut out)?;
        }
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0).map_err(he("END_OF_STREAM"))?;
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0).map_err(he("DRAIN"))?;
        }
        self.collect(&mut out)?;
        Ok(out)
    }

    fn collect(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        unsafe {
            loop {
                let given: Option<IMFSample> = if self.provides { None } else { self.out_sample.clone() };
                let mut ob = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(given),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0u32;
                let r = self.mft.ProcessOutput(0, &mut ob, &mut status);
                let sample = ManuallyDrop::take(&mut ob[0].pSample);
                let _events = ManuallyDrop::take(&mut ob[0].pEvents);
                match r {
                    Ok(()) => {
                        if let Some(s) = sample {
                            let b = s.ConvertToContiguousBuffer().map_err(he("ConvertToContiguousBuffer"))?;
                            let mut p: *mut u8 = std::ptr::null_mut();
                            let mut len = 0u32;
                            b.Lock(&mut p, None, Some(&mut len)).map_err(he("out Lock"))?;
                            out.push(std::slice::from_raw_parts(p, len as usize).to_vec());
                            b.Unlock().map_err(he("out Unlock"))?;
                        }
                    }
                    Err(e) if e.code().0 as u32 == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                    Err(e) => return Err(he("ProcessOutput")(e)),
                }
            }
        }
    }
}
