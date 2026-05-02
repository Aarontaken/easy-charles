//! Per-IP onboarding state used by the WebUI's quick-access panel.

#![allow(dead_code)]

use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct ClientRecord {
    pub ip: String,
    pub first_seen_unix: u64,
    pub last_seen_unix: u64,
    pub request_count: u64,
    /// True once we have positive evidence the device trusts our CA.
    /// Set when either the device fetched `/cert` directly, or a
    /// CONNECT TLS handshake from the device succeeded against a leaf
    /// cert we minted (which proves the CA is installed and trusted,
    /// regardless of how the file got onto the device). The field name
    /// is kept as `cert_downloaded` for JSON-snapshot backwards
    /// compatibility; semantically read it as "cert trusted".
    pub cert_downloaded: bool,
}

/// Outcome of registering a request.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordOutcome {
    pub is_new: bool,
    pub record: ClientRecord,
}

#[derive(Default)]
pub struct ClientRegistry {
    inner: Mutex<BTreeMap<IpAddr, ClientRecord>>,
    /// Non-loopback IPs that belong to the host running easy-charles.
    /// Filtered out so the operator's own Mac doesn't show up as a
    /// "ghost device" when they click links in the WebUI.
    local_ips: HashSet<IpAddr>,
}

impl ClientRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a registry that ignores `local_ips` in addition to
    /// loopback. Pass the host's own LAN addresses here.
    pub fn with_local_ips(local_ips: HashSet<IpAddr>) -> Self {
        Self {
            inner: Mutex::new(BTreeMap::new()),
            local_ips,
        }
    }

    fn is_self(&self, ip: IpAddr) -> bool {
        ip.is_loopback() || self.local_ips.contains(&ip)
    }

    /// Record a proxied request from `ip`. Loopback and host-owned IPs
    /// are ignored because they come from the local WebUI / the
    /// operator's own Mac, not from the device under inspection.
    pub fn record_request(&self, ip: IpAddr) -> Option<RecordOutcome> {
        if self.is_self(ip) {
            return None;
        }
        Some(self.upsert(ip, |rec| {
            rec.request_count += 1;
        }))
    }

    /// Mark that `ip` downloaded the CA certificate via the WebUI.
    pub fn record_cert_download(&self, ip: IpAddr) -> Option<RecordOutcome> {
        if self.is_self(ip) {
            return None;
        }
        Some(self.upsert(ip, |rec| {
            rec.cert_downloaded = true;
        }))
    }

    /// Mark that `ip` successfully completed a MITM TLS handshake
    /// (which proves it trusts our CA, even if the file was sideloaded
    /// instead of downloaded from `/cert`). Returns `Some(outcome)`
    /// only when the trust flag actually flipped, so callers can log
    /// the event once instead of on every HTTPS request.
    pub fn record_cert_trusted(&self, ip: IpAddr) -> Option<RecordOutcome> {
        if self.is_self(ip) {
            return None;
        }
        let mut flipped = false;
        let outcome = self.upsert(ip, |rec| {
            if !rec.cert_downloaded {
                rec.cert_downloaded = true;
                flipped = true;
            }
        });
        if flipped {
            Some(outcome)
        } else {
            None
        }
    }

    pub fn snapshot(&self) -> Vec<ClientRecord> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.values().cloned().collect()
    }

    fn upsert(&self, ip: IpAddr, mut update: impl FnMut(&mut ClientRecord)) -> RecordOutcome {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let entry = guard.entry(ip).or_insert_with(|| ClientRecord {
            ip: ip.to_string(),
            first_seen_unix: now,
            last_seen_unix: now,
            request_count: 0,
            cert_downloaded: false,
        });
        let was_new = entry.request_count == 0
            && !entry.cert_downloaded
            && entry.last_seen_unix == entry.first_seen_unix;
        entry.last_seen_unix = now;
        update(entry);
        let is_new = was_new && entry.first_seen_unix == now;
        RecordOutcome {
            is_new,
            record: entry.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_loopback() {
        let reg = ClientRegistry::new();
        assert!(reg.record_request("127.0.0.1".parse().unwrap()).is_none());
        assert!(reg.record_request("::1".parse().unwrap()).is_none());
        assert!(reg.snapshot().is_empty());
    }

    #[test]
    fn first_request_is_new_then_subsequent_are_not() {
        let reg = ClientRegistry::new();
        let ip: IpAddr = "192.168.31.55".parse().unwrap();
        let first = reg.record_request(ip).expect("non-loopback recorded");
        assert!(first.is_new);
        assert_eq!(first.record.request_count, 1);
        let second = reg.record_request(ip).expect("non-loopback recorded");
        assert!(!second.is_new);
        assert_eq!(second.record.request_count, 2);
    }

    #[test]
    fn cert_download_is_tracked_separately() {
        let reg = ClientRegistry::new();
        let ip: IpAddr = "192.168.31.55".parse().unwrap();
        reg.record_request(ip);
        let outcome = reg.record_cert_download(ip).expect("recorded");
        assert!(outcome.record.cert_downloaded);
        assert_eq!(outcome.record.request_count, 1);
    }

    #[test]
    fn ignores_host_owned_lan_ips() {
        let mut local = HashSet::new();
        let host_ip: IpAddr = "192.168.31.86".parse().unwrap();
        local.insert(host_ip);
        let reg = ClientRegistry::with_local_ips(local);
        assert!(reg.record_request(host_ip).is_none());
        assert!(reg.record_cert_download(host_ip).is_none());
        assert!(reg.record_cert_trusted(host_ip).is_none());
        assert!(reg.snapshot().is_empty());

        let phone: IpAddr = "192.168.31.206".parse().unwrap();
        assert!(reg.record_request(phone).is_some());
        assert_eq!(reg.snapshot().len(), 1);
    }

    #[test]
    fn record_cert_trusted_only_returns_outcome_on_first_flip() {
        let reg = ClientRegistry::new();
        let ip: IpAddr = "192.168.31.206".parse().unwrap();
        reg.record_request(ip);
        let first = reg.record_cert_trusted(ip).expect("flips on first trust");
        assert!(first.record.cert_downloaded);
        assert!(reg.record_cert_trusted(ip).is_none());
    }

    #[test]
    fn record_cert_trusted_no_op_when_already_downloaded() {
        let reg = ClientRegistry::new();
        let ip: IpAddr = "192.168.31.206".parse().unwrap();
        reg.record_cert_download(ip);
        assert!(reg.record_cert_trusted(ip).is_none());
        assert!(reg.snapshot()[0].cert_downloaded);
    }

    #[test]
    fn snapshot_lists_all_known_clients_sorted_by_ip() {
        let reg = ClientRegistry::new();
        reg.record_request("192.168.31.99".parse().unwrap());
        reg.record_request("192.168.31.10".parse().unwrap());
        let snapshot = reg.snapshot();
        let ips: Vec<_> = snapshot.iter().map(|r| r.ip.as_str()).collect();
        assert_eq!(ips, vec!["192.168.31.10", "192.168.31.99"]);
    }
}
