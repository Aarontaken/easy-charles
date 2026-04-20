use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub started_at: String,
    pub method: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub status_code: Option<u16>,
    pub duration_ms: Option<u128>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Header {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BodyPreview {
    pub size: usize,
    pub truncated: bool,
    pub is_binary: bool,
    pub summary: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub started_at: String,
    pub duration_ms: Option<u128>,
    pub client_addr: String,
    pub scheme: String,
    pub method: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub status_code: Option<u16>,
    pub request_headers: Vec<Header>,
    pub request_body_preview: BodyPreview,
    pub response_headers: Vec<Header>,
    pub response_body_preview: BodyPreview,
    pub error: Option<String>,
}

impl Session {
    pub fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            started_at: self.started_at.clone(),
            method: self.method.clone(),
            scheme: self.scheme.clone(),
            host: self.host.clone(),
            port: self.port,
            path: self.path.clone(),
            status_code: self.status_code,
            duration_ms: self.duration_ms,
            error: self.error.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ProxyStatus {
    Starting,
    Running,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureEvent {
    pub session_id: String,
    pub status: ProxyStatus,
}
