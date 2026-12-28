using System.IO.MemoryMappedFiles;
using System.Runtime.InteropServices;

namespace AndroidCam;

/// <summary>
/// Zero-copy, active-consumer-aware sender for the bundled Unity Capture DirectShow filter
/// ("AndroidCam"). Writes bottom-up RGBA directly into shared memory via native pointer
/// with zero intermediate managed copies, zero GDI+ Bitmaps, and zero work when no app
/// (Zoom/Teams/Discord/OBS) has the virtual camera open.
/// </summary>
internal sealed unsafe class UnityCaptureSender : IDisposable
{
    private const string MutexName = "UnityCapture_Mutx";
    private const string WantName = "UnityCapture_Want";
    private const string SentName = "UnityCapture_Sent";
    private const string DataName = "UnityCapture_Data";

    private const int HeaderBytes = 32;
    private const int FormatUint8 = 0;
    private const int ResizeLinear = 1;
    private const int MirrorDisabled = 0;
    private const uint ObjectBasicInformation = 0;

    private nint _mutex;
    private nint _want;
    private nint _sent;
    private MemoryMappedFile? _map;
    private MemoryMappedViewAccessor? _view;
    private byte* _basePtr;
    private long _viewCapacity;
    private bool _ready;
    private int _maxSizeHint;
    private long _lastOpenAttemptTick;
    private int _activeCheckCounter;
    private bool _locked;

    public bool IsLive => _ready;

    /// <summary>
    /// Fast check for whether a DirectShow virtual camera consumer is currently attached,
    /// returning the target dimensions constrained to the consumer's shared buffer capacity.
    /// </summary>
    public bool TryPrepareTarget(int desiredW, int desiredH, out int targetW, out int targetH)
    {
        targetW = desiredW;
        targetH = desiredH;
        if (desiredW < 2 || desiredH < 2) return false;

        if (!_ready)
        {
            long now = Environment.TickCount64;
            if (now - _lastOpenAttemptTick < 250) return false;
            _lastOpenAttemptTick = now;
            if (!EnsureOpen()) return false;
        }
        else if ((++_activeCheckCounter & 31) == 0)
        {
            // Periodically check if Zoom/Teams closed the virtual camera handle
            if (!HasExternalHandleOwner())
            {
                CloseNative();
                return false;
            }
        }

        int maxBytes = _maxSizeHint;
        if (maxBytes <= 0 && _basePtr != null)
        {
            maxBytes = *(int*)_basePtr;
            if (maxBytes > 0) _maxSizeHint = maxBytes;
        }
        if (maxBytes <= 0) return true;

        long needed = (long)desiredW * desiredH * 4;
        if (needed <= maxBytes) return true;

        ComputeFitSize(desiredW, desiredH, maxBytes, out targetW, out targetH);
        return targetW >= 2 && targetH >= 2;
    }

    /// <summary>
    /// Acquires the UnityCapture shared-memory mutex and returns a raw pointer to the
    /// RGBA pixel payload (HeaderBytes offset) for single-pass direct writing.
    /// Must always be paired with [EndDirectWrite].
    /// </summary>
    public bool TryBeginDirectWrite(int width, int height, out byte* dstRgba)
    {
        dstRgba = null;
        if (!_ready || _basePtr == null) return false;

        int needed = width * height * 4;
        if (HeaderBytes + needed > _viewCapacity) return false;

        uint wait = WaitForSingleObject(_mutex, 2);
        if (wait != 0) return false;

        int maxSize = *(int*)_basePtr;
        if (maxSize > 0) _maxSizeHint = maxSize;
        if (maxSize < needed)
        {
            ReleaseMutex(_mutex);
            return false;
        }

        _locked = true;
        dstRgba = _basePtr + HeaderBytes;
        return true;
    }

    /// <summary>
    /// Writes the UnityCapture frame header, releases the mutex, and signals Sent.
    /// </summary>
    public void EndDirectWrite(int width, int height, bool commit)
    {
        if (!_locked) return;
        try
        {
            if (commit && _basePtr != null)
            {
                int* hdr = (int*)_basePtr;
                hdr[1] = width;
                hdr[2] = height;
                hdr[3] = width; // stride in pixels
                hdr[4] = FormatUint8;
                hdr[5] = ResizeLinear;
                hdr[6] = MirrorDisabled;
                hdr[7] = int.MaxValue - 200;
            }
        }
        finally
        {
            _locked = false;
            ReleaseMutex(_mutex);
        }

        if (commit)
        {
            SetEvent(_sent);
            if (_want != 0) WaitForSingleObject(_want, 0);
        }
    }

    public bool WriteBlackFrame(int width, int height)
    {
        if (!TryPrepareTarget(width, height, out int w, out int h)) return false;
        if (!TryBeginDirectWrite(w, h, out byte* dst)) return false;
        try
        {
            // Zero memory (R=0, G=0, B=0, A=0 -> opaque black in DirectShow RGB24 output)
            new Span<byte>(dst, w * h * 4).Clear();
            EndDirectWrite(w, h, commit: true);
            return true;
        }
        catch
        {
            EndDirectWrite(w, h, commit: false);
            return false;
        }
    }

    public static void ComputeFitSize(int srcW, int srcH, int maxBytes, out int outW, out int outH)
    {
        int pixels = maxBytes / 4;
        if (pixels < 4)
        {
            outW = 0;
            outH = 0;
            return;
        }
        double aspect = (double)srcW / Math.Max(1, srcH);
        int h = Math.Max(2, (int)Math.Sqrt(pixels / aspect) & ~1);
        int w = Math.Max(2, (int)(h * aspect) & ~1);
        while ((long)w * h * 4 > maxBytes && w > 2 && h > 2)
        {
            w -= 2;
            h -= 2;
        }
        outW = w;
        outH = h;
    }

    private bool EnsureOpen()
    {
        if (_ready) return true;
        CloseNative();

        _mutex = OpenMutex(0x00100000 /* SYNCHRONIZE */, false, MutexName);
        if (_mutex == 0) return false;

        _sent = OpenEvent(0x0002 /* EVENT_MODIFY_STATE */, false, SentName);
        if (_sent == 0)
        {
            CloseNative();
            return false;
        }

        _want = OpenEvent(0x00100000 /* SYNCHRONIZE */, false, WantName);

        try
        {
            _map = MemoryMappedFile.OpenExisting(DataName, MemoryMappedFileRights.ReadWrite);
            _view = _map.CreateViewAccessor(0, 0, MemoryMappedFileAccess.ReadWrite);
            byte* ptr = null;
            _view.SafeMemoryMappedViewHandle.AcquirePointer(ref ptr);
            _basePtr = ptr;
            _viewCapacity = (long)_view.SafeMemoryMappedViewHandle.ByteLength;
            if (_basePtr == null || _viewCapacity < HeaderBytes + 16)
            {
                CloseNative();
                return false;
            }
            _maxSizeHint = *(int*)_basePtr;
        }
        catch
        {
            CloseNative();
            return false;
        }

        _ready = true;
        return true;
    }

    private bool HasExternalHandleOwner()
    {
        if (_mutex == 0) return false;
        try
        {
            OBJECT_BASIC_INFORMATION info = default;
            int status = NtQueryObject(
                _mutex,
                ObjectBasicInformation,
                &info,
                (uint)sizeof(OBJECT_BASIC_INFORMATION),
                out _);
            if (status != 0) return true; // Conservative fallback if query fails
            return info.HandleCount > 1;
        }
        catch
        {
            return true;
        }
    }

    private void CloseNative()
    {
        _ready = false;
        _maxSizeHint = 0;
        _viewCapacity = 0;
        if (_basePtr != null && _view != null)
        {
            try { _view.SafeMemoryMappedViewHandle.ReleasePointer(); } catch { }
            _basePtr = null;
        }
        try { _view?.Dispose(); } catch { }
        try { _map?.Dispose(); } catch { }
        _view = null;
        _map = null;
        if (_mutex != 0) { CloseHandle(_mutex); _mutex = 0; }
        if (_want != 0) { CloseHandle(_want); _want = 0; }
        if (_sent != 0) { CloseHandle(_sent); _sent = 0; }
    }

    public void Dispose() => CloseNative();

    [StructLayout(LayoutKind.Sequential)]
    private struct OBJECT_BASIC_INFORMATION
    {
        public uint Attributes;
        public uint GrantedAccess;
        public uint HandleCount;
        public uint PointerCount;
        public uint PagedPoolCharge;
        public uint NonPagedPoolCharge;
        public uint Reserved0;
        public uint Reserved1;
        public uint Reserved2;
        public uint NameInfoSize;
        public uint TypeInfoSize;
        public uint SecurityDescriptorSize;
        public long CreationTime;
    }

    [DllImport("ntdll.dll")]
    private static extern int NtQueryObject(
        nint handle,
        uint objectInformationClass,
        OBJECT_BASIC_INFORMATION* objectInformation,
        uint objectInformationLength,
        out uint returnLength);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Ansi)]
    private static extern nint OpenMutex(uint access, bool inherit, string name);

    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Ansi)]
    private static extern nint OpenEvent(uint access, bool inherit, string name);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern uint WaitForSingleObject(nint handle, uint ms);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool ReleaseMutex(nint handle);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetEvent(nint handle);

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool CloseHandle(nint handle);
}
