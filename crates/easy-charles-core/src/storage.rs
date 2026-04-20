use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::RwLock;

use crate::model::{Session, SessionSummary};

pub trait SessionStore: Send + Sync {
    fn list(&self) -> Vec<SessionSummary>;
    fn get(&self, id: &str) -> Option<Session>;
    fn all(&self) -> Vec<Session>;
    fn insert(&self, session: Session);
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
        let state = self.inner.read().expect("session store poisoned");
        state
            .order
            .iter()
            .rev()
            .filter_map(|id| state.sessions.get(id).map(Session::summary))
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
}

#[cfg(test)]
mod tests {
    use crate::model::{BodyPreview, Session};

    use super::*;

    fn session(id: &str) -> Session {
        Session {
            id: id.to_string(),
            started_at: "2026-04-19T10:00:00Z".to_string(),
            duration_ms: Some(12),
            client_addr: "127.0.0.1:1234".to_string(),
            scheme: "http".to_string(),
            method: "GET".to_string(),
            host: "example.com".to_string(),
            port: 80,
            path: "/".to_string(),
            status_code: Some(200),
            request_headers: vec![],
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
}
