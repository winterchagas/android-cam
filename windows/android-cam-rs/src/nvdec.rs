use std::ffi::c_void;

use windows::core::{s, Interface};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

use crate::d3d11::D3D11VideoEngine;
use crate::protocol::VideoCodec;
use crate::vcam::UnityCaptureSender;

// ---- NVIDIA CUDA + CUVID dynamic ABI (Windows x64 LLP64: C `unsigned long` = u32) ----

const CUDA_VIDEO_CODEC_H264: u32 = 4;
const CUDA_VIDEO_CODEC_HEVC: u32 = 8;
const CUDA_VIDEO_CHROMA_420: u32 = 1;
const CUDA_VIDEO_SURFACE_NV12: u32 = 0;
const CUDA_VIDEO_DEINTERLACE_WEAVE: u32 = 0;
const CUDA_VIDEO_CREATE_PREFER_CUVID: u32 = 2;

const CUVID_PKT_TIMESTAMP: u32 = 0x02;
const CUVID_PKT_ENDOFPICTURE: u32 = 0x08;

const CU_MEMORYTYPE_HOST: u32 = 1;
const CU_MEMORYTYPE_DEVICE: u32 = 2;
const CU_MEMORYTYPE_ARRAY: u32 = 3;
const CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD: u32 = 2;

#[repr(C)]
#[derive(Default)]
struct CuvidDecodeCaps {
    codec_type: u32,
    chroma_format: u32,
    bit_depth_minus8: u32,
    reserved1: [u32; 3],
    is_supported: u8,
    num_nvdecs: u8,
    output_format_mask: u16,
    max_width: u32,
    max_height: u32,
    max_mb_count: u32,
    min_width: u16,
    min_height: u16,
    is_histogram_supported: u8,
    counter_bit_depth: u8,
    max_histogram_bins: u16,
    reserved3: [u32; 10],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DisplayAreaI32 {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DisplayAreaI16 {
    left: i16,
    top: i16,
    right: i16,
    bottom: i16,
}

#[repr(C)]
struct CuVideoFormat {
    codec: u32,
    frame_rate_num: u32,
    frame_rate_den: u32,
    progressive_sequence: u8,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
    min_num_decode_surfaces: u8,
    coded_width: u32,
    coded_height: u32,
    display_area: DisplayAreaI32,
    chroma_format: u32,
    bitrate: u32,
    display_aspect_ratio_x: i32,
    display_aspect_ratio_y: i32,
    video_signal_desc: [u8; 4],
    seqhdr_data_length: u32,
}

#[repr(C)]
struct CuvidDecodeCreateInfo {
    ul_width: u32,
    ul_height: u32,
    ul_num_decode_surfaces: u32,
    codec_type: u32,
    chroma_format: u32,
    ul_creation_flags: u32,
    bit_depth_minus8: u32,
    ul_intra_decode_only: u32,
    ul_max_width: u32,
    ul_max_height: u32,
    reserved1: u32,
    display_area: DisplayAreaI16,
    output_format: u32,
    deinterlace_mode: u32,
    ul_target_width: u32,
    ul_target_height: u32,
    ul_num_output_surfaces: u32,
    vid_lock: *mut c_void,
    target_rect: DisplayAreaI16,
    enable_histogram: u32,
    reserved2: [u32; 4],
}

#[repr(C)]
struct CuvidParserParams {
    codec_type: u32,
    ul_max_num_decode_surfaces: u32,
    ul_clock_rate: u32,
    ul_error_threshold: u32,
    ul_max_display_delay: u32,
    bitfields: u32, // bit 0 = bAnnexb
    u_reserved1: [u32; 4],
    p_user_data: *mut c_void,
    pfn_sequence_callback: Option<unsafe extern "system" fn(*mut c_void, *mut CuVideoFormat) -> i32>,
    pfn_decode_picture: Option<unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32>,
    pfn_display_picture: Option<unsafe extern "system" fn(*mut c_void, *mut CuvidParserDispInfo) -> i32>,
    pfn_get_operating_point: *mut c_void,
    pfn_get_sei_msg: *mut c_void,
    pv_reserved2: [*mut c_void; 5],
    p_ext_video_info: *mut c_void,
}

#[repr(C)]
struct CuvidSourceDataPacket {
    flags: u32,
    payload_size: u32,
    payload: *const u8,
    timestamp: i64,
}

#[repr(C)]
struct CuvidParserDispInfo {
    picture_index: i32,
    progressive_frame: i32,
    top_field_first: i32,
    repeat_first_field: i32,
    timestamp: i64,
}

#[repr(C)]
struct CuvidProcParams {
    progressive_frame: i32,
    second_field: i32,
    top_field_first: i32,
    unpaired_field: i32,
    reserved_flags: u32,
    reserved_zero: u32,
    raw_input_dptr: u64,
    raw_input_pitch: u32,
    raw_input_format: u32,
    raw_output_dptr: u64,
    raw_output_pitch: u32,
    reserved1: u32,
    output_stream: *mut c_void,
    reserved: [u32; 46],
    histogram_dptr: *mut u64,
    reserved2: [*mut c_void; 1],
}

#[repr(C)]
struct CudaMemcpy2D {
    src_x_in_bytes: usize,
    src_y: usize,
    src_memory_type: u32,
    src_host: *const c_void,
    src_device: u64,
    src_array: *mut c_void,
    src_pitch: usize,
    dst_x_in_bytes: usize,
    dst_y: usize,
    dst_memory_type: u32,
    dst_host: *mut c_void,
    dst_device: u64,
    dst_array: *mut c_void,
    dst_pitch: usize,
    width_in_bytes: usize,
    height: usize,
}

struct NvApi {
    _cuda_mod: HMODULE,
    _cuvid_mod: HMODULE,
    cu_init: unsafe extern "system" fn(u32) -> i32,
    cu_device_get: unsafe extern "system" fn(*mut i32, i32) -> i32,
    cu_d3d11_get_device: Option<unsafe extern "system" fn(*mut i32, *mut c_void) -> i32>,
    cu_ctx_create: unsafe extern "system" fn(*mut *mut c_void, u32, i32) -> i32,
    cu_ctx_destroy: unsafe extern "system" fn(*mut c_void) -> i32,
    cu_ctx_push_current: unsafe extern "system" fn(*mut c_void) -> i32,
    cu_ctx_pop_current: unsafe extern "system" fn(*mut *mut c_void) -> i32,
    cu_memcpy_2d: unsafe extern "system" fn(*const CudaMemcpy2D) -> i32,
    cu_graphics_d3d11_register: Option<unsafe extern "system" fn(*mut *mut c_void, *mut c_void, u32) -> i32>,
    cu_graphics_map: Option<unsafe extern "system" fn(u32, *mut *mut c_void, *mut c_void) -> i32>,
    cu_graphics_unmap: Option<unsafe extern "system" fn(u32, *mut *mut c_void, *mut c_void) -> i32>,
    cu_graphics_subres_array: Option<unsafe extern "system" fn(*mut *mut c_void, *mut c_void, u32, u32) -> i32>,
    cu_graphics_unregister: Option<unsafe extern "system" fn(*mut c_void) -> i32>,

    cuvid_get_decoder_caps: Option<unsafe extern "system" fn(*mut CuvidDecodeCaps) -> i32>,
    cuvid_ctx_lock_create: unsafe extern "system" fn(*mut *mut c_void, *mut c_void) -> i32,
    cuvid_ctx_lock_destroy: unsafe extern "system" fn(*mut c_void) -> i32,
    cuvid_create_parser: unsafe extern "system" fn(*mut *mut c_void, *mut CuvidParserParams) -> i32,
    cuvid_parse_data: unsafe extern "system" fn(*mut c_void, *mut CuvidSourceDataPacket) -> i32,
    cuvid_destroy_parser: unsafe extern "system" fn(*mut c_void) -> i32,
    cuvid_create_decoder: unsafe extern "system" fn(*mut *mut c_void, *mut CuvidDecodeCreateInfo) -> i32,
    cuvid_decode_picture: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
    cuvid_map_frame64: unsafe extern "system" fn(*mut c_void, i32, *mut u64, *mut u32, *mut CuvidProcParams) -> i32,
    cuvid_unmap_frame64: unsafe extern "system" fn(*mut c_void, u64) -> i32,
    cuvid_destroy_decoder: unsafe extern "system" fn(*mut c_void) -> i32,
}

unsafe fn load_sym<T>(m: HMODULE, name: windows::core::PCSTR) -> Option<T> {
    let p = GetProcAddress(m, name)?;
    Some(std::mem::transmute_copy(&p))
}

impl NvApi {
    unsafe fn load() -> Option<Self> {
        let cuda_mod = LoadLibraryA(s!("nvcuda.dll")).ok()?;
        let cuvid_mod = LoadLibraryA(s!("nvcuvid.dll")).ok()?;

        Some(Self {
            _cuda_mod: cuda_mod,
            _cuvid_mod: cuvid_mod,
            cu_init: load_sym(cuda_mod, s!("cuInit"))?,
            cu_device_get: load_sym(cuda_mod, s!("cuDeviceGet"))?,
            cu_d3d11_get_device: load_sym(cuda_mod, s!("cuD3D11GetDevice")),
            cu_ctx_create: load_sym(cuda_mod, s!("cuCtxCreate_v2"))?,
            cu_ctx_destroy: load_sym(cuda_mod, s!("cuCtxDestroy_v2"))?,
            cu_ctx_push_current: load_sym(cuda_mod, s!("cuCtxPushCurrent_v2"))?,
            cu_ctx_pop_current: load_sym(cuda_mod, s!("cuCtxPopCurrent_v2"))?,
            cu_memcpy_2d: load_sym(cuda_mod, s!("cuMemcpy2D_v2"))?,
            cu_graphics_d3d11_register: load_sym(cuda_mod, s!("cuGraphicsD3D11RegisterResource")),
            cu_graphics_map: load_sym(cuda_mod, s!("cuGraphicsMapResources")),
            cu_graphics_unmap: load_sym(cuda_mod, s!("cuGraphicsUnmapResources")),
            cu_graphics_subres_array: load_sym(cuda_mod, s!("cuGraphicsSubResourceGetMappedArray")),
            cu_graphics_unregister: load_sym(cuda_mod, s!("cuGraphicsUnregisterResource")),
            cuvid_get_decoder_caps: load_sym(cuvid_mod, s!("cuvidGetDecoderCaps")),
            cuvid_ctx_lock_create: load_sym(cuvid_mod, s!("cuvidCtxLockCreate"))?,
            cuvid_ctx_lock_destroy: load_sym(cuvid_mod, s!("cuvidCtxLockDestroy"))?,
            cuvid_create_parser: load_sym(cuvid_mod, s!("cuvidCreateVideoParser"))?,
            cuvid_parse_data: load_sym(cuvid_mod, s!("cuvidParseVideoData"))?,
            cuvid_destroy_parser: load_sym(cuvid_mod, s!("cuvidDestroyVideoParser"))?,
            cuvid_create_decoder: load_sym(cuvid_mod, s!("cuvidCreateDecoder"))?,
            cuvid_decode_picture: load_sym(cuvid_mod, s!("cuvidDecodePicture"))?,
            cuvid_map_frame64: load_sym(cuvid_mod, s!("cuvidMapVideoFrame64"))?,
            cuvid_unmap_frame64: load_sym(cuvid_mod, s!("cuvidUnmapVideoFrame64"))?,
            cuvid_destroy_decoder: load_sym(cuvid_mod, s!("cuvidDestroyDecoder"))?,
        })
    }
}

/// Probes whether NVIDIA NVDEC hardware decoding is available for (HEVC, H.264) on this machine.
pub fn probe_nvdec_caps() -> (bool, bool) {
    unsafe {
        let Some(api) = NvApi::load() else {
            return (false, false);
        };
        if (api.cu_init)(0) != 0 {
            return (false, false);
        }
        let mut dev = 0i32;
        if (api.cu_device_get)(&mut dev, 0) != 0 {
            return (false, false);
        }
        let mut ctx = std::ptr::null_mut();
        if (api.cu_ctx_create)(&mut ctx, 0, dev) != 0 || ctx.is_null() {
            return (false, false);
        }
        let mut hevc_ok = false;
        let mut h264_ok = false;
        if let Some(get_caps) = api.cuvid_get_decoder_caps {
            let mut caps = CuvidDecodeCaps {
                codec_type: CUDA_VIDEO_CODEC_HEVC,
                chroma_format: CUDA_VIDEO_CHROMA_420,
                bit_depth_minus8: 0,
                ..Default::default()
            };
            if get_caps(&mut caps) == 0 && caps.is_supported != 0 {
                hevc_ok = true;
            }
            let mut caps2 = CuvidDecodeCaps {
                codec_type: CUDA_VIDEO_CODEC_H264,
                chroma_format: CUDA_VIDEO_CHROMA_420,
                bit_depth_minus8: 0,
                ..Default::default()
            };
            if get_caps(&mut caps2) == 0 && caps2.is_supported != 0 {
                h264_ok = true;
            }
        }
        let _ = (api.cu_ctx_destroy)(ctx);
        (hevc_ok, h264_ok)
    }
}

struct RegisteredD3DTarget {
    y_tex_raw: usize,
    uv_tex_raw: usize,
    cu_y_res: *mut c_void,
    cu_uv_res: *mut c_void,
}

struct ActiveFrameCtx<'a> {
    gpu: &'a D3D11VideoEngine,
    vcam: Option<&'a mut UnityCaptureSender>,
    rotation: i32,
    render_preview: bool,
    produced: usize,
    vcam_sent: bool,
}

/// Heap-pinned state passed as `pUserData` to `cuvidCreateVideoParser`.
struct ParserState {
    api: NvApi,
    codec: VideoCodec,
    cu_ctx: *mut c_void,
    vid_lock: *mut c_void,
    decoder: *mut c_void,
    same_d3d_gpu: bool,
    d3d_reg: Option<RegisteredD3DTarget>,
    host_nv12: Vec<u8>,
    width: u32,
    height: u32,
    surface_height: u32,
    active: *mut c_void, // Points to ActiveFrameCtx ONLY during decode()
}

pub struct NvdecDecoder {
    state: Box<ParserState>,
    parser: *mut c_void,
}

impl NvdecDecoder {
    pub fn new(codec: VideoCodec, d3d_device: Option<&ID3D11Device>) -> Option<Self> {
        unsafe {
            let api = NvApi::load()?;
            if (api.cu_init)(0) != 0 {
                return None;
            }

            // Try matching the exact D3D11 adapter GPU for zero-copy CUDA->D3D11 VRAM interop!
            let mut cu_dev = -1i32;
            let mut same_d3d_gpu = false;
            if let (Some(dev), Some(get_d3d_dev)) = (d3d_device, api.cu_d3d11_get_device) {
                if let Ok(dxgi_dev) = dev.cast::<IDXGIDevice>() {
                    if let Ok(adapter) = dxgi_dev.GetAdapter() {
                        let adapter_ptr = adapter.as_raw();
                        let mut matched = 0i32;
                        if get_d3d_dev(&mut matched, adapter_ptr) == 0 {
                            cu_dev = matched;
                            same_d3d_gpu = true;
                        }
                    }
                }
            }
            if cu_dev < 0 {
                if (api.cu_device_get)(&mut cu_dev, 0) != 0 {
                    return None;
                }
            }

            let mut cu_ctx = std::ptr::null_mut();
            if (api.cu_ctx_create)(&mut cu_ctx, 0, cu_dev) != 0 || cu_ctx.is_null() {
                return None;
            }
            let mut popped = std::ptr::null_mut();
            let _ = (api.cu_ctx_pop_current)(&mut popped);

            // Verify hardware support for requested codec on this device
            let _ = (api.cu_ctx_push_current)(cu_ctx);
            let cuvid_codec = match codec {
                VideoCodec::Hevc => CUDA_VIDEO_CODEC_HEVC,
                VideoCodec::H264 => CUDA_VIDEO_CODEC_H264,
            };
            let mut supported = true;
            if let Some(get_caps) = api.cuvid_get_decoder_caps {
                let mut caps = CuvidDecodeCaps {
                    codec_type: cuvid_codec,
                    chroma_format: CUDA_VIDEO_CHROMA_420,
                    bit_depth_minus8: 0,
                    ..Default::default()
                };
                supported = get_caps(&mut caps) == 0 && caps.is_supported != 0;
            }
            let mut vid_lock = std::ptr::null_mut();
            let lock_ok = supported && (api.cuvid_ctx_lock_create)(&mut vid_lock, cu_ctx) == 0;
            let _ = (api.cu_ctx_pop_current)(&mut popped);

            if !lock_ok {
                let _ = (api.cu_ctx_destroy)(cu_ctx);
                return None;
            }

            let mut state = Box::new(ParserState {
                api,
                codec,
                cu_ctx,
                vid_lock,
                decoder: std::ptr::null_mut(),
                same_d3d_gpu,
                d3d_reg: None,
                host_nv12: Vec::new(),
                width: 1920,
                height: 1080,
                surface_height: 1088,
                active: std::ptr::null_mut(),
            });

            let state_ptr = (&mut *state) as *mut ParserState as *mut c_void;
            let mut params = CuvidParserParams {
                codec_type: cuvid_codec,
                ul_max_num_decode_surfaces: 8,
                ul_clock_rate: 1_000_000,
                ul_error_threshold: 100,
                ul_max_display_delay: 0, // Zero-reorder ultra-low latency!
                bitfields: 1,            // bAnnexb = 1
                u_reserved1: [0; 4],
                p_user_data: state_ptr,
                pfn_sequence_callback: Some(on_sequence_callback),
                pfn_decode_picture: Some(on_decode_picture),
                pfn_display_picture: Some(on_display_picture),
                pfn_get_operating_point: std::ptr::null_mut(),
                pfn_get_sei_msg: std::ptr::null_mut(),
                pv_reserved2: [std::ptr::null_mut(); 5],
                p_ext_video_info: std::ptr::null_mut(),
            };

            let mut parser = std::ptr::null_mut();
            let _ = (state.api.cu_ctx_push_current)(state.cu_ctx);
            let res = (state.api.cuvid_create_parser)(&mut parser, &mut params);
            let _ = (state.api.cu_ctx_pop_current)(&mut popped);

            if res != 0 || parser.is_null() {
                return None;
            }

            Some(Self { state, parser })
        }
    }

    pub fn mode_label(&self) -> &'static str {
        match self.state.codec {
            VideoCodec::Hevc => "H.265 NVDEC",
            VideoCodec::H264 => "H.264 NVDEC",
        }
    }

    pub fn width(&self) -> u32 {
        self.state.width
    }

    pub fn height(&self) -> u32 {
        self.state.height
    }

    pub fn decode_and_render(
        &mut self,
        annex_b: &[u8],
        timestamp_us: u64,
        rotation: i32,
        render_preview: bool,
        gpu: &D3D11VideoEngine,
        vcam: Option<&mut UnityCaptureSender>,
    ) -> (usize, bool) {
        if annex_b.is_empty() {
            return (0, false);
        }
        unsafe {
            let mut active = ActiveFrameCtx {
                gpu,
                vcam,
                rotation,
                render_preview,
                produced: 0,
                vcam_sent: false,
            };
            self.state.active = (&mut active) as *mut ActiveFrameCtx as *mut c_void;

            let _ = (self.state.api.cu_ctx_push_current)(self.state.cu_ctx);
            let mut pkt = CuvidSourceDataPacket {
                flags: CUVID_PKT_TIMESTAMP | CUVID_PKT_ENDOFPICTURE,
                payload_size: annex_b.len() as u32,
                payload: annex_b.as_ptr(),
                timestamp: timestamp_us as i64,
            };
            let _ = (self.state.api.cuvid_parse_data)(self.parser, &mut pkt);
            let mut popped = std::ptr::null_mut();
            let _ = (self.state.api.cu_ctx_pop_current)(&mut popped);

            self.state.active = std::ptr::null_mut();
            (active.produced, active.vcam_sent)
        }
    }
}

impl Drop for NvdecDecoder {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.state.api.cu_ctx_push_current)(self.state.cu_ctx);
            if !self.parser.is_null() {
                let _ = (self.state.api.cuvid_destroy_parser)(self.parser);
                self.parser = std::ptr::null_mut();
            }
            if let Some(reg) = self.state.d3d_reg.take() {
                if let Some(unreg) = self.state.api.cu_graphics_unregister {
                    let _ = unreg(reg.cu_y_res);
                    let _ = unreg(reg.cu_uv_res);
                }
            }
            if !self.state.decoder.is_null() {
                let _ = (self.state.api.cuvid_destroy_decoder)(self.state.decoder);
                self.state.decoder = std::ptr::null_mut();
            }
            if !self.state.vid_lock.is_null() {
                let _ = (self.state.api.cuvid_ctx_lock_destroy)(self.state.vid_lock);
                self.state.vid_lock = std::ptr::null_mut();
            }
            let mut popped = std::ptr::null_mut();
            let _ = (self.state.api.cu_ctx_pop_current)(&mut popped);
            if !self.state.cu_ctx.is_null() {
                let _ = (self.state.api.cu_ctx_destroy)(self.state.cu_ctx);
                self.state.cu_ctx = std::ptr::null_mut();
            }
        }
    }
}

unsafe extern "system" fn on_sequence_callback(
    user_data: *mut c_void,
    fmt: *mut CuVideoFormat,
) -> i32 {
    if user_data.is_null() || fmt.is_null() {
        return 0;
    }
    let st = &mut *(user_data as *mut ParserState);
    let f = &*fmt;

    let disp_w = (f.display_area.right - f.display_area.left).max(0) as u32;
    let disp_h = (f.display_area.bottom - f.display_area.top).max(0) as u32;
    let target_w = if disp_w >= 2 { disp_w } else { f.coded_width };
    let target_h = if disp_h >= 2 { disp_h } else { f.coded_height };
    let num_surfaces = (f.min_num_decode_surfaces as u32 + 4).clamp(6, 16);

    if !st.decoder.is_null() {
        let _ = (st.api.cuvid_destroy_decoder)(st.decoder);
        st.decoder = std::ptr::null_mut();
    }

    let mut info = CuvidDecodeCreateInfo {
        ul_width: f.coded_width,
        ul_height: f.coded_height,
        ul_num_decode_surfaces: num_surfaces,
        codec_type: f.codec,
        chroma_format: f.chroma_format,
        ul_creation_flags: CUDA_VIDEO_CREATE_PREFER_CUVID,
        bit_depth_minus8: f.bit_depth_luma_minus8 as u32,
        ul_intra_decode_only: 0,
        ul_max_width: f.coded_width.max(3840),
        ul_max_height: f.coded_height.max(2160),
        reserved1: 0,
        display_area: DisplayAreaI16 {
            left: f.display_area.left as i16,
            top: f.display_area.top as i16,
            right: f.display_area.right as i16,
            bottom: f.display_area.bottom as i16,
        },
        output_format: CUDA_VIDEO_SURFACE_NV12,
        deinterlace_mode: CUDA_VIDEO_DEINTERLACE_WEAVE,
        ul_target_width: target_w,
        ul_target_height: target_h,
        ul_num_output_surfaces: 2,
        vid_lock: st.vid_lock,
        target_rect: DisplayAreaI16 {
            left: 0,
            top: 0,
            right: target_w as i16,
            bottom: target_h as i16,
        },
        enable_histogram: 0,
        reserved2: [0; 4],
    };

    let mut dec = std::ptr::null_mut();
    if (st.api.cuvid_create_decoder)(&mut dec, &mut info) != 0 || dec.is_null() {
        return 0;
    }
    st.decoder = dec;
    st.width = target_w;
    st.height = target_h;
    st.surface_height = target_h;
    num_surfaces as i32
}

unsafe extern "system" fn on_decode_picture(
    user_data: *mut c_void,
    pic_params: *mut c_void,
) -> i32 {
    if user_data.is_null() || pic_params.is_null() {
        return 0;
    }
    let st = &mut *(user_data as *mut ParserState);
    if st.decoder.is_null() {
        return 0;
    }
    if (st.api.cuvid_decode_picture)(st.decoder, pic_params) == 0 {
        1
    } else {
        0
    }
}

unsafe extern "system" fn on_display_picture(
    user_data: *mut c_void,
    disp_info: *mut CuvidParserDispInfo,
) -> i32 {
    if user_data.is_null() || disp_info.is_null() {
        return 1;
    }
    let st = &mut *(user_data as *mut ParserState);
    if st.decoder.is_null() || st.active.is_null() {
        return 1;
    }
    let info = &*disp_info;
    let active = &mut *(st.active as *mut ActiveFrameCtx);

    let mut proc_params: CuvidProcParams = std::mem::zeroed();
    proc_params.progressive_frame = info.progressive_frame;
    proc_params.top_field_first = info.top_field_first;

    let mut dev_ptr = 0u64;
    let mut src_pitch = 0u32;
    if (st.api.cuvid_map_frame64)(
        st.decoder,
        info.picture_index,
        &mut dev_ptr,
        &mut src_pitch,
        &mut proc_params,
    ) != 0
    {
        return 1;
    }

    let w = st.width;
    let h = st.height;
    let surf_h = st.surface_height;
    let mut rendered_via_d3d_interop = false;

    // Path A: Zero-copy VRAM-to-VRAM CUDA -> D3D11 texture DMA!
    if st.same_d3d_gpu
        && st.api.cu_graphics_d3d11_register.is_some()
        && st.api.cu_graphics_map.is_some()
        && st.api.cu_graphics_unmap.is_some()
        && st.api.cu_graphics_subres_array.is_some()
    {
        let api_ref = &st.api;
        let reg_slot = &mut st.d3d_reg;
        let (ok, vcam_sent) = active.gpu.process_nv12_cuda_target(
            w,
            h,
            active.rotation,
            active.render_preview,
            active.vcam.as_deref_mut(),
            |y_tex: &ID3D11Texture2D, uv_tex: &ID3D11Texture2D| {
                copy_cuda_nv12_to_d3d11_arrays(
                    api_ref,
                    reg_slot,
                    y_tex,
                    uv_tex,
                    dev_ptr,
                    src_pitch as usize,
                    w as usize,
                    h as usize,
                    surf_h as usize,
                )
            },
        );
        if ok {
            rendered_via_d3d_interop = true;
            active.vcam_sent = vcam_sent;
            active.produced += 1;
        } else {
            st.same_d3d_gpu = false;
        }
    }

    // Path B: Fallback Device -> Host memcpy2D -> AVX2 direct VCam + D3D11 preview
    if !rendered_via_d3d_interop {
        let w_us = w as usize;
        let h_us = h as usize;
        let needed = w_us * h_us * 3 / 2;
        if st.host_nv12.len() < needed {
            st.host_nv12.resize(needed, 0);
        }
        let cp_y = CudaMemcpy2D {
            src_x_in_bytes: 0,
            src_y: 0,
            src_memory_type: CU_MEMORYTYPE_DEVICE,
            src_host: std::ptr::null(),
            src_device: dev_ptr,
            src_array: std::ptr::null_mut(),
            src_pitch: src_pitch as usize,
            dst_x_in_bytes: 0,
            dst_y: 0,
            dst_memory_type: CU_MEMORYTYPE_HOST,
            dst_host: st.host_nv12.as_mut_ptr() as *mut c_void,
            dst_device: 0,
            dst_array: std::ptr::null_mut(),
            dst_pitch: w_us,
            width_in_bytes: w_us,
            height: h_us,
        };
        let cp_uv = CudaMemcpy2D {
            src_device: dev_ptr + (src_pitch as u64) * (surf_h as u64),
            dst_host: st.host_nv12.as_mut_ptr().add(w_us * h_us) as *mut c_void,
            height: h_us / 2,
            ..cp_y
        };
        if (st.api.cu_memcpy_2d)(&cp_y) == 0 && (st.api.cu_memcpy_2d)(&cp_uv) == 0 {
            let y_ptr = st.host_nv12.as_ptr();
            let uv_ptr = y_ptr.add(w_us * h_us);
            active.vcam_sent = active.gpu.process_nv12_cpu(
                y_ptr,
                w_us,
                uv_ptr,
                w_us,
                w,
                h,
                active.rotation,
                active.render_preview,
                active.vcam.as_deref_mut(),
            );
            active.produced += 1;
        }
    }

    let _ = (st.api.cuvid_unmap_frame64)(st.decoder, dev_ptr);
    1
}

unsafe fn copy_cuda_nv12_to_d3d11_arrays(
    api: &NvApi,
    reg_slot: &mut Option<RegisteredD3DTarget>,
    y_tex: &ID3D11Texture2D,
    uv_tex: &ID3D11Texture2D,
    dev_ptr: u64,
    src_pitch: usize,
    w: usize,
    h: usize,
    surf_h: usize,
) -> bool {
    let y_raw = y_tex.as_raw() as usize;
    let uv_raw = uv_tex.as_raw() as usize;

    let need_register = match reg_slot {
        Some(r) => r.y_tex_raw != y_raw || r.uv_tex_raw != uv_raw,
        None => true,
    };
    if need_register {
        if let Some(old) = reg_slot.take() {
            if let Some(unreg) = api.cu_graphics_unregister {
                let _ = unreg(old.cu_y_res);
                let _ = unreg(old.cu_uv_res);
            }
        }
        let reg_fn = api.cu_graphics_d3d11_register.unwrap();
        let mut cu_y = std::ptr::null_mut();
        let mut cu_uv = std::ptr::null_mut();
        if reg_fn(&mut cu_y, y_tex.as_raw(), CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD) != 0
            || reg_fn(&mut cu_uv, uv_tex.as_raw(), CU_GRAPHICS_REGISTER_FLAGS_WRITE_DISCARD) != 0
        {
            if let Some(unreg) = api.cu_graphics_unregister {
                if !cu_y.is_null() {
                    let _ = unreg(cu_y);
                }
                if !cu_uv.is_null() {
                    let _ = unreg(cu_uv);
                }
            }
            return false;
        }
        *reg_slot = Some(RegisteredD3DTarget {
            y_tex_raw: y_raw,
            uv_tex_raw: uv_raw,
            cu_y_res: cu_y,
            cu_uv_res: cu_uv,
        });
    }

    let reg = reg_slot.as_ref().unwrap();
    let mut resources = [reg.cu_y_res, reg.cu_uv_res];
    let map_fn = api.cu_graphics_map.unwrap();
    let unmap_fn = api.cu_graphics_unmap.unwrap();
    let arr_fn = api.cu_graphics_subres_array.unwrap();

    if map_fn(2, resources.as_mut_ptr(), std::ptr::null_mut()) != 0 {
        return false;
    }

    let mut ok = false;
    let mut arr_y = std::ptr::null_mut();
    let mut arr_uv = std::ptr::null_mut();
    if arr_fn(&mut arr_y, reg.cu_y_res, 0, 0) == 0 && arr_fn(&mut arr_uv, reg.cu_uv_res, 0, 0) == 0
    {
        let cp_y = CudaMemcpy2D {
            src_x_in_bytes: 0,
            src_y: 0,
            src_memory_type: CU_MEMORYTYPE_DEVICE,
            src_host: std::ptr::null(),
            src_device: dev_ptr,
            src_array: std::ptr::null_mut(),
            src_pitch,
            dst_x_in_bytes: 0,
            dst_y: 0,
            dst_memory_type: CU_MEMORYTYPE_ARRAY,
            dst_host: std::ptr::null_mut(),
            dst_device: 0,
            dst_array: arr_y,
            dst_pitch: 0,
            width_in_bytes: w,
            height: h,
        };
        let cp_uv = CudaMemcpy2D {
            src_device: dev_ptr + (src_pitch as u64) * (surf_h as u64),
            dst_array: arr_uv,
            height: h / 2,
            ..cp_y
        };
        ok = (api.cu_memcpy_2d)(&cp_y) == 0 && (api.cu_memcpy_2d)(&cp_uv) == 0;
    }

    let _ = unmap_fn(2, resources.as_mut_ptr(), std::ptr::null_mut());
    ok
}
