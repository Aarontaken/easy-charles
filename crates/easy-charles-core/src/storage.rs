use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::RwLock;

use crate::model::{Session, SessionFilter, SessionSummary};

pub trait SessionStore: Send + Sync {
    fn list(&self) -> Vec<SessionSummary>;
    fn list_filtered(&self, filter: &SessionFilter) -> Vec<SessionSummary>;
    fn get(&self, id: &str) -> Option<Session>;
    fn all(&self) -> Vec<Session>;
    fn insert(&self, session: Session);
    /// Drop every stored session. Returns the number of sessions
    /// removed (0 if the store was already empty). Implementations
    /// must keep any non-session metadata (e.g. configuration) intact.
    fn clear(&self) -> usize;
    /// Drop every session except the IDs explicitly retained. Returns the
    /// number of removed sessions.
    fn clear_except(&self, keep_ids: &HashSet<String>) -> usize;
}

#[derive(Clone)]
pub struct MemorySessionStore {
    inner: Arc<RwLock<MemorySessionState>>,
    max_sessions: usize,
}

struct MemorySessionState {
    order: VecDeque<String>,
    sessions: HashMap<String, Session>,
}

impl MemorySessionStore {
    pub fn new(max_sessions: usize) -> Self {
        Self {
            inner: Arc::new(RwLock::new(MemorySessionState {
                order: VecDeque::new(),
                sessions: HashMap::new(),
            })),
            max_sessions,
        }
    }
}

impl SessionStore for MemorySessionStore {
    fn list(&self) -> Vec<SessionSummary> {
        self.list_filtered(&SessionFilter::default())
    }

    fn list_filtered(&self, filter: &SessionFilter) -> Vec<SessionSummary> {
        let state = self.inner.read().expect("session store poisoned");
        state
            .order
            .iter()
            .rev()
            .filter_map(|id| state.sessions.get(id))
            .filter(|session| filter.is_empty() || filter.matches(session))
            .map(Session::summary)
            .collect()
    }

    fn get(&self, id: &str) -> Option<Session> {
        let state = self.inner.read().expect("session store poisoned");
        state.sessions.get(id).cloned()
    }

    fn all(&self) -> Vec<Session> {
        let state = self.inner.read().expect("session store poisoned");
        state
            .order
            .iter()
            .filter_map(|id| state.sessions.get(id).cloned())
            .collect()
    }

    fn insert(&self, session: Session) {
        let mut state = self.inner.write().expect("session store poisoned");

        if !state.sessions.contains_key(&session.id) {
            state.order.push_back(session.id.clone());
        }
        state.sessions.insert(session.id.clone(), session);

        while state.order.len() > self.max_sessions {
            if let Some(oldest) = state.order.pop_front() {
                state.sessions.remove(&oldest);
            }
        }
    }

    fn clear(&self) -> usize {
        self.clear_except(&HashSet::new())
    }

    fn clear_except(&self, keep_ids: &HashSet<String>) -> usize {
        let mut state = self.inner.write().expect("session store poisoned");
        let before = state.order.len();
        state.order.retain(|id| keep_ids.contains(id));
        state.sessions.retain(|id, _| keep_ids.contains(id));
        before.saturating_sub(state.order.len())
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{BodyPreview, Session};

    use super::*;

    fn session(id: &str) -> Session {
        session_with(id, "GET", "example.com", "/", Some(200))
    }

    fn session_with(
        id: &str,
        method: &str,
        host: &str,
        path: &str,
        status: Option<u16>,
    ) -> Session {
        Session {
            id: id.to_string(),
            started_at: "2026-04-19T10:00:00Z".to_string(),
            duration_ms: Some(12),
            client_addr: "127.0.0.1:1234".to_string(),
            scheme: "http".to_string(),
            method: method.to_string(),
            host: host.to_string(),
            port: 80,
            path: path.to_string(),
            status_code: status,
            request_headers: vec![],
            ws_messages: None,
            request_body_preview: BodyPreview {
                size: 0,
                truncated: false,
                is_binary: false,
                summary: "empty".to_string(),
                text: String::new(),
            },
            response_headers: vec![],
            response_body_preview: BodyPreview {
                size: 0,
                truncated: false,
                is_binary: false,
                summary: "empty".to_string(),
                text: String::new(),
            },
            error: None,
        }
    }

    #[test]
    fn keeps_latest_sessions_only() {
        let store = MemorySessionStore::new(2);
        store.insert(session("1"));
        store.insert(session("2"));
        store.insert(session("3"));

        let ids: Vec<String> = store.list().into_iter().map(|session| session.id).collect();
        assert_eq!(ids, vec!["3".to_string(), "2".to_string()]);
        assert!(store.get("1").is_none());
    }

    #[test]
    fn list_filtered_applies_host_method_status() {
        let store = MemorySessionStore::new(10);
        store.insert(session_with(
            "1",
            "GET",
            "api.example.com",
            "/users",
            Some(200),
        ));
        store.insert(session_with(
            "2",
            "POST",
            "api.example.com",
            "/login",
            Some(401),
        ));
        store.insert(session_with(
            "3",
            "GET",
            "cdn.example.com",
            "/file.png",
            Some(200),
        ));

        let by_host = store.list_filtered(&SessionFilter {
            host: Some("api".to_string()),
            ..Default::default()
        });
        assert_eq!(by_host.len(), 2);

        let by_method = store.list_filtered(&SessionFilter {
            method: Some("post".to_string()),
            ..Default::default()
        });
        assert_eq!(by_method.len(), 1);
        assert_eq!(by_method[0].id, "2");

        let by_status = store.list_filtered(&SessionFilter {
            status_code: Some(401),
            ..Default::default()
        });
        assert_eq!(by_status.len(), 1);
        assert_eq!(by_status[0].id, "2");

        let combined = store.list_filtered(&SessionFilter {
            host: Some("example".to_string()),
            method: Some("get".to_string()),
            status_code: Some(200),
            path_contains: None,
            client_ips: vec![],
            ..Default::default()
        });
        assert_eq!(combined.len(), 2);
    }

    #[test]
    fn summary_carries_client_addr() {
        let store = MemorySessionStore::new(10);
        let mut session = session_with("1", "GET", "api.example.com", "/users", Some(200));
        session.client_addr = "192.168.31.55:51328".to_string();
        store.insert(session);

        let summaries = store.list();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].client_addr, "192.168.31.55:51328");
    }

    #[test]
    fn summary_carries_response_content_type_lowered_and_stripped() {
        use crate::model::Header;
        let store = MemorySessionStore::new(10);
        let mut session = session_with("1", "GET", "api.example.com", "/users", Some(200));
        session.response_headers = vec![Header {
            name: "Content-Type".to_string(),
            value: "Application/JSON; charset=UTF-8".to_string(),
        }];
        session.response_body_preview.size = 1234;
        store.insert(session);

        let summaries = store.list();
        assert_eq!(summaries.len(), 1);
        assert_eq!(
            summaries[0].response_content_type.as_deref(),
            Some("application/json"),
            "should be lowercased and have ;charset= stripped"
        );
        assert_eq!(summaries[0].response_body_size, Some(1234));
    }

    #[test]
    fn summary_response_content_type_is_none_when_header_missing() {
        let store = MemorySessionStore::new(10);
        let session = session_with("2", "GET", "h", "/", Some(204));
        store.insert(session);
        let summaries = store.list();
        assert!(summaries[0].response_content_type.is_none());
        assert_eq!(summaries[0].response_body_size, Some(0));
    }

    #[test]
    fn list_filtered_applies_client_ips() {
        let store = MemorySessionStore::new(10);
        let mut s1 = session_with("1", "GET", "api.example.com", "/a", Some(200));
        s1.client_addr = "192.168.31.55:51328".to_string();
        let mut s2 = session_with("2", "GET", "api.example.com", "/b", Some(200));
        s2.client_addr = "192.168.31.42:51400".to_string();
        let mut s3 = session_with("3", "GET", "api.example.com", "/c", Some(200));
        s3.client_addr = "192.168.31.99:51500".to_string();
        store.insert(s1);
        store.insert(s2);
        store.insert(s3);

        let two = store.list_filtered(&SessionFilter {
            client_ips: vec!["192.168.31.55".to_string(), "192.168.31.99".to_string()],
            ..Default::default()
        });
        let ids: Vec<_> = two.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["3", "1"]);

        let empty_filter_returns_all = store.list_filtered(&SessionFilter::default());
        assert_eq!(empty_filter_returns_all.len(), 3);
    }

    #[test]
    fn clear_drops_all_sessions_and_returns_count() {
        let store = MemorySessionStore::new(10);
        store.insert(session("1"));
        store.insert(session("2"));
        store.insert(session("3"));

        let cleared = store.clear();
        assert_eq!(cleared, 3);
        assert!(store.list().is_empty());
        assert!(store.get("1").is_none());

        assert_eq!(store.clear(), 0);
    }

    #[test]
    fn clear_except_retains_marked_sessions() {
        let store = MemorySessionStore::new(10);
        store.insert(session("1"));
        store.insert(session("2"));
        store.insert(session("3"));

        let keep = HashSet::from(["2".to_string()]);
        assert_eq!(store.clear_except(&keep), 2);
        assert_eq!(store.list().len(), 1);
        assert!(store.get("2").is_some());
        assert!(store.get("1").is_none());
        assert!(store.get("3").is_none());
    }

    fn session_with_mime_dur_size(
        id: &str,
        mime: Option<&str>,
        duration_ms: Option<u128>,
        body_size: usize,
        started_at: &str,
    ) -> Session {
        use crate::model::Header;
        let mut s = session_with(id, "GET", "api.example.com", "/x", Some(200));
        s.duration_ms = duration_ms;
        s.response_body_preview.size = body_size;
        if let Some(m) = mime {
            s.response_headers = vec![Header {
                name: "Content-Type".to_string(),
                value: m.to_string(),
            }];
        }
        s.started_at = started_at.to_string();
        s
    }

    #[test]
    fn list_filtered_applies_mime_prefixes() {
        let store = MemorySessionStore::new(10);
        store.insert(session_with_mime_dur_size(
            "1",
            Some("application/json"),
            Some(10),
            100,
            "2026-04-30T10:00:00Z",
        ));
        store.insert(session_with_mime_dur_size(
            "2",
            Some("image/png"),
            Some(20),
            200,
            "2026-04-30T10:00:01Z",
        ));
        store.insert(session_with_mime_dur_size(
            "3",
            Some("text/html"),
            Some(30),
            300,
            "2026-04-30T10:00:02Z",
        ));

        let json_only = store.list_filtered(&SessionFilter {
            mime_prefixes: vec!["application/json".to_string()],
            ..Default::default()
        });
        assert_eq!(json_only.len(), 1);
        assert_eq!(json_only[0].id, "1");

        let img_or_html = store.list_filtered(&SessionFilter {
            mime_prefixes: vec!["image/".to_string(), "text/html".to_string()],
            ..Default::default()
        });
        let ids: Vec<_> = img_or_html.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["3", "2"]);
    }

    #[test]
    fn list_filtered_applies_min_duration_and_size() {
        let store = MemorySessionStore::new(10);
        store.insert(session_with_mime_dur_size(
            "1",
            None,
            Some(50),
            100,
            "2026-04-30T10:00:00Z",
        ));
        store.insert(session_with_mime_dur_size(
            "2",
            None,
            Some(500),
            1000,
            "2026-04-30T10:00:01Z",
        ));
        store.insert(session_with_mime_dur_size(
            "3",
            None,
            Some(900),
            100000,
            "2026-04-30T10:00:02Z",
        ));

        let slow = store.list_filtered(&SessionFilter {
            min_duration_ms: Some(500),
            ..Default::default()
        });
        let ids: Vec<_> = slow.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["3", "2"]);

        let big = store.list_filtered(&SessionFilter {
            min_response_size: Some(10_000),
            ..Default::default()
        });
        assert_eq!(big.len(), 1);
        assert_eq!(big[0].id, "3");
    }

    #[test]
    fn list_filtered_applies_since_until() {
        let store = MemorySessionStore::new(10);
        store.insert(session_with_mime_dur_size(
            "1",
            None,
            Some(10),
            0,
            "2026-04-30T10:00:00Z",
        ));
        store.insert(session_with_mime_dur_size(
            "2",
            None,
            Some(10),
            0,
            "2026-04-30T10:05:00Z",
        ));
        store.insert(session_with_mime_dur_size(
            "3",
            None,
            Some(10),
            0,
            "2026-04-30T10:10:00Z",
        ));

        let mid = store.list_filtered(&SessionFilter {
            since: Some("2026-04-30T10:03:00Z".to_string()),
            until: Some("2026-04-30T10:08:00Z".to_string()),
            ..Default::default()
        });
        assert_eq!(mid.len(), 1);
        assert_eq!(mid[0].id, "2");
    }

    #[test]
    fn list_filtered_compares_rfc3339_instants_across_offsets() {
        let store = MemorySessionStore::new(10);
        let mut at_boundary = session("boundary");
        at_boundary.started_at = "2026-07-31T02:00:00Z".into();
        store.insert(at_boundary);

        let filter = SessionFilter {
            since: Some("2026-07-31T10:00:00+08:00".into()),
            until: Some("2026-07-31T10:00:00+08:00".into()),
            ..SessionFilter::default()
        };
        assert_eq!(store.list_filtered(&filter).len(), 1);
    }

    #[test]
    fn list_filtered_applies_status_class() {
        let store = MemorySessionStore::new(10);
        store.insert(session_with("1", "GET", "h", "/", Some(200)));
        store.insert(session_with("2", "GET", "h", "/", Some(404)));
        store.insert(session_with("3", "GET", "h", "/", Some(503)));

        let server_err = store.list_filtered(&SessionFilter {
            status_class: Some(5),
            ..Default::default()
        });
        let ids: Vec<_> = server_err.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["3"]);

        let client_err = store.list_filtered(&SessionFilter {
            status_class: Some(4),
            ..Default::default()
        });
        let ids: Vec<_> = client_err.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["2"]);
    }
}
