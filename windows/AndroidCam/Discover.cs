using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Text;

namespace AndroidCam;

/// <summary>
/// Fast, low-CPU phone discovery:
/// 1) Races instant UDP broadcast discovery (port 4748) against priority USB-tethering TCP probes (~2-15 ms).
/// 2) Falls back to async non-blocking subnet TCP probing with immediate first-hit cancellation.
/// </summary>
internal static class Discover
{
    private static readonly byte[] UdpProbeBytes = Encoding.ASCII.GetBytes("CAM1?");

    private static readonly string[] WellKnownUsb =
    {
        "192.168.42.129",
        "192.168.42.1",
        "192.168.137.1",
        "192.168.44.1",
    };

    public static async Task<string?> FindPhoneAsync(
        int tcpPort = Protocol.TcpPort,
        bool includeFullLanScan = true,
        CancellationToken ct = default)
    {
        CollectNetworkHints(out var priorityIps, out var broadcastIps, out var lanIps);

        // Tier 1: Race priority USB IPs (TCP) + UDP instant discovery (USB & Wi-Fi)
        using var tier1Cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var usbTask = ProbeFirstAsync(priorityIps, tcpPort, timeoutMs: 180, concurrency: 16, tier1Cts.Token);
        var udpTask = DiscoverViaUdpAsync(broadcastIps, timeoutMs: 260, tier1Cts.Token);

        var first = await Task.WhenAny(usbTask, udpTask).ConfigureAwait(false);
        string? winner = await first.ConfigureAwait(false);
        if (winner != null)
        {
            tier1Cts.Cancel();
            return winner;
        }

        var second = first == usbTask ? udpTask : usbTask;
        winner = await second.ConfigureAwait(false);
        if (winner != null) return winner;

        if (!includeFullLanScan || lanIps.Count == 0 || ct.IsCancellationRequested)
            return null;

        // Tier 2: Async non-blocking LAN fallback (cancels immediately on first hit)
        return await ProbeFirstAsync(lanIps, tcpPort, timeoutMs: 180, concurrency: 64, ct).ConfigureAwait(false);
    }

    private static async Task<string?> DiscoverViaUdpAsync(
        List<IPAddress> broadcasts,
        int timeoutMs,
        CancellationToken ct)
    {
        try
        {
            using var udp = new UdpClient(new IPEndPoint(IPAddress.Any, 0))
            {
                EnableBroadcast = true,
            };

            foreach (var bcast in broadcasts)
            {
                try
                {
                    await udp.SendAsync(UdpProbeBytes, UdpProbeBytes.Length, new IPEndPoint(bcast, Protocol.UdpDiscoveryPort))
                        .ConfigureAwait(false);
                }
                catch
                {
                    // Ignore interfaces that reject broadcast
                }
            }

            using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            timeoutCts.CancelAfter(timeoutMs);

            while (!timeoutCts.IsCancellationRequested)
            {
                var res = await udp.ReceiveAsync(timeoutCts.Token).ConfigureAwait(false);
                if (res.Buffer.Length >= 8)
                {
                    string text = Encoding.UTF8.GetString(res.Buffer);
                    if (text.Contains("CAM1", StringComparison.Ordinal))
                    {
                        return res.RemoteEndPoint.Address.ToString();
                    }
                }
            }
        }
        catch
        {
            // Timed out or cancelled
        }
        return null;
    }

    private static async Task<string?> ProbeFirstAsync(
        List<string> targets,
        int port,
        int timeoutMs,
        int concurrency,
        CancellationToken ct)
    {
        if (targets.Count == 0) return null;

        using var foundCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        using var sem = new SemaphoreSlim(concurrency);
        string? winner = null;
        var tasks = new List<Task>(targets.Count);

        foreach (var ip in targets)
        {
            if (foundCts.IsCancellationRequested) break;
            try
            {
                await sem.WaitAsync(foundCts.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                break;
            }

            if (foundCts.IsCancellationRequested)
            {
                sem.Release();
                break;
            }

            string candidate = ip;
            tasks.Add(Task.Run(async () =>
            {
                try
                {
                    if (await TryTcpConnectAsync(candidate, port, timeoutMs, foundCts.Token).ConfigureAwait(false))
                    {
                        if (Interlocked.CompareExchange(ref winner, candidate, null) == null)
                        {
                            foundCts.Cancel();
                        }
                    }
                }
                finally
                {
                    sem.Release();
                }
            }));
        }

        try { await Task.WhenAll(tasks).ConfigureAwait(false); } catch { }
        return winner;
    }

    private static async Task<bool> TryTcpConnectAsync(string host, int port, int timeoutMs, CancellationToken ct)
    {
        using var sock = new Socket(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);
        using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        timeoutCts.CancelAfter(timeoutMs);
        try
        {
            await sock.ConnectAsync(host, port, timeoutCts.Token).ConfigureAwait(false);
            return sock.Connected;
        }
        catch
        {
            return false;
        }
    }

    private static void CollectNetworkHints(
        out List<string> priorityIps,
        out List<IPAddress> broadcastIps,
        out List<string> lanIps)
    {
        var pList = new List<string>(16);
        var bList = new List<IPAddress>(8);
        var lList = new List<string>(256);

        var seenPriority = new HashSet<string>();
        var seenLan = new HashSet<string>();
        var seenBcast = new HashSet<string>();

        void AddPriority(string ip)
        {
            if (seenPriority.Add(ip)) pList.Add(ip);
        }

        void AddBcast(IPAddress addr)
        {
            if (seenBcast.Add(addr.ToString())) bList.Add(addr);
        }

        foreach (var ip in WellKnownUsb) AddPriority(ip);

        try
        {
            foreach (var nic in NetworkInterface.GetAllNetworkInterfaces())
            {
                if (nic.OperationalStatus != OperationalStatus.Up) continue;
                var name = (nic.Name + " " + nic.Description).ToLowerInvariant();
                bool looksUsb = name.Contains("rndis") || name.Contains("remote ndis") || name.Contains("usb")
                                || name.Contains("tether") || name.Contains("ncm") || name.Contains("android")
                                || name.Contains("samsung");

                var props = nic.GetIPProperties();
                foreach (var gw in props.GatewayAddresses)
                {
                    if (gw.Address.AddressFamily == AddressFamily.InterNetwork)
                    {
                        var gwIp = gw.Address.ToString();
                        if (!gwIp.StartsWith("127.") && !gwIp.StartsWith("0."))
                        {
                            // On USB tethering, the phone IS the default gateway of the RNDIS adapter!
                            if (looksUsb || gwIp.StartsWith("192.168.42.") || gwIp.StartsWith("192.168.137.") || gwIp.StartsWith("192.168.44."))
                                AddPriority(gwIp);
                        }
                    }
                }

                foreach (var ua in props.UnicastAddresses)
                {
                    if (ua.Address.AddressFamily != AddressFamily.InterNetwork) continue;
                    var ip = ua.Address.ToString();
                    if (ip.StartsWith("127.") || ip.StartsWith("169.254.")) continue;

                    // Compute subnet broadcast address for UDP discovery
                    var mask = ua.IPv4Mask;
                    if (mask != null)
                    {
                        byte[] ipBytes = ua.Address.GetAddressBytes();
                        byte[] maskBytes = mask.GetAddressBytes();
                        byte[] bcastBytes = new byte[4];
                        for (int i = 0; i < 4; i++) bcastBytes[i] = (byte)(ipBytes[i] | ~maskBytes[i]);
                        AddBcast(new IPAddress(bcastBytes));
                    }

                    var parts = ip.Split('.');
                    if (parts.Length == 4)
                    {
                        string prefix = $"{parts[0]}.{parts[1]}.{parts[2]}.";
                        if (looksUsb || ip.StartsWith("192.168.42.") || ip.StartsWith("192.168.137."))
                        {
                            AddPriority(prefix + "1");
                            AddPriority(prefix + "129");
                        }
                        if (looksUsb || ip.StartsWith("192.168.") || ip.StartsWith("10."))
                        {
                            for (int host = 1; host <= 254 && lList.Count < 512; host++)
                            {
                                string cand = prefix + host;
                                if (cand != ip && !seenPriority.Contains(cand) && seenLan.Add(cand))
                                    lList.Add(cand);
                            }
                        }
                    }
                }
            }
        }
        catch
        {
            // Ignore transient NIC enumeration errors
        }

        AddBcast(IPAddress.Broadcast);
        priorityIps = pList;
        broadcastIps = bList;
        lanIps = lList;
    }
}
