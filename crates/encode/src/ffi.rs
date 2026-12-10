//! Hand-written NVENC 13.1 FFI: only the structs and constants the recorder uses, laid out by hand and checked against the
//! real header by `abi/abi.c` (output committed in `abi/abi_expected.txt`; compared in `layout::check`).
//! Header: abi/nvEncodeAPI.h (NVIDIA Video Codec SDK 13.1, MIT-style notice kept in the file).
#![allow(dead_code)]
use core::ffi::c_void;

pub type Ptr = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}
pub const CODEC_H264_GUID: Guid = Guid { data1: 0x6bc82762, data2: 0x4e63, data3: 0x4ca4, data4: [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf] };
pub const PROFILE_H264_HIGH_GUID: Guid = Guid { data1: 0xe7cbc309, data2: 0x4f7a, data3: 0x4b89, data4: [0xaf, 0x2a, 0xd5, 0x37, 0xc9, 0x2b, 0xe3, 0x10] };
pub const PRESET_P1_GUID: Guid = Guid { data1: 0xfc0a8d3e, data2: 0x45f8, data3: 0x4cf8, data4: [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf] };
pub const PRESET_P2_GUID: Guid = Guid { data1: 0xf581cfb8, data2: 0x88d6, data3: 0x4381, data4: [0x93, 0xf0, 0xdf, 0x13, 0xf9, 0xc2, 0x7d, 0xab] };
pub const PRESET_P3_GUID: Guid = Guid { data1: 0x36850110, data2: 0x3a07, data3: 0x441f, data4: [0x94, 0xd5, 0x36, 0x70, 0x63, 0x1f, 0x91, 0xf6] };
pub const PRESET_P4_GUID: Guid = Guid { data1: 0x90a7b826, data2: 0xdf06, data3: 0x4862, data4: [0xb9, 0xd2, 0xcd, 0x6d, 0x73, 0xa0, 0x86, 0x81] };
pub const PRESET_P5_GUID: Guid = Guid { data1: 0x21c6e6b4, data2: 0x297a, data3: 0x4cba, data4: [0x99, 0x8f, 0xb6, 0xcb, 0xde, 0x72, 0xad, 0xe3] };
pub const PRESET_P6_GUID: Guid = Guid { data1: 0x8e75c279, data2: 0x6299, data3: 0x4ab6, data4: [0x83, 0x02, 0x0b, 0x21, 0x5a, 0x33, 0x5c, 0xf5] };
pub const PRESET_P7_GUID: Guid = Guid { data1: 0x84848c12, data2: 0x6f71, data3: 0x4c13, data4: [0x93, 0x1b, 0x53, 0xe2, 0x83, 0xf5, 0x79, 0x74] };

// ---- versions: NVENCAPI_STRUCT_VERSION(n) = NVENCAPI_VERSION | (n << 16) | (0x7 << 28); some also | 1 << 31
pub const NVENCAPI_MAJOR: u32 = 13;
pub const NVENCAPI_MINOR: u32 = 1;
pub const NVENCAPI_VERSION: u32 = NVENCAPI_MAJOR | (NVENCAPI_MINOR << 24);
pub const fn struct_ver(n: u32) -> u32 {
    NVENCAPI_VERSION | (n << 16) | (0x7 << 28)
}
pub const FUNCTION_LIST_VER: u32 = struct_ver(2);
pub const OPEN_SESSION_EX_VER: u32 = struct_ver(1);
pub const CONFIG_VER: u32 = struct_ver(9) | (1 << 31);
pub const INITIALIZE_PARAMS_VER: u32 = struct_ver(7) | (1 << 31);
pub const PRESET_CONFIG_VER: u32 = struct_ver(5) | (1 << 31);
pub const PIC_PARAMS_VER: u32 = struct_ver(7) | (1 << 31);
pub const LOCK_BITSTREAM_VER: u32 = struct_ver(2) | (1 << 31);
pub const MAP_INPUT_RESOURCE_VER: u32 = struct_ver(4);
pub const REGISTER_RESOURCE_VER: u32 = struct_ver(5);
pub const CREATE_BITSTREAM_BUFFER_VER: u32 = struct_ver(1);
pub const SEQUENCE_PARAM_PAYLOAD_VER: u32 = struct_ver(1);
pub const RC_PARAMS_VER: u32 = struct_ver(1);
pub const RECONFIGURE_PARAMS_VER: u32 = struct_ver(2) | (1 << 31);

// ---- enums / constants
pub const NV_ENC_SUCCESS: i32 = 0;
pub const NV_ENC_ERR_NEED_MORE_INPUT: i32 = 17;
pub const DEVICE_TYPE_DIRECTX: u32 = 0;
pub const RC_VBR: u32 = 1;
pub const MULTI_PASS_DISABLED: u32 = 0;
pub const TUNING_HIGH_QUALITY: u32 = 1;
pub const BUFFER_FORMAT_ARGB: u32 = 0x0100_0000;
pub const INPUT_RESOURCE_TYPE_DIRECTX: u32 = 0;
pub const BUFFER_USAGE_INPUT_IMAGE: u32 = 0;
pub const MEMORY_HEAP_AUTOSELECT: u32 = 0;
pub const PIC_STRUCT_FRAME: u32 = 1;
pub const PIC_FLAG_EOS: u32 = 0x8;
pub const PIC_TYPE_IDR: u32 = 3;
pub const FRAME_FIELD_MODE_FRAME: u32 = 1;

// bitfield positions (bit index inside the 32-bit flags word; verified by abi.c "bit" lines)
pub const RC_BIT_ENABLE_AQ: u32 = 3;
pub const RC_BIT_ENABLE_LOOKAHEAD: u32 = 5;
pub const RC_BIT_ENABLE_TEMPORAL_AQ: u32 = 8;
pub const H264_BIT_OUTPUT_AUD: u32 = 6;
pub const H264_BIT_DISABLE_SPSPPS: u32 = 7;
pub const H264_BIT_REPEAT_SPSPPS: u32 = 12;
pub const LOCK_BIT_DO_NOT_WAIT: u32 = 0;
pub const RECONF_BIT_RESET_ENCODER: u32 = 0;
pub const RECONF_BIT_FORCE_IDR: u32 = 1;

// ---- structs
#[repr(C)]
pub struct OpenSessionExParams {
    pub version: u32,
    pub device_type: u32,
    pub device: Ptr,
    pub reserved: Ptr,
    pub api_version: u32,
    pub reserved1: [u32; 253],
    pub reserved2: [Ptr; 64],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Qp {
    pub inter_p: u32,
    pub inter_b: u32,
    pub intra: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RcParams {
    pub version: u32,
    pub rate_control_mode: u32,
    pub const_qp: Qp,
    pub average_bit_rate: u32,
    pub max_bit_rate: u32,
    pub vbv_buffer_size: u32,
    pub vbv_initial_delay: u32,
    pub flags: u32,
    pub min_qp: Qp,
    pub max_qp: Qp,
    pub initial_rc_qp: Qp,
    pub temporal_layer_idx_mask: u32,
    pub temporal_layer_qp: [u8; 8],
    pub target_quality: u8,
    pub target_quality_lsb: u8,
    pub lookahead_depth: u16,
    pub low_delay_key_frame_scale: u8,
    pub y_dc_qp_index_offset: i8,
    pub u_dc_qp_index_offset: i8,
    pub v_dc_qp_index_offset: i8,
    pub qp_map_mode: u32,
    pub multi_pass: u32,
    pub alpha_layer_bitrate_ratio: u32,
    pub cb_qp_index_offset: i8,
    pub cr_qp_index_offset: i8,
    pub reserved2: u16,
    pub lookahead_level: u32,
    pub view_bitrate_ratios: [u8; 7],
    pub reserved3: u8,
    pub reserved1: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct H264Vui {
    pub overscan_info_present_flag: u32,
    pub overscan_info: u32,
    pub video_signal_type_present_flag: u32,
    pub video_format: u32,
    pub video_full_range_flag: u32,
    pub colour_description_present_flag: u32,
    pub colour_primaries: u32,
    pub transfer_characteristics: u32,
    pub colour_matrix: u32,
    pub chroma_sample_location_flag: u32,
    pub chroma_sample_location_top: u32,
    pub chroma_sample_location_bot: u32,
    pub bitstream_restriction_flag: u32,
    pub timing_info_present_flag: u32,
    pub num_unit_in_ticks: u32,
    pub time_scale: u32,
    pub reserved: [u32; 12],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConfigH264 {
    pub flags: u32,
    pub level: u32,
    pub idr_period: u32,
    pub separate_colour_plane_flag: u32,
    pub disable_deblocking_filter_idc: u32,
    pub num_temporal_layers: u32,
    pub sps_id: u32,
    pub pps_id: u32,
    pub adaptive_transform_mode: u32,
    pub fmo_mode: u32,
    pub bdirect_mode: u32,
    pub entropy_coding_mode: u32,
    pub stereo_mode: u32,
    pub intra_refresh_period: u32,
    pub intra_refresh_cnt: u32,
    pub max_num_ref_frames: u32,
    pub slice_mode: u32,
    pub slice_mode_data: u32,
    pub vui: H264Vui,
    pub ltr_num_frames: u32,
    pub ltr_trust_mode: u32,
    pub chroma_format_idc: u32,
    pub max_temporal_layers: u32,
    pub use_bframes_as_ref: u32,
    pub num_ref_l0: u32,
    pub num_ref_l1: u32,
    pub output_bit_depth: u32,
    pub input_bit_depth: u32,
    pub tf_level: u32,
    pub reserved1: [u32; 264],
    pub reserved2: [Ptr; 64],
}

/// NV_ENC_CODEC_CONFIG is a union whose largest member equals the H.264 config (1792 bytes, checked).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CodecConfig {
    pub h264: ConfigH264,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Config {
    pub version: u32,
    pub profile_guid: Guid,
    pub gop_length: u32,
    pub frame_interval_p: i32,
    pub mono_chrome_encoding: u32,
    pub frame_field_mode: u32,
    pub mv_precision: u32,
    pub rc_params: RcParams,
    pub codec: CodecConfig,
    pub reserved: [u32; 278],
    pub reserved2: [Ptr; 64],
}

#[repr(C)]
pub struct InitializeParams {
    pub version: u32,
    pub encode_guid: Guid,
    pub preset_guid: Guid,
    pub encode_width: u32,
    pub encode_height: u32,
    pub dar_width: u32,
    pub dar_height: u32,
    pub frame_rate_num: u32,
    pub frame_rate_den: u32,
    pub enable_encode_async: u32,
    pub enable_ptd: u32,
    pub flags: u32,
    pub priv_data_size: u32,
    pub reserved: u32,
    pub priv_data: Ptr,
    pub encode_config: *mut Config,
    pub max_encode_width: u32,
    pub max_encode_height: u32,
    pub max_me_hint_counts_per_block: [[u32; 4]; 2],
    pub tuning_info: u32,
    pub buffer_format: u32,
    pub num_state_buffers: u32,
    pub output_stats_level: u32,
    pub reserved1: [u32; 284],
    pub reserved2: [Ptr; 64],
}

/// NV_ENC_RECONFIGURE_PARAMS: the new init parameters plus resetEncoder (bit 0) / forceIDR (bit 1).
#[repr(C)]
pub struct ReconfigureParams {
    pub version: u32,
    pub reserved: u32,
    pub re_init: InitializeParams,
    pub flags: u32,
    pub reserved2: u32,
}

#[repr(C)]
pub struct PresetConfig {
    pub version: u32,
    pub reserved: u32,
    pub preset_cfg: Config,
    pub reserved1: [u32; 256],
    pub reserved2: [Ptr; 64],
}

#[repr(C, align(8))]
pub struct CodecPicParams(pub [u8; 1544]);

#[repr(C)]
pub struct PicParams {
    pub version: u32,
    pub input_width: u32,
    pub input_height: u32,
    pub input_pitch: u32,
    pub encode_pic_flags: u32,
    pub frame_idx: u32,
    pub input_timestamp: u64,
    pub input_duration: u64,
    pub input_buffer: Ptr,
    pub output_bitstream: Ptr,
    pub completion_event: Ptr,
    pub buffer_fmt: u32,
    pub picture_struct: u32,
    pub picture_type: u32,
    pub codec_pic_params: CodecPicParams,
    pub me_hint_counts_per_block: [[u32; 4]; 2],
    pub me_external_hints: Ptr,
    pub reserved2: [u32; 7],
    pub reserved5: [Ptr; 2],
    pub qp_delta_map: Ptr,
    pub qp_delta_map_size: u32,
    pub reserved_bit_fields: u32,
    pub me_hint_ref_pic_dist: [u16; 2],
    pub diff_pic_num_hint: i32,
    pub alpha_buffer: Ptr,
    pub me_external_sb_hints: Ptr,
    pub me_sb_hints_count: u32,
    pub state_buffer_idx: u32,
    pub output_recon_buffer: Ptr,
    pub reserved3: [u32; 284],
    pub reserved6: [Ptr; 57],
}

#[repr(C)]
pub struct LockBitstream {
    pub version: u32,
    pub flags: u32,
    pub output_bitstream: Ptr,
    pub slice_offsets: *mut u32,
    pub frame_idx: u32,
    pub hw_encode_status: u32,
    pub num_slices: u32,
    pub bitstream_size_in_bytes: u32,
    pub output_timestamp: u64,
    pub output_duration: u64,
    pub bitstream_buffer_ptr: Ptr,
    pub picture_type: u32,
    pub picture_struct: u32,
    pub frame_avg_qp: u32,
    pub frame_satd: u32,
    pub ltr_frame_idx: u32,
    pub ltr_frame_bitmap: u32,
    pub temporal_id: u32,
    pub intra_mb_count: u32,
    pub inter_mb_count: u32,
    pub average_mvx: i32,
    pub average_mvy: i32,
    pub alpha_layer_size_in_bytes: u32,
    pub output_stats_ptr_size: u32,
    pub reserved: u32,
    pub output_stats_ptr: Ptr,
    pub frame_idx_display: u32,
    pub reserved1: [u32; 219],
    pub reserved2: [Ptr; 63],
    pub reserved_internal: [u32; 8],
}

#[repr(C)]
pub struct MapInputResource {
    pub version: u32,
    pub sub_resource_index: u32,
    pub input_resource: Ptr,
    pub registered_resource: Ptr,
    pub mapped_resource: Ptr,
    pub mapped_buffer_fmt: u32,
    pub reserved1: [u32; 251],
    pub reserved2: [Ptr; 63],
}

#[repr(C)]
pub struct RegisterResource {
    pub version: u32,
    pub resource_type: u32,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub sub_resource_index: u32,
    pub resource_to_register: Ptr,
    pub registered_resource: Ptr,
    pub buffer_format: u32,
    pub buffer_usage: u32,
    pub p_input_fence_point: Ptr,
    pub chroma_offset: [u32; 2],
    pub chroma_offset_in: [u32; 2],
    pub reserved1: [u32; 244],
    pub reserved2: [Ptr; 61],
}

#[repr(C)]
pub struct CreateBitstreamBuffer {
    pub version: u32,
    pub size: u32,
    pub memory_heap: u32,
    pub reserved: u32,
    pub bitstream_buffer: Ptr,
    pub bitstream_buffer_ptr: Ptr,
    pub reserved1: [u32; 58],
    pub reserved2: [Ptr; 64],
}

#[repr(C)]
pub struct SequenceParamPayload {
    pub version: u32,
    pub in_buffer_size: u32,
    pub sps_id: u32,
    pub pps_id: u32,
    pub sps_pps_buffer: Ptr,
    pub out_sps_pps_payload_size: *mut u32,
    pub reserved: [u32; 250],
    pub reserved2: [Ptr; 64],
}

/// NV_ENCODE_API_FUNCTION_LIST: version, reserved, then 43 function-pointer slots, then reserved2[275].
/// Slots are addressed by index (offset = 8 + 8 * index, checked against the header).
#[repr(C)]
pub struct FunctionList {
    pub version: u32,
    pub reserved: u32,
    pub fns: [usize; 43],
    pub reserved2: [Ptr; 275],
}
pub mod slot {
    pub const INITIALIZE_ENCODER: usize = 11;
    pub const CREATE_BITSTREAM_BUFFER: usize = 14;
    pub const DESTROY_BITSTREAM_BUFFER: usize = 15;
    pub const ENCODE_PICTURE: usize = 16;
    pub const LOCK_BITSTREAM: usize = 17;
    pub const UNLOCK_BITSTREAM: usize = 18;
    pub const GET_SEQUENCE_PARAMS: usize = 22;
    pub const MAP_INPUT_RESOURCE: usize = 25;
    pub const UNMAP_INPUT_RESOURCE: usize = 26;
    pub const DESTROY_ENCODER: usize = 27;
    pub const OPEN_ENCODE_SESSION_EX: usize = 29;
    pub const REGISTER_RESOURCE: usize = 30;
    pub const UNREGISTER_RESOURCE: usize = 31;
    pub const RECONFIGURE_ENCODER: usize = 32;
    pub const GET_LAST_ERROR_STRING: usize = 37;
    pub const GET_ENCODE_PRESET_CONFIG_EX: usize = 39;
}

/// Zero-initialised value of one of the plain-data structs above.
pub fn zeroed<T>() -> Box<T> {
    // SAFETY: only used for the repr(C) structs above, for which the all-zero bit pattern is valid
    // (integers, raw pointers, arrays of them). Boxed because several are 3-5 KB.
    unsafe {
        let layout = std::alloc::Layout::new::<T>();
        let p = std::alloc::alloc_zeroed(layout) as *mut T;
        Box::from_raw(p)
    }
}

pub mod layout {
    //! Compare the Rust layout with abi/abi_expected.txt (made by abi.c from the real header).
    use super::*;
    use core::mem::{offset_of, size_of};

    pub const EXPECTED: &str = include_str!("../abi/abi_expected.txt");
    include!("layout_table.rs");

    /// Every "size/off/bit/ver" line of the Rust side, in the format abi.c prints.
    pub fn actual() -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        push_all(&mut v);
        v
    }

    /// Err(list of mismatches) unless every line abi.c printed matches the Rust layout exactly.
    pub fn check() -> Result<usize, String> {
        let act = actual();
        let exp: Vec<&str> = EXPECTED.lines().filter(|l| !l.trim().is_empty()).collect();
        let mut bad = Vec::new();
        for e in &exp {
            if !act.iter().any(|a| a == e) {
                let key = e.rsplit_once(' ').map(|x| x.0).unwrap_or(e);
                let got = act.iter().find(|a| a.starts_with(&format!("{key} "))).map(|s| s.as_str()).unwrap_or("(missing)");
                bad.push(format!("expected `{e}`, rust has `{got}`"));
            }
        }
        if act.len() != exp.len() {
            bad.push(format!("line count: abi {} vs rust {}", exp.len(), act.len()));
        }
        if bad.is_empty() { Ok(exp.len()) } else { Err(bad.join("; ")) }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn rust_layout_matches_header() {
            let n = super::check().unwrap_or_else(|e| panic!("NVENC FFI layout mismatch: {e}"));
            println!("NVENC FFI layout: {n} checked values equal the C header (abi.c)");
        }
    }
}
