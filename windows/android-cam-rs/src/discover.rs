use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

use crate::protocol::{TCP_PORT, UDP_DISCOVERY_PORT};

const WELL_KNOWN_USB: &[Ipv4Addr] = &[
    Ipv4Addr::new(192, 168, 42, 129),
    Ipv4Addr::new(192, 168, 42, 1),
    Ipv4Addr::new(192, 168, 137, 1),
    Ipv4Addr::new(192, 168, 44, 1),
];

/// Fast, low-CPU discovery:
/// 1) Races UDP port 4748 discovery against priority USB-tethering TCP probes (~5-80 ms).
/// 2) Optionally falls back to a bounded parallel LAN subnet scan, stopping immediately on first hit.
pub fn find_phone(
    tcp_port: u16,
    include_full_lan_scan: bool,
    cancel: &Arc<AtomicBool>,
) -> Option<String> {
    let (priority_ips, broadcasts, lan_ips) = collect_network_hints();
    let found_flag = Arc::new(AtomicBool::new(false));
    let winner: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    // Tier 1: Race UDP broadcast discovery + priority USB TCP probes
    {
        let f1 = found_flag.clone();
        let w1 = winner.clone();
        let c1 = cancel.clone();
        let bcasts = broadcasts.clone();
        let udp_handle = std::thread::spawn(move || {
            if let Some(ip) = discover_via_udp(&bcasts, Duration::from_millis(260), &f1, &c1) {
                if !f1.swap(true, Ordering::SeqCst) {
                    if let Ok(mut g) = w1.lock() {
                        *g = Some(ip);
                    }
                }
            }
        });

        probe_parallel(
            &priority_ips,
            tcp_port,
            Duration::from_millis(180),
            12,
            &found_flag,
            cancel,
            &winner,
        );
        let _ = udp_handle.join();
    }

    if let Ok(g) = winner.lock() {
        if g.is_some() {
            return g.clone();
        }
    }

    if !include_full_lan_scan || lan_ips.is_empty() || cancel.load(Ordering::Relaxed) {
        return None;
    }

    // Tier 2: Bounded parallel LAN fallback (cancels immediately on first hit)
    probe_parallel(
        &lan_ips,
        tcp_port,
        Duration::from_millis(160),
        48,
        &found_flag,
        cancel,
        &winner,
    );

    winner.lock().ok().and_then(|g| g.clone())
}

fn discover_via_udp(
    broadcasts: &[Ipv4Addr],
    timeout: Duration,
    found: &AtomicBool,
    cancel: &AtomicBool,
) -> Option<String> {
    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(50)));

    for &bcast in broadcasts {
        let _ = sock.send_to(b"CAM1?", SocketAddrV4::new(bcast, UDP_DISCOVERY_PORT));
    }

    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 256];
    while Instant::now() < deadline
        && !found.load(Ordering::Relaxed)
        && !cancel.load(Ordering::Relaxed)
    {
        match sock.recv_from(&mut buf) {
            Ok((n, SocketAddr::V4(addr))) if n >= 8 => {
                if let Ok(text) = std::str::from_utf8(&buf[..n]) {
                    if text.contains("CAM1") {
                        return Some(addr.ip().to_string());
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn probe_parallel(
    targets: &[Ipv4Addr],
    port: u16,
    timeout: Duration,
    max_workers: usize,
    found: &Arc<AtomicBool>,
    cancel: &Arc<AtomicBool>,
    winner: &Arc<Mutex<Option<String>>>,
) {
    if targets.is_empty() {
        return;
    }
    let idx = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_count = max_workers.min(targets.len());
    let targets_arc = Arc::new(targets.to_vec());
    let mut handles = Vec::with_capacity(worker_count);

    for _ in 0..worker_count {
        let idx = idx.clone();
        let targets = targets_arc.clone();
        let found = found.clone();
        let cancel = cancel.clone();
        let winner = winner.clone();
        handles.push(std::thread::spawn(move || {
            while !found.load(Ordering::Relaxed) && !cancel.load(Ordering::Relaxed) {
                let i = idx.fetch_add(1, Ordering::Relaxed);
                if i >= targets.len() {
                    break;
                }
                let ip = targets[i];
                let addr = SocketAddr::V4(SocketAddrV4::new(ip, port));
                if TcpStream::connect_timeout(&addr, timeout).is_ok() {
                    if !found.swap(true, Ordering::SeqCst) {
                        if let Ok(mut g) = winner.lock() {
                            *g = Some(ip.to_string());
                        }
                    }
                    break;
                }
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
}

fn collect_network_hints() -> (Vec<Ipv4Addr>, Vec<Ipv4Addr>, Vec<Ipv4Addr>) {
    let mut priority = Vec::with_capacity(16);
    let mut broadcasts = Vec::with_capacity(8);
    let mut lan = Vec::with_capacity(256);

    let mut seen_p = HashSet::new();
    let mut seen_b = HashSet::new();
    let mut seen_l = HashSet::new();

    for &ip in WELL_KNOWN_USB {
        if seen_p.insert(ip) {
            priority.push(ip);
        }
    }

    unsafe {
        let mut buf_len = 32 * 1024u32;
        let mut buf = vec![0u8; buf_len as usize];
        let ret = GetAdaptersAddresses(
            AF_INET.0 as u32,
            GAA_FLAG_INCLUDE_GATEWAYS,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut buf_len,
        );
        if ret == 111 /* ERROR_BUFFER_OVERFLOW */ {
            buf.resize(buf_len as usize, 0);
            let _ = GetAdaptersAddresses(
                AF_INET.0 as u32,
                GAA_FLAG_INCLUDE_GATEWAYS,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut buf_len,
            );
        }

        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = &*cur;
            // IfOperStatusUp == 1
            if a.OperStatus.0 == 1 {
                let desc = wide_to_lower(a.Description.0);
                let friendly = wide_to_lower(a.FriendlyName.0);
                let name = format!("{} {}", friendly, desc);
                let looks_usb = name.contains("rndis")
                    || name.contains("remote ndis")
                    || name.contains("usb")
                    || name.contains("tether")
                    || name.contains("ncm")
                    || name.contains("android")
                    || name.contains("samsung");

                // Gateways: on USB tethering, the phone IS the adapter's default gateway!
                let mut gw = a.FirstGatewayAddress;
                while !gw.is_null() {
                    let g = &*gw;
                    if let Some(ip) = sockaddr_to_ipv4(g.Address.lpSockaddr) {
                        let oct = ip.octets();
                        let usb_range = oct[0] == 192 && oct[1] == 168 && (oct[2] == 42 || oct[2] == 137 || oct[2] == 44);
                        if !ip.is_loopback() && !ip.is_unspecified() && (looks_usb || usb_range) {
                            if seen_p.insert(ip) {
                                priority.push(ip);
                            }
                        }
                    }
                    gw = g.Next;
                }

                // Unicast IPv4 addresses
                let mut ua = a.FirstUnicastAddress;
                while !ua.is_null() {
                    let u = &*ua;
                    if let Some(ip) = sockaddr_to_ipv4(u.Address.lpSockaddr) {
                        let oct = ip.octets();
                        if !ip.is_loopback() && !(oct[0] == 169 && oct[1] == 254) {
                            let prefix_len = u.OnLinkPrefixLength.min(32);
                            let mask = if prefix_len == 0 {
                                0u32
                            } else {
                                !0u32 << (32 - prefix_len)
                            };
                            let ip_u32 = u32::from(ip);
                            let bcast = Ipv4Addr::from(ip_u32 | !mask);
                            if seen_b.insert(bcast) {
                                broadcasts.push(bcast);
                            }

                            let is_private = (oct[0] == 192 && oct[1] == 168) || oct[0] == 10;
                            if looks_usb || (oct[0] == 192 && oct[1] == 168 && (oct[2] == 42 || oct[2] == 137)) {
                                for host in [1u8, 129u8] {
                                    let cand = Ipv4Addr::new(oct[0], oct[1], oct[2], host);
                                    if cand != ip && seen_p.insert(cand) {
                                        priority.push(cand);
                                    }
                                }
                            }
                            if looks_usb || is_private {
                                for host in 1u8..=254u8 {
                                    if lan.len() >= 512 {
                                        break;
                                    }
                                    let cand = Ipv4Addr::new(oct[0], oct[1], oct[2], host);
                                    if cand != ip && !seen_p.contains(&cand) && seen_l.insert(cand) {
                                        lan.push(cand);
                                    }
                                }
                            }
                        }
                    }
                    ua = u.Next;
                }
            }
            cur = a.Next;
        }
    }

    if seen_b.insert(Ipv4Addr::BROADCAST) {
        broadcasts.push(Ipv4Addr::BROADCAST);
    }

    (priority, broadcasts, lan)
}

unsafe fn sockaddr_to_ipv4(ptr: *mut windows::Win32::Networking::WinSock::SOCKADDR) -> Option<Ipv4Addr> {
    if ptr.is_null() {
        return None;
    }
    if (*ptr).sa_family != AF_INET {
        return None;
    }
    let sin = &*(ptr as *const SOCKADDR_IN);
    let b = sin.sin_addr.S_un.S_un_b;
    Some(Ipv4Addr::new(b.s_b1, b.s_b2, b.s_b3, b.s_b4))
}

unsafe fn wide_to_lower(ptr: *mut u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 && len < 256 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len)).to_lowercase()
}

#[allow(dead_code)]
pub fn default_port() -> u16 {
    TCP_PORT
}
