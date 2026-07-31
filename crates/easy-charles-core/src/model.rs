use serde::{Deserialize, Serialize};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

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
    pub client_addr: String,
    /// Lowercased `type/subtype` (with `;charset=...` etc. stripped), from the response `Content-Type`.
    /// `None` means the response had no Content-Type header.
    pub response_content_type: Option<String>,
    /// Raw byte size of the response body (i.e. `response_body_preview.size`,
    /// preserved even if the preview itself was truncated).
    pub response_body_size: Option<u64>,
    /// Present when the response was produced by an easy-charles Mock rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mock_rule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mock_rule_name: Option<String>,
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
    /// WebSocket messages captured during this connection.
    /// `None` for regular HTTP requests; `Some(vec![])` for a
    /// pending WS connection before any messages arrive.
    pub ws_messages: Option<Vec<WsMessage>>,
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
            client_addr: self.client_addr.clone(),
            response_content_type: parse_content_type(&self.response_headers),
            response_body_size: Some(self.response_body_preview.size as u64),
            mock_rule_id: header_value(&self.response_headers, "x-easy-charles-mock-rule-id")
                .map(ToOwned::to_owned),
            mock_rule_name: header_value(&self.response_headers, "x-easy-charles-mock-rule")
                .map(decode_percent_header),
        }
    }
}

/// Server-side filter applied when listing sessions.
///
/// All fields are optional, combined with AND. String matches are case-insensitive
/// substring; `status_code` is exact; `status_class` matches the whole class (2/3/4/5);
/// `client_ips` empty == no device filter, otherwise OR by IP;
/// `mime_prefixes` empty == no mime filter, otherwise prefix OR match against
/// `SessionSummary::response_content_type`;
/// `since` / `until` are RFC3339 timestamps, compared as absolute instants.
#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    pub host: Option<String>,
    pub method: Option<String>,
    pub status_code: Option<u16>,
    pub status_class: Option<u8>,
    pub path_contains: Option<String>,
    pub client_ips: Vec<String>,
    pub mime_prefixes: Vec<String>,
    pub min_duration_ms: Option<u128>,
    pub min_response_size: Option<u64>,
    pub since: Option<String>,
    pub until: Option<String>,
}

impl SessionFilter {
    pub fn is_empty(&self) -> bool {
        self.host.is_none()
            && self.method.is_none()
            && self.status_code.is_none()
            && self.status_class.is_none()
            && self.path_contains.is_none()
            && self.client_ips.is_empty()
            && self.mime_prefixes.is_empty()
            && self.min_duration_ms.is_none()
            && self.min_response_size.is_none()
            && self.since.is_none()
            && self.until.is_none()
    }

    pub fn matches(&self, session: &Session) -> bool {
        if let Some(ref host) = self.host {
            if !session.host.to_lowercase().contains(&host.to_lowercase()) {
                return false;
            }
        }
        if let Some(ref method) = self.method {
            if !session.method.eq_ignore_ascii_case(method) {
                return false;
            }
        }
        if let Some(status) = self.status_code {
            if session.status_code != Some(status) {
                return false;
            }
        }
        if let Some(class) = self.status_class {
            match session.status_code {
                Some(code) if (code / 100) as u8 == class => {}
                _ => return false,
            }
        }
        if let Some(ref path) = self.path_contains {
            if !session.path.to_lowercase().contains(&path.to_lowercase()) {
                return false;
            }
        }
        if !self.client_ips.is_empty() {
            let session_ip = session
                .client_addr
                .rsplit_once(':')
                .map(|(host, _port)| host)
                .unwrap_or(session.client_addr.as_str());
            if !self.client_ips.iter().any(|ip| ip == session_ip) {
                return false;
            }
        }
        if !self.mime_prefixes.is_empty() {
            let mime = parse_content_type(&session.response_headers);
            let Some(mime) = mime else { return false };
            if !self.mime_prefixes.iter().any(|p| mime.starts_with(p)) {
                return false;
            }
        }
        if let Some(min_dur) = self.min_duration_ms {
            if session.duration_ms.unwrap_or(0) < min_dur {
                return false;
            }
        }
        if let Some(min_size) = self.min_response_size {
            if (session.response_body_preview.size as u64) < min_size {
                return false;
            }
        }
        if let Some(ref since) = self.since {
            if !rfc3339_at_or_after(&session.started_at, since) {
                return false;
            }
        }
        if let Some(ref until) = self.until {
            if !rfc3339_at_or_before(&session.started_at, until) {
                return false;
            }
        }
        true
    }
}

fn rfc3339_at_or_after(value: &str, bound: &str) -> bool {
    match (
        OffsetDateTime::parse(value, &Rfc3339),
        OffsetDateTime::parse(bound, &Rfc3339),
    ) {
        (Ok(value), Ok(bound)) => value >= bound,
        _ => false,
    }
}

fn rfc3339_at_or_before(value: &str, bound: &str) -> bool {
    match (
        OffsetDateTime::parse(value, &Rfc3339),
        OffsetDateTime::parse(bound, &Rfc3339),
    ) {
        (Ok(value), Ok(bound)) => value <= bound,
        _ => false,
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

/// Extract the `type/subtype` form of the response `Content-Type` from a headers list,
/// stripping any `; charset=...` / `; boundary=...` parameters and lowercasing.
/// Returns `None` if no Content-Type header is present.
pub fn parse_content_type(headers: &[Header]) -> Option<String> {
    for h in headers {
        if h.name.eq_ignore_ascii_case("content-type") {
            let raw = h.value.split(';').next().unwrap_or(h.value.as_str());
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            return Some(trimmed.to_ascii_lowercase());
        }
    }
    None
}

fn header_value<'a>(headers: &'a [Header], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case(name))
        .map(|header| header.value.as_str())
}

fn decode_percent_header(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_nibble(bytes[index + 1]), hex_nibble(bytes[index + 2]))
            {
                decoded.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsMessage {
    /// Per-connection auto-incrementing frame number.
    pub id: u64,
    /// RFC3339 timestamp when the frame was captured.
    pub timestamp: String,
    /// Direction of the message.
    pub direction: WsDirection,
    /// WebSocket opcode.
    pub opcode: WsOpcode,
    /// Raw payload size in bytes.
    pub payload_size: u64,
    /// Preview of the payload. Tail-truncated text for text messages,
    /// hex dump for binary.
    #[serde(flatten)]
    pub payload_preview: BodyPreview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WsDirection {
    ClientToServer,
    ServerToClient,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WsOpcode {
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

#[cfg(test)]
mod tests {
    use super::decode_percent_header;

    #[test]
    fn decodes_mock_rule_name_header() {
        assert_eq!(
            decode_percent_header("%E7%94%A8%E6%88%B7%E8%AF%A6%E6%83%85 Mock"),
            "用户详情 Mock"
        );
    }
}
