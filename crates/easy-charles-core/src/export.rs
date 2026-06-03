use anyhow::Result;
use serde::Serialize;
use serde_json::json;

use crate::model::Session;

pub fn export_json(sessions: &[Session]) -> Result<String> {
    Ok(serde_json::to_string_pretty(sessions)?)
}

pub fn export_har(sessions: &[Session]) -> Result<String> {
    #[derive(Serialize)]
    struct HarRoot {
        log: HarLog,
    }

    #[derive(Serialize)]
    struct HarLog {
        version: String,
        creator: HarCreator,
        entries: Vec<serde_json::Value>,
    }

    #[derive(Serialize)]
    struct HarCreator {
        name: String,
        version: String,
    }

    let entries = sessions
        .iter()
        .map(|session| {
            json!({
                "startedDateTime": session.started_at,
                "time": session.duration_ms.unwrap_or_default(),
                "request": {
                    "method": session.method,
                    "url": format!("{}://{}:{}{}", session.scheme, session.host, session.port, session.path),
                    "headers": session.request_headers.iter().map(|header| json!({
                        "name": header.name,
                        "value": header.value,
                    })).collect::<Vec<_>>(),
                    "postData": {
                        "mimeType": content_type(&session.request_headers),
                        "text": session.request_body_preview.text,
                    },
                },
                "response": {
                    "status": session.status_code.unwrap_or_default(),
                    "statusText": session.error.clone().unwrap_or_default(),
                    "headers": session.response_headers.iter().map(|header| json!({
                        "name": header.name,
                        "value": header.value,
                    })).collect::<Vec<_>>(),
                    "content": {
                        "size": session.response_body_preview.size,
                        "mimeType": content_type(&session.response_headers),
                        "text": session.response_body_preview.text,
                    },
                },
            })
        })
        .collect();

    Ok(serde_json::to_string_pretty(&HarRoot {
        log: HarLog {
            version: "1.2".to_string(),
            creator: HarCreator {
                name: "easy-charles".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            entries,
        },
    })?)
}

fn content_type(headers: &[crate::model::Header]) -> String {
    headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case("content-type"))
        .map(|header| header.value.clone())
        .unwrap_or_else(|| "application/octet-stream".to_string())
}

#[cfg(test)]
mod tests {
    use crate::model::{BodyPreview, Session};

    use super::*;

    fn sample_session() -> Session {
        Session {
            id: "session-1".to_string(),
            started_at: "2026-04-19T10:00:00Z".to_string(),
            duration_ms: Some(10),
            client_addr: "127.0.0.1:1234".to_string(),
            scheme: "http".to_string(),
            method: "GET".to_string(),
            host: "example.com".to_string(),
            port: 80,
            path: "/hello".to_string(),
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
                size: 5,
                truncated: false,
                is_binary: false,
                summary: "utf-8 text".to_string(),
                text: "hello".to_string(),
            },
            error: None,
            ws_messages: None,
        }
    }

    #[test]
    fn exports_json_array() {
        let output = export_json(&[sample_session()]).unwrap();
        assert!(output.contains("\"session-1\""));
    }

    #[test]
    fn exports_har_document() {
        let output = export_har(&[sample_session()]).unwrap();
        assert!(output.contains("\"log\""));
        assert!(output.contains("\"entries\""));
    }
}
