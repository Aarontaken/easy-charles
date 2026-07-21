use std::fmt::Write;

use comfy_table::{presets::UTF8_FULL, ContentArrangement, Table};
use easy_charles_core::model::{Session, SessionSummary};

use crate::client::ClientError;

#[derive(Clone, Copy, Debug)]
pub enum OutputMode {
    Human,
    Json,
}

pub fn render_sessions(
    sessions: &[SessionSummary],
    mode: OutputMode,
) -> Result<String, ClientError> {
    match mode {
        OutputMode::Json => {
            serde_json::to_string_pretty(sessions).map_err(|e| ClientError::Other(e.into()))
        }
        OutputMode::Human => Ok(render_sessions_table(sessions)),
    }
}

pub fn render_session_detail(session: &Session, mode: OutputMode) -> Result<String, ClientError> {
    match mode {
        OutputMode::Json => {
            serde_json::to_string_pretty(session).map_err(|e| ClientError::Other(e.into()))
        }
        OutputMode::Human => Ok(render_session_human(session)),
    }
}

fn render_sessions_table(sessions: &[SessionSummary]) -> String {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::DynamicFullWidth)
        .set_header(vec![
            "ID", "Method", "Host", "Path", "Status", "Duration", "Error",
        ]);
    for s in sessions {
        table.add_row(vec![
            s.id.clone(),
            s.method.clone(),
            format!("{}:{}", s.host, s.port),
            s.path.clone(),
            s.status_code
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            s.duration_ms
                .map(|v| format!("{v}ms"))
                .unwrap_or_else(|| "-".into()),
            s.error.clone().unwrap_or_else(|| "-".into()),
        ]);
    }
    table.to_string()
}

pub fn render_devices(
    payload: &serde_json::Value,
    mode: OutputMode,
) -> Result<String, ClientError> {
    match mode {
        OutputMode::Json => {
            serde_json::to_string_pretty(payload).map_err(|e| ClientError::Other(e.into()))
        }
        OutputMode::Human => Ok(render_devices_human(payload)),
    }
}

fn render_devices_human(payload: &serde_json::Value) -> String {
    let empty = vec![];
    let devices = payload
        .get("devices")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    if devices.is_empty() {
        return "no devices connected yet".to_string();
    }
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::DynamicFullWidth)
        .set_header(vec![
            "IP",
            "First seen (unix)",
            "Last seen (unix)",
            "Requests",
            "Cert trusted",
        ]);
    for d in devices {
        table.add_row(vec![
            d.get("ip")
                .and_then(|v| v.as_str())
                .unwrap_or("-")
                .to_string(),
            d.get("first_seen_unix")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            d.get("last_seen_unix")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            d.get("request_count")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            if d.get("cert_downloaded")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                "yes".into()
            } else {
                "no".into()
            },
        ]);
    }
    table.to_string()
}

pub fn render_status(payload: &serde_json::Value, mode: OutputMode) -> Result<String, ClientError> {
    match mode {
        OutputMode::Json => {
            serde_json::to_string_pretty(payload).map_err(|e| ClientError::Other(e.into()))
        }
        OutputMode::Human => Ok(render_status_human(payload)),
    }
}

fn render_status_human(payload: &serde_json::Value) -> String {
    let empty_arr = vec![];
    let primary = payload
        .get("primary_address")
        .and_then(|v| v.as_str())
        .unwrap_or("-");
    let cert = payload
        .get("cert_url")
        .and_then(|v| v.as_str())
        .unwrap_or("-");
    let allow = payload
        .get("allowlist")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty_arr)
        .iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect::<Vec<_>>()
        .join(", ");
    let loopback = payload
        .get("loopback_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mock_count = payload
        .get("mock_rule_count")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let allow_label = if allow.is_empty() {
        if loopback {
            "(any local client)".to_string()
        } else {
            "(unrestricted)".to_string()
        }
    } else {
        allow
    };

    format!(
        "primary:    {primary}\ncert:       {cert}\nallowlist:  {allow_label}\nloopback:   {}\nmocks:      {mock_count} enabled",
        if loopback { "yes" } else { "no" },
    )
}

fn render_session_human(s: &Session) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} {}://{}:{}{}",
        s.method, s.scheme, s.host, s.port, s.path
    );
    let _ = writeln!(out, "  id:        {}", s.id);
    let _ = writeln!(out, "  started:   {}", s.started_at);
    if let Some(d) = s.duration_ms {
        let _ = writeln!(out, "  duration:  {d}ms");
    }
    if let Some(code) = s.status_code {
        let _ = writeln!(out, "  status:    {code}");
    }
    let _ = writeln!(out, "  client:    {}", s.client_addr);
    if let Some(err) = &s.error {
        let _ = writeln!(out, "  error:     {err}");
    }
    let _ = writeln!(out, "(use --json for full request/response bodies)");
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use easy_charles_core::model::{BodyPreview, Session, SessionSummary};

    fn fixture() -> Vec<SessionSummary> {
        vec![SessionSummary {
            id: "abc".into(),
            started_at: "2026-04-28T10:00:00Z".into(),
            method: "GET".into(),
            scheme: "https".into(),
            host: "api.example.com".into(),
            port: 443,
            path: "/v1/ping".into(),
            status_code: Some(200),
            duration_ms: Some(42),
            error: None,
                        client_addr: "127.0.0.1:54321".into(),
            response_content_type: None,
            response_body_size: None,
            mock_rule_id: None,
            mock_rule_name: None,
        }]
    }

    fn empty_body() -> BodyPreview {
        BodyPreview {
            size: 0,
            truncated: false,
            is_binary: false,
            summary: String::new(),
            text: String::new(),
        }
    }

    fn make_test_session() -> Session {
        Session {
            id: "abc".into(),
            started_at: "2026-04-28T10:00:00Z".into(),
            duration_ms: Some(42),
            client_addr: "127.0.0.1:54321".into(),
            scheme: "https".into(),
            method: "GET".into(),
            host: "api.example.com".into(),
            port: 443,
            path: "/v1/ping".into(),
            status_code: Some(200),
            request_headers: Vec::new(),
            request_body_preview: empty_body(),
            response_headers: Vec::new(),
            response_body_preview: empty_body(),
            error: None,
            ws_messages: None,        }
    }

    #[test]
    fn json_mode_emits_array() {
        let out = render_sessions(&fixture(), OutputMode::Json).expect("json");
        assert!(out.starts_with("["));
        assert!(out.contains("\"id\": \"abc\""));
    }

    #[test]
    fn human_mode_emits_table_header() {
        let out = render_sessions(&fixture(), OutputMode::Human).expect("human");
        assert!(out.contains("Method"));
        assert!(out.contains("api.example.com:443"));
    }

    #[test]
    fn json_mode_round_trips_through_serde() {
        let out = render_sessions(&fixture(), OutputMode::Json).expect("ok");
        let parsed: Vec<SessionSummary> = serde_json::from_str(&out).expect("valid JSON array");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "abc");
        assert_eq!(parsed[0].host, "api.example.com");
        assert_eq!(parsed[0].port, 443);
    }

    #[test]
    fn empty_session_list_renders_in_both_modes() {
        let empty: Vec<SessionSummary> = vec![];
        assert_eq!(
            render_sessions(&empty, OutputMode::Json).expect("json"),
            "[]"
        );
        let table = render_sessions(&empty, OutputMode::Human).expect("human");
        assert!(
            table.contains("Method"),
            "table header always present, got: {table}"
        );
    }

    #[test]
    fn render_session_detail_human_includes_method_and_host() {
        let session = make_test_session();
        let out = render_session_detail(&session, OutputMode::Human).expect("human");
        assert!(out.contains("GET"), "got: {out}");
        assert!(out.contains("api.example.com"), "got: {out}");
    }

    #[test]
    fn devices_human_lists_ip_and_cert_state() {
        let payload = serde_json::json!({
            "devices": [{
                "ip": "192.168.31.42",
                "first_seen_unix": 1, "last_seen_unix": 2,
                "request_count": 7, "cert_downloaded": true,
            }]
        });
        let out = render_devices(&payload, OutputMode::Human).expect("ok");
        assert!(out.contains("192.168.31.42"), "got: {out}");
        assert!(out.contains("yes"), "got: {out}");
    }

    #[test]
    fn devices_human_handles_empty() {
        let out =
            render_devices(&serde_json::json!({"devices": []}), OutputMode::Human).expect("ok");
        assert_eq!(out, "no devices connected yet");
    }

    #[test]
    fn devices_human_lists_multiple_rows() {
        let payload = serde_json::json!({"devices": [
            {"ip": "10.0.0.1", "first_seen_unix": 1, "last_seen_unix": 2, "request_count": 1, "cert_downloaded": true},
            {"ip": "10.0.0.2", "first_seen_unix": 3, "last_seen_unix": 4, "request_count": 2, "cert_downloaded": false},
        ]});
        let out = render_devices(&payload, OutputMode::Human).expect("ok");
        assert!(out.contains("10.0.0.1"), "got: {out}");
        assert!(out.contains("10.0.0.2"), "got: {out}");
    }

    #[test]
    fn devices_human_renders_bracketed_ipv6() {
        let payload = serde_json::json!({"devices": [{
            "ip": "[::1]",
            "first_seen_unix": 1, "last_seen_unix": 2,
            "request_count": 3, "cert_downloaded": false
        }]});
        let out = render_devices(&payload, OutputMode::Human).expect("ok");
        assert!(out.contains("[::1]"), "got: {out}");
    }

    #[test]
    fn devices_human_defaults_when_optional_fields_missing() {
        let payload = serde_json::json!({"devices": [{"ip": "1.2.3.4"}]});
        let out = render_devices(&payload, OutputMode::Human).expect("ok");
        assert!(out.contains("1.2.3.4"), "got: {out}");
        assert!(out.contains("no"), "got: {out}");
        assert!(
            out.contains(" - "),
            "expected dash fallback for missing fields, got: {out}"
        );
    }

    #[test]
    fn status_human_renders_primary_and_cert() {
        let p = serde_json::json!({
            "primary_address": "10.0.0.5:8888",
            "cert_url": "http://10.0.0.5:8888/cert",
            "allowlist": ["lan"],
            "loopback_only": false,
        });
        let s = render_status(&p, OutputMode::Human).expect("ok");
        assert!(s.contains("10.0.0.5:8888"), "got: {s}");
        assert!(s.contains("/cert"), "got: {s}");
        assert!(s.contains("lan"), "got: {s}");
        assert!(s.contains("loopback:   no"), "got: {s}");
    }

    #[test]
    fn status_human_handles_empty_allowlist() {
        let p = serde_json::json!({
            "primary_address": "127.0.0.1:8888",
            "cert_url": "http://127.0.0.1:8888/cert",
            "allowlist": [],
            "loopback_only": true,
        });
        let s = render_status(&p, OutputMode::Human).expect("ok");
        assert!(s.contains("(any local client)"), "got: {s}");
        assert!(s.contains("loopback:   yes"), "got: {s}");
    }

    #[test]
    fn status_human_empty_allowlist_non_loopback_marked_unrestricted() {
        let p = serde_json::json!({
            "primary_address": "10.0.0.5:8888",
            "cert_url": "http://10.0.0.5:8888/cert",
            "allowlist": [],
            "loopback_only": false,
        });
        let s = render_status(&p, OutputMode::Human).expect("ok");
        assert!(s.contains("(unrestricted)"), "got: {s}");
        assert!(s.contains("loopback:   no"), "got: {s}");
    }
}
