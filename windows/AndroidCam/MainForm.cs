namespace AndroidCam;

/// <summary>
/// Native HWND host control for zero-overhead Direct3D 11 SwapChain presentation.
/// Disables WinForms GDI+ background erasure and painting so preview costs 0% UI CPU.
/// </summary>
internal sealed class D3DPreviewHost : Control
{
    public D3DPreviewHost()
    {
        SetStyle(ControlStyles.Opaque | ControlStyles.UserPaint | ControlStyles.AllPaintingInWmPaint, true);
        DoubleBuffered = false;
        BackColor = Color.FromArgb(11, 18, 32);
    }

    protected override void OnPaintBackground(PaintEventArgs e)
    {
        // Presented directly by DXGI SwapChain
    }

    protected override void OnPaint(PaintEventArgs e)
    {
        // Only paint solid dark slate if D3D11 hasn't presented yet
    }
}

internal sealed class MainForm : Form
{
    private readonly D3DPreviewHost _preview = new()
    {
        Dock = DockStyle.Fill,
    };

    private readonly Panel _bottomBar = new()
    {
        Dock = DockStyle.Bottom,
        Height = 96,
        BackColor = Color.FromArgb(15, 23, 42),
        Padding = new Padding(16, 8, 16, 8),
    };

    private readonly Label _status = new()
    {
        Dock = DockStyle.Fill,
        ForeColor = Color.FromArgb(203, 213, 225),
        Font = new Font("Segoe UI", 9.5f),
        AutoEllipsis = true,
    };

    private readonly FlowLayoutPanel _controls = new()
    {
        Dock = DockStyle.Right,
        Width = 370,
        FlowDirection = FlowDirection.RightToLeft,
        WrapContents = false,
        Padding = new Padding(0, 18, 0, 0),
        BackColor = Color.Transparent,
    };

    private readonly Button _btnSwitchCam = MakeActionButton("Flip Cam");
    private readonly Button _btnTorch = MakeActionButton("Torch");
    private readonly Button _btnFps = MakeActionButton("60 fps");
    private readonly Button _btnRes = MakeActionButton("1080p");

    private readonly D3D11VideoEngine _gpu = new();
    private readonly UnityCaptureSender _vcam = new();
    private readonly PhoneClient _client;
    private readonly System.Windows.Forms.Timer _reconnect = new() { Interval = 2000 };
    private readonly CancellationTokenSource _formCts = new();

    private int _scanning;
    private int _scanCount;
    private volatile bool _windowVisibleForRender = true;
    private string _statusText = "Looking for your phone…";
    private int _currentRes = 1080;
    private int _currentFps = 60;
    private bool _torchOn;

    public MainForm()
    {
        Text = "AndroidCam";
        Width = 1040;
        Height = 680;
        MinimumSize = new Size(700, 420);
        BackColor = Color.FromArgb(11, 18, 32);
        ForeColor = Color.White;
        StartPosition = FormStartPosition.CenterScreen;

        _controls.Controls.Add(_btnSwitchCam);
        _controls.Controls.Add(_btnTorch);
        _controls.Controls.Add(_btnFps);
        _controls.Controls.Add(_btnRes);
        _bottomBar.Controls.Add(_status);
        _bottomBar.Controls.Add(_controls);

        Controls.Add(_preview);
        Controls.Add(_bottomBar);

        _client = new PhoneClient(_gpu, _vcam, () => _windowVisibleForRender);
        _client.Status += msg =>
        {
            if (IsHandleCreated && !IsDisposed) BeginInvoke(() => SetStatus(msg));
        };
        _client.StatsUpdated += stats =>
        {
            if (IsHandleCreated && !IsDisposed) BeginInvoke(() => ShowStats(stats));
        };
        _client.ControlInfo += json =>
        {
            if (IsHandleCreated && !IsDisposed) BeginInvoke(() => SyncControlsFromPhone(json));
        };

        _btnSwitchCam.Click += (_, _) => _client.SendCommand("{\"cmd\":\"switch_camera\"}");
        _btnTorch.Click += (_, _) =>
        {
            _torchOn = !_torchOn;
            _btnTorch.Text = _torchOn ? "Torch ON" : "Torch";
            _client.SendCommand(_torchOn ? "{\"cmd\":\"torch\",\"on\":true}" : "{\"cmd\":\"torch\",\"on\":false}");
        };
        _btnFps.Click += (_, _) =>
        {
            _currentFps = _currentFps >= 60 ? 30 : 60;
            _btnFps.Text = $"{_currentFps} fps";
            _client.SendCommand($"{{\"cmd\":\"fps\",\"fps\":{_currentFps}}}");
        };
        _btnRes.Click += (_, _) =>
        {
            _currentRes = _currentRes switch { 720 => 1080, 1080 => 1440, _ => 720 };
            _btnRes.Text = $"{_currentRes}p";
            _client.SendCommand($"{{\"cmd\":\"resolution\",\"height\":{_currentRes}}}");
        };

        _preview.HandleCreated += (_, _) => AttachGpuPreview();
        _preview.Resize += (_, _) =>
        {
            UpdateVisibilityState();
            if (_windowVisibleForRender && _preview.Width >= 2 && _preview.Height >= 2)
                _gpu.ResizeWindow(_preview.Width, _preview.Height);
        };
        Resize += (_, _) => UpdateVisibilityState();

        _reconnect.Tick += (_, _) => TickReconnect();
        _reconnect.Start();

        SetStatus(
            VirtualCamSetup.IsRegistered()
                ? "Looking for your phone on USB or Wi-Fi…"
                : "Virtual camera is not registered. Close this window, then Run as administrator once.");

        Shown += (_, _) =>
        {
            AttachGpuPreview();
            _ = ScanOnceAsync();
        };
    }

    private static Button MakeActionButton(string text) => new()
    {
        Text = text,
        AutoSize = false,
        Width = 84,
        Height = 34,
        Margin = new Padding(6, 0, 0, 0),
        FlatStyle = FlatStyle.Flat,
        BackColor = Color.FromArgb(30, 41, 59),
        ForeColor = Color.FromArgb(226, 232, 240),
        Font = new Font("Segoe UI", 9f, FontStyle.Regular),
        Cursor = Cursors.Hand,
        TabStop = false,
    };

    private void AttachGpuPreview()
    {
        if (!_preview.IsHandleCreated) return;
        if (_gpu.IsReady)
        {
            _gpu.AttachWindow(_preview.Handle, Math.Max(2, _preview.Width), Math.Max(2, _preview.Height));
            _gpu.ClearPreview();
        }
    }

    private void UpdateVisibilityState()
    {
        _windowVisibleForRender = WindowState != FormWindowState.Minimized && Visible && _preview.Width >= 2 && _preview.Height >= 2;
    }

    private void ShowStats(StreamStats s)
    {
        var vcam = s.VcamLive ? "AndroidCam camera is live" : "waiting for Zoom/Teams to open AndroidCam";
        _status.Text =
            $"{_statusText}  ·  {s.CodecLabel}  ·  {s.Width}×{s.Height} @ {s.Fps:F1} fps  ·  {s.Mbps:F1} Mbps  ·  {s.FrameMs:F2} ms\n" +
            $"{vcam}\n" +
            "In Zoom or Teams: Settings → Camera → AndroidCam";
    }

    private void SyncControlsFromPhone(string json)
    {
        try
        {
            using var doc = System.Text.Json.JsonDocument.Parse(json);
            var root = doc.RootElement;
            if (root.TryGetProperty("height", out var hProp))
            {
                int h = hProp.GetInt32();
                int bucket = h <= 760 ? 720 : (h <= 1120 ? 1080 : 1440);
                _currentRes = bucket;
                _btnRes.Text = $"{bucket}p";
            }
            if (root.TryGetProperty("fps", out var fProp))
            {
                int f = fProp.GetInt32();
                _currentFps = f >= 50 ? 60 : 30;
                _btnFps.Text = $"{_currentFps} fps";
            }
        }
        catch
        {
        }
    }

    private void SetStatus(string msg)
    {
        _statusText = msg;
        _status.Text = msg + "\nIn Zoom or Teams: Settings → Camera → AndroidCam";
        if (!_client.Connected)
        {
            _gpu.ClearPreview();
            var w = _client.Width > 0 ? _client.Width : 1280;
            var h = _client.Height > 0 ? _client.Height : 720;
            try { _vcam.WriteBlackFrame(w, h); } catch { }
        }
    }

    private void TickReconnect()
    {
        if (_client.Connected)
        {
            _scanCount = 0;
            return;
        }
        _ = ScanOnceAsync();
    }

    private async Task ScanOnceAsync()
    {
        if (Interlocked.CompareExchange(ref _scanning, 1, 0) != 0) return;
        try
        {
            // Fast USB + UDP discovery every tick; full LAN fallback only every 3rd scan to keep idle CPU ~0%
            bool doLanFallback = (_scanCount++ % 3) == 0;
            string? ip = await Discover.FindPhoneAsync(
                Protocol.TcpPort,
                includeFullLanScan: doLanFallback,
                ct: _formCts.Token).ConfigureAwait(false);

            if (ip == null)
            {
                if (IsHandleCreated && !IsDisposed && !_client.Connected)
                    BeginInvoke(() => SetStatus("No phone found. Plug in USB (enable USB tethering) or connect to same Wi-Fi, open AndroidCam."));
                return;
            }
            if (_client.Connected) return;
            _client.Start(ip);
        }
        catch (OperationCanceledException)
        {
        }
        catch (Exception ex)
        {
            if (IsHandleCreated && !IsDisposed)
                BeginInvoke(() => SetStatus("Scan failed: " + ex.Message));
        }
        finally
        {
            Interlocked.Exchange(ref _scanning, 0);
        }
    }

    protected override void OnFormClosed(FormClosedEventArgs e)
    {
        _windowVisibleForRender = false;
        _reconnect.Stop();
        _formCts.Cancel();
        _client.Dispose();
        _vcam.Dispose();
        _gpu.Dispose();
        _formCts.Dispose();
        base.OnFormClosed(e);
    }
}
