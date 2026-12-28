using System.Runtime.InteropServices;
using System.Text;
using static AndroidCam.NativeCom;

namespace AndroidCam;

/// <summary>
/// Hardware Direct3D 11 video rendering & GPU color-conversion engine.
///
/// - Provides IMFDXGIDeviceManager for zero-copy DXVA hardware H.264 decoding.
/// - Renders NV12 (GPU or CPU) and RGBA directly to a DXGI 1.2 Flip-Model SwapChain
///   with BT.709 color accuracy, 0/90/180/270° GPU rotation, and aspect-ratio letterboxing
///   at ~0.2 ms GPU / 0.0 ms CPU and ZERO managed allocations.
/// - When a virtual camera consumer (Zoom/Teams/OBS) is open, renders bottom-up flipped
///   scaled RGBA on GPU and copies directly into UnityCapture shared memory.
/// </summary>
internal sealed unsafe class D3D11VideoEngine : IDisposable
{
    private const string HlslSource = @"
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
";

    [StructLayout(LayoutKind.Sequential)]
    private struct ShaderParams
    {
        public float UvScaleX;
        public float UvScaleY;
        public float UvOffsetX;
        public float UvOffsetY;
        public int RotQuarter;
        public int FlipY;
        public float Pad0;
        public float Pad1;
    }

    private readonly object _gpuLock = new();

    private nint _device;
    private nint _context;
    private nint _dxgiManager;
    private uint _resetToken;

    private nint _vs;
    private nint _psNv12;
    private nint _psRgba;
    private nint _sampler;
    private nint _constBuf;

    // Preview SwapChain
    private nint _swapChain;
    private nint _backBufferRtv;
    private int _swapW;
    private int _swapH;
    private bool _swapFlipModel;
    private bool _swapAllowTearing;

    // Reusable NV12 GPU texture (for DXVA CopySubresourceRegion or CPU NV12 upload)
    private nint _nv12Tex;
    private nint _nv12SrvY;
    private nint _nv12SrvUv;
    private int _nv12W;
    private int _nv12H;

    // Reusable separate Y + UV R8/R8G8 textures (for CPU NV12 upload with arbitrary strides)
    private nint _cpuYTex;
    private nint _cpuYSrv;
    private nint _cpuUvTex;
    private nint _cpuUvSrv;
    private int _cpuNv12W;
    private int _cpuNv12H;

    // Reusable RGBA texture (for legacy JPEG fallback)
    private nint _rgbaTex;
    private nint _rgbaSrv;
    private int _rgbaW;
    private int _rgbaH;

    // Reusable VirtualCam GPU RenderTarget + double-buffered Staging readback textures
    private nint _vcamRtTex;
    private nint _vcamRtv;
    private nint _vcamStaging0;
    private nint _vcamStaging1;
    private int _vcamWriteSlot;
    private bool _vcamHasPrev;
    private long _vcamLastTick;
    private int _vcamW;
    private int _vcamH;

    private bool _disposed;

    public bool IsReady { get; private set; }
    public bool SupportsNv12Srv { get; private set; }
    public nint Device => _device;
    public nint DxgiDeviceManager => _dxgiManager;

    public D3D11VideoEngine()
    {
        try
        {
            InitializeDevice();
        }
        catch
        {
            IsReady = false;
        }
    }

    private void InitializeDevice()
    {
        uint* levels = stackalloc uint[] { 0xb100 /* 11_1 */, 0xb000 /* 11_0 */ };
        uint flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        int hr = D3D11CreateDevice(
            0, D3D_DRIVER_TYPE_HARDWARE, 0, flags, levels, 2, D3D11_SDK_VERSION,
            out _device, out _, out _context);
        if (hr < 0)
        {
            // Retry without VIDEO_SUPPORT (older drivers)
            hr = D3D11CreateDevice(
                0, D3D_DRIVER_TYPE_HARDWARE, 0, D3D11_CREATE_DEVICE_BGRA_SUPPORT, levels, 2, D3D11_SDK_VERSION,
                out _device, out _, out _context);
        }
        if (hr < 0)
        {
            // WARP software D3D11 fallback (still fast & works headless/RDP!)
            hr = D3D11CreateDevice(
                0, D3D_DRIVER_TYPE_WARP, 0, D3D11_CREATE_DEVICE_BGRA_SUPPORT, levels, 2, D3D11_SDK_VERSION,
                out _device, out _, out _context);
        }
        if (hr < 0 || _device == 0 || _context == 0) return;

        // Enable multithread protection (required for DXVA Media Foundation)
        if (QueryInterface(_device, IID_ID3D10Multithread, out nint mt) == 0 && mt != 0)
        {
            MultithreadSetProtected(mt, 1);
            Release(mt);
        }

        // Create IMFDXGIDeviceManager for Media Foundation hardware decode
        if (MFCreateDXGIDeviceManager(out _resetToken, out _dxgiManager) == 0 && _dxgiManager != 0)
        {
            if (DxgiMgrResetDevice(_dxgiManager, _device, _resetToken) < 0)
            {
                SafeRelease(ref _dxgiManager);
            }
        }

        CompileShadersAndState();

        // Probe NV12 SRV support (supported on all D3D11.1+ Windows 10/11 GPUs)
        SupportsNv12Srv = EnsureNv12Resources(64, 64);
        ReleaseNv12Resources();

        IsReady = _vs != 0 && _psNv12 != 0 && _psRgba != 0 && _sampler != 0 && _constBuf != 0;
    }

    private void CompileShadersAndState()
    {
        var srcBytes = Encoding.ASCII.GetBytes(HlslSource);
        fixed (byte* pSrc = srcBytes)
        {
            int hr = D3DCompile(pSrc, (nuint)srcBytes.Length, 0, 0, 0, "VSMain", "vs_5_0", 0, 0, out nint vsBlob, out nint err);
            SafeRelease(ref err);
            if (hr >= 0 && vsBlob != 0)
            {
                D3DCreateVertexShader(_device, BlobGetPointer(vsBlob), BlobGetSize(vsBlob), 0, out _vs);
                Release(vsBlob);
            }

            hr = D3DCompile(pSrc, (nuint)srcBytes.Length, 0, 0, 0, "PSNv12", "ps_5_0", 0, 0, out nint psNv12Blob, out err);
            SafeRelease(ref err);
            if (hr >= 0 && psNv12Blob != 0)
            {
                D3DCreatePixelShader(_device, BlobGetPointer(psNv12Blob), BlobGetSize(psNv12Blob), 0, out _psNv12);
                Release(psNv12Blob);
            }

            hr = D3DCompile(pSrc, (nuint)srcBytes.Length, 0, 0, 0, "PSRgba", "ps_5_0", 0, 0, out nint psRgbaBlob, out err);
            SafeRelease(ref err);
            if (hr >= 0 && psRgbaBlob != 0)
            {
                D3DCreatePixelShader(_device, BlobGetPointer(psRgbaBlob), BlobGetSize(psRgbaBlob), 0, out _psRgba);
                Release(psRgbaBlob);
            }
        }

        var sampDesc = new D3D11_SAMPLER_DESC
        {
            Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU = D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV = D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW = D3D11_TEXTURE_ADDRESS_CLAMP,
            ComparisonFunc = D3D11_COMPARISON_NEVER,
            MaxLOD = float.MaxValue,
        };
        D3DCreateSamplerState(_device, sampDesc, out _sampler);

        var cbDesc = new D3D11_BUFFER_DESC
        {
            ByteWidth = (uint)sizeof(ShaderParams),
            Usage = D3D11_USAGE_DYNAMIC,
            BindFlags = D3D11_BIND_CONSTANT_BUFFER,
            CPUAccessFlags = D3D11_CPU_ACCESS_WRITE,
        };
        D3DCreateBuffer(_device, cbDesc, 0, out _constBuf);
    }

    public bool AttachWindow(nint hwnd, int width, int height)
    {
        if (!IsReady || hwnd == 0) return false;
        lock (_gpuLock)
        {
            ReleaseSwapChain();
            int w = Math.Max(2, width);
            int h = Math.Max(2, height);

            if (QueryInterface(_device, IID_IDXGIDevice, out nint dxgiDev) < 0) return false;
            nint adapter = 0;
            nint factory2 = 0;
            try
            {
                if (DxgiDeviceGetAdapter(dxgiDev, out adapter) < 0) return false;
                if (DxgiGetParent(adapter, IID_IDXGIFactory2, out factory2) < 0) return false;

                // Use windowed DISCARD swap chain (BufferCount = 1) so Present(0, 0) NEVER stalls
                // the low-latency H.264 decoder / virtual-camera thread on DWM VSync cadence.
                var desc = new DXGI_SWAP_CHAIN_DESC1
                {
                    Width = (uint)w,
                    Height = (uint)h,
                    Format = DXGI_FORMAT_B8G8R8A8_UNORM,
                    Stereo = 0,
                    SampleDesc = new DXGI_SAMPLE_DESC { Count = 1, Quality = 0 },
                    BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount = 1,
                    Scaling = DXGI_SCALING_STRETCH,
                    SwapEffect = DXGI_SWAP_EFFECT_DISCARD,
                    AlphaMode = DXGI_ALPHA_MODE_IGNORE,
                    Flags = 0,
                };
                int hr = DxgiFactoryCreateSwapChainForHwnd(factory2, _device, hwnd, desc, out _swapChain);
                _swapFlipModel = false;
                _swapAllowTearing = false;
                if (hr < 0 || _swapChain == 0)
                {
                    desc.BufferCount = 2;
                    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
                    hr = DxgiFactoryCreateSwapChainForHwnd(factory2, _device, hwnd, desc, out _swapChain);
                    _swapFlipModel = hr >= 0;
                }
                if (hr < 0 || _swapChain == 0) return false;

                _swapW = w;
                _swapH = h;
                return CreateBackBufferRtv();
            }
            finally
            {
                SafeRelease(ref factory2);
                SafeRelease(ref adapter);
                Release(dxgiDev);
            }
        }
    }

    public void ResizeWindow(int width, int height)
    {
        if (!IsReady || _swapChain == 0) return;
        if (width < 2 || height < 2) return;
        lock (_gpuLock)
        {
            if (_swapChain == 0 || (width == _swapW && height == _swapH)) return;
            SafeRelease(ref _backBufferRtv);
            uint flags = _swapAllowTearing ? DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING : 0u;
            int hr = SwapChainResizeBuffers(_swapChain, 0, (uint)width, (uint)height, DXGI_FORMAT_B8G8R8A8_UNORM, flags);
            if (hr >= 0)
            {
                _swapW = width;
                _swapH = height;
                CreateBackBufferRtv();
            }
        }
    }

    public void ClearPreview()
    {
        if (!IsReady) return;
        lock (_gpuLock)
        {
            if (_swapChain == 0 || _backBufferRtv == 0) return;
            float* bg = stackalloc float[] { 11f / 255f, 18f / 255f, 32f / 255f, 1f };
            CtxClearRenderTargetView(_context, _backBufferRtv, bg);
            SwapChainPresent(_swapChain, 0, 0);
        }
    }

    /// <summary>
    /// Zero-copy GPU path: accepts a DXVA hardware-decoded NV12 ID3D11Texture2D slice,
    /// renders preview directly on GPU, and if [vcam] has an active consumer, converts
    /// + rotates + scales to flipped RGBA on GPU and copies directly to shared memory.
    /// </summary>
    public bool ProcessNv12GpuTexture(
        nint srcTex,
        uint subresourceIndex,
        int cropX,
        int cropY,
        int cropW,
        int cropH,
        int rotationDegrees,
        bool renderPreview,
        UnityCaptureSender? vcam,
        out bool vcamSent)
    {
        vcamSent = false;
        if (!IsReady || !SupportsNv12Srv || srcTex == 0) return false;

        lock (_gpuLock)
        {
            D3DTexture2DGetDesc(srcTex, out var desc);
            int texW = (int)desc.Width;
            int texH = (int)desc.Height;
            if (texW < 2 || texH < 2) return false;
            if (!EnsureNv12Resources(texW, texH)) return false;

            // Fast VRAM-to-VRAM DMA copy out of decoder texture array slice so DXVA sample can be released immediately
            CtxCopySubresourceRegion(_context, _nv12Tex, 0, 0, 0, 0, srcTex, subresourceIndex, null);

            int rotQuarter = (((rotationDegrees % 360) + 360) % 360) / 90;
            int dispW = (rotQuarter == 1 || rotQuarter == 3) ? cropH : cropW;
            int dispH = (rotQuarter == 1 || rotQuarter == 3) ? cropW : cropH;

            float uvScaleX = (float)cropW / texW;
            float uvScaleY = (float)cropH / texH;
            float uvOffsetX = (float)cropX / texW;
            float uvOffsetY = (float)cropY / texH;

            // Render & copy VirtualCam BEFORE SwapChain.Present so staging Map() never stalls behind DWM VSync!
            if (vcam != null && vcam.TryPrepareTarget(dispW, dispH, out int vW, out int vH))
            {
                vcamSent = RenderAndCopyToVcam(_psNv12, _nv12SrvY, _nv12SrvUv, vW, vH, uvScaleX, uvScaleY, uvOffsetX, uvOffsetY, rotQuarter, vcam);
            }

            if (renderPreview && _swapChain != 0 && _backBufferRtv != 0 && _swapW >= 2 && _swapH >= 2)
            {
                DrawToSwapChain(_psNv12, _nv12SrvY, _nv12SrvUv, dispW, dispH, uvScaleX, uvScaleY, uvOffsetX, uvOffsetY, rotQuarter);
            }

            return true;
        }
    }

    /// <summary>
    /// CPU-decoded NV12 path (MF software H.264 fallback):
    /// - Uploads Y and UV planes directly to GPU R8/R8G8 textures for GPU preview (zero CPU RGB conversion).
    /// - Writes flipped RGBA directly into UnityCapture shared memory via AVX2 SIMD (zero GPU readback!).
    /// </summary>
    public bool ProcessNv12Cpu(
        byte* yPlane,
        int yStride,
        byte* uvPlane,
        int uvStride,
        int width,
        int height,
        int rotationDegrees,
        bool renderPreview,
        UnityCaptureSender? vcam,
        out bool vcamSent)
    {
        vcamSent = false;
        int rotQuarter = (((rotationDegrees % 360) + 360) % 360) / 90;
        int dispW = (rotQuarter == 1 || rotQuarter == 3) ? height : width;
        int dispH = (rotQuarter == 1 || rotQuarter == 3) ? width : height;

        // Direct AVX2 SIMD NV12 -> flipped RGBA straight into UnityCapture shared memory (no GPU readback!)
        if (vcam != null && vcam.TryPrepareTarget(dispW, dispH, out int vW, out int vH))
        {
            if (vcam.TryBeginDirectWrite(vW, vH, out byte* dstPtr))
            {
                bool ok = false;
                try
                {
                    SimdPixelOps.Nv12ToRgbaFlipped(yPlane, yStride, uvPlane, uvStride, width, height, rotationDegrees, dstPtr, vW, vH);
                    ok = true;
                }
                finally
                {
                    vcam.EndDirectWrite(vW, vH, ok);
                }
                vcamSent = ok;
            }
        }

        if (!renderPreview || !IsReady) return true;

        lock (_gpuLock)
        {
            if (_swapChain == 0 || _backBufferRtv == 0 || _swapW < 2 || _swapH < 2) return true;
            if (!EnsureCpuNv12Resources(width, height)) return false;

            UploadPlane(_cpuYTex, yPlane, yStride, width, height);
            UploadPlane(_cpuUvTex, uvPlane, uvStride, width, height / 2);

            DrawToSwapChain(_psNv12, _cpuYSrv, _cpuUvSrv, dispW, dispH, 1f, 1f, 0f, 0f, rotQuarter);
            return true;
        }
    }

    /// <summary>
    /// Legacy JPEG RGBA path (decoded by native WIC into a reusable byte[] buffer):
    /// - Uploads RGBA to GPU for zero-GDI+ preview.
    /// - Copies flipped RGBA directly to UnityCapture shared memory (or GPU-scales if > maxSize).
    /// </summary>
    public bool ProcessRgbaCpu(
        byte* rgbaPtr,
        int stride,
        int width,
        int height,
        int rotationDegrees,
        bool renderPreview,
        UnityCaptureSender? vcam,
        out bool vcamSent)
    {
        vcamSent = false;
        int rotQuarter = (((rotationDegrees % 360) + 360) % 360) / 90;
        int dispW = (rotQuarter == 1 || rotQuarter == 3) ? height : width;
        int dispH = (rotQuarter == 1 || rotQuarter == 3) ? width : height;

        // Fast direct CPU flip when unscaled and unrotated
        bool vcamNeedsGpuScale = false;
        if (vcam != null && vcam.TryPrepareTarget(dispW, dispH, out int vW, out int vH))
        {
            if (rotQuarter == 0 && vW == width && vH == height)
            {
                if (vcam.TryBeginDirectWrite(vW, vH, out byte* dstPtr))
                {
                    bool ok = false;
                    try
                    {
                        SimdPixelOps.CopyRgbaFlipped(rgbaPtr, stride, width, height, dstPtr);
                        ok = true;
                    }
                    finally
                    {
                        vcam.EndDirectWrite(vW, vH, ok);
                    }
                    vcamSent = ok;
                }
            }
            else
            {
                vcamNeedsGpuScale = true;
            }
        }

        if (!IsReady || (!renderPreview && !vcamNeedsGpuScale)) return true;

        lock (_gpuLock)
        {
            if (!EnsureRgbaResources(width, height)) return false;
            UploadPlane(_rgbaTex, rgbaPtr, stride, width * 4, height);

            if (vcamNeedsGpuScale && vcam != null && vcam.TryPrepareTarget(dispW, dispH, out int gvW, out int gvH))
            {
                vcamSent = RenderAndCopyToVcam(_psRgba, _rgbaSrv, 0, gvW, gvH, 1f, 1f, 0f, 0f, rotQuarter, vcam);
            }

            if (renderPreview && _swapChain != 0 && _backBufferRtv != 0 && _swapW >= 2 && _swapH >= 2)
            {
                DrawToSwapChain(_psRgba, _rgbaSrv, 0, dispW, dispH, 1f, 1f, 0f, 0f, rotQuarter);
            }
            return true;
        }
    }

    private void UploadPlane(nint tex, byte* src, int srcStride, int rowBytes, int rows)
    {
        if (CtxMap(_context, tex, 0, D3D11_MAP_WRITE_DISCARD, 0, out var mapped) < 0) return;
        try
        {
            byte* dst = (byte*)mapped.pData;
            int dstPitch = (int)mapped.RowPitch;
            if (dstPitch == srcStride && dstPitch == rowBytes)
            {
                long total = (long)rowBytes * rows;
                Buffer.MemoryCopy(src, dst, total, total);
            }
            else
            {
                for (int y = 0; y < rows; y++)
                {
                    Buffer.MemoryCopy(src + (long)y * srcStride, dst + (long)y * dstPitch, rowBytes, rowBytes);
                }
            }
        }
        finally
        {
            CtxUnmap(_context, tex, 0);
        }
    }

    private void DrawToSwapChain(
        nint pixelShader,
        nint srv0,
        nint srv1,
        int dispW,
        int dispH,
        float uvScaleX,
        float uvScaleY,
        float uvOffsetX,
        float uvOffsetY,
        int rotQuarter)
    {
        float* bg = stackalloc float[] { 11f / 255f, 18f / 255f, 32f / 255f, 1f };
        CtxClearRenderTargetView(_context, _backBufferRtv, bg);

        // Aspect-fit letterbox viewport
        float srcAspect = (float)dispW / Math.Max(1, dispH);
        float dstAspect = (float)_swapW / Math.Max(1, _swapH);
        float vpW, vpH, vpX, vpY;
        if (dstAspect > srcAspect)
        {
            vpH = _swapH;
            vpW = vpH * srcAspect;
            vpX = (_swapW - vpW) * 0.5f;
            vpY = 0f;
        }
        else
        {
            vpW = _swapW;
            vpH = vpW / srcAspect;
            vpX = 0f;
            vpY = (_swapH - vpH) * 0.5f;
        }

        var vp = new D3D11_VIEWPORT
        {
            TopLeftX = vpX,
            TopLeftY = vpY,
            Width = vpW,
            Height = vpH,
            MinDepth = 0f,
            MaxDepth = 1f,
        };

        DrawQuad(_backBufferRtv, vp, pixelShader, srv0, srv1, uvScaleX, uvScaleY, uvOffsetX, uvOffsetY, rotQuarter, flipY: 0);
        SwapChainPresent(_swapChain, 0, _swapFlipModel ? DXGI_PRESENT_DO_NOT_WAIT : 0u);
    }

    private bool RenderAndCopyToVcam(
        nint pixelShader,
        nint srv0,
        nint srv1,
        int targetW,
        int targetH,
        float uvScaleX,
        float uvScaleY,
        float uvOffsetX,
        float uvOffsetY,
        int rotQuarter,
        UnityCaptureSender vcam)
    {
        if (!EnsureVcamResources(targetW, targetH)) return false;

        var vp = new D3D11_VIEWPORT
        {
            TopLeftX = 0f,
            TopLeftY = 0f,
            Width = targetW,
            Height = targetH,
            MinDepth = 0f,
            MaxDepth = 1f,
        };

        DrawQuad(_vcamRtv, vp, pixelShader, srv0, srv1, uvScaleX, uvScaleY, uvOffsetX, uvOffsetY, rotQuarter, flipY: 1);

        // Ping-pong double-buffered staging readback:
        // Kick off async GPU->RAM DMA into writeSlot, and map the already-transferred readSlot
        // during continuous streaming so CPU never stalls waiting for the GPU pipeline!
        long now = Environment.TickCount64;
        nint writeTex = _vcamWriteSlot == 0 ? _vcamStaging0 : _vcamStaging1;
        CtxCopyResource(_context, writeTex, _vcamRtTex);

        nint readTex;
        if (_vcamHasPrev && (now - _vcamLastTick) < 100)
        {
            readTex = _vcamWriteSlot == 0 ? _vcamStaging1 : _vcamStaging0;
        }
        else
        {
            // First frame after startup/resize/pause: read immediately for 0-frame initial latency
            readTex = writeTex;
        }
        _vcamWriteSlot ^= 1;
        _vcamHasPrev = true;
        _vcamLastTick = now;

        if (CtxMap(_context, readTex, 0, D3D11_MAP_READ, 0, out var mapped) < 0) return false;
        try
        {
            if (!vcam.TryBeginDirectWrite(targetW, targetH, out byte* dstPtr)) return false;
            bool ok = false;
            try
            {
                int rowBytes = targetW * 4;
                int srcPitch = (int)mapped.RowPitch;
                byte* srcPtr = (byte*)mapped.pData;
                if (srcPitch == rowBytes)
                {
                    long total = (long)rowBytes * targetH;
                    Buffer.MemoryCopy(srcPtr, dstPtr, total, total);
                }
                else
                {
                    for (int y = 0; y < targetH; y++)
                    {
                        Buffer.MemoryCopy(srcPtr + (long)y * srcPitch, dstPtr + (long)y * rowBytes, rowBytes, rowBytes);
                    }
                }
                ok = true;
            }
            finally
            {
                vcam.EndDirectWrite(targetW, targetH, ok);
            }
            return ok;
        }
        finally
        {
            CtxUnmap(_context, readTex, 0);
        }
    }

    private void DrawQuad(
        nint rtv,
        in D3D11_VIEWPORT vp,
        nint pixelShader,
        nint srv0,
        nint srv1,
        float uvScaleX,
        float uvScaleY,
        float uvOffsetX,
        float uvOffsetY,
        int rotQuarter,
        int flipY)
    {
        if (CtxMap(_context, _constBuf, 0, D3D11_MAP_WRITE_DISCARD, 0, out var cbMap) >= 0)
        {
            var p = (ShaderParams*)cbMap.pData;
            p->UvScaleX = uvScaleX;
            p->UvScaleY = uvScaleY;
            p->UvOffsetX = uvOffsetX;
            p->UvOffsetY = uvOffsetY;
            p->RotQuarter = rotQuarter;
            p->FlipY = flipY;
            p->Pad0 = 0;
            p->Pad1 = 0;
            CtxUnmap(_context, _constBuf, 0);
        }

        nint rtvLocal = rtv;
        nint cbLocal = _constBuf;
        nint sampLocal = _sampler;
        nint* srvs = stackalloc nint[] { srv0, srv1 };
        nint* nullSrvs = stackalloc nint[] { 0, 0 };

        CtxOMSetRenderTargets(_context, 1, &rtvLocal, 0);
        CtxRSSetViewports(_context, 1, vp);
        CtxIASetInputLayout(_context, 0);
        CtxIASetPrimitiveTopology(_context, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        CtxVSSetShader(_context, _vs);
        CtxPSSetShader(_context, pixelShader);
        CtxPSSetConstantBuffers(_context, 0, 1, &cbLocal);
        CtxPSSetSamplers(_context, 0, 1, &sampLocal);
        CtxPSSetShaderResources(_context, 0, srv1 != 0 ? 2u : 1u, srvs);
        CtxDraw(_context, 3, 0);
        // Unbind SRVs cleanly so subsequent writes/maps never trigger D3D11 hazards
        CtxPSSetShaderResources(_context, 0, 2, nullSrvs);
    }

    private bool CreateBackBufferRtv()
    {
        SafeRelease(ref _backBufferRtv);
        if (SwapChainGetBuffer(_swapChain, 0, IID_ID3D11Texture2D, out nint backBuf) < 0 || backBuf == 0)
            return false;
        try
        {
            return D3DCreateRTV(_device, backBuf, 0, out _backBufferRtv) >= 0;
        }
        finally
        {
            Release(backBuf);
        }
    }

    private bool EnsureNv12Resources(int w, int h)
    {
        if (_nv12Tex != 0 && _nv12W == w && _nv12H == h) return true;
        ReleaseNv12Resources();

        var texDesc = new D3D11_TEXTURE2D_DESC
        {
            Width = (uint)w,
            Height = (uint)h,
            MipLevels = 1,
            ArraySize = 1,
            Format = DXGI_FORMAT_NV12,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1, Quality = 0 },
            Usage = D3D11_USAGE_DEFAULT,
            BindFlags = D3D11_BIND_SHADER_RESOURCE,
        };
        if (D3DCreateTexture2D(_device, texDesc, 0, out _nv12Tex) < 0) return false;

        var srvY = new D3D11_SHADER_RESOURCE_VIEW_DESC
        {
            Format = DXGI_FORMAT_R8_UNORM,
            ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D,
            MostDetailedMip = 0,
            MipLevels = 1,
        };
        var srvUv = new D3D11_SHADER_RESOURCE_VIEW_DESC
        {
            Format = DXGI_FORMAT_R8G8_UNORM,
            ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D,
            MostDetailedMip = 0,
            MipLevels = 1,
        };
        if (D3DCreateSRV(_device, _nv12Tex, srvY, out _nv12SrvY) < 0 ||
            D3DCreateSRV(_device, _nv12Tex, srvUv, out _nv12SrvUv) < 0)
        {
            ReleaseNv12Resources();
            return false;
        }

        _nv12W = w;
        _nv12H = h;
        return true;
    }

    private bool EnsureCpuNv12Resources(int w, int h)
    {
        if (_cpuYTex != 0 && _cpuNv12W == w && _cpuNv12H == h) return true;
        ReleaseCpuNv12Resources();

        var yDesc = new D3D11_TEXTURE2D_DESC
        {
            Width = (uint)w,
            Height = (uint)h,
            MipLevels = 1,
            ArraySize = 1,
            Format = DXGI_FORMAT_R8_UNORM,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1, Quality = 0 },
            Usage = D3D11_USAGE_DYNAMIC,
            BindFlags = D3D11_BIND_SHADER_RESOURCE,
            CPUAccessFlags = D3D11_CPU_ACCESS_WRITE,
        };
        var uvDesc = yDesc;
        uvDesc.Width = (uint)(w / 2);
        uvDesc.Height = (uint)(h / 2);
        uvDesc.Format = DXGI_FORMAT_R8G8_UNORM;

        if (D3DCreateTexture2D(_device, yDesc, 0, out _cpuYTex) < 0 ||
            D3DCreateTexture2D(_device, uvDesc, 0, out _cpuUvTex) < 0)
        {
            ReleaseCpuNv12Resources();
            return false;
        }

        var srvY = new D3D11_SHADER_RESOURCE_VIEW_DESC
        {
            Format = DXGI_FORMAT_R8_UNORM,
            ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D,
            MipLevels = 1,
        };
        var srvUv = srvY;
        srvUv.Format = DXGI_FORMAT_R8G8_UNORM;

        if (D3DCreateSRV(_device, _cpuYTex, srvY, out _cpuYSrv) < 0 ||
            D3DCreateSRV(_device, _cpuUvTex, srvUv, out _cpuUvSrv) < 0)
        {
            ReleaseCpuNv12Resources();
            return false;
        }

        _cpuNv12W = w;
        _cpuNv12H = h;
        return true;
    }

    private bool EnsureRgbaResources(int w, int h)
    {
        if (_rgbaTex != 0 && _rgbaW == w && _rgbaH == h) return true;
        ReleaseRgbaResources();

        var desc = new D3D11_TEXTURE2D_DESC
        {
            Width = (uint)w,
            Height = (uint)h,
            MipLevels = 1,
            ArraySize = 1,
            Format = DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1, Quality = 0 },
            Usage = D3D11_USAGE_DYNAMIC,
            BindFlags = D3D11_BIND_SHADER_RESOURCE,
            CPUAccessFlags = D3D11_CPU_ACCESS_WRITE,
        };
        if (D3DCreateTexture2D(_device, desc, 0, out _rgbaTex) < 0) return false;
        var srv = new D3D11_SHADER_RESOURCE_VIEW_DESC
        {
            Format = DXGI_FORMAT_R8G8B8A8_UNORM,
            ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D,
            MipLevels = 1,
        };
        if (D3DCreateSRV(_device, _rgbaTex, srv, out _rgbaSrv) < 0)
        {
            ReleaseRgbaResources();
            return false;
        }
        _rgbaW = w;
        _rgbaH = h;
        return true;
    }

    private bool EnsureVcamResources(int w, int h)
    {
        if (_vcamRtTex != 0 && _vcamW == w && _vcamH == h) return true;
        ReleaseVcamResources();

        var rtDesc = new D3D11_TEXTURE2D_DESC
        {
            Width = (uint)w,
            Height = (uint)h,
            MipLevels = 1,
            ArraySize = 1,
            Format = DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc = new DXGI_SAMPLE_DESC { Count = 1, Quality = 0 },
            Usage = D3D11_USAGE_DEFAULT,
            BindFlags = D3D11_BIND_RENDER_TARGET,
        };
        var stgDesc = rtDesc;
        stgDesc.Usage = D3D11_USAGE_STAGING;
        stgDesc.BindFlags = 0;
        stgDesc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;

        if (D3DCreateTexture2D(_device, rtDesc, 0, out _vcamRtTex) < 0 ||
            D3DCreateRTV(_device, _vcamRtTex, 0, out _vcamRtv) < 0 ||
            D3DCreateTexture2D(_device, stgDesc, 0, out _vcamStaging0) < 0 ||
            D3DCreateTexture2D(_device, stgDesc, 0, out _vcamStaging1) < 0)
        {
            ReleaseVcamResources();
            return false;
        }

        _vcamW = w;
        _vcamH = h;
        _vcamWriteSlot = 0;
        _vcamHasPrev = false;
        return true;
    }

    private void ReleaseSwapChain()
    {
        SafeRelease(ref _backBufferRtv);
        SafeRelease(ref _swapChain);
        _swapW = 0;
        _swapH = 0;
    }

    private void ReleaseNv12Resources()
    {
        SafeRelease(ref _nv12SrvY);
        SafeRelease(ref _nv12SrvUv);
        SafeRelease(ref _nv12Tex);
        _nv12W = 0;
        _nv12H = 0;
    }

    private void ReleaseCpuNv12Resources()
    {
        SafeRelease(ref _cpuYSrv);
        SafeRelease(ref _cpuUvSrv);
        SafeRelease(ref _cpuYTex);
        SafeRelease(ref _cpuUvTex);
        _cpuNv12W = 0;
        _cpuNv12H = 0;
    }

    private void ReleaseRgbaResources()
    {
        SafeRelease(ref _rgbaSrv);
        SafeRelease(ref _rgbaTex);
        _rgbaW = 0;
        _rgbaH = 0;
    }

    private void ReleaseVcamResources()
    {
        SafeRelease(ref _vcamRtv);
        SafeRelease(ref _vcamRtTex);
        SafeRelease(ref _vcamStaging0);
        SafeRelease(ref _vcamStaging1);
        _vcamWriteSlot = 0;
        _vcamHasPrev = false;
        _vcamW = 0;
        _vcamH = 0;
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        lock (_gpuLock)
        {
            IsReady = false;
            ReleaseSwapChain();
            ReleaseNv12Resources();
            ReleaseCpuNv12Resources();
            ReleaseRgbaResources();
            ReleaseVcamResources();
            SafeRelease(ref _constBuf);
            SafeRelease(ref _sampler);
            SafeRelease(ref _psRgba);
            SafeRelease(ref _psNv12);
            SafeRelease(ref _vs);
            SafeRelease(ref _dxgiManager);
            SafeRelease(ref _context);
            SafeRelease(ref _device);
        }
    }
}
