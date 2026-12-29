use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;

use crate::mock::MockConfig;

pub const DEFAULT_MAX_BODY_BYTES: usize = 1024 * 1024;
pub const DEFAULT_MAX_WIRE_BODY_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_MAX_MEDIA_BODY_BYTES: usize = 64 * 1024 * 1024;
pub const DEFAULT_MAX_MEDIA_CACHE_BYTES: usize = 512 * 1024 * 1024;
pub const DEFAULT_MAX_SESSIONS: usize = 5_000;

/// Legacy location of the persistent data directory, relative to the
/// process's working directory. Kept only for migrating installs created
/// before [`default_data_dir`] stopped depending on the working directory.
pub const LEGACY_DATA_DIR: &str = ".easy-charles";

/// Environment variable that explicitly selects the persistent data directory.
pub const DATA_DIR_ENV: &str = "EASY_CHARLES_DATA_DIR";

/// Returns the persistent data directory override from [`DATA_DIR_ENV`],
/// if one is set and non-empty.
pub fn data_dir_from_env() -> Option<PathBuf> {
    std::env::var_os(DATA_DIR_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Per-user directory holding the generated CA, persisted mock rules and
/// media preview cache. It intentionally does not depend on the process's
/// working directory: changing the directory from which `ec` is launched
/// must not mint another root CA (a phone trusting the old CA would then
/// reject every intercepted TLS connection).
pub fn platform_data_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        home_dir().map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("easy-charles")
        })
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join("AppData").join("Local")))
            .map(|base| base.join("easy-charles"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            let path = PathBuf::from(xdg);
            if path.is_absolute() {
                return Some(path.join("easy-charles"));
            }
        }
        home_dir().map(|home| home.join(".local").join("share").join("easy-charles"))
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        None
    }
}

#[cfg(not(target_os = "windows"))]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(target_os = "windows")]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Resolves the default data directory used by the CLI and [`ProxyConfig::default`]:
/// `$EASY_CHARLES_DATA_DIR`, then the platform per-user data directory, then
/// the legacy relative directory as a last resort when no home is available.
pub fn default_data_dir() -> PathBuf {
    data_dir_from_env()
        .or_else(platform_data_dir)
        .unwrap_or_else(|| PathBuf::from(LEGACY_DATA_DIR))
}

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub listen_addr: String,
    pub max_body_bytes: usize,
    /// Hard cap on request/response bodies read into memory during capture.
    pub max_wire_body_bytes: usize,
    /// Maximum full response body written to disk for one media preview.
    pub max_media_body_bytes: usize,
    /// Maximum aggregate size of the on-disk media preview cache.
    pub max_media_cache_bytes: usize,
    pub max_sessions: usize,
    pub data_dir: PathBuf,
    /// Optional upstream HTTP proxy. When set, every request the proxy
    /// forwards to real servers is instead sent through this upstream
    /// via HTTP CONNECT (so ClashX/Surge can handle DNS + routing for us).
    pub upstream_proxy: Option<UpstreamProxyConfig>,
    /// When non-empty, only client IPs that match at least one entry will
    /// have their MITM/forward requests recorded — everything else gets a
    /// 403. The local web UI (`/app`, `/cert`, `/__easy_charles_api/*`)
    /// always remains accessible regardless of this filter, so the
    /// operator never locks themselves out.
    pub client_allowlist: Vec<ClientMatcher>,
    /// Static response rules. The first enabled matching rule short-circuits
    /// the upstream request while still creating a normal captured session.
    pub mocks: MockConfig,
}

/// A single rule for "is this client IP allowed through".
#[derive(Debug, Clone)]
pub enum ClientMatcher {
    /// Exact IPv4/IPv6 address.
    Single(IpAddr),
    /// IPv4 CIDR range (e.g. `192.168.31.0/24`).
    CidrV4 { network: Ipv4Addr, prefix: u8 },
    /// Any RFC1918 private LAN address.
    Lan,
    /// `127.0.0.1` / `::1`.
    Loopback,
}

impl ClientMatcher {
    /// Accepts:
    /// - `1.2.3.4` or `::1` — single address
    /// - `192.168.0.0/24` — IPv4 CIDR
    /// - `lan` — any RFC1918 (10/8, 172.16/12, 192.168/16)
    /// - `loopback` — 127.0.0.1 or ::1
    pub fn parse(input: &str) -> Result<Self, String> {
        let input = input.trim();
        match input.to_ascii_lowercase().as_str() {
            "lan" | "private" => return Ok(Self::Lan),
            "loopback" | "localhost" => return Ok(Self::Loopback),
            _ => {}
        }

        if let Some((addr, prefix)) = input.split_once('/') {
            let network: Ipv4Addr = addr
                .parse()
                .map_err(|_| format!("invalid CIDR network in '{input}'"))?;
            let prefix: u8 = prefix
                .parse()
                .map_err(|_| format!("invalid CIDR prefix in '{input}'"))?;
            if prefix > 32 {
                return Err(format!("CIDR prefix {prefix} > 32 in '{input}'"));
            }
            return Ok(Self::CidrV4 { network, prefix });
        }

        let ip: IpAddr = input
            .parse()
            .map_err(|_| format!("'{input}' is not an IP, CIDR, or known keyword"))?;
        Ok(Self::Single(ip))
    }

    pub fn matches(&self, candidate: IpAddr) -> bool {
        match self {
            Self::Single(addr) => *addr == candidate,
            Self::CidrV4 { network, prefix } => match candidate {
                IpAddr::V4(c) => v4_in_cidr(*network, *prefix, c),
                IpAddr::V6(_) => false,
            },
            Self::Lan => is_private_lan(candidate),
            Self::Loopback => candidate.is_loopback(),
        }
    }
}

fn v4_in_cidr(network: Ipv4Addr, prefix: u8, candidate: Ipv4Addr) -> bool {
    if prefix == 0 {
        return true;
    }
    let mask: u32 = u32::MAX.wrapping_shl(32 - prefix as u32);
    (u32::from(network) & mask) == (u32::from(candidate) & mask)
}

fn is_private_lan(candidate: IpAddr) -> bool {
    match candidate {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            matches!((a, b), (10, _) | (172, 16..=31) | (192, 168))
        }
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

/// True when no filter is set or `client` matches at least one rule.
pub fn is_client_allowed(allowlist: &[ClientMatcher], client: IpAddr) -> bool {
    allowlist.is_empty() || allowlist.iter().any(|rule| rule.matches(client))
}

#[derive(Debug, Clone)]
pub struct UpstreamProxyConfig {
    pub host: String,
    pub port: u16,
}

impl UpstreamProxyConfig {
    /// Accepts `host:port` or `http://host:port`. Returns `Err` with a
    /// human-readable reason when the value is malformed.
    pub fn parse(input: &str) -> Result<Self, String> {
        let stripped = input
            .trim()
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .trim_end_matches('/');
        let (host, port) = stripped.rsplit_once(':').ok_or_else(|| {
            format!("upstream proxy '{input}' must include a port, e.g. 127.0.0.1:7897")
        })?;
        if host.is_empty() {
            return Err(format!("upstream proxy '{input}' has empty host"));
        }
        let port: u16 = port
            .parse()
            .map_err(|_| format!("upstream proxy '{input}' has invalid port"))?;
        Ok(Self {
            host: host.to_string(),
            port,
        })
    }

    pub fn addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:8888".to_string(),
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            max_wire_body_bytes: DEFAULT_MAX_WIRE_BODY_BYTES,
            max_media_body_bytes: DEFAULT_MAX_MEDIA_BODY_BYTES,
            max_media_cache_bytes: DEFAULT_MAX_MEDIA_CACHE_BYTES,
            max_sessions: DEFAULT_MAX_SESSIONS,
            data_dir: default_data_dir(),
            upstream_proxy: None,
            client_allowlist: Vec::new(),
            mocks: MockConfig::default(),
        }
    }
}

/// True when `listen` (a `host:port` string) binds only to a loopback address.
/// Mirrors the proxy crate's check so the CLI can pick a sensible default
/// without depending on the proxy crate.
pub fn is_listen_loopback_only(listen: &str) -> bool {
    let host = listen
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or(listen);
    matches!(host, "127.0.0.1" | "::1" | "localhost")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_host_port() {
        let cfg = UpstreamProxyConfig::parse("127.0.0.1:7897").unwrap();
        assert_eq!(cfg.host, "127.0.0.1");
        assert_eq!(cfg.port, 7897);
        assert_eq!(cfg.addr(), "127.0.0.1:7897");
    }

    #[test]
    fn strips_scheme_and_trailing_slash() {
        let cfg = UpstreamProxyConfig::parse("http://proxy.local:3128/").unwrap();
        assert_eq!(cfg.host, "proxy.local");
        assert_eq!(cfg.port, 3128);
    }

    #[test]
    fn rejects_missing_port() {
        assert!(UpstreamProxyConfig::parse("127.0.0.1").is_err());
    }

    #[test]
    fn rejects_bad_port() {
        assert!(UpstreamProxyConfig::parse("127.0.0.1:abc").is_err());
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn matcher_parses_keywords_case_insensitively() {
        assert!(matches!(
            ClientMatcher::parse("LAN").unwrap(),
            ClientMatcher::Lan
        ));
        assert!(matches!(
            ClientMatcher::parse("loopback").unwrap(),
            ClientMatcher::Loopback
        ));
        assert!(matches!(
            ClientMatcher::parse("Localhost").unwrap(),
            ClientMatcher::Loopback
        ));
    }

    #[test]
    fn matcher_parses_single_addresses() {
        match ClientMatcher::parse("192.168.31.42").unwrap() {
            ClientMatcher::Single(IpAddr::V4(v4)) => {
                assert_eq!(v4.octets(), [192, 168, 31, 42])
            }
            other => panic!("unexpected matcher: {other:?}"),
        }
        assert!(matches!(
            ClientMatcher::parse("::1").unwrap(),
            ClientMatcher::Single(_)
        ));
    }

    #[test]
    fn matcher_parses_cidr() {
        let m = ClientMatcher::parse("10.0.0.0/8").unwrap();
        assert!(m.matches(ip("10.99.99.99")));
        assert!(!m.matches(ip("11.0.0.1")));
        assert!(!m.matches(ip("172.16.0.1")));
    }

    #[test]
    fn matcher_rejects_garbage_and_oversized_prefix() {
        assert!(ClientMatcher::parse("not-an-ip").is_err());
        assert!(ClientMatcher::parse("1.2.3.4/40").is_err());
        assert!(ClientMatcher::parse("/24").is_err());
    }

    #[test]
    fn lan_keyword_matches_rfc1918_only() {
        let m = ClientMatcher::parse("lan").unwrap();
        assert!(m.matches(ip("192.168.31.42")));
        assert!(m.matches(ip("10.0.0.1")));
        assert!(m.matches(ip("172.20.5.5")));
        assert!(!m.matches(ip("172.32.0.1")));
        assert!(!m.matches(ip("8.8.8.8")));
        assert!(!m.matches(ip("127.0.0.1")));
    }

    #[test]
    fn loopback_keyword_matches_v4_and_v6() {
        let m = ClientMatcher::parse("loopback").unwrap();
        assert!(m.matches(ip("127.0.0.1")));
        assert!(m.matches(ip("127.99.0.1")));
        assert!(m.matches(ip("::1")));
        assert!(!m.matches(ip("192.168.0.1")));
    }

    #[test]
    fn empty_allowlist_lets_everyone_through() {
        assert!(is_client_allowed(&[], ip("8.8.8.8")));
        assert!(is_client_allowed(&[], ip("127.0.0.1")));
    }

    #[test]
    fn allowlist_is_or_of_rules() {
        let rules = vec![
            ClientMatcher::parse("lan").unwrap(),
            ClientMatcher::parse("loopback").unwrap(),
        ];
        assert!(is_client_allowed(&rules, ip("192.168.31.42")));
        assert!(is_client_allowed(&rules, ip("127.0.0.1")));
        assert!(!is_client_allowed(&rules, ip("8.8.8.8")));
    }

    #[test]
    fn loopback_classifier_matches_proxy_helper() {
        assert!(is_listen_loopback_only("127.0.0.1:8888"));
        assert!(is_listen_loopback_only("localhost:8888"));
        assert!(!is_listen_loopback_only("0.0.0.0:8888"));
        assert!(!is_listen_loopback_only("192.168.1.5:8888"));
    }
}
