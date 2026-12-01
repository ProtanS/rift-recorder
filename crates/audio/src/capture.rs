//! One capture thread per attached source: process loopback (48 kHz f32 stereo, AUTOCONVERT) or the default mic.
//! Every packet's QPC position is mapped onto the shared timeline and pushed into the source's `SourceBuf`.
use crate::timeline::{lk, qpc_to_samples, SourceBuf};
use crate::SourceConfig;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wasapi::{AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

#[derive(Default, Clone)]
pub struct Status {
    pub attached: bool,
    pub pid: u32,
    pub parent_pid: u32,
    pub exe: String,
    pub attach_count: u32,
    pub device: String,
    pub last_error: String,
    pub capture_packets: u64,
    /// Delivery lag (QPC at read minus the packet's end stamp), mean of the first / the latest block of 200 packets, ms.
    /// A change between the two over a long run is the device clock drifting against QPC.
    pub lag_first_ms: f64,
    pub lag_last_ms: f64,
}

pub struct SourceShared {
    pub cfg: SourceConfig,
    pub buf: Mutex<SourceBuf>,
    pub status: Mutex<Status>,
}

#[derive(Clone, Copy)]
pub enum Target {
    Pid(u32),
    Mic,
}

struct AttachedGuard<'a>(&'a SourceShared);
impl Drop for AttachedGuard<'_> {
    fn drop(&mut self) {
        lk(&self.0.status).attached = false;
    }
}

fn we<T>(step: &str, r: Result<T, wasapi::WasapiError>) -> Result<T, String> {
    r.map_err(|e| format!("{step}: {e}"))
}

/// Runs until `stop` is set or WASAPI reports an error (device gone, app's streams invalidated, ...).
pub fn run(target: Target, start_qpc: u64, src: Arc<SourceShared>, stop: Arc<AtomicBool>) -> Result<(), String> {
    let _ = wasapi::initialize_mta();
    let (mut client, device_name, buffer_hns) = match target {
        Target::Pid(pid) => {
            let c = we("new_application_loopback_client", AudioClient::new_application_loopback_client(pid, true))?;
            (c, "process loopback".to_string(), 0)
        }
        Target::Mic => {
            let en = we("DeviceEnumerator", DeviceEnumerator::new())?;
            let dev = we("default capture device", en.get_default_device(Direction::Capture))?;
            let name = dev.get_friendlyname().unwrap_or_else(|_| "?".into());
            let c = we("get_iaudioclient", dev.get_iaudioclient())?;
            let min = we("get_device_period", c.get_device_period())?.1;
            (c, name, min)
        }
    };
    let fmt = WaveFormat::new(32, 32, SampleType::Float, 48000, 2, None);
    let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: buffer_hns };
    we("initialize_client", client.initialize_client(&fmt, Direction::Capture, mode, None))?;
    let ev = we("set_get_eventhandle", client.set_get_eventhandle())?;
    let cap = we("get_audiocaptureclient", client.get_audiocaptureclient())?;
    we("start_stream", client.start_stream())?;
    {
        let mut st = lk(&src.status);
        st.attached = true;
        st.attach_count += 1;
        st.device = device_name;
        st.last_error.clear();
    }
    let _guard = AttachedGuard(&src);

    let (mut lag_sum, mut lag_n) = (0f64, 0u32);
    let mut bytes = vec![0u8; 48000 * 8]; // one second of f32 stereo
    let mut samples: Vec<f32> = Vec::with_capacity(48000 * 2);
    while !stop.load(Ordering::Relaxed) {
        let _ = ev.wait_for_event(100); // timeout is normal for an idle mic
        loop {
            let n = match we("get_next_packet_size", cap.get_next_packet_size())? {
                Some(n) if n > 0 => n,
                _ => break,
            };
            let lim = (n as usize * 8).min(bytes.len());
            let (got, info) = we("read_from_device", cap.read_from_device(&mut bytes[..lim]))?;
            if got == 0 {
                break;
            }
            samples.clear();
            samples.extend(bytes[..got as usize * 8].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
            if !info.flags.timestamp_error {
                let end = info.timestamp + (got as u64) * 10_000_000 / 48_000;
                lag_sum += (crate::qpc::now_100ns() as f64 - end as f64) / 10_000.0;
                lag_n += 1;
                if lag_n == 200 {
                    let mut st = lk(&src.status);
                    let m = lag_sum / lag_n as f64;
                    if st.capture_packets < 300 {
                        st.lag_first_ms = m;
                    }
                    st.lag_last_ms = m;
                    lag_sum = 0.0;
                    lag_n = 0;
                }
            }
            let mut buf = lk(&src.buf);
            let start = if info.flags.timestamp_error { buf.write_pos() } else { qpc_to_samples(info.timestamp, start_qpc) };
            buf.push(start, &samples);
            drop(buf);
            lk(&src.status).capture_packets += 1;
        }
    }
    let _ = client.stop_stream();
    Ok(())
}
