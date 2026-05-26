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
    let port = listen_port(listen_addr);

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

/// LAN-reachable addresses suitable for a phone Wi-Fi proxy (no loopback).
pub fn phone_proxy_addresses(listen_addr: &str) -> Vec<String> {
    suggested_access_addresses(listen_addr)
        .into_iter()
        .filter(|addr| !is_loopback_endpoint(addr))
        .collect()
}

/// Pick the address phones should use: first non-loopback entry, matching
/// the WebUI `/status` primary selection.
pub fn pick_primary_address(addresses: &[String]) -> Option<String> {
    addresses
        .iter()
        .find(|addr| !is_loopback_endpoint(addr))
        .cloned()
        .or_else(|| addresses.first().cloned())
}

/// Detected private-LAN endpoints `host:port` for the given port.
pub fn detected_lan_endpoints(port: u16) -> Vec<String> {
    candidate_local_ips()
        .into_iter()
        .map(|ip| format!("{ip}:{port}"))
        .collect()
}

/// Snapshot of every non-loopback IP this host owns, used to filter
/// "ourselves" out of the connected-clients panel.
pub fn host_local_ips() -> std::collections::HashSet<IpAddr> {
    candidate_local_ips().into_iter().collect()
}

/// True when the listen address is a loopback bind, i.e. clients on
/// other devices in the LAN cannot reach the proxy.
pub fn is_loopback_listen(listen_addr: &str) -> bool {
    let host = listen_host(listen_addr);
    matches!(host.as_str(), "127.0.0.1" | "::1" | "localhost" | "[::1]")
}

fn listen_host(listen_addr: &str) -> String {
    if let Some(rest) = listen_addr.strip_prefix('[') {
        rest.split(']')
            .next()
            .unwrap_or(rest)
            .to_string()
    } else {
        listen_addr
            .rsplit_once(':')
            .map(|(host, _)| host.to_string())
            .unwrap_or_else(|| listen_addr.to_string())
    }
}

fn listen_port(listen_addr: &str) -> u16 {
    if let Some(rest) = listen_addr.strip_prefix('[') {
        rest.rsplit_once("]:")
            .and_then(|(_, port)| port.parse().ok())
            .unwrap_or(8888)
    } else {
        listen_addr
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse().ok())
            .unwrap_or(8888)
    }
}

fn is_loopback_endpoint(endpoint: &str) -> bool {
    let host = if let Some(rest) = endpoint.strip_prefix('[') {
        rest.split(']').next().unwrap_or(rest)
    } else {
        endpoint.rsplit_once(':').map(|(h, _)| h).unwrap_or(endpoint)
    };
    matches!(host, "127.0.0.1" | "::1" | "localhost")
}

fn candidate_local_ips() -> Vec<IpAddr> {
    let mut ips = enumerate_interface_ips();

    // Only fall back to the UDP trick when interface enumeration found
    // nothing — otherwise a VPN default route can inject an unreachable IP.
    if ips.is_empty() {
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
    }

    sort_phone_friendly_ips(&mut ips);
    ips
}

/// Prefer home Wi-Fi (`192.168.x`) over corporate `172.16.x` when both exist.
fn sort_phone_friendly_ips(ips: &mut [IpAddr]) {
    ips.sort_by_key(|ip| match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            match (a, b) {
                (192, 168) => 0,
                (10, _) => 1,
                (172, 16..=31) => 2,
                _ => 3,
            }
        }
        IpAddr::V6(_) => 4,
    });
}

#[cfg(unix)]
fn enumerate_interface_ips() -> Vec<IpAddr> {
    use std::ffi::CStr;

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
            let name = if !ifa.ifa_name.is_null() {
                CStr::from_ptr(ifa.ifa_name).to_string_lossy().into_owned()
            } else {
                String::new()
            };
            let is_loopback_iface =
                (ifa.ifa_flags as libc::c_int & libc::IFF_LOOPBACK) != 0;
            let is_pointopoint =
                (ifa.ifa_flags as libc::c_int & libc::IFF_POINTOPOINT) != 0;
            if !is_loopback_iface
                && !is_pointopoint
                && !is_likely_tunnel_interface(&name)
                && !ifa.ifa_addr.is_null()
            {
                let sa = &*ifa.ifa_addr;
                if sa.sa_family as i32 == libc::AF_INET {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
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

fn is_likely_tunnel_interface(name: &str) -> bool {
    name.starts_with("utun")
        || name.starts_with("tun")
        || name.starts_with("gif")
        || name.starts_with("stf")
        || name.starts_with("awdl")
        || name.starts_with("bridge")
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
        assert!(is_loopback_listen("[::1]:8888"));
        assert!(!is_loopback_listen("0.0.0.0:8888"));
        assert!(!is_loopback_listen("192.168.1.10:8888"));
    }

    #[test]
    fn pick_primary_skips_loopback() {
        let addrs = vec![
            "127.0.0.1:8888".to_string(),
            "192.168.1.5:8888".to_string(),
        ];
        assert_eq!(
            pick_primary_address(&addrs).as_deref(),
            Some("192.168.1.5:8888")
        );
    }

    #[test]
    fn phone_proxy_addresses_exclude_loopback() {
        let phone = phone_proxy_addresses("0.0.0.0:8888");
        assert!(phone.iter().all(|a| !a.starts_with("127.0.0.1:")));
    }

    #[test]
    fn tunnel_interface_names_are_filtered() {
        assert!(is_likely_tunnel_interface("utun3"));
        assert!(is_likely_tunnel_interface("tun0"));
        assert!(!is_likely_tunnel_interface("en0"));
        assert!(!is_likely_tunnel_interface("en1"));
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

    #[test]
    fn sort_prefers_192_168_over_172_16() {
        let mut ips = vec![
            IpAddr::V4("172.16.6.248".parse().unwrap()),
            IpAddr::V4("192.168.1.10".parse().unwrap()),
        ];
        sort_phone_friendly_ips(&mut ips);
        assert_eq!(ips[0], IpAddr::V4("192.168.1.10".parse().unwrap()));
    }
}
