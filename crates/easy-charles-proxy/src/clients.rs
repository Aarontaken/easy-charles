//! Per-IP onboarding state used by the WebUI's quick-access panel.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientRecord {
    pub ip: String,
    pub first_seen_unix: u64,
    pub last_seen_unix: u64,
    pub request_count: u64,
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
}

impl ClientRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a proxied request from `ip`. Loopback IPs are ignored
    /// because they almost certainly come from the local WebUI itself.
    pub fn record_request(&self, ip: IpAddr) -> Option<RecordOutcome> {
        if ip.is_loopback() {
            return None;
        }
        Some(self.upsert(ip, |rec| {
            rec.request_count += 1;
        }))
    }

    /// Mark that `ip` downloaded the CA certificate.
    pub fn record_cert_download(&self, ip: IpAddr) -> Option<RecordOutcome> {
        if ip.is_loopback() {
            return None;
        }
        Some(self.upsert(ip, |rec| {
            rec.cert_downloaded = true;
        }))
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
        let was_new = entry.request_count == 0 && !entry.cert_downloaded && entry.last_seen_unix == entry.first_seen_unix;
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
    fn snapshot_lists_all_known_clients_sorted_by_ip() {
        let reg = ClientRegistry::new();
        reg.record_request("192.168.31.99".parse().unwrap());
        reg.record_request("192.168.31.10".parse().unwrap());
        let snapshot = reg.snapshot();
        let ips: Vec<_> = snapshot.iter().map(|r| r.ip.as_str()).collect();
        assert_eq!(ips, vec!["192.168.31.10", "192.168.31.99"]);
    }
}
