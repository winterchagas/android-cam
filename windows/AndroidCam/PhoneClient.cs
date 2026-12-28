using System.Diagnostics;
using System.Net.Sockets;
using System.Text;
using System.Text.Json;

namespace AndroidCam;

internal readonly struct StreamStats
{
    public readonly int Width;
    public readonly int Height;
    public readonly double Fps;
    public readonly double Mbps;
    public readonly double FrameMs;
    public readonly string CodecLabel;
    public readonly bool VcamLive;
    public readonly string Host;

    public StreamStats(int width, int height, double fps, double mbps, double frameMs, string codecLabel, bool vcamLive, string host)
    {
        Width = width;
        Height = height;
        Fps = fps;
        Mbps = mbps;
        FrameMs = frameMs;
        CodecLabel = codecLabel;
        VcamLive = vcamLive;
        Host = host;
    }
}

/// <summary>
/// High-performance, zero-allocation streaming client.
/// Decodes H.264 directly via Windows Media Foundation (DXVA GPU or SIMD CPU)
/// and renders straight through D3D11VideoEngine + UnityCaptureSender on a single
/// low-latency dedicated thread with zero per-frame managed heap allocations.
/// Remains 100% backwards-compatible with legacy TYPE_JPEG streams via native WIC.
/// </summary>
internal sealed unsafe class PhoneClient : IDisposable
{
    private readonly D3D11VideoEngine _gpu;
    private readonly UnityCaptureSender _vcam;
    private readonly Func<bool> _shouldRenderPreview;

    private readonly object _sendLock = new();
    private TcpClient? _tcp;
    private NetworkStream? _netStream;
    private CancellationTokenSource? _cts;
    private Thread? _worker;

    private MfH264Decoder? _h264;
    private WicJpegDecoder? _wic;

    // Reusable zero-allocation receive buffer (never allocates per frame!)
    private byte[] _rxBuf = new byte[256 * 1024];
    private readonly byte[] _headerBuf = new byte[Protocol.HeaderSize];

    private int _expectedSeq = -1;
    private bool _waitingForKeyFrame;
    private long _lastKeyframeReqTick;

    // Live stats
    private long _statsWindowStart;
    private int _statsFrames;
    private long _statsBytes;
    private double _statsWorkMs;

    public volatile bool Connected;
    public string Host { get; private set; } = "";
    public int Width { get; private set; }
    public int Height { get; private set; }
    public string CodecLabel { get; private set; } = "H.264";
    public bool VcamLive { get; private set; }

    public event Action<string>? Status;
    public event Action<StreamStats>? StatsUpdated;
    public event Action<string>? ControlInfo;

    public PhoneClient(D3D11VideoEngine gpu, UnityCaptureSender vcam, Func<bool> shouldRenderPreview)
    {
        _gpu = gpu;
        _vcam = vcam;
        _shouldRenderPreview = shouldRenderPreview;
    }

    public void Start(string host, int port = Protocol.TcpPort)
    {
        Stop();
        Host = host;
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        _worker = new Thread(() => Run(host, port, token))
        {
            Name = "AndroidCamStream",
            IsBackground = true,
            Priority = ThreadPriority.AboveNormal,
        };
        _worker.Start();
    }

    public void Stop()
    {
        _cts?.Cancel();
        try { _tcp?.Close(); } catch { }
        if (_worker != null && _worker.IsAlive)
        {
            try { _worker.Join(600); } catch { }
        }
        _worker = null;
        _cts?.Dispose();
        _cts = null;
        _tcp = null;
        _netStream = null;
        Connected = false;
    }

    public void SendCommand(string json)
    {
        var stream = _netStream;
        if (stream == null || !Connected) return;
        try
        {
            var pkt = Protocol.PackJson(json);
            lock (_sendLock)
            {
                stream.Write(pkt, 0, pkt.Length);
                stream.Flush();
            }
        }
        catch
        {
            // Socket will reconnect cleanly
        }
    }

    private void Run(string host, int port, CancellationToken ct)
    {
        try
        {
            Status?.Invoke($"Connecting to {host}:{port}…");
            var tcp = new TcpClient
            {
                NoDelay = true,
                ReceiveBufferSize = 512 * 1024,
                SendBufferSize = 64 * 1024,
            };
            tcp.Connect(host, port);
            _tcp = tcp;
            var stream = tcp.GetStream();
            _netStream = stream;
            Connected = true;
            _expectedSeq = -1;
            _waitingForKeyFrame = true;
            _statsWindowStart = Stopwatch.GetTimestamp();
            _statsFrames = 0;
            _statsBytes = 0;
            _statsWorkMs = 0;

            Status?.Invoke($"Connected to {host}");

            // Advertise H.264 + JPEG capabilities (old APKs ignore caps and stream JPEG; new APKs stream HW H.264)
            var hello = Protocol.PackJson("{\"cmd\":\"auth\",\"caps\":[\"h264\",\"jpeg\"]}");
            lock (_sendLock)
            {
                stream.Write(hello, 0, hello.Length);
                stream.Flush();
            }

            while (!ct.IsCancellationRequested)
            {
                if (!ReadExact(stream, _headerBuf, Protocol.HeaderSize, ct)) break;
                if (!Protocol.TryReadHeader(_headerBuf, out byte type, out int size, out ulong tsUs)) break;

                if (size > _rxBuf.Length)
                {
                    _rxBuf = new byte[Math.Max(size, _rxBuf.Length * 2)];
                }
                if (size > 0 && !ReadExact(stream, _rxBuf, size, ct)) break;

                if (type == Protocol.TypeH264 && size > Protocol.H264SubheaderSize)
                {
                    ProcessH264Packet(_rxBuf, size, (long)tsUs);
                }
                else if (type == Protocol.TypeJpeg && size > 0)
                {
                    ProcessJpegPacket(_rxBuf, size);
                }
                else if (type == Protocol.TypeJson && size > 0)
                {
                    HandleJsonPacket(_rxBuf, size);
                }
            }
        }
        catch (Exception ex) when (ex is SocketException or IOException or ObjectDisposedException)
        {
            // Normal disconnect
        }
        catch (Exception ex)
        {
            Status?.Invoke("Error: " + ex.Message);
        }
        finally
        {
            var wasConnected = Connected;
            Connected = false;
            _netStream = null;
            try { _tcp?.Close(); } catch { }
            DisposeDecoders();
            if (wasConnected) Status?.Invoke("Disconnected");
        }
    }

    private void ProcessH264Packet(byte[] buf, int payloadSize, long tsUs)
    {
        if (!Protocol.TryReadH264Subheader(buf.AsSpan(0, payloadSize), out bool isKeyFrame, out bool isConfig, out int rotation, out ushort seq))
            return;

        if (!isConfig)
        {
            if (_expectedSeq >= 0 && seq != (ushort)_expectedSeq && !isKeyFrame)
            {
                // Packet loss / discontinuity: wait for clean IDR and request one
                _waitingForKeyFrame = true;
                RequestKeyframeThrottled();
            }
            _expectedSeq = (seq + 1) & 0xFFFF;

            if (_waitingForKeyFrame)
            {
                if (!isKeyFrame)
                {
                    RequestKeyframeThrottled();
                    return;
                }
                _waitingForKeyFrame = false;
            }
        }

        EnsureH264Decoder();
        var dec = _h264;
        if (dec == null || !dec.IsReady) return;

        long t0 = Stopwatch.GetTimestamp();
        bool renderPreview = _shouldRenderPreview();
        bool vcamSent = false;
        int rotLocal = rotation;

        int produced = dec.Decode(
            buf,
            Protocol.H264SubheaderSize,
            payloadSize - Protocol.H264SubheaderSize,
            tsUs,
            onGpuFrame: (tex, subIdx, cropX, cropY, cropW, cropH) =>
            {
                bool rot90 = rotLocal == 90 || rotLocal == 270;
                Width = rot90 ? cropH : cropW;
                Height = rot90 ? cropW : cropH;
                _gpu.ProcessNv12GpuTexture(tex, subIdx, cropX, cropY, cropW, cropH, rotLocal, renderPreview, _vcam, out vcamSent);
            },
            onCpuFrame: (yPtr, yStride, uvPtr, uvStride, w, h) =>
            {
                bool rot90 = rotLocal == 90 || rotLocal == 270;
                Width = rot90 ? h : w;
                Height = rot90 ? w : h;
                _gpu.ProcessNv12Cpu(yPtr, yStride, uvPtr, uvStride, w, h, rotLocal, renderPreview, _vcam, out vcamSent);
            });

        double workMs = (Stopwatch.GetTimestamp() - t0) * 1000.0 / Stopwatch.Frequency;
        CodecLabel = dec.ModeLabel;
        if (produced > 0)
        {
            VcamLive = vcamSent;
            RecordStats(payloadSize + Protocol.HeaderSize, workMs);
        }
    }

    private void ProcessJpegPacket(byte[] buf, int payloadSize)
    {
        _wic ??= new WicJpegDecoder();
        long t0 = Stopwatch.GetTimestamp();
        if (!_wic.TryDecodeRgba(buf, payloadSize, out byte[] rgba, out int w, out int h))
            return;

        Width = w;
        Height = h;
        CodecLabel = "JPEG (WIC)";
        bool renderPreview = _shouldRenderPreview();
        bool vcamSent;
        fixed (byte* pRgba = rgba)
        {
            _gpu.ProcessRgbaCpu(pRgba, w * 4, w, h, 0, renderPreview, _vcam, out vcamSent);
        }
        VcamLive = vcamSent;
        double workMs = (Stopwatch.GetTimestamp() - t0) * 1000.0 / Stopwatch.Frequency;
        RecordStats(payloadSize + Protocol.HeaderSize, workMs);
    }

    private void HandleJsonPacket(byte[] buf, int size)
    {
        try
        {
            string text = Encoding.UTF8.GetString(buf, 0, size);
            ControlInfo?.Invoke(text);
            using var doc = JsonDocument.Parse(text);
            var root = doc.RootElement;
            if (root.TryGetProperty("event", out var ev) && ev.GetString() == "stream_info")
            {
                // If resolution changed, flush decoder cleanly so it adopts the new SPS/PPS immediately
                if (root.TryGetProperty("width", out var pw) && root.TryGetProperty("height", out var ph))
                {
                    int nw = pw.GetInt32();
                    int nh = ph.GetInt32();
                    if (_h264 != null && (nw != _h264.Width || nh != _h264.Height) && nw > 0 && nh > 0)
                    {
                        _h264.Flush();
                        _waitingForKeyFrame = true;
                    }
                }
            }
        }
        catch
        {
            // Ignore malformed status JSON
        }
    }

    private void EnsureH264Decoder()
    {
        if (_h264 != null) return;
        nint dxgiMgr = (_gpu.IsReady && _gpu.SupportsNv12Srv) ? _gpu.DxgiDeviceManager : 0;
        _h264 = new MfH264Decoder(dxgiMgr, 1920, 1080);
    }

    private void DisposeDecoders()
    {
        _h264?.Dispose();
        _h264 = null;
        _wic?.Dispose();
        _wic = null;
    }

    private void RequestKeyframeThrottled()
    {
        long now = Environment.TickCount64;
        if (now - _lastKeyframeReqTick < 500) return;
        _lastKeyframeReqTick = now;
        SendCommand("{\"cmd\":\"keyframe\"}");
    }

    private void RecordStats(int packetBytes, double workMs)
    {
        _statsFrames++;
        _statsBytes += packetBytes;
        _statsWorkMs += workMs;

        long now = Stopwatch.GetTimestamp();
        double elapsedSec = (now - _statsWindowStart) / (double)Stopwatch.Frequency;
        if (elapsedSec >= 0.5)
        {
            double fps = _statsFrames / elapsedSec;
            double mbps = (_statsBytes * 8.0) / elapsedSec / 1_000_000.0;
            double avgMs = _statsWorkMs / Math.Max(1, _statsFrames);
            _statsWindowStart = now;
            _statsFrames = 0;
            _statsBytes = 0;
            _statsWorkMs = 0;

            StatsUpdated?.Invoke(new StreamStats(Width, Height, fps, mbps, avgMs, CodecLabel, VcamLive, Host));
        }
    }

    private static bool ReadExact(NetworkStream stream, byte[] dest, int count, CancellationToken ct)
    {
        int off = 0;
        while (off < count)
        {
            if (ct.IsCancellationRequested) return false;
            int n;
            try { n = stream.Read(dest, off, count - off); }
            catch { return false; }
            if (n <= 0) return false;
            off += n;
        }
        return true;
    }

    public void Dispose()
    {
        Stop();
        DisposeDecoders();
    }
}
