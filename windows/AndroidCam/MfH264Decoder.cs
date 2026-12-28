using static AndroidCam.NativeCom;

namespace AndroidCam;

/// <summary>
/// Ultra-low-latency Windows Media Foundation H.264 decoder (CMSH264DecoderMFT).
/// Uses Direct3D 11 DXVA hardware acceleration when available, seamlessly falling back
/// to Microsoft's SIMD CPU H.264 decoder if DXVA is unavailable.
/// Zero steady-state heap allocations per frame.
/// </summary>
internal sealed unsafe class MfH264Decoder : IDisposable
{
    public delegate void GpuFrameHandler(
        nint texture2D,
        uint subresourceIndex,
        int cropX,
        int cropY,
        int cropW,
        int cropH);

    public delegate void CpuFrameHandler(
        byte* yPlane,
        int yStride,
        byte* uvPlane,
        int uvStride,
        int width,
        int height);

    private bool _mfStarted;
    private nint _mft;
    private nint _inputSample;
    private nint _inputBuffer;
    private uint _inputBufferCap;

    private nint _swOutSample;
    private nint _swOutBuffer;
    private uint _swOutBufferCap;

    private bool _providesSamples;
    private int _codedW = 1920;
    private int _codedH = 1080;
    private int _cropX;
    private int _cropY;
    private int _cropW = 1920;
    private int _cropH = 1080;
    private int _defaultStride = 1920;
    private bool _disposed;

    public bool IsReady { get; private set; }
    public bool IsHardwareAccelerated { get; private set; }
    public int Width => _cropW;
    public int Height => _cropH;
    public string ModeLabel => IsHardwareAccelerated ? "H.264 DXVA" : "H.264 SW";

    public MfH264Decoder(nint dxgiDeviceManager, int initialWidth = 1920, int initialHeight = 1080)
    {
        _codedW = initialWidth;
        _codedH = initialHeight;
        _cropW = initialWidth;
        _cropH = initialHeight;
        _defaultStride = initialWidth;
        Initialize(dxgiDeviceManager);
    }

    private void Initialize(nint dxgiDeviceManager)
    {
        CoInitializeEx(0, COINIT_MULTITHREADED);
        if (MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) < 0) return;
        _mfStarted = true;

        int hr = CoCreateInstance(CLSID_CMSH264DecoderMFT, 0, CLSCTX_INPROC_SERVER, IID_IMFTransform, out _mft);
        if (hr < 0 || _mft == 0) return;

        // Enable low-latency mode & H.264 hardware video acceleration
        if (MftGetAttributes(_mft, out nint attrs) >= 0 && attrs != 0)
        {
            AttrSetUINT32(attrs, MF_LOW_LATENCY, 1);
            AttrSetUINT32(attrs, CODECAPI_AVDecVideoAcceleration_H264, 1);
            Release(attrs);
        }

        // Attach D3D11 DXVA device manager if available
        if (dxgiDeviceManager != 0)
        {
            hr = MftProcessMessage(_mft, MFT_MESSAGE_SET_D3D_MANAGER, (nuint)dxgiDeviceManager);
            IsHardwareAccelerated = hr >= 0;
        }

        // Configure H.264 input type
        if (!ConfigureInputType(_codedW, _codedH))
        {
            Dispose();
            return;
        }

        // Select NV12 output type
        if (!SelectNv12OutputType())
        {
            // If DXVA rejected NV12, retry cleanly without D3D manager (CPU SIMD mode)
            if (IsHardwareAccelerated)
            {
                MftProcessMessage(_mft, MFT_MESSAGE_SET_D3D_MANAGER, 0);
                IsHardwareAccelerated = false;
                if (!SelectNv12OutputType())
                {
                    Dispose();
                    return;
                }
            }
            else
            {
                Dispose();
                return;
            }
        }

        MftProcessMessage(_mft, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
        MftProcessMessage(_mft, MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
        UpdateOutputFormatMetadata();
        IsReady = true;
    }

    public void Flush()
    {
        if (!IsReady || _mft == 0) return;
        MftProcessMessage(_mft, MFT_MESSAGE_COMMAND_FLUSH, 0);
    }

    /// <summary>
    /// Feeds one H.264 Annex-B access unit and synchronously drains any decoded frames.
    /// Returns the number of decoded frames produced.
    /// </summary>
    public int Decode(
        byte[] annexB,
        int offset,
        int length,
        long timestampUs,
        GpuFrameHandler onGpuFrame,
        CpuFrameHandler onCpuFrame)
    {
        if (!IsReady || _mft == 0 || length <= 0) return 0;

        if (!PrepareInputSample(annexB, offset, length, timestampUs)) return 0;

        int hrIn = MftProcessInput(_mft, 0, _inputSample, 0);
        if (hrIn < 0)
        {
            // Drain any pending output first if decoder queue was full, then retry input once
            DrainOutputs(onGpuFrame, onCpuFrame);
            hrIn = MftProcessInput(_mft, 0, _inputSample, 0);
            if (hrIn < 0) return 0;
        }

        return DrainOutputs(onGpuFrame, onCpuFrame);
    }

    private int DrainOutputs(GpuFrameHandler onGpuFrame, CpuFrameHandler onCpuFrame)
    {
        int decoded = 0;
        for (int iter = 0; iter < 8; iter++)
        {
            var outBuf = new MFT_OUTPUT_DATA_BUFFER { dwStreamID = 0 };
            bool ownsSample = false;

            if (!_providesSamples)
            {
                if (!EnsureSwOutputSample()) break;
                BufferSetCurrentLength(_swOutBuffer, 0);
                outBuf.pSample = _swOutSample;
            }

            int hr = MftProcessOutput(_mft, 0, 1, ref outBuf, out _);
            if (outBuf.pEvents != 0) Release(outBuf.pEvents);

            if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) break;

            if (hr == MF_E_TRANSFORM_STREAM_CHANGE)
            {
                if (!SelectNv12OutputType()) break;
                UpdateOutputFormatMetadata();
                continue;
            }

            if (hr < 0) break;

            nint sample = outBuf.pSample;
            ownsSample = _providesSamples && sample != 0;
            if (sample == 0) continue;

            try
            {
                if (DispatchSample(sample, onGpuFrame, onCpuFrame))
                {
                    decoded++;
                }
            }
            finally
            {
                if (ownsSample) Release(sample);
            }
        }
        return decoded;
    }

    private bool DispatchSample(nint sample, GpuFrameHandler onGpuFrame, CpuFrameHandler onCpuFrame)
    {
        if (SampleGetBufferByIndex(sample, 0, out nint mediaBuf) < 0 || mediaBuf == 0) return false;
        try
        {
            // Path A: Hardware DXVA ID3D11Texture2D in GPU VRAM (zero CPU copies!)
            if (QueryInterface(mediaBuf, IID_IMFDXGIBuffer, out nint dxgiBuf) == 0 && dxgiBuf != 0)
            {
                try
                {
                    if (DxgiBufferGetResource(dxgiBuf, IID_ID3D11Texture2D, out nint tex) >= 0 && tex != 0)
                    {
                        try
                        {
                            DxgiBufferGetSubresourceIndex(dxgiBuf, out uint subIdx);
                            onGpuFrame(tex, subIdx, _cropX, _cropY, _cropW, _cropH);
                            return true;
                        }
                        finally
                        {
                            Release(tex);
                        }
                    }
                }
                finally
                {
                    Release(dxgiBuf);
                }
            }

            // Path B: CPU NV12 buffer via IMF2DBuffer (preferred) or IMFMediaBuffer
            if (QueryInterface(mediaBuf, IID_IMF2DBuffer, out nint buf2d) == 0 && buf2d != 0)
            {
                try
                {
                    if (Buffer2DLock(buf2d, out byte* scan0, out int pitch) >= 0 && scan0 != null)
                    {
                        try
                        {
                            int stride = Math.Abs(pitch);
                            byte* yPtr = scan0 + (long)_cropY * stride + _cropX;
                            byte* uvPtr = scan0 + (long)_codedH * stride + (long)(_cropY >> 1) * stride + (_cropX & ~1);
                            onCpuFrame(yPtr, stride, uvPtr, stride, _cropW, _cropH);
                            return true;
                        }
                        finally
                        {
                            Buffer2DUnlock(buf2d);
                        }
                    }
                }
                finally
                {
                    Release(buf2d);
                }
            }

            if (BufferLock(mediaBuf, out byte* ptr, out _, out uint curLen) >= 0 && ptr != null)
            {
                try
                {
                    int stride = _defaultStride > 0 ? _defaultStride : _codedW;
                    if (curLen >= (uint)(stride * _codedH * 3 / 2))
                    {
                        byte* yPtr = ptr + (long)_cropY * stride + _cropX;
                        byte* uvPtr = ptr + (long)_codedH * stride + (long)(_cropY >> 1) * stride + (_cropX & ~1);
                        onCpuFrame(yPtr, stride, uvPtr, stride, _cropW, _cropH);
                        return true;
                    }
                }
                finally
                {
                    BufferUnlock(mediaBuf);
                }
            }

            return false;
        }
        finally
        {
            Release(mediaBuf);
        }
    }

    private bool PrepareInputSample(byte[] data, int offset, int length, long timestampUs)
    {
        if (_inputSample == 0)
        {
            if (MFCreateSample(out _inputSample) < 0) return false;
        }
        if (_inputBuffer == 0 || _inputBufferCap < (uint)length)
        {
            // Recreate sample with larger reusable buffer
            SafeRelease(ref _inputBuffer);
            SafeRelease(ref _inputSample);
            uint cap = Math.Max((uint)length, 256 * 1024u);
            if (MFCreateSample(out _inputSample) < 0) return false;
            if (MFCreateMemoryBuffer(cap, out _inputBuffer) < 0) return false;
            if (SampleAddBuffer(_inputSample, _inputBuffer) < 0) return false;
            _inputBufferCap = cap;
        }

        if (BufferLock(_inputBuffer, out byte* dst, out _, out _) < 0) return false;
        try
        {
            fixed (byte* src = &data[offset])
            {
                Buffer.MemoryCopy(src, dst, _inputBufferCap, length);
            }
        }
        finally
        {
            BufferUnlock(_inputBuffer);
        }

        BufferSetCurrentLength(_inputBuffer, (uint)length);
        SampleSetTime(_inputSample, timestampUs * 10L); // 100-ns units
        SampleSetDuration(_inputSample, 166_667L);
        return true;
    }

    private bool EnsureSwOutputSample()
    {
        uint needed = Math.Max((uint)(_codedW * _codedH * 3 / 2 + 4096), _swOutBufferCap);
        if (MftGetOutputStreamInfo(_mft, 0, out var info) >= 0 && info.cbSize > needed)
            needed = info.cbSize;

        if (_swOutSample != 0 && _swOutBuffer != 0 && _swOutBufferCap >= needed) return true;

        SafeRelease(ref _swOutBuffer);
        SafeRelease(ref _swOutSample);
        if (MFCreateSample(out _swOutSample) < 0) return false;
        if (MFCreateMemoryBuffer(needed, out _swOutBuffer) < 0) return false;
        if (SampleAddBuffer(_swOutSample, _swOutBuffer) < 0) return false;
        _swOutBufferCap = needed;
        return true;
    }

    private bool ConfigureInputType(int width, int height)
    {
        if (MFCreateMediaType(out nint mt) < 0) return false;
        try
        {
            AttrSetGUID(mt, MF_MT_MAJOR_TYPE, MFMediaType_Video);
            AttrSetGUID(mt, MF_MT_SUBTYPE, MFVideoFormat_H264);
            AttrSetUINT32(mt, MF_MT_INTERLACE_MODE, 2 /* MFVideoInterlace_Progressive */);
            AttrSetUINT64(mt, MF_MT_FRAME_SIZE, ((ulong)(uint)width << 32) | (uint)height);
            return MftSetInputType(_mft, 0, mt, 0) >= 0;
        }
        finally
        {
            Release(mt);
        }
    }

    private bool SelectNv12OutputType()
    {
        for (uint idx = 0; idx < 32; idx++)
        {
            if (MftGetOutputAvailableType(_mft, 0, idx, out nint mt) < 0) break;
            try
            {
                if (AttrGetGUID(mt, MF_MT_SUBTYPE, out Guid subtype) >= 0 && subtype == MFVideoFormat_NV12)
                {
                    if (MftSetOutputType(_mft, 0, mt, 0) >= 0) return true;
                }
            }
            finally
            {
                Release(mt);
            }
        }
        return false;
    }

    private void UpdateOutputFormatMetadata()
    {
        if (MftGetOutputStreamInfo(_mft, 0, out var info) >= 0)
        {
            _providesSamples = (info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES)) != 0;
        }

        if (MftGetOutputCurrentType(_mft, 0, out nint mt) < 0 || mt == 0) return;
        try
        {
            if (AttrGetUINT64(mt, MF_MT_FRAME_SIZE, out ulong fs) >= 0)
            {
                _codedW = (int)(fs >> 32);
                _codedH = (int)(fs & 0xFFFFFFFF);
            }
            if (AttrGetUINT32(mt, MF_MT_DEFAULT_STRIDE, out uint stride) >= 0 && stride > 0)
            {
                _defaultStride = Math.Abs((int)stride);
            }
            else
            {
                _defaultStride = _codedW;
            }

            // Read display crop aperture so 1920x1088 macroblock padding crops cleanly to 1920x1080
            MFVideoArea area = default;
            if (AttrGetBlob(mt, MF_MT_MINIMUM_DISPLAY_APERTURE, &area, (uint)sizeof(MFVideoArea), out _) >= 0 &&
                area.Width > 0 && area.Height > 0)
            {
                _cropX = area.OffsetXValue;
                _cropY = area.OffsetYValue;
                _cropW = area.Width;
                _cropH = area.Height;
            }
            else if (AttrGetBlob(mt, MF_MT_GEOMETRIC_APERTURE, &area, (uint)sizeof(MFVideoArea), out _) >= 0 &&
                     area.Width > 0 && area.Height > 0)
            {
                _cropX = area.OffsetXValue;
                _cropY = area.OffsetYValue;
                _cropW = area.Width;
                _cropH = area.Height;
            }
            else
            {
                _cropX = 0;
                _cropY = 0;
                _cropW = _codedW;
                _cropH = _codedH;
            }
        }
        finally
        {
            Release(mt);
        }
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        IsReady = false;
        SafeRelease(ref _swOutBuffer);
        SafeRelease(ref _swOutSample);
        SafeRelease(ref _inputBuffer);
        SafeRelease(ref _inputSample);
        SafeRelease(ref _mft);
        if (_mfStarted)
        {
            _mfStarted = false;
            try { MFShutdown(); } catch { }
        }
    }
}
