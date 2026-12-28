using System.Runtime.InteropServices;

namespace AndroidCam;

/// <summary>
/// Zero-overhead verified COM interop definitions (Direct3D 11, DXGI 1.2, Media Foundation, WIC)
/// extracted directly from Windows 10/11 SDK headers. Requires zero third-party packages.
/// </summary>
internal static unsafe class NativeCom
{
    // ---- COM / OLE32 ----
    public const uint COINIT_MULTITHREADED = 0x0;
    public const uint CLSCTX_INPROC_SERVER = 0x1;

    [DllImport("ole32.dll")]
    public static extern int CoInitializeEx(nint pvReserved, uint dwCoInit);

    [DllImport("ole32.dll")]
    public static extern int CoCreateInstance(
        in Guid rclsid,
        nint pUnkOuter,
        uint dwClsContext,
        in Guid riid,
        out nint ppv);

    // ---- D3D11 / D3DCompiler ----
    public const uint D3D_DRIVER_TYPE_HARDWARE = 1;
    public const uint D3D_DRIVER_TYPE_WARP = 5;
    public const uint D3D11_SDK_VERSION = 7;
    public const uint D3D11_CREATE_DEVICE_BGRA_SUPPORT = 0x20;
    public const uint D3D11_CREATE_DEVICE_VIDEO_SUPPORT = 0x800;

    public const uint D3D11_USAGE_DEFAULT = 0;
    public const uint D3D11_USAGE_DYNAMIC = 2;
    public const uint D3D11_USAGE_STAGING = 3;

    public const uint D3D11_BIND_VERTEX_BUFFER = 0x1;
    public const uint D3D11_BIND_CONSTANT_BUFFER = 0x4;
    public const uint D3D11_BIND_SHADER_RESOURCE = 0x8;
    public const uint D3D11_BIND_RENDER_TARGET = 0x20;

    public const uint D3D11_CPU_ACCESS_WRITE = 0x10000;
    public const uint D3D11_CPU_ACCESS_READ = 0x20000;

    public const uint D3D11_MAP_READ = 1;
    public const uint D3D11_MAP_WRITE_DISCARD = 4;

    public const uint D3D11_SRV_DIMENSION_TEXTURE2D = 4;
    public const uint D3D11_RTV_DIMENSION_TEXTURE2D = 4;
    public const uint D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST = 4;

    public const uint D3D11_FILTER_MIN_MAG_MIP_LINEAR = 0x15;
    public const uint D3D11_TEXTURE_ADDRESS_CLAMP = 3;
    public const uint D3D11_COMPARISON_NEVER = 1;

    public const uint DXGI_FORMAT_R8G8B8A8_UNORM = 28;
    public const uint DXGI_FORMAT_R8G8_UNORM = 49;
    public const uint DXGI_FORMAT_R8_UNORM = 61;
    public const uint DXGI_FORMAT_B8G8R8A8_UNORM = 87;
    public const uint DXGI_FORMAT_NV12 = 103;

    public const uint DXGI_USAGE_RENDER_TARGET_OUTPUT = 0x20;
    public const uint DXGI_SCALING_STRETCH = 0;
    public const uint DXGI_SWAP_EFFECT_DISCARD = 0;
    public const uint DXGI_SWAP_EFFECT_FLIP_DISCARD = 4;
    public const uint DXGI_ALPHA_MODE_IGNORE = 3;
    public const uint DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING = 0x800;
    public const uint DXGI_PRESENT_DO_NOT_WAIT = 0x8;
    public const uint DXGI_PRESENT_ALLOW_TEARING = 0x200;

    [DllImport("d3d11.dll")]
    public static extern int D3D11CreateDevice(
        nint pAdapter,
        uint driverType,
        nint software,
        uint flags,
        uint* pFeatureLevels,
        uint featureLevels,
        uint sdkVersion,
        out nint ppDevice,
        out uint pFeatureLevel,
        out nint ppImmediateContext);

    [DllImport("d3dcompiler_47.dll")]
    public static extern int D3DCompile(
        byte* pSrcData,
        nuint srcDataSize,
        nint pSourceName,
        nint pDefines,
        nint pInclude,
        [MarshalAs(UnmanagedType.LPStr)] string pEntrypoint,
        [MarshalAs(UnmanagedType.LPStr)] string pTarget,
        uint flags1,
        uint flags2,
        out nint ppCode,
        out nint ppErrorMsgs);

    // ---- Media Foundation ----
    public const uint MF_VERSION = 0x00020070;
    public const uint MFSTARTUP_NOSOCKET = 0x1;

    public const int MF_E_TRANSFORM_NEED_MORE_INPUT = unchecked((int)0xC00D6D72);
    public const int MF_E_TRANSFORM_STREAM_CHANGE = unchecked((int)0xC00D6D61);
    public const uint MFT_MESSAGE_COMMAND_FLUSH = 0;
    public const uint MFT_MESSAGE_SET_D3D_MANAGER = 0x2;
    public const uint MFT_MESSAGE_NOTIFY_BEGIN_STREAMING = 0x10000000;
    public const uint MFT_MESSAGE_NOTIFY_START_OF_STREAM = 0x10000003;
    public const uint MFT_OUTPUT_STREAM_PROVIDES_SAMPLES = 0x100;
    public const uint MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES = 0x200;

    [DllImport("mfplat.dll")]
    public static extern int MFStartup(uint version, uint dwFlags);

    [DllImport("mfplat.dll")]
    public static extern int MFShutdown();

    [DllImport("mfplat.dll")]
    public static extern int MFCreateMediaType(out nint ppMFType);

    [DllImport("mfplat.dll")]
    public static extern int MFCreateSample(out nint ppIMFSample);

    [DllImport("mfplat.dll")]
    public static extern int MFCreateMemoryBuffer(uint cbMaxLength, out nint ppBuffer);

    [DllImport("mfplat.dll")]
    public static extern int MFCreateDXGIDeviceManager(out uint resetToken, out nint ppDeviceManager);

    // ---- Verified GUIDs ----
    public static readonly Guid IID_ID3D11Texture2D = new("6f15aaf2-d208-4e89-9ab4-489535d34f9c");
    public static readonly Guid IID_ID3D10Multithread = new("9B7E4E00-342C-4106-A19F-4F2704F689F0");
    public static readonly Guid IID_IDXGIDevice = new("54ec77fa-1377-44e6-8c32-88fd5f44c84c");
    public static readonly Guid IID_IDXGIAdapter = new("2411e7e1-12ac-4ccf-bd14-9798e8534dc0");
    public static readonly Guid IID_IDXGIFactory2 = new("50c83a1c-e072-4c48-87b0-3630fa36a6d0");

    public static readonly Guid CLSID_CMSH264DecoderMFT = new("62CE7E72-4C71-4d20-B15D-452831A87D9D");
    public static readonly Guid CLSID_CMSH264EncoderMFT = new("6ca50344-051a-4ded-9779-a43305165e35");
    public static readonly Guid IID_IMFTransform = new("bf94c121-5b05-4e6f-8000-ba598961414d");
    public static readonly Guid IID_IMF2DBuffer = new("7DC9D5F9-9ED9-44ec-9BBF-0600BB589FBB");
    public static readonly Guid IID_IMFDXGIBuffer = new("e7174cfa-1c9e-48b1-8866-626226bfc258");

    public static readonly Guid MF_MT_MAJOR_TYPE = new("48eba18e-f8c9-4687-bf11-0a74c9f96a8f");
    public static readonly Guid MF_MT_SUBTYPE = new("f7e34c9a-42e8-4714-b74b-cb29d72c35e5");
    public static readonly Guid MF_MT_FRAME_SIZE = new("1652c33d-d6b2-4012-b834-72030849a37d");
    public static readonly Guid MF_MT_FRAME_RATE = new("c459a2e8-3d2c-4e44-b132-fee5156c7bb0");
    public static readonly Guid MF_MT_INTERLACE_MODE = new("e2724bb8-e676-4806-b4b2-a8d6efb44ccd");
    public static readonly Guid MF_MT_DEFAULT_STRIDE = new("644b4e48-1e02-4516-b0eb-c01ca9d49ac6");
    public static readonly Guid MF_MT_MINIMUM_DISPLAY_APERTURE = new("d7388766-18fe-48c6-a177-ee894867c8c4");
    public static readonly Guid MF_MT_GEOMETRIC_APERTURE = new("66758743-7e5f-400d-980a-aa8596c85696");
    public static readonly Guid MF_MT_YUV_MATRIX = new("3e23d450-2c75-4d25-a00e-b91670d12327");
    public static readonly Guid MF_MT_VIDEO_NOMINAL_RANGE = new("c21b8ee5-b956-4071-8daf-325edf5cab11");

    public static readonly Guid MFMediaType_Video = new("73646976-0000-0010-8000-00aa00389b71");
    public static readonly Guid MFVideoFormat_H264 = new("34363248-0000-0010-8000-00aa00389b71");
    public static readonly Guid MFVideoFormat_NV12 = new("3231564e-0000-0010-8000-00aa00389b71");

    public static readonly Guid MF_LOW_LATENCY = new("9c27891a-ed7a-40e1-88e8-b22727a024ee");
    public static readonly Guid CODECAPI_AVDecVideoAcceleration_H264 = new("f7db8a2f-4f48-4ee8-ae31-8b6ebe558ae2");

    public static readonly Guid CLSID_WICImagingFactory = new("cacaf262-9370-4615-a13b-9f5539da4c0a");
    public static readonly Guid IID_IWICImagingFactory = new("ec5ec8a9-c395-4314-9c77-54d7a935ff70");
    public static readonly Guid GUID_WICPixelFormat32bppRGBA = new("f5c7ad2d-6a8d-43dd-a7a8-a29935261ae9");

    // ---- Native Structs ----
    [StructLayout(LayoutKind.Sequential)]
    public struct DXGI_SAMPLE_DESC
    {
        public uint Count;
        public uint Quality;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct D3D11_TEXTURE2D_DESC
    {
        public uint Width;
        public uint Height;
        public uint MipLevels;
        public uint ArraySize;
        public uint Format;
        public DXGI_SAMPLE_DESC SampleDesc;
        public uint Usage;
        public uint BindFlags;
        public uint CPUAccessFlags;
        public uint MiscFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct D3D11_SHADER_RESOURCE_VIEW_DESC
    {
        public uint Format;
        public uint ViewDimension;
        public uint MostDetailedMip;
        public uint MipLevels;
        public uint Pad0;
        public uint Pad1;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct D3D11_RENDER_TARGET_VIEW_DESC
    {
        public uint Format;
        public uint ViewDimension;
        public uint MipSlice;
        public uint Pad0;
        public uint Pad1;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct D3D11_SAMPLER_DESC
    {
        public uint Filter;
        public uint AddressU;
        public uint AddressV;
        public uint AddressW;
        public float MipLODBias;
        public uint MaxAnisotropy;
        public uint ComparisonFunc;
        public float BorderColor0;
        public float BorderColor1;
        public float BorderColor2;
        public float BorderColor3;
        public float MinLOD;
        public float MaxLOD;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct D3D11_BUFFER_DESC
    {
        public uint ByteWidth;
        public uint Usage;
        public uint BindFlags;
        public uint CPUAccessFlags;
        public uint MiscFlags;
        public uint StructureByteStride;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct D3D11_VIEWPORT
    {
        public float TopLeftX;
        public float TopLeftY;
        public float Width;
        public float Height;
        public float MinDepth;
        public float MaxDepth;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct D3D11_MAPPED_SUBRESOURCE
    {
        public nint pData;
        public uint RowPitch;
        public uint DepthPitch;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct D3D11_BOX
    {
        public uint Left;
        public uint Top;
        public uint Front;
        public uint Right;
        public uint Bottom;
        public uint Back;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct DXGI_SWAP_CHAIN_DESC1
    {
        public uint Width;
        public uint Height;
        public uint Format;
        public int Stereo;
        public DXGI_SAMPLE_DESC SampleDesc;
        public uint BufferUsage;
        public uint BufferCount;
        public uint Scaling;
        public uint SwapEffect;
        public uint AlphaMode;
        public uint Flags;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MFT_OUTPUT_DATA_BUFFER
    {
        public uint dwStreamID;
        public nint pSample;
        public uint dwStatus;
        public nint pEvents;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MFT_OUTPUT_STREAM_INFO
    {
        public uint dwFlags;
        public uint cbSize;
        public uint cbAlignment;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct MFVideoArea
    {
        public short OffsetXFract;
        public short OffsetXValue;
        public short OffsetYFract;
        public short OffsetYValue;
        public int Width;
        public int Height;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct WICRect
    {
        public int X;
        public int Y;
        public int Width;
        public int Height;
    }

    // ---- Minimal Zero-Overhead COM Vtable Helpers ----
    public static void SafeRelease(ref nint ptr)
    {
        if (ptr != 0)
        {
            var p = ptr;
            ptr = 0;
            Release(p);
        }
    }

    public static uint Release(nint obj)
    {
        if (obj == 0) return 0;
        void** vt = *(void***)obj;
        return ((delegate* unmanaged[Stdcall]<nint, uint>)vt[2])(obj);
    }

    public static int QueryInterface(nint obj, in Guid iid, out nint ppv)
    {
        ppv = 0;
        if (obj == 0) return unchecked((int)0x80004003);
        fixed (Guid* pIid = &iid)
        fixed (nint* pOut = &ppv)
        {
            void** vt = *(void***)obj;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, nint*, int>)vt[0])(obj, pIid, pOut);
        }
    }

    // ---- ID3DBlob helpers (vtable: 3=GetBufferPointer, 4=GetBufferSize) ----
    public static nint BlobGetPointer(nint blob)
    {
        void** vt = *(void***)blob;
        return ((delegate* unmanaged[Stdcall]<nint, nint>)vt[3])(blob);
    }

    public static nuint BlobGetSize(nint blob)
    {
        void** vt = *(void***)blob;
        return ((delegate* unmanaged[Stdcall]<nint, nuint>)vt[4])(blob);
    }

    // ---- ID3D10Multithread ----
    public static int MultithreadSetProtected(nint mt, int protect)
    {
        void** vt = *(void***)mt;
        return ((delegate* unmanaged[Stdcall]<nint, int, int>)vt[5])(mt, protect);
    }

    // ---- ID3D11Device ----
    public static int D3DCreateBuffer(nint dev, in D3D11_BUFFER_DESC desc, nint initData, out nint buf)
    {
        fixed (D3D11_BUFFER_DESC* d = &desc)
        fixed (nint* b = &buf)
        {
            void** vt = *(void***)dev;
            return ((delegate* unmanaged[Stdcall]<nint, D3D11_BUFFER_DESC*, nint, nint*, int>)vt[3])(dev, d, initData, b);
        }
    }

    public static int D3DCreateTexture2D(nint dev, in D3D11_TEXTURE2D_DESC desc, nint initData, out nint tex)
    {
        fixed (D3D11_TEXTURE2D_DESC* d = &desc)
        fixed (nint* t = &tex)
        {
            void** vt = *(void***)dev;
            return ((delegate* unmanaged[Stdcall]<nint, D3D11_TEXTURE2D_DESC*, nint, nint*, int>)vt[5])(dev, d, initData, t);
        }
    }

    public static int D3DCreateSRV(nint dev, nint res, in D3D11_SHADER_RESOURCE_VIEW_DESC desc, out nint srv)
    {
        fixed (D3D11_SHADER_RESOURCE_VIEW_DESC* d = &desc)
        fixed (nint* s = &srv)
        {
            void** vt = *(void***)dev;
            return ((delegate* unmanaged[Stdcall]<nint, nint, D3D11_SHADER_RESOURCE_VIEW_DESC*, nint*, int>)vt[7])(dev, res, d, s);
        }
    }

    public static int D3DCreateRTV(nint dev, nint res, nint descPtr, out nint rtv)
    {
        fixed (nint* r = &rtv)
        {
            void** vt = *(void***)dev;
            return ((delegate* unmanaged[Stdcall]<nint, nint, nint, nint*, int>)vt[9])(dev, res, descPtr, r);
        }
    }

    public static int D3DCreateVertexShader(nint dev, nint code, nuint len, nint linkage, out nint vs)
    {
        fixed (nint* v = &vs)
        {
            void** vt = *(void***)dev;
            return ((delegate* unmanaged[Stdcall]<nint, nint, nuint, nint, nint*, int>)vt[12])(dev, code, len, linkage, v);
        }
    }

    public static int D3DCreatePixelShader(nint dev, nint code, nuint len, nint linkage, out nint ps)
    {
        fixed (nint* p = &ps)
        {
            void** vt = *(void***)dev;
            return ((delegate* unmanaged[Stdcall]<nint, nint, nuint, nint, nint*, int>)vt[15])(dev, code, len, linkage, p);
        }
    }

    public static int D3DCreateSamplerState(nint dev, in D3D11_SAMPLER_DESC desc, out nint sampler)
    {
        fixed (D3D11_SAMPLER_DESC* d = &desc)
        fixed (nint* s = &sampler)
        {
            void** vt = *(void***)dev;
            return ((delegate* unmanaged[Stdcall]<nint, D3D11_SAMPLER_DESC*, nint*, int>)vt[23])(dev, d, s);
        }
    }

    // ---- ID3D11Texture2D ----
    public static void D3DTexture2DGetDesc(nint tex, out D3D11_TEXTURE2D_DESC desc)
    {
        fixed (D3D11_TEXTURE2D_DESC* d = &desc)
        {
            void** vt = *(void***)tex;
            ((delegate* unmanaged[Stdcall]<nint, D3D11_TEXTURE2D_DESC*, void>)vt[10])(tex, d);
        }
    }

    // ---- ID3D11DeviceContext ----
    public static void CtxVSSetConstantBuffers(nint ctx, uint slot, uint count, nint* bufs)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, uint, uint, nint*, void>)vt[7])(ctx, slot, count, bufs);
    }

    public static void CtxPSSetShaderResources(nint ctx, uint slot, uint count, nint* srvs)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, uint, uint, nint*, void>)vt[8])(ctx, slot, count, srvs);
    }

    public static void CtxPSSetShader(nint ctx, nint ps)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, nint, nint, uint, void>)vt[9])(ctx, ps, 0, 0);
    }

    public static void CtxPSSetSamplers(nint ctx, uint slot, uint count, nint* samplers)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, uint, uint, nint*, void>)vt[10])(ctx, slot, count, samplers);
    }

    public static void CtxVSSetShader(nint ctx, nint vs)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, nint, nint, uint, void>)vt[11])(ctx, vs, 0, 0);
    }

    public static void CtxDraw(nint ctx, uint vertexCount, uint startVertex)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, uint, uint, void>)vt[13])(ctx, vertexCount, startVertex);
    }

    public static int CtxMap(nint ctx, nint res, uint subres, uint mapType, uint mapFlags, out D3D11_MAPPED_SUBRESOURCE mapped)
    {
        fixed (D3D11_MAPPED_SUBRESOURCE* m = &mapped)
        {
            void** vt = *(void***)ctx;
            return ((delegate* unmanaged[Stdcall]<nint, nint, uint, uint, uint, D3D11_MAPPED_SUBRESOURCE*, int>)vt[14])(ctx, res, subres, mapType, mapFlags, m);
        }
    }

    public static void CtxUnmap(nint ctx, nint res, uint subres)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, nint, uint, void>)vt[15])(ctx, res, subres);
    }

    public static void CtxPSSetConstantBuffers(nint ctx, uint slot, uint count, nint* bufs)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, uint, uint, nint*, void>)vt[16])(ctx, slot, count, bufs);
    }

    public static void CtxIASetInputLayout(nint ctx, nint layout)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, nint, void>)vt[17])(ctx, layout);
    }

    public static void CtxIASetPrimitiveTopology(nint ctx, uint topology)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, uint, void>)vt[24])(ctx, topology);
    }

    public static void CtxOMSetRenderTargets(nint ctx, uint count, nint* rtvs, nint dsv)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, uint, nint*, nint, void>)vt[33])(ctx, count, rtvs, dsv);
    }

    public static void CtxRSSetViewports(nint ctx, uint count, in D3D11_VIEWPORT vp)
    {
        fixed (D3D11_VIEWPORT* v = &vp)
        {
            void** vt = *(void***)ctx;
            ((delegate* unmanaged[Stdcall]<nint, uint, D3D11_VIEWPORT*, void>)vt[44])(ctx, count, v);
        }
    }

    public static void CtxCopySubresourceRegion(
        nint ctx, nint dstRes, uint dstSubres, uint dstX, uint dstY, uint dstZ,
        nint srcRes, uint srcSubres, D3D11_BOX* srcBox)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, nint, uint, uint, uint, uint, nint, uint, D3D11_BOX*, void>)vt[46])(
            ctx, dstRes, dstSubres, dstX, dstY, dstZ, srcRes, srcSubres, srcBox);
    }

    public static void CtxCopyResource(nint ctx, nint dstRes, nint srcRes)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, nint, nint, void>)vt[47])(ctx, dstRes, srcRes);
    }

    public static void CtxUpdateSubresource(nint ctx, nint dstRes, uint dstSubres, D3D11_BOX* box, nint srcData, uint srcRowPitch, uint srcDepthPitch)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, nint, uint, D3D11_BOX*, nint, uint, uint, void>)vt[48])(
            ctx, dstRes, dstSubres, box, srcData, srcRowPitch, srcDepthPitch);
    }

    public static void CtxClearRenderTargetView(nint ctx, nint rtv, float* colorRgba)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, nint, float*, void>)vt[50])(ctx, rtv, colorRgba);
    }

    public static void CtxFlush(nint ctx)
    {
        void** vt = *(void***)ctx;
        ((delegate* unmanaged[Stdcall]<nint, void>)vt[111])(ctx);
    }

    // ---- DXGI ----
    public static int DxgiGetParent(nint obj, in Guid iid, out nint parent)
    {
        fixed (Guid* g = &iid)
        fixed (nint* p = &parent)
        {
            void** vt = *(void***)obj;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, nint*, int>)vt[6])(obj, g, p);
        }
    }

    public static int DxgiDeviceGetAdapter(nint dxgiDev, out nint adapter)
    {
        fixed (nint* a = &adapter)
        {
            void** vt = *(void***)dxgiDev;
            return ((delegate* unmanaged[Stdcall]<nint, nint*, int>)vt[7])(dxgiDev, a);
        }
    }

    public static int DxgiFactoryCreateSwapChainForHwnd(
        nint factory2, nint d3dDev, nint hwnd, in DXGI_SWAP_CHAIN_DESC1 desc, out nint swapChain)
    {
        fixed (DXGI_SWAP_CHAIN_DESC1* d = &desc)
        fixed (nint* sc = &swapChain)
        {
            void** vt = *(void***)factory2;
            return ((delegate* unmanaged[Stdcall]<nint, nint, nint, DXGI_SWAP_CHAIN_DESC1*, nint, nint, nint*, int>)vt[15])(
                factory2, d3dDev, hwnd, d, 0, 0, sc);
        }
    }

    public static int SwapChainPresent(nint sc, uint syncInterval, uint flags)
    {
        void** vt = *(void***)sc;
        return ((delegate* unmanaged[Stdcall]<nint, uint, uint, int>)vt[8])(sc, syncInterval, flags);
    }

    public static int SwapChainGetBuffer(nint sc, uint index, in Guid iid, out nint surface)
    {
        fixed (Guid* g = &iid)
        fixed (nint* s = &surface)
        {
            void** vt = *(void***)sc;
            return ((delegate* unmanaged[Stdcall]<nint, uint, Guid*, nint*, int>)vt[9])(sc, index, g, s);
        }
    }

    public static int SwapChainResizeBuffers(nint sc, uint bufferCount, uint width, uint height, uint format, uint flags)
    {
        void** vt = *(void***)sc;
        return ((delegate* unmanaged[Stdcall]<nint, uint, uint, uint, uint, uint, int>)vt[13])(sc, bufferCount, width, height, format, flags);
    }

    // ---- IMFAttributes / IMFMediaType ----
    public static int AttrGetUINT32(nint attr, in Guid key, out uint val)
    {
        fixed (Guid* k = &key)
        fixed (uint* v = &val)
        {
            void** vt = *(void***)attr;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, uint*, int>)vt[7])(attr, k, v);
        }
    }

    public static int AttrGetUINT64(nint attr, in Guid key, out ulong val)
    {
        fixed (Guid* k = &key)
        fixed (ulong* v = &val)
        {
            void** vt = *(void***)attr;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, ulong*, int>)vt[8])(attr, k, v);
        }
    }

    public static int AttrGetGUID(nint attr, in Guid key, out Guid val)
    {
        fixed (Guid* k = &key)
        fixed (Guid* v = &val)
        {
            void** vt = *(void***)attr;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, Guid*, int>)vt[10])(attr, k, v);
        }
    }

    public static int AttrGetBlob(nint attr, in Guid key, void* buf, uint bufSize, out uint blobSize)
    {
        fixed (Guid* k = &key)
        fixed (uint* bs = &blobSize)
        {
            void** vt = *(void***)attr;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, void*, uint, uint*, int>)vt[15])(attr, k, buf, bufSize, bs);
        }
    }

    public static int AttrSetUINT32(nint attr, in Guid key, uint val)
    {
        fixed (Guid* k = &key)
        {
            void** vt = *(void***)attr;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, uint, int>)vt[21])(attr, k, val);
        }
    }

    public static int AttrSetUINT64(nint attr, in Guid key, ulong val)
    {
        fixed (Guid* k = &key)
        {
            void** vt = *(void***)attr;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, ulong, int>)vt[22])(attr, k, val);
        }
    }

    public static int AttrSetGUID(nint attr, in Guid key, in Guid val)
    {
        fixed (Guid* k = &key)
        fixed (Guid* v = &val)
        {
            void** vt = *(void***)attr;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, Guid*, int>)vt[24])(attr, k, v);
        }
    }

    // ---- IMFMediaBuffer ----
    public static int BufferLock(nint buf, out byte* data, out uint maxLen, out uint curLen)
    {
        fixed (byte** d = &data)
        fixed (uint* m = &maxLen)
        fixed (uint* c = &curLen)
        {
            void** vt = *(void***)buf;
            return ((delegate* unmanaged[Stdcall]<nint, byte**, uint*, uint*, int>)vt[3])(buf, d, m, c);
        }
    }

    public static int BufferUnlock(nint buf)
    {
        void** vt = *(void***)buf;
        return ((delegate* unmanaged[Stdcall]<nint, int>)vt[4])(buf);
    }

    public static int BufferSetCurrentLength(nint buf, uint len)
    {
        void** vt = *(void***)buf;
        return ((delegate* unmanaged[Stdcall]<nint, uint, int>)vt[6])(buf, len);
    }

    // ---- IMF2DBuffer ----
    public static int Buffer2DLock(nint buf2d, out byte* scanline0, out int pitch)
    {
        fixed (byte** s = &scanline0)
        fixed (int* p = &pitch)
        {
            void** vt = *(void***)buf2d;
            return ((delegate* unmanaged[Stdcall]<nint, byte**, int*, int>)vt[3])(buf2d, s, p);
        }
    }

    public static int Buffer2DUnlock(nint buf2d)
    {
        void** vt = *(void***)buf2d;
        return ((delegate* unmanaged[Stdcall]<nint, int>)vt[4])(buf2d);
    }

    // ---- IMFSample ----
    public static int SampleSetTime(nint sample, long hnsTime)
    {
        void** vt = *(void***)sample;
        return ((delegate* unmanaged[Stdcall]<nint, long, int>)vt[36])(sample, hnsTime);
    }

    public static int SampleSetDuration(nint sample, long hnsDur)
    {
        void** vt = *(void***)sample;
        return ((delegate* unmanaged[Stdcall]<nint, long, int>)vt[38])(sample, hnsDur);
    }

    public static int SampleGetBufferByIndex(nint sample, uint index, out nint buf)
    {
        fixed (nint* b = &buf)
        {
            void** vt = *(void***)sample;
            return ((delegate* unmanaged[Stdcall]<nint, uint, nint*, int>)vt[40])(sample, index, b);
        }
    }

    public static int SampleAddBuffer(nint sample, nint buf)
    {
        void** vt = *(void***)sample;
        return ((delegate* unmanaged[Stdcall]<nint, nint, int>)vt[42])(sample, buf);
    }

    // ---- IMFDXGIDeviceManager ----
    public static int DxgiMgrResetDevice(nint mgr, nint d3dDev, uint resetToken)
    {
        void** vt = *(void***)mgr;
        return ((delegate* unmanaged[Stdcall]<nint, nint, uint, int>)vt[7])(mgr, d3dDev, resetToken);
    }

    // ---- IMFDXGIBuffer ----
    public static int DxgiBufferGetResource(nint dxgiBuf, in Guid iid, out nint res)
    {
        fixed (Guid* g = &iid)
        fixed (nint* r = &res)
        {
            void** vt = *(void***)dxgiBuf;
            return ((delegate* unmanaged[Stdcall]<nint, Guid*, nint*, int>)vt[3])(dxgiBuf, g, r);
        }
    }

    public static int DxgiBufferGetSubresourceIndex(nint dxgiBuf, out uint index)
    {
        fixed (uint* i = &index)
        {
            void** vt = *(void***)dxgiBuf;
            return ((delegate* unmanaged[Stdcall]<nint, uint*, int>)vt[4])(dxgiBuf, i);
        }
    }

    // ---- IMFTransform ----
    public static int MftGetOutputStreamInfo(nint mft, uint streamId, out MFT_OUTPUT_STREAM_INFO info)
    {
        fixed (MFT_OUTPUT_STREAM_INFO* i = &info)
        {
            void** vt = *(void***)mft;
            return ((delegate* unmanaged[Stdcall]<nint, uint, MFT_OUTPUT_STREAM_INFO*, int>)vt[7])(mft, streamId, i);
        }
    }

    public static int MftGetAttributes(nint mft, out nint attr)
    {
        fixed (nint* a = &attr)
        {
            void** vt = *(void***)mft;
            return ((delegate* unmanaged[Stdcall]<nint, nint*, int>)vt[8])(mft, a);
        }
    }

    public static int MftGetOutputAvailableType(nint mft, uint streamId, uint typeIndex, out nint mediaType)
    {
        fixed (nint* mt = &mediaType)
        {
            void** vt = *(void***)mft;
            return ((delegate* unmanaged[Stdcall]<nint, uint, uint, nint*, int>)vt[14])(mft, streamId, typeIndex, mt);
        }
    }

    public static int MftSetInputType(nint mft, uint streamId, nint mediaType, uint flags)
    {
        void** vt = *(void***)mft;
        return ((delegate* unmanaged[Stdcall]<nint, uint, nint, uint, int>)vt[15])(mft, streamId, mediaType, flags);
    }

    public static int MftSetOutputType(nint mft, uint streamId, nint mediaType, uint flags)
    {
        void** vt = *(void***)mft;
        return ((delegate* unmanaged[Stdcall]<nint, uint, nint, uint, int>)vt[16])(mft, streamId, mediaType, flags);
    }

    public static int MftGetOutputCurrentType(nint mft, uint streamId, out nint mediaType)
    {
        fixed (nint* mt = &mediaType)
        {
            void** vt = *(void***)mft;
            return ((delegate* unmanaged[Stdcall]<nint, uint, nint*, int>)vt[18])(mft, streamId, mt);
        }
    }

    public static int MftProcessMessage(nint mft, uint msg, nuint param)
    {
        void** vt = *(void***)mft;
        return ((delegate* unmanaged[Stdcall]<nint, uint, nuint, int>)vt[23])(mft, msg, param);
    }

    public static int MftProcessInput(nint mft, uint streamId, nint sample, uint flags)
    {
        void** vt = *(void***)mft;
        return ((delegate* unmanaged[Stdcall]<nint, uint, nint, uint, int>)vt[24])(mft, streamId, sample, flags);
    }

    public static int MftProcessOutput(nint mft, uint flags, uint count, ref MFT_OUTPUT_DATA_BUFFER output, out uint status)
    {
        fixed (MFT_OUTPUT_DATA_BUFFER* o = &output)
        fixed (uint* s = &status)
        {
            void** vt = *(void***)mft;
            return ((delegate* unmanaged[Stdcall]<nint, uint, uint, MFT_OUTPUT_DATA_BUFFER*, uint*, int>)vt[25])(mft, flags, count, o, s);
        }
    }

    // ---- WIC (Legacy JPEG fast decoder) ----
    public static int WicCreateDecoderFromStream(nint factory, nint stream, uint decodeOpts, out nint decoder)
    {
        fixed (nint* d = &decoder)
        {
            void** vt = *(void***)factory;
            return ((delegate* unmanaged[Stdcall]<nint, nint, nint, uint, nint*, int>)vt[4])(factory, stream, 0, decodeOpts, d);
        }
    }

    public static int WicCreateFormatConverter(nint factory, out nint converter)
    {
        fixed (nint* c = &converter)
        {
            void** vt = *(void***)factory;
            return ((delegate* unmanaged[Stdcall]<nint, nint*, int>)vt[10])(factory, c);
        }
    }

    public static int WicCreateStream(nint factory, out nint stream)
    {
        fixed (nint* s = &stream)
        {
            void** vt = *(void***)factory;
            return ((delegate* unmanaged[Stdcall]<nint, nint*, int>)vt[14])(factory, s);
        }
    }

    public static int WicStreamInitFromMemory(nint stream, byte* buf, uint size)
    {
        void** vt = *(void***)stream;
        return ((delegate* unmanaged[Stdcall]<nint, byte*, uint, int>)vt[16])(stream, buf, size);
    }

    public static int WicDecoderGetFrame(nint decoder, uint index, out nint frame)
    {
        fixed (nint* f = &frame)
        {
            void** vt = *(void***)decoder;
            return ((delegate* unmanaged[Stdcall]<nint, uint, nint*, int>)vt[13])(decoder, index, f);
        }
    }

    public static int WicBitmapSourceGetSize(nint src, out uint w, out uint h)
    {
        fixed (uint* pw = &w)
        fixed (uint* ph = &h)
        {
            void** vt = *(void***)src;
            return ((delegate* unmanaged[Stdcall]<nint, uint*, uint*, int>)vt[3])(src, pw, ph);
        }
    }

    public static int WicBitmapSourceCopyPixels(nint src, WICRect* rect, uint stride, uint bufSize, byte* buf)
    {
        void** vt = *(void***)src;
        return ((delegate* unmanaged[Stdcall]<nint, WICRect*, uint, uint, byte*, int>)vt[7])(src, rect, stride, bufSize, buf);
    }

    public static int WicConverterInitialize(nint conv, nint src, in Guid dstFormat)
    {
        fixed (Guid* g = &dstFormat)
        {
            void** vt = *(void***)conv;
            return ((delegate* unmanaged[Stdcall]<nint, nint, Guid*, uint, nint, double, uint, int>)vt[8])(
                conv, src, g, 0, 0, 0.0, 0);
        }
    }
}
