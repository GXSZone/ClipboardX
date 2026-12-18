//! LAN peer address filtering, RFC 1918 local IPv4 discovery, and constant-time session token
//! comparison for [`super::LanDropServer`].

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

/// Ranks candidate local IPv4 addresses, preferring real RFC 1918 LAN interfaces over virtual
/// Docker bridge (`172.17.0.0/16`), link-local (`169.254.0.0/16`), or CGNAT (`100.64.0.0/10`)
/// tunnels, and falling back to `127.0.0.1` when no usable non-loopback address exists.
pub(crate) fn select_preferred_lan_ipv4(candidates: &[Ipv4Addr]) -> Ipv4Addr {
    fn score(ip: Ipv4Addr) -> Option<u8> {
        if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || ip.is_broadcast() {
            return None;
        }
        let oct = ip.octets();
        if oct[0] == 192 && oct[1] == 168 {
            return Some(100);
        }
        if oct[0] == 10 {
            return Some(90);
        }
        if oct[0] == 172 && (16..=31).contains(&oct[1]) {
            if oct[1] == 17 {
                // Common default Docker bridge interface; prefer genuine physical LAN subnets first.
                return Some(40);
            }
            return Some(80);
        }
        if oct[0] == 100 && (64..=127).contains(&oct[1]) {
            return Some(30);
        }
        if ip.is_link_local() {
            return Some(20);
        }
        Some(10)
    }

    candidates
        .iter()
        .copied()
        .filter_map(|ip| score(ip).map(|rank| (rank, ip)))
        .max_by_key(|(rank, _)| *rank)
        .map_or(Ipv4Addr::LOCALHOST, |(_, ip)| ip)
}

/// Detects the primary outbound LAN IPv4 address without sending any network packets on the wire,
/// falling back to `"127.0.0.1"` when offline or isolated.
pub fn detect_lan_ipv4() -> String {
    // Pure unicast routing probes avoid `EACCES` on Linux/BSD sockets without `SO_BROADCAST`.
    const PROBE_TARGETS: &[&str] = &[
        "192.168.0.1:80",
        "10.0.0.1:80",
        "172.16.0.1:80",
        "192.0.2.1:80",
        "198.51.100.1:80",
        "203.0.113.1:80",
    ];
    let mut candidates = Vec::new();
    for target in PROBE_TARGETS {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
            && sock.connect(target).is_ok()
            && let Ok(local) = sock.local_addr()
            && let IpAddr::V4(v4) = local.ip()
        {
            candidates.push(v4);
        }
    }
    select_preferred_lan_ipv4(&candidates).to_string()
}

/// Constant-time byte comparison preventing timing side-channel probing of the 128-bit session token.
pub fn constant_time_token_eq(candidate: &[u8], expected: &[u8]) -> bool {
    let mut diff = candidate.len() ^ expected.len();
    let max_len = candidate.len().max(expected.len());
    for i in 0..max_len {
        let a = candidate.get(i).copied().unwrap_or(0);
        let b = expected.get(i).copied().unwrap_or(0xFF);
        diff |= usize::from(a ^ b);
    }
    diff == 0
}

/// Returns `true` strictly for loopback, RFC 1918 private IPv4, link-local, RFC 6598 CGNAT,
/// and IPv6 loopback / ULA / link-local peers so public internet hosts are always rejected.
pub fn is_lan_peer_allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let oct = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (oct[0] == 100 && (64..=127).contains(&oct[1]))
        }
        IpAddr::V6(v6) => {
            if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                return is_lan_peer_allowed(IpAddr::V4(mapped_v4));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
        }
    }
}
