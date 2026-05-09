//! Helpers for figuring out which addresses we should advertise to the user.
//!
//! When the proxy binds `0.0.0.0:8888` we still want to print something
//! useful: at minimum loopback, plus any private LAN IP we can detect.
//! When the user binds to loopback only we additionally surface those LAN
//! IPs as a *hint*, so they know how to re-launch if they actually wanted
//! their phone / another laptop to reach the proxy.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};

/// Build a deduplicated list of addresses we suggest the user point clients
/// (Wi-Fi proxy, ADB devices, etc.) at, given the address we are bound on.
pub fn suggested_access_addresses(listen_addr: &str) -> Vec<String> {
    let port = listen_addr
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .unwrap_or(8888);

    let loopback_only = is_loopback_listen(listen_addr);

    let mut addresses = Vec::new();
    addresses.push(format!("127.0.0.1:{port}"));

    // Only include LAN IPs when the bind actually accepts traffic on
    // them; otherwise we'd be advertising endpoints that silently drop
    // connections.
    if !loopback_only {
        for ip in candidate_local_ips() {
            let addr = format!("{ip}:{port}");
            if !addresses.contains(&addr) {
                addresses.push(addr);
            }
        }
    }

    if !loopback_only
        && !listen_addr.starts_with("0.0.0.0:")
        && !addresses.contains(&listen_addr.to_string())
    {
        addresses.insert(0, listen_addr.to_string());
    }

    addresses
}

/// Detected private-LAN endpoints `host:port` for the given port.
///
/// Returns IPs the proxy *could* be reached on if it were bound to
/// `0.0.0.0`. This is intentionally separate from
/// [`suggested_access_addresses`] — the latter must only list addresses
/// that will actually accept connections under the current bind, while
/// this one is informational ("here's how to expose to your LAN").
pub fn detected_lan_endpoints(port: u16) -> Vec<String> {
    candidate_local_ips()
        .into_iter()
        .map(|ip| format!("{ip}:{port}"))
        .collect()
}

/// Snapshot of every non-loopback IP this host owns, used to filter
/// "ourselves" out of the connected-clients panel: when the operator's
/// Mac browser hits the proxy via its own LAN IP (e.g. by clicking the
/// setup-page link or fetching the cert from the WebUI's QR target),
/// the source address is the Mac's LAN IP, not 127.0.0.1, so it would
/// otherwise pollute the panel as a "device that downloaded the cert
/// but sent 0 requests".
pub fn host_local_ips() -> std::collections::HashSet<IpAddr> {
    candidate_local_ips().into_iter().collect()
}

/// True when the listen address is a loopback bind, i.e. clients on
/// other devices in the LAN cannot reach the proxy.
pub fn is_loopback_listen(listen_addr: &str) -> bool {
    let host = listen_addr
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or(listen_addr);
    matches!(host, "127.0.0.1" | "::1" | "localhost")
}

fn candidate_local_ips() -> Vec<IpAddr> {
    // Prefer enumerating real interfaces (en0, wlan0, ...). The older UDP
    // trick has a known weakness: when a TUN VPN (Clash, Surge, Tailscale)
    // is active it captures the default route, so the kernel reports the
    // tunnel's IP as the source — typically something like 198.18.0.1 that
    // no LAN peer can actually reach.
    let mut ips = enumerate_interface_ips();

    // Keep the UDP trick as a fallback for environments where
    // `getifaddrs` is unavailable (and to surface IPv6 link-local /
    // ULA addresses that the interface walk can't classify).
    for target in ["1.1.1.1:80", "8.8.8.8:80"] {
        if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
            if socket.connect(target).is_ok() {
                if let Ok(local_addr) = socket.local_addr() {
                    let ip = local_addr.ip();
                    if is_lan_ip(ip) && !ips.contains(&ip) {
                        ips.push(ip);
                    }
                }
            }
        }
    }

    ips
}

#[cfg(unix)]
fn enumerate_interface_ips() -> Vec<IpAddr> {
    let mut results = Vec::new();
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` initialises `ifap`; we free with `freeifaddrs`.
    unsafe {
        if libc::getifaddrs(&mut ifap) != 0 {
            return results;
        }
        let mut current = ifap;
        while !current.is_null() {
            let ifa = &*current;
            // Skip any interface flagged IFF_LOOPBACK — this excludes not only
            // the conventional 127.x addresses on `lo0` but also VPN virtual
            // IPs that are assigned to the loopback interface (e.g. a
            // 172.30.x.x address from a corporate VPN living on `lo0`).
            // `ip.is_loopback()` only covers 127.0.0.0/8 and would miss those.
            let is_loopback_iface =
                (ifa.ifa_flags as libc::c_int & libc::IFF_LOOPBACK) != 0;
            if !is_loopback_iface && !ifa.ifa_addr.is_null() {
                let sa = &*ifa.ifa_addr;
                if sa.sa_family as i32 == libc::AF_INET {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    // `s_addr` is in network byte order; converting via
                    // native bytes happens to land on the right octets on
                    // both little- and big-endian hosts because `Ipv4Addr`
                    // also stores them in network order.
                    let octets = sin.sin_addr.s_addr.to_ne_bytes();
                    let ip = Ipv4Addr::from(octets);
                    if is_private_ipv4(ip)
                        && !ip.is_loopback()
                        && !results.contains(&IpAddr::V4(ip))
                    {
                        results.push(IpAddr::V4(ip));
                    }
                }
            }
            current = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    results
}

#[cfg(not(unix))]
fn enumerate_interface_ips() -> Vec<IpAddr> {
    Vec::new()
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ipv4) => is_private_ipv4(ipv4),
        IpAddr::V6(ipv6) => ipv6.is_unique_local(),
    }
}

fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    matches!((a, b), (10, _) | (172, 16..=31) | (192, 168))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_includes_loopback() {
        let addresses = suggested_access_addresses("0.0.0.0:9000");
        assert!(addresses.iter().any(|addr| addr == "127.0.0.1:9000"));
    }

    #[test]
    fn loopback_only_listen_does_not_duplicate() {
        let addresses = suggested_access_addresses("127.0.0.1:8888");
        let loopback_count = addresses
            .iter()
            .filter(|addr| addr.as_str() == "127.0.0.1:8888")
            .count();
        assert_eq!(loopback_count, 1);
    }

    #[test]
    fn explicit_bind_address_is_kept_first() {
        let addresses = suggested_access_addresses("10.20.30.40:8888");
        assert_eq!(
            addresses.first().map(String::as_str),
            Some("10.20.30.40:8888")
        );
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback_listen("127.0.0.1:8888"));
        assert!(is_loopback_listen("localhost:8888"));
        assert!(is_loopback_listen("::1:8888"));
        assert!(!is_loopback_listen("0.0.0.0:8888"));
        assert!(!is_loopback_listen("192.168.1.10:8888"));
    }

    #[test]
    fn private_ipv4_classification() {
        assert!(is_private_ipv4("10.0.0.1".parse().unwrap()));
        assert!(is_private_ipv4("172.16.5.4".parse().unwrap()));
        assert!(is_private_ipv4("172.31.99.1".parse().unwrap()));
        assert!(is_private_ipv4("192.168.1.1".parse().unwrap()));
        assert!(!is_private_ipv4("172.32.0.1".parse().unwrap()));
        assert!(!is_private_ipv4("8.8.8.8".parse().unwrap()));
    }
}
