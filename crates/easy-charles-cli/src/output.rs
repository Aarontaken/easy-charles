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

pub fn render_session_detail(
    session: &Session,
    mode: OutputMode,
) -> Result<String, ClientError> {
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
        }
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
        let parsed: Vec<SessionSummary> =
            serde_json::from_str(&out).expect("valid JSON array");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "abc");
        assert_eq!(parsed[0].host, "api.example.com");
        assert_eq!(parsed[0].port, 443);
    }

    #[test]
    fn empty_session_list_renders_in_both_modes() {
        let empty: Vec<SessionSummary> = vec![];
        assert_eq!(render_sessions(&empty, OutputMode::Json).expect("json"), "[]");
        let table = render_sessions(&empty, OutputMode::Human).expect("human");
        assert!(table.contains("Method"), "table header always present, got: {table}");
    }

    #[test]
    fn render_session_detail_human_includes_method_and_host() {
        let session = make_test_session();
        let out = render_session_detail(&session, OutputMode::Human).expect("human");
        assert!(out.contains("GET"), "got: {out}");
        assert!(out.contains("api.example.com"), "got: {out}");
    }
}
