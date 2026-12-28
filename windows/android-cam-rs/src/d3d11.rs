use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::{s, Interface};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_RENDER_TARGET,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC, D3D11_COMPARISON_NEVER, D3D11_CPU_ACCESS_READ,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_MAP_WRITE_DISCARD, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_DYNAMIC,
    D3D11_USAGE_STAGING, D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_PRESENT_DO_NOT_WAIT,
    DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_EFFECT_DISCARD,
    DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12,
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager};

use crate::simd;
use crate::vcam::UnityCaptureSender;

const HLSL_SOURCE: &str = r#"
cbuffer Params : register(b0) {
    float2 uvScale;
    float2 uvOffset;
    int rotQuarter;
    int flipY;
    float2 pad;
};

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut VSMain(uint id : SV_VertexID) {
    VSOut o;
    float2 p = float2((id << 1) & 2, id & 2);
    o.pos = float4(p * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.uv = p;
    return o;
}

Texture2D<float>  texY    : register(t0);
Texture2D<float2> texUV   : register(t1);
Texture2D<float4> texRgba : register(t0);
SamplerState      samp    : register(s0);

float2 TransformUV(float2 uv) {
    float2 o = uv;
    if (flipY != 0) o.y = 1.0 - o.y;
    float2 s;
    if (rotQuarter == 1)      s = float2(o.y, 1.0 - o.x);
    else if (rotQuarter == 2) s = float2(1.0 - o.x, 1.0 - o.y);
    else if (rotQuarter == 3) s = float2(1.0 - o.y, o.x);
    else                      s = o;
    return uvOffset + s * uvScale;
}

float4 PSNv12(VSOut i) : SV_Target {
    float2 uv = TransformUV(i.uv);
    float y = (texY.Sample(samp, uv).r - 0.0627451) * 1.1643836;
    float2 cbcr = texUV.Sample(samp, uv).rg - 0.5019608;
    float r = y + 1.7927411 * cbcr.y;
    float g = y - 0.2132486 * cbcr.x - 0.5329093 * cbcr.y;
    float b = y + 2.1124018 * cbcr.x;
    return float4(saturate(float3(r, g, b)), 1.0);
}

float4 PSRgba(VSOut i) : SV_Target {
    return float4(texRgba.Sample(samp, TransformUV(i.uv)).rgb, 1.0);
}
"#;

#[repr(C)]
struct ShaderParams {
    uv_scale_x: f32,
    uv_scale_y: f32,
    uv_offset_x: f32,
    uv_offset_y: f32,
    rot_quarter: i32,
    flip_y: i32,
    pad0: f32,
    pad1: f32,
}

struct GpuInner {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps_nv12: ID3D11PixelShader,
    ps_rgba: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    const_buf: ID3D11Buffer,

    swap_chain: Option<IDXGISwapChain1>,
    back_rtv: Option<ID3D11RenderTargetView>,
    swap_w: u32,
    swap_h: u32,
    swap_flip: bool,

    // Reusable NV12 GPU texture (DXVA CopySubresourceRegion target)
    nv12_tex: Option<ID3D11Texture2D>,
    nv12_srv_y: Option<ID3D11ShaderResourceView>,
    nv12_srv_uv: Option<ID3D11ShaderResourceView>,
    nv12_w: u32,
    nv12_h: u32,

    // Reusable dynamic Y + UV textures (CPU NV12 upload)
    cpu_y_tex: Option<ID3D11Texture2D>,
    cpu_y_srv: Option<ID3D11ShaderResourceView>,
    cpu_uv_tex: Option<ID3D11Texture2D>,
    cpu_uv_srv: Option<ID3D11ShaderResourceView>,
    cpu_nv12_w: u32,
    cpu_nv12_h: u32,

    // Reusable DEFAULT Y + UV textures (for zero-copy NVIDIA CUDA->D3D11 DMA!)
    cuda_y_tex: Option<ID3D11Texture2D>,
    cuda_y_srv: Option<ID3D11ShaderResourceView>,
    cuda_uv_tex: Option<ID3D11Texture2D>,
    cuda_uv_srv: Option<ID3D11ShaderResourceView>,
    cuda_w: u32,
    cuda_h: u32,

    // Reusable dynamic RGBA texture (legacy WIC JPEG)
    rgba_tex: Option<ID3D11Texture2D>,
    rgba_srv: Option<ID3D11ShaderResourceView>,
    rgba_w: u32,
    rgba_h: u32,

    // VirtualCam RenderTarget + ping-pong double-buffered staging textures
    vcam_rt: Option<ID3D11Texture2D>,
    vcam_rtv: Option<ID3D11RenderTargetView>,
    vcam_stg0: Option<ID3D11Texture2D>,
    vcam_stg1: Option<ID3D11Texture2D>,
    vcam_write_slot: usize,
    vcam_has_prev: bool,
    vcam_last_tick: Option<Instant>,
    vcam_w: u32,
    vcam_h: u32,
}

unsafe impl Send for GpuInner {}

pub struct D3D11VideoEngine {
    inner: Option<Mutex<GpuInner>>,
    device_raw: Option<ID3D11Device>,
    dxgi_manager: Option<IMFDXGIDeviceManager>,
    pub supports_nv12_srv: bool,
}

unsafe impl Send for D3D11VideoEngine {}
unsafe impl Sync for D3D11VideoEngine {}

impl D3D11VideoEngine {
    pub fn new() -> Self {
        match Self::try_init() {
            Some(eng) => eng,
            None => Self {
                inner: None,
                device_raw: None,
                dxgi_manager: None,
                supports_nv12_srv: false,
            },
        }
    }

    pub fn is_ready(&self) -> bool {
        self.inner.is_some()
    }

    pub fn device(&self) -> Option<&ID3D11Device> {
        self.device_raw.as_ref()
    }

    pub fn dxgi_manager(&self) -> Option<&IMFDXGIDeviceManager> {
        self.dxgi_manager.as_ref()
    }

    fn try_init() -> Option<Self> {
        unsafe {
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            let mut device = None;
            let mut context = None;

            let hr = D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            );
            if hr.is_err() {
                let _ = D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_HARDWARE,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                );
            }
            if device.is_none() {
                let _ = D3D11CreateDevice(
                    None,
                    D3D_DRIVER_TYPE_WARP,
                    None,
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                );
            }
            let device = device?;
            let context = context?;

            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            let mut reset_token = 0u32;
            let mut dxgi_mgr = None;
            if MFCreateDXGIDeviceManager(&mut reset_token, &mut dxgi_mgr).is_ok() {
                if let Some(ref mgr) = dxgi_mgr {
                    if mgr.ResetDevice(&device, reset_token).is_err() {
                        dxgi_mgr = None;
                    }
                }
            }

            let (vs, ps_nv12, ps_rgba) = compile_shaders(&device)?;
            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&samp_desc, Some(&mut sampler)).ok()?;
            let sampler = sampler?;

            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<ShaderParams>() as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                ..Default::default()
            };
            let mut const_buf = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut const_buf)).ok()?;
            let const_buf = const_buf?;

            let mut inner = GpuInner {
                device: device.clone(),
                context,
                vs,
                ps_nv12,
                ps_rgba,
                sampler,
                const_buf,
                swap_chain: None,
                back_rtv: None,
                swap_w: 0,
                swap_h: 0,
                swap_flip: false,
                nv12_tex: None,
                nv12_srv_y: None,
                nv12_srv_uv: None,
                nv12_w: 0,
                nv12_h: 0,
                cpu_y_tex: None,
                cpu_y_srv: None,
                cpu_uv_tex: None,
                cpu_uv_srv: None,
                cpu_nv12_w: 0,
                cpu_nv12_h: 0,
                cuda_y_tex: None,
                cuda_y_srv: None,
                cuda_uv_tex: None,
                cuda_uv_srv: None,
                cuda_w: 0,
                cuda_h: 0,
                rgba_tex: None,
                rgba_srv: None,
                rgba_w: 0,
                rgba_h: 0,
                vcam_rt: None,
                vcam_rtv: None,
                vcam_stg0: None,
                vcam_stg1: None,
                vcam_write_slot: 0,
                vcam_has_prev: false,
                vcam_last_tick: None,
                vcam_w: 0,
                vcam_h: 0,
            };

            let supports_nv12_srv = inner.ensure_nv12_resources(64, 64);
            inner.nv12_tex = None;
            inner.nv12_srv_y = None;
            inner.nv12_srv_uv = None;
            inner.nv12_w = 0;
            inner.nv12_h = 0;

            Some(Self {
                device_raw: Some(device),
                dxgi_manager: dxgi_mgr,
                supports_nv12_srv,
                inner: Some(Mutex::new(inner)),
            })
        }
    }

    pub fn attach_window(&self, hwnd: HWND, width: u32, height: u32) -> bool {
        let Some(ref m) = self.inner else { return false };
        let Ok(mut g) = m.lock() else { return false };
        unsafe {
            g.back_rtv = None;
            g.swap_chain = None;
            let w = width.max(2);
            let h = height.max(2);

            let Ok(dxgi_dev) = g.device.cast::<IDXGIDevice>() else { return false };
            let Ok(adapter) = dxgi_dev.GetAdapter() else { return false };
            let Ok(factory) = adapter.GetParent::<IDXGIFactory2>() else { return false };

            // Use windowed DISCARD swap chain (BufferCount = 1) so Present(0, 0) never stalls
            // the low-latency decoder/virtual-camera thread on DWM VSync cadence.
            let mut desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 1,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: 0,
            };
            let sc = match factory.CreateSwapChainForHwnd(&g.device, hwnd, &desc, None, None) {
                Ok(s) => {
                    g.swap_flip = false;
                    s
                }
                Err(_) => {
                    desc.BufferCount = 2;
                    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
                    match factory.CreateSwapChainForHwnd(&g.device, hwnd, &desc, None, None) {
                        Ok(s) => {
                            g.swap_flip = true;
                            s
                        }
                        Err(_) => return false,
                    }
                }
            };
            g.swap_w = w;
            g.swap_h = h;
            g.swap_chain = Some(sc);
            g.create_back_rtv()
        }
    }

    pub fn resize_window(&self, width: u32, height: u32) {
        if width < 2 || height < 2 {
            return;
        }
        let Some(ref m) = self.inner else { return };
        let Ok(mut g) = m.lock() else { return };
        if g.swap_chain.is_none() || (g.swap_w == width && g.swap_h == height) {
            return;
        }
        unsafe {
            g.back_rtv = None;
            if let Some(ref sc) = g.swap_chain {
                if sc.ResizeBuffers(0, width, height, DXGI_FORMAT_B8G8R8A8_UNORM, windows::Win32::Graphics::Dxgi::DXGI_SWAP_CHAIN_FLAG(0)).is_ok() {
                    g.swap_w = width;
                    g.swap_h = height;
                    g.create_back_rtv();
                }
            }
        }
    }

    pub fn clear_preview(&self) {
        let Some(ref m) = self.inner else { return };
        let Ok(g) = m.lock() else { return };
        unsafe {
            if let (Some(ref sc), Some(ref rtv)) = (&g.swap_chain, &g.back_rtv) {
                let bg = [11.0 / 255.0, 18.0 / 255.0, 32.0 / 255.0, 1.0];
                g.context.ClearRenderTargetView(rtv, &bg);
                let flags = if g.swap_flip { DXGI_PRESENT_DO_NOT_WAIT } else { DXGI_PRESENT(0) };
                let _ = sc.Present(0, flags);
            }
        }
    }

    /// Zero-copy DXVA GPU path: copies NV12 texture array slice in VRAM, renders preview + VCam.
    pub fn process_nv12_gpu_texture(
        &self,
        src_tex: &ID3D11Texture2D,
        subresource: u32,
        crop_x: u32,
        crop_y: u32,
        crop_w: u32,
        crop_h: u32,
        rotation_degrees: i32,
        render_preview: bool,
        vcam: Option<&mut UnityCaptureSender>,
    ) -> (bool, bool) {
        if !self.supports_nv12_srv {
            return (false, false);
        }
        let Some(ref m) = self.inner else { return (false, false) };
        let Ok(mut g) = m.lock() else { return (false, false) };
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            src_tex.GetDesc(&mut desc);
            let tex_w = desc.Width;
            let tex_h = desc.Height;
            if tex_w < 2 || tex_h < 2 || !g.ensure_nv12_resources(tex_w, tex_h) {
                return (false, false);
            }
            let dst_tex = g.nv12_tex.as_ref().unwrap().clone();
            g.context.CopySubresourceRegion(&dst_tex, 0, 0, 0, 0, src_tex, subresource, None);

            let srv_y = g.nv12_srv_y.as_ref().unwrap().clone();
            let srv_uv = g.nv12_srv_uv.as_ref().unwrap().clone();
            let uv_sx = crop_w as f32 / tex_w as f32;
            let uv_sy = crop_h as f32 / tex_h as f32;
            let uv_ox = crop_x as f32 / tex_w as f32;
            let uv_oy = crop_y as f32 / tex_h as f32;

            let vcam_sent = g.render_nv12_srvs(
                &srv_y, &srv_uv, crop_w, crop_h, uv_sx, uv_sy, uv_ox, uv_oy,
                rotation_degrees, render_preview, vcam,
            );
            (true, vcam_sent)
        }
    }

    /// Provides persistent DEFAULT R8 (Y) + R8G8 (UV) D3D11 textures for zero-copy CUDA->D3D11 VRAM DMA,
    /// then invokes [fill_fn] while holding the GPU lock and immediately renders Preview + VirtualCam!
    pub fn process_nv12_cuda_target<F>(
        &self,
        width: u32,
        height: u32,
        rotation_degrees: i32,
        render_preview: bool,
        vcam: Option<&mut UnityCaptureSender>,
        fill_fn: F,
    ) -> (bool, bool)
    where
        F: FnOnce(&ID3D11Texture2D, &ID3D11Texture2D) -> bool,
    {
        let Some(ref m) = self.inner else { return (false, false) };
        let Ok(mut g) = m.lock() else { return (false, false) };
        unsafe {
            if !g.ensure_cuda_nv12_resources(width, height) {
                return (false, false);
            }
            let y_tex = g.cuda_y_tex.as_ref().unwrap().clone();
            let uv_tex = g.cuda_uv_tex.as_ref().unwrap().clone();
            if !fill_fn(&y_tex, &uv_tex) {
                return (false, false);
            }
            let srv_y = g.cuda_y_srv.as_ref().unwrap().clone();
            let srv_uv = g.cuda_uv_srv.as_ref().unwrap().clone();
            let vcam_sent = g.render_nv12_srvs(
                &srv_y, &srv_uv, width, height, 1.0, 1.0, 0.0, 0.0,
                rotation_degrees, render_preview, vcam,
            );
            (true, vcam_sent)
        }
    }

    /// CPU NV12 fallback: AVX2 direct-to-MMF for VirtualCam + GPU upload for Preview.
    pub unsafe fn process_nv12_cpu(
        &self,
        y_plane: *const u8,
        y_stride: usize,
        uv_plane: *const u8,
        uv_stride: usize,
        width: u32,
        height: u32,
        rotation_degrees: i32,
        render_preview: bool,
        vcam: Option<&mut UnityCaptureSender>,
    ) -> bool {
        let rot_q = (((rotation_degrees % 360) + 360) % 360) / 90;
        let (disp_w, disp_h) = if rot_q == 1 || rot_q == 3 { (height, width) } else { (width, height) };

        let mut vcam_sent = false;
        if let Some(vc) = vcam {
            if let Some((vw, vh)) = vc.try_prepare_target(disp_w, disp_h) {
                if let Some(dst) = vc.try_begin_direct_write(vw, vh) {
                    simd::nv12_to_rgba_flipped(
                        y_plane, y_stride, uv_plane, uv_stride,
                        width as usize, height as usize, rotation_degrees,
                        dst, vw as usize, vh as usize,
                    );
                    vc.end_direct_write(vw, vh, true);
                    vcam_sent = true;
                }
            }
        }

        if render_preview {
            if let Some(ref m) = self.inner {
                if let Ok(mut g) = m.lock() {
                    if g.swap_chain.is_some() && g.back_rtv.is_some() && g.ensure_cpu_nv12_resources(width, height) {
                        let y_tex = g.cpu_y_tex.as_ref().unwrap().clone();
                        let uv_tex = g.cpu_uv_tex.as_ref().unwrap().clone();
                        g.upload_plane(&y_tex, y_plane, y_stride, width as usize, height as usize);
                        g.upload_plane(&uv_tex, uv_plane, uv_stride, width as usize, (height / 2) as usize);
                        let srv_y = g.cpu_y_srv.as_ref().unwrap().clone();
                        let srv_uv = g.cpu_uv_srv.as_ref().unwrap().clone();
                        let ps = g.ps_nv12.clone();
                        g.draw_to_swap_chain(&ps, &srv_y, Some(&srv_uv), disp_w, disp_h, 1.0, 1.0, 0.0, 0.0, rot_q);
                    }
                }
            }
        }
        vcam_sent
    }

    /// Legacy JPEG RGBA path (decoded by WIC): direct flip to MMF + GPU preview.
    pub unsafe fn process_rgba_cpu(
        &self,
        rgba_ptr: *const u8,
        stride: usize,
        width: u32,
        height: u32,
        rotation_degrees: i32,
        render_preview: bool,
        mut vcam: Option<&mut UnityCaptureSender>,
    ) -> bool {
        let rot_q = (((rotation_degrees % 360) + 360) % 360) / 90;
        let (disp_w, disp_h) = if rot_q == 1 || rot_q == 3 { (height, width) } else { (width, height) };

        let mut vcam_sent = false;
        let mut vcam_needs_gpu = false;
        if let Some(ref mut vc) = vcam {
            if let Some((vw, vh)) = vc.try_prepare_target(disp_w, disp_h) {
                if rot_q == 0 && vw == width && vh == height {
                    if let Some(dst) = vc.try_begin_direct_write(vw, vh) {
                        simd::copy_rgba_flipped(rgba_ptr, stride, width as usize, height as usize, dst);
                        vc.end_direct_write(vw, vh, true);
                        vcam_sent = true;
                    }
                } else {
                    vcam_needs_gpu = true;
                }
            }
        }

        if !render_preview && !vcam_needs_gpu {
            return vcam_sent;
        }
        if let Some(ref m) = self.inner {
            if let Ok(mut g) = m.lock() {
                if g.ensure_rgba_resources(width, height) {
                    let tex = g.rgba_tex.as_ref().unwrap().clone();
                    g.upload_plane(&tex, rgba_ptr, stride, (width * 4) as usize, height as usize);
                    let srv = g.rgba_srv.as_ref().unwrap().clone();
                    let ps = g.ps_rgba.clone();
                    if vcam_needs_gpu {
                        if let Some(vc) = vcam {
                            if let Some((vw, vh)) = vc.try_prepare_target(disp_w, disp_h) {
                                vcam_sent = g.render_and_copy_to_vcam(&ps, &srv, None, vw, vh, 1.0, 1.0, 0.0, 0.0, rot_q, vc);
                            }
                        }
                    }
                    if render_preview && g.swap_chain.is_some() && g.back_rtv.is_some() {
                        g.draw_to_swap_chain(&ps, &srv, None, disp_w, disp_h, 1.0, 1.0, 0.0, 0.0, rot_q);
                    }
                }
            }
        }
        vcam_sent
    }
}

impl GpuInner {
    unsafe fn render_nv12_srvs(
        &mut self,
        srv_y: &ID3D11ShaderResourceView,
        srv_uv: &ID3D11ShaderResourceView,
        crop_w: u32,
        crop_h: u32,
        uv_sx: f32,
        uv_sy: f32,
        uv_ox: f32,
        uv_oy: f32,
        rotation_degrees: i32,
        render_preview: bool,
        vcam: Option<&mut UnityCaptureSender>,
    ) -> bool {
        let rot_q = (((rotation_degrees % 360) + 360) % 360) / 90;
        let (disp_w, disp_h) = if rot_q == 1 || rot_q == 3 { (crop_h, crop_w) } else { (crop_w, crop_h) };
        let ps = self.ps_nv12.clone();

        let mut vcam_sent = false;
        if let Some(vc) = vcam {
            if let Some((vw, vh)) = vc.try_prepare_target(disp_w, disp_h) {
                vcam_sent = self.render_and_copy_to_vcam(
                    &ps, srv_y, Some(srv_uv), vw, vh, uv_sx, uv_sy, uv_ox, uv_oy, rot_q, vc,
                );
            }
        }
        if render_preview && self.swap_chain.is_some() && self.back_rtv.is_some() && self.swap_w >= 2 && self.swap_h >= 2 {
            self.draw_to_swap_chain(
                &ps, srv_y, Some(srv_uv), disp_w, disp_h, uv_sx, uv_sy, uv_ox, uv_oy, rot_q,
            );
        }
        vcam_sent
    }

    unsafe fn draw_to_swap_chain(
        &mut self,
        ps: &ID3D11PixelShader,
        srv0: &ID3D11ShaderResourceView,
        srv1: Option<&ID3D11ShaderResourceView>,
        disp_w: u32,
        disp_h: u32,
        uv_sx: f32,
        uv_sy: f32,
        uv_ox: f32,
        uv_oy: f32,
        rot_q: i32,
    ) {
        let Some(rtv) = self.back_rtv.clone() else { return };
        let Some(sc) = self.swap_chain.clone() else { return };

        let bg = [11.0 / 255.0, 18.0 / 255.0, 32.0 / 255.0, 1.0];
        self.context.ClearRenderTargetView(&rtv, &bg);

        let src_aspect = (disp_w as f32) / (disp_h.max(1) as f32);
        let dst_aspect = (self.swap_w as f32) / (self.swap_h.max(1) as f32);
        let (vp_x, vp_y, vp_w, vp_h) = if dst_aspect > src_aspect {
            let vh = self.swap_h as f32;
            let vw = vh * src_aspect;
            ((self.swap_w as f32 - vw) * 0.5, 0.0, vw, vh)
        } else {
            let vw = self.swap_w as f32;
            let vh = vw / src_aspect;
            (0.0, (self.swap_h as f32 - vh) * 0.5, vw, vh)
        };
        let vp = D3D11_VIEWPORT {
            TopLeftX: vp_x,
            TopLeftY: vp_y,
            Width: vp_w,
            Height: vp_h,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        self.draw_quad(&rtv, &vp, ps, srv0, srv1, uv_sx, uv_sy, uv_ox, uv_oy, rot_q, 0);
        let flags = if self.swap_flip { DXGI_PRESENT_DO_NOT_WAIT } else { DXGI_PRESENT(0) };
        let _ = sc.Present(0, flags);
    }

    unsafe fn render_and_copy_to_vcam(
        &mut self,
        ps: &ID3D11PixelShader,
        srv0: &ID3D11ShaderResourceView,
        srv1: Option<&ID3D11ShaderResourceView>,
        target_w: u32,
        target_h: u32,
        uv_sx: f32,
        uv_sy: f32,
        uv_ox: f32,
        uv_oy: f32,
        rot_q: i32,
        vcam: &mut UnityCaptureSender,
    ) -> bool {
        if !self.ensure_vcam_resources(target_w, target_h) {
            return false;
        }
        let rtv = self.vcam_rtv.as_ref().unwrap().clone();
        let rt_tex = self.vcam_rt.as_ref().unwrap().clone();
        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: target_w as f32,
            Height: target_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        self.draw_quad(&rtv, &vp, ps, srv0, srv1, uv_sx, uv_sy, uv_ox, uv_oy, rot_q, 1);

        // Ping-pong double-buffered staging readback
        let now = Instant::now();
        let write_tex = if self.vcam_write_slot == 0 {
            self.vcam_stg0.as_ref().unwrap().clone()
        } else {
            self.vcam_stg1.as_ref().unwrap().clone()
        };
        self.context.CopyResource(&write_tex, &rt_tex);

        let continuous = self.vcam_has_prev
            && self.vcam_last_tick.map_or(false, |t| now.duration_since(t) < Duration::from_millis(100));
        let read_tex = if continuous {
            if self.vcam_write_slot == 0 {
                self.vcam_stg1.as_ref().unwrap().clone()
            } else {
                self.vcam_stg0.as_ref().unwrap().clone()
            }
        } else {
            write_tex
        };
        self.vcam_write_slot ^= 1;
        self.vcam_has_prev = true;
        self.vcam_last_tick = Some(now);

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if self.context.Map(&read_tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() {
            return false;
        }
        let mut ok = false;
        if let Some(dst_ptr) = vcam.try_begin_direct_write(target_w, target_h) {
            let row_bytes = (target_w * 4) as usize;
            let src_pitch = mapped.RowPitch as usize;
            let src_ptr = mapped.pData as *const u8;
            if src_pitch == row_bytes {
                std::ptr::copy_nonoverlapping(src_ptr, dst_ptr, row_bytes * target_h as usize);
            } else {
                for y in 0..(target_h as usize) {
                    std::ptr::copy_nonoverlapping(
                        src_ptr.add(y * src_pitch),
                        dst_ptr.add(y * row_bytes),
                        row_bytes,
                    );
                }
            }
            ok = true;
            vcam.end_direct_write(target_w, target_h, true);
        }
        self.context.Unmap(&read_tex, 0);
        ok
    }

    unsafe fn draw_quad(
        &self,
        rtv: &ID3D11RenderTargetView,
        vp: &D3D11_VIEWPORT,
        ps: &ID3D11PixelShader,
        srv0: &ID3D11ShaderResourceView,
        srv1: Option<&ID3D11ShaderResourceView>,
        uv_sx: f32,
        uv_sy: f32,
        uv_ox: f32,
        uv_oy: f32,
        rot_q: i32,
        flip_y: i32,
    ) {
        let mut cb_map = D3D11_MAPPED_SUBRESOURCE::default();
        if self.context.Map(&self.const_buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut cb_map)).is_ok() {
            let p = cb_map.pData as *mut ShaderParams;
            *p = ShaderParams {
                uv_scale_x: uv_sx,
                uv_scale_y: uv_sy,
                uv_offset_x: uv_ox,
                uv_offset_y: uv_oy,
                rot_quarter: rot_q,
                flip_y,
                pad0: 0.0,
                pad1: 0.0,
            };
            self.context.Unmap(&self.const_buf, 0);
        }

        let rtvs = [Some(rtv.clone())];
        let cbs = [Some(self.const_buf.clone())];
        let samps = [Some(self.sampler.clone())];
        let srvs = [Some(srv0.clone()), srv1.cloned()];
        let null_srvs: [Option<ID3D11ShaderResourceView>; 2] = [None, None];

        self.context.OMSetRenderTargets(Some(&rtvs), None);
        self.context.RSSetViewports(Some(&[*vp]));
        self.context.IASetInputLayout(None);
        self.context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        self.context.VSSetShader(&self.vs, None);
        self.context.PSSetShader(ps, None);
        self.context.PSSetConstantBuffers(0, Some(&cbs));
        self.context.PSSetSamplers(0, Some(&samps));
        self.context.PSSetShaderResources(0, Some(&srvs));
        self.context.Draw(3, 0);
        self.context.PSSetShaderResources(0, Some(&null_srvs));
    }

    unsafe fn upload_plane(
        &self,
        tex: &ID3D11Texture2D,
        src: *const u8,
        src_stride: usize,
        row_bytes: usize,
        rows: usize,
    ) {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if self.context.Map(tex, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped)).is_err() {
            return;
        }
        let dst = mapped.pData as *mut u8;
        let dst_pitch = mapped.RowPitch as usize;
        if dst_pitch == src_stride && dst_pitch == row_bytes {
            std::ptr::copy_nonoverlapping(src, dst, row_bytes * rows);
        } else {
            for y in 0..rows {
                std::ptr::copy_nonoverlapping(src.add(y * src_stride), dst.add(y * dst_pitch), row_bytes);
            }
        }
        self.context.Unmap(tex, 0);
    }

    unsafe fn create_back_rtv(&mut self) -> bool {
        self.back_rtv = None;
        let Some(ref sc) = self.swap_chain else { return false };
        let Ok(buf) = sc.GetBuffer::<ID3D11Texture2D>(0) else { return false };
        let mut rtv = None;
        if self.device.CreateRenderTargetView(&buf, None, Some(&mut rtv)).is_err() {
            return false;
        }
        self.back_rtv = rtv;
        self.back_rtv.is_some()
    }

    unsafe fn ensure_nv12_resources(&mut self, w: u32, h: u32) -> bool {
        if self.nv12_tex.is_some() && self.nv12_w == w && self.nv12_h == h {
            return true;
        }
        self.nv12_tex = None;
        self.nv12_srv_y = None;
        self.nv12_srv_uv = None;

        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let mut tex = None;
        if self.device.CreateTexture2D(&desc, None, Some(&mut tex)).is_err() {
            return false;
        }
        let tex = tex.unwrap();

        let srv_y_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R8_UNORM,
            ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 },
            },
        };
        let mut srv_uv_desc = srv_y_desc;
        srv_uv_desc.Format = DXGI_FORMAT_R8G8_UNORM;

        let mut srv_y = None;
        let mut srv_uv = None;
        if self.device.CreateShaderResourceView(&tex, Some(&srv_y_desc), Some(&mut srv_y)).is_err()
            || self.device.CreateShaderResourceView(&tex, Some(&srv_uv_desc), Some(&mut srv_uv)).is_err()
        {
            return false;
        }
        self.nv12_tex = Some(tex);
        self.nv12_srv_y = srv_y;
        self.nv12_srv_uv = srv_uv;
        self.nv12_w = w;
        self.nv12_h = h;
        true
    }

    unsafe fn ensure_cpu_nv12_resources(&mut self, w: u32, h: u32) -> bool {
        if self.cpu_y_tex.is_some() && self.cpu_nv12_w == w && self.cpu_nv12_h == h {
            return true;
        }
        self.cpu_y_tex = None;
        self.cpu_y_srv = None;
        self.cpu_uv_tex = None;
        self.cpu_uv_srv = None;

        let (yt, ys) = match create_tex_and_srv(&self.device, w, h, DXGI_FORMAT_R8_UNORM, D3D11_USAGE_DYNAMIC, D3D11_CPU_ACCESS_WRITE.0 as u32) {
            Some(v) => v,
            None => return false,
        };
        let (ut, us) = match create_tex_and_srv(&self.device, w / 2, h / 2, DXGI_FORMAT_R8G8_UNORM, D3D11_USAGE_DYNAMIC, D3D11_CPU_ACCESS_WRITE.0 as u32) {
            Some(v) => v,
            None => return false,
        };
        self.cpu_y_tex = Some(yt);
        self.cpu_y_srv = Some(ys);
        self.cpu_uv_tex = Some(ut);
        self.cpu_uv_srv = Some(us);
        self.cpu_nv12_w = w;
        self.cpu_nv12_h = h;
        true
    }

    unsafe fn ensure_cuda_nv12_resources(&mut self, w: u32, h: u32) -> bool {
        if self.cuda_y_tex.is_some() && self.cuda_w == w && self.cuda_h == h {
            return true;
        }
        self.cuda_y_tex = None;
        self.cuda_y_srv = None;
        self.cuda_uv_tex = None;
        self.cuda_uv_srv = None;

        let (yt, ys) = match create_tex_and_srv(&self.device, w, h, DXGI_FORMAT_R8_UNORM, D3D11_USAGE_DEFAULT, 0) {
            Some(v) => v,
            None => return false,
        };
        let (ut, us) = match create_tex_and_srv(&self.device, w / 2, h / 2, DXGI_FORMAT_R8G8_UNORM, D3D11_USAGE_DEFAULT, 0) {
            Some(v) => v,
            None => return false,
        };
        self.cuda_y_tex = Some(yt);
        self.cuda_y_srv = Some(ys);
        self.cuda_uv_tex = Some(ut);
        self.cuda_uv_srv = Some(us);
        self.cuda_w = w;
        self.cuda_h = h;
        true
    }

    unsafe fn ensure_rgba_resources(&mut self, w: u32, h: u32) -> bool {
        if self.rgba_tex.is_some() && self.rgba_w == w && self.rgba_h == h {
            return true;
        }
        self.rgba_tex = None;
        self.rgba_srv = None;
        let Some((t, s)) = create_tex_and_srv(
            &self.device, w, h, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_USAGE_DYNAMIC, D3D11_CPU_ACCESS_WRITE.0 as u32,
        ) else {
            return false;
        };
        self.rgba_tex = Some(t);
        self.rgba_srv = Some(s);
        self.rgba_w = w;
        self.rgba_h = h;
        true
    }

    unsafe fn ensure_vcam_resources(&mut self, w: u32, h: u32) -> bool {
        if self.vcam_rt.is_some() && self.vcam_w == w && self.vcam_h == h {
            return true;
        }
        self.vcam_rt = None;
        self.vcam_rtv = None;
        self.vcam_stg0 = None;
        self.vcam_stg1 = None;
        self.vcam_write_slot = 0;
        self.vcam_has_prev = false;

        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let stg_desc = D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..rt_desc
        };

        let mut rt = None;
        let mut rtv = None;
        let mut s0 = None;
        let mut s1 = None;
        if self.device.CreateTexture2D(&rt_desc, None, Some(&mut rt)).is_err() {
            return false;
        }
        let rt = rt.unwrap();
        if self.device.CreateRenderTargetView(&rt, None, Some(&mut rtv)).is_err()
            || self.device.CreateTexture2D(&stg_desc, None, Some(&mut s0)).is_err()
            || self.device.CreateTexture2D(&stg_desc, None, Some(&mut s1)).is_err()
        {
            return false;
        }
        self.vcam_rt = Some(rt);
        self.vcam_rtv = rtv;
        self.vcam_stg0 = s0;
        self.vcam_stg1 = s1;
        self.vcam_w = w;
        self.vcam_h = h;
        true
    }
}

unsafe fn create_tex_and_srv(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    fmt: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
    cpu_flags: u32,
) -> Option<(ID3D11Texture2D, ID3D11ShaderResourceView)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: fmt,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: usage,
        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
        CPUAccessFlags: cpu_flags,
        ..Default::default()
    };
    let mut tex = None;
    device.CreateTexture2D(&desc, None, Some(&mut tex)).ok()?;
    let tex = tex?;
    let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: fmt,
        ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 },
        },
    };
    let mut srv = None;
    device.CreateShaderResourceView(&tex, Some(&srv_desc), Some(&mut srv)).ok()?;
    Some((tex, srv?))
}

unsafe fn compile_shaders(
    device: &ID3D11Device,
) -> Option<(ID3D11VertexShader, ID3D11PixelShader, ID3D11PixelShader)> {
    let src = HLSL_SOURCE.as_bytes();
    let mut vs_blob = None;
    D3DCompile(src.as_ptr() as *const c_void, src.len(), None, None, None, s!("VSMain"), s!("vs_5_0"), 0, 0, &mut vs_blob, None).ok()?;
    let vs_blob = vs_blob?;
    let vs_bytes = std::slice::from_raw_parts(vs_blob.GetBufferPointer() as *const u8, vs_blob.GetBufferSize());
    let mut vs = None;
    device.CreateVertexShader(vs_bytes, None, Some(&mut vs)).ok()?;

    let mut ps_nv12_blob = None;
    D3DCompile(src.as_ptr() as *const c_void, src.len(), None, None, None, s!("PSNv12"), s!("ps_5_0"), 0, 0, &mut ps_nv12_blob, None).ok()?;
    let ps_nv12_blob = ps_nv12_blob?;
    let ps_nv12_bytes = std::slice::from_raw_parts(ps_nv12_blob.GetBufferPointer() as *const u8, ps_nv12_blob.GetBufferSize());
    let mut ps_nv12 = None;
    device.CreatePixelShader(ps_nv12_bytes, None, Some(&mut ps_nv12)).ok()?;

    let mut ps_rgba_blob = None;
    D3DCompile(src.as_ptr() as *const c_void, src.len(), None, None, None, s!("PSRgba"), s!("ps_5_0"), 0, 0, &mut ps_rgba_blob, None).ok()?;
    let ps_rgba_blob = ps_rgba_blob?;
    let ps_rgba_bytes = std::slice::from_raw_parts(ps_rgba_blob.GetBufferPointer() as *const u8, ps_rgba_blob.GetBufferSize());
    let mut ps_rgba = None;
    device.CreatePixelShader(ps_rgba_bytes, None, Some(&mut ps_rgba)).ok()?;

    Some((vs?, ps_nv12?, ps_rgba?))
}
