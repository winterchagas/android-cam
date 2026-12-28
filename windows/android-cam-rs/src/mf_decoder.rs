use std::ffi::c_void;

use windows::core::{GUID, Interface};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFActivate, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, IMFSample,
    IMFTransform, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFShutdown, MFStartup,
    MFTEnumEx, MFMediaType_Video, MFVideoArea, MFVideoFormat_H264, MFVideoFormat_HEVC,
    MFVideoFormat_NV12, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_GEOMETRIC_APERTURE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE,
    MF_VERSION, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFSTARTUP_NOSOCKET,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

use crate::protocol::VideoCodec;

const CLSID_CMSH264_DECODER_MFT: GUID = GUID::from_u128(0x62ce7e72_4c71_4d20_b15d_452831a87d9d);
const CODECAPI_AVDEC_VIDEO_ACCEL_H264: GUID =
    GUID::from_u128(0xf7db8a2f_4f48_4ee8_ae31_8b6ebe558ae2);

/// Probes whether a Windows Media Foundation HEVC decoder MFT (OEM/Store extension) is installed.
pub fn probe_hevc_mft_available() -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
            return false;
        }
        let ok = create_hevc_mft().is_some();
        let _ = MFShutdown();
        ok
    }
}

unsafe fn create_hevc_mft() -> Option<IMFTransform> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_HEVC,
    };
    let mut activates_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    let flags = MFT_ENUM_FLAG_HARDWARE
        | MFT_ENUM_FLAG_SYNCMFT
        | MFT_ENUM_FLAG_LOCALMFT
        | MFT_ENUM_FLAG_ASYNCMFT
        | MFT_ENUM_FLAG_SORTANDFILTER;

    if MFTEnumEx(
        MFT_CATEGORY_VIDEO_DECODER,
        flags,
        Some(&input),
        None,
        &mut activates_ptr,
        &mut count,
    )
    .is_err()
        || count == 0
        || activates_ptr.is_null()
    {
        return None;
    }

    let slice = std::slice::from_raw_parts_mut(activates_ptr, count as usize);
    let mut result = None;
    for slot in slice.iter_mut() {
        if let Some(act) = slot.take() {
            if result.is_none() {
                if let Ok(mft) = act.ActivateObject::<IMFTransform>() {
                    result = Some(mft);
                }
            }
        }
    }
    CoTaskMemFree(Some(activates_ptr as *const c_void));
    result
}

pub enum DecodedMfFrame<'a> {
    Gpu {
        tex: &'a ID3D11Texture2D,
        subresource: u32,
        crop_x: u32,
        crop_y: u32,
        crop_w: u32,
        crop_h: u32,
    },
    CpuNv12 {
        y_ptr: *const u8,
        y_stride: usize,
        uv_ptr: *const u8,
        uv_stride: usize,
        width: u32,
        height: u32,
    },
}

pub struct MfVideoDecoder {
    codec: VideoCodec,
    mft: IMFTransform,
    mf_started: bool,
    input_sample: Option<IMFSample>,
    input_buf: Option<IMFMediaBuffer>,
    input_cap: u32,
    sw_out_sample: Option<IMFSample>,
    sw_out_buf: Option<IMFMediaBuffer>,
    sw_out_cap: u32,
    provides_samples: bool,
    pub is_hardware: bool,
    coded_w: u32,
    coded_h: u32,
    crop_x: u32,
    crop_y: u32,
    crop_w: u32,
    crop_h: u32,
    default_stride: u32,
}

impl MfVideoDecoder {
    pub fn new(
        codec: VideoCodec,
        dxgi_mgr: Option<&IMFDXGIDeviceManager>,
        initial_w: u32,
        initial_h: u32,
    ) -> Option<Self> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).ok()?;

            let mft: IMFTransform = match codec {
                VideoCodec::H264 => {
                    match CoCreateInstance(&CLSID_CMSH264_DECODER_MFT, None, CLSCTX_INPROC_SERVER) {
                        Ok(m) => m,
                        Err(_) => {
                            let _ = MFShutdown();
                            return None;
                        }
                    }
                }
                VideoCodec::Hevc => match create_hevc_mft() {
                    Some(m) => m,
                    None => {
                        let _ = MFShutdown();
                        return None;
                    }
                },
            };

            if let Ok(attrs) = mft.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                if codec == VideoCodec::H264 {
                    let _ = attrs.SetUINT32(&CODECAPI_AVDEC_VIDEO_ACCEL_H264, 1);
                }
            }

            let mut is_hardware = false;
            if let Some(mgr) = dxgi_mgr {
                let mgr_ptr = mgr.as_raw() as usize;
                if mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr_ptr).is_ok() {
                    is_hardware = true;
                }
            }

            let mut dec = Self {
                codec,
                mft,
                mf_started: true,
                input_sample: None,
                input_buf: None,
                input_cap: 0,
                sw_out_sample: None,
                sw_out_buf: None,
                sw_out_cap: 0,
                provides_samples: false,
                is_hardware,
                coded_w: initial_w,
                coded_h: initial_h,
                crop_x: 0,
                crop_y: 0,
                crop_w: initial_w,
                crop_h: initial_h,
                default_stride: initial_w,
            };

            if !dec.configure_input_type(initial_w, initial_h) {
                return None;
            }
            if !dec.select_nv12_output_type() {
                if dec.is_hardware {
                    let _ = dec.mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
                    dec.is_hardware = false;
                    if !dec.select_nv12_output_type() {
                        return None;
                    }
                } else {
                    return None;
                }
            }

            let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = dec.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
            dec.update_output_metadata();
            Some(dec)
        }
    }

    pub fn mode_label(&self) -> &'static str {
        match (self.codec, self.is_hardware) {
            (VideoCodec::Hevc, true) => "H.265 DXVA",
            (VideoCodec::Hevc, false) => "H.265 SW",
            (VideoCodec::H264, true) => "H.264 DXVA",
            (VideoCodec::H264, false) => "H.264 SW",
        }
    }

    pub fn width(&self) -> u32 {
        self.crop_w
    }

    pub fn height(&self) -> u32 {
        self.crop_h
    }

    pub fn flush(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }

    pub fn decode<F>(
        &mut self,
        annex_b: &[u8],
        timestamp_us: u64,
        mut on_frame: F,
    ) -> usize
    where
        F: FnMut(DecodedMfFrame<'_>),
    {
        if annex_b.is_empty() {
            return 0;
        }
        unsafe {
            if !self.prepare_input_sample(annex_b, timestamp_us) {
                return 0;
            }
            let sample = self.input_sample.as_ref().unwrap();
            let mut total = 0;
            if self.mft.ProcessInput(0, sample, 0).is_err() {
                total += self.drain_outputs(&mut on_frame);
                let sample = self.input_sample.as_ref().unwrap();
                if self.mft.ProcessInput(0, sample, 0).is_err() {
                    return total;
                }
            }
            total + self.drain_outputs(&mut on_frame)
        }
    }

    unsafe fn drain_outputs<F>(&mut self, on_frame: &mut F) -> usize
    where
        F: FnMut(DecodedMfFrame<'_>),
    {
        let mut produced = 0;
        for _ in 0..8 {
            let mut out_buf = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(None),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            };
            if !self.provides_samples {
                if !self.ensure_sw_output_sample() {
                    break;
                }
                if let Some(ref buf) = self.sw_out_buf {
                    let _ = buf.SetCurrentLength(0);
                }
                out_buf.pSample = std::mem::ManuallyDrop::new(self.sw_out_sample.clone());
            }

            let mut status = 0u32;
            let res = self.mft.ProcessOutput(0, std::slice::from_mut(&mut out_buf), &mut status);
            let _events = std::mem::ManuallyDrop::into_inner(out_buf.pEvents);
            let sample_opt = std::mem::ManuallyDrop::into_inner(out_buf.pSample);

            match res {
                Ok(()) => {
                    if let Some(sample) = sample_opt {
                        if self.dispatch_sample(&sample, on_frame) {
                            produced += 1;
                        }
                    }
                }
                Err(e) => {
                    let code = e.code();
                    if code == MF_E_TRANSFORM_NEED_MORE_INPUT {
                        break;
                    }
                    if code == MF_E_TRANSFORM_STREAM_CHANGE {
                        if !self.select_nv12_output_type() {
                            break;
                        }
                        self.update_output_metadata();
                        continue;
                    }
                    break;
                }
            }
        }
        produced
    }

    unsafe fn dispatch_sample<F>(&self, sample: &IMFSample, on_frame: &mut F) -> bool
    where
        F: FnMut(DecodedMfFrame<'_>),
    {
        let Ok(media_buf) = sample.GetBufferByIndex(0) else { return false };

        // Path A: Hardware DXVA ID3D11Texture2D in GPU VRAM
        if let Ok(dxgi_buf) = media_buf.cast::<IMFDXGIBuffer>() {
            let mut raw_tex: *mut c_void = std::ptr::null_mut();
            if dxgi_buf.GetResource(&ID3D11Texture2D::IID, &mut raw_tex).is_ok() && !raw_tex.is_null() {
                let tex = ID3D11Texture2D::from_raw(raw_tex);
                let sub_idx = dxgi_buf.GetSubresourceIndex().unwrap_or(0);
                on_frame(DecodedMfFrame::Gpu {
                    tex: &tex,
                    subresource: sub_idx,
                    crop_x: self.crop_x,
                    crop_y: self.crop_y,
                    crop_w: self.crop_w,
                    crop_h: self.crop_h,
                });
                return true;
            }
        }

        // Path B: CPU NV12 via IMF2DBuffer
        if let Ok(buf2d) = media_buf.cast::<IMF2DBuffer>() {
            let mut scan0 = std::ptr::null_mut();
            let mut pitch = 0i32;
            if buf2d.Lock2D(&mut scan0, &mut pitch).is_ok() && !scan0.is_null() {
                let stride = pitch.unsigned_abs() as usize;
                let y_ptr = scan0.add(self.crop_y as usize * stride + self.crop_x as usize);
                let uv_ptr = scan0.add(
                    self.coded_h as usize * stride
                        + (self.crop_y as usize >> 1) * stride
                        + (self.crop_x as usize & !1),
                );
                on_frame(DecodedMfFrame::CpuNv12 {
                    y_ptr,
                    y_stride: stride,
                    uv_ptr,
                    uv_stride: stride,
                    width: self.crop_w,
                    height: self.crop_h,
                });
                let _ = buf2d.Unlock2D();
                return true;
            }
        }

        // Path C: Contiguous IMFMediaBuffer
        let mut ptr = std::ptr::null_mut();
        let mut cur_len = 0u32;
        if media_buf.Lock(&mut ptr, None, Some(&mut cur_len)).is_ok() && !ptr.is_null() {
            let stride = self.default_stride.max(self.coded_w) as usize;
            if (cur_len as usize) >= stride * self.coded_h as usize * 3 / 2 {
                let y_ptr = ptr.add(self.crop_y as usize * stride + self.crop_x as usize);
                let uv_ptr = ptr.add(
                    self.coded_h as usize * stride
                        + (self.crop_y as usize >> 1) * stride
                        + (self.crop_x as usize & !1),
                );
                on_frame(DecodedMfFrame::CpuNv12 {
                    y_ptr,
                    y_stride: stride,
                    uv_ptr,
                    uv_stride: stride,
                    width: self.crop_w,
                    height: self.crop_h,
                });
                let _ = media_buf.Unlock();
                return true;
            }
            let _ = media_buf.Unlock();
        }
        false
    }

    unsafe fn prepare_input_sample(&mut self, data: &[u8], timestamp_us: u64) -> bool {
        let len = data.len() as u32;
        if self.input_sample.is_none() || self.input_buf.is_none() || self.input_cap < len {
            let cap = len.max(256 * 1024);
            let Ok(sample) = MFCreateSample() else { return false };
            let Ok(buf) = MFCreateMemoryBuffer(cap) else { return false };
            if sample.AddBuffer(&buf).is_err() {
                return false;
            }
            self.input_sample = Some(sample);
            self.input_buf = Some(buf);
            self.input_cap = cap;
        }
        let buf = self.input_buf.as_ref().unwrap();
        let mut dst = std::ptr::null_mut();
        if buf.Lock(&mut dst, None, None).is_err() || dst.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        let _ = buf.Unlock();
        let _ = buf.SetCurrentLength(len);
        let sample = self.input_sample.as_ref().unwrap();
        let _ = sample.SetSampleTime((timestamp_us as i64).saturating_mul(10));
        let _ = sample.SetSampleDuration(166_667);
        true
    }

    unsafe fn ensure_sw_output_sample(&mut self) -> bool {
        let mut needed = (self.coded_w * self.coded_h * 3 / 2 + 4096).max(self.sw_out_cap);
        if let Ok(info) = self.mft.GetOutputStreamInfo(0) {
            if info.cbSize > needed {
                needed = info.cbSize;
            }
        }
        if self.sw_out_sample.is_some() && self.sw_out_cap >= needed {
            return true;
        }
        let Ok(sample) = MFCreateSample() else { return false };
        let Ok(buf) = MFCreateMemoryBuffer(needed) else { return false };
        if sample.AddBuffer(&buf).is_err() {
            return false;
        }
        self.sw_out_sample = Some(sample);
        self.sw_out_buf = Some(buf);
        self.sw_out_cap = needed;
        true
    }

    unsafe fn configure_input_type(&self, w: u32, h: u32) -> bool {
        let Ok(mt) = MFCreateMediaType() else { return false };
        let subtype = match self.codec {
            VideoCodec::H264 => MFVideoFormat_H264,
            VideoCodec::Hevc => MFVideoFormat_HEVC,
        };
        let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
        let _ = mt.SetGUID(&MF_MT_SUBTYPE, &subtype);
        let _ = mt.SetUINT32(&MF_MT_INTERLACE_MODE, 2);
        let _ = mt.SetUINT64(&MF_MT_FRAME_SIZE, ((w as u64) << 32) | (h as u64));
        self.mft.SetInputType(0, &mt, 0).is_ok()
    }

    unsafe fn select_nv12_output_type(&self) -> bool {
        for idx in 0..32u32 {
            let Ok(mt) = self.mft.GetOutputAvailableType(0, idx) else { break };
            if let Ok(sub) = mt.GetGUID(&MF_MT_SUBTYPE) {
                if sub == MFVideoFormat_NV12 && self.mft.SetOutputType(0, &mt, 0).is_ok() {
                    return true;
                }
            }
        }
        false
    }

    unsafe fn update_output_metadata(&mut self) {
        if let Ok(info) = self.mft.GetOutputStreamInfo(0) {
            let provide_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            self.provides_samples = (info.dwFlags & provide_mask) != 0;
        }
        let Ok(mt) = self.mft.GetOutputCurrentType(0) else { return };
        if let Ok(fs) = mt.GetUINT64(&MF_MT_FRAME_SIZE) {
            self.coded_w = (fs >> 32) as u32;
            self.coded_h = (fs & 0xFFFF_FFFF) as u32;
        }
        self.default_stride = mt
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|s| (s as i32).unsigned_abs())
            .unwrap_or(self.coded_w)
            .max(self.coded_w);

        let mut area = MFVideoArea::default();
        let area_bytes = std::slice::from_raw_parts_mut(
            &mut area as *mut MFVideoArea as *mut u8,
            std::mem::size_of::<MFVideoArea>(),
        );
        let has_crop = mt
            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, area_bytes, None)
            .is_ok()
            || mt
                .GetBlob(&MF_MT_GEOMETRIC_APERTURE, area_bytes, None)
                .is_ok();
        if has_crop && area.Area.cx > 0 && area.Area.cy > 0 {
            self.crop_x = area.OffsetX.value.max(0) as u32;
            self.crop_y = area.OffsetY.value.max(0) as u32;
            self.crop_w = area.Area.cx as u32;
            self.crop_h = area.Area.cy as u32;
        } else {
            self.crop_x = 0;
            self.crop_y = 0;
            self.crop_w = self.coded_w;
            self.crop_h = self.coded_h;
        }
    }
}

impl Drop for MfVideoDecoder {
    fn drop(&mut self) {
        self.sw_out_buf = None;
        self.sw_out_sample = None;
        self.input_buf = None;
        self.input_sample = None;
        if self.mf_started {
            self.mf_started = false;
            unsafe {
                let _ = MFShutdown();
            }
        }
    }
}
