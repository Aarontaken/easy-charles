//! Forwards a captured request to its real upstream and records the
//! request/response pair as a [`Session`].

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use easy_charles_core::model::{BodyPreview, Session};
use easy_charles_core::storage::SessionStore;
use http::header::HOST;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use uuid::Uuid;

use crate::runtime::ProxyRuntime;
use crate::time::rfc3339_now;
use crate::util::{
    build_upstream_uri, headers_to_vec, host_and_port, host_header, parse_host_port,
    preview_body, upstream_path,
};
use crate::web;
use crate::ProxyBody;

/// Flatten an error chain into a single human-readable string.
///
/// `hyper` (and friends) commonly wrap the real cause two or three layers
/// deep. Without walking `source()` the user only sees generic messages
/// like `"client error (SendRequest)"` with no hint whether the upstream
/// refused the connection, closed early, or timed out.
fn describe_error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(error.to_string());
    let mut source = error.source();
    while let Some(cause) = source {
        let message = cause.to_string();
        if parts.last().map(String::as_str) != Some(message.as_str()) {
            parts.push(message);
        }
        source = cause.source();
    }
    parts.join(" | ")
}

pub(crate) async fn forward_request<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    request: Request<Incoming>,
    client_addr: SocketAddr,
    default_scheme: String,
    forced_host: Option<String>,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    if !runtime.is_forward_allowed(client_addr.ip()) {
        if runtime.note_denied_client(client_addr.ip()) {
            let target = request
                .uri()
                .host()
                .map(ToString::to_string)
                .unwrap_or_else(|| "?".to_string());
            eprintln!(
                "rejected client {} ({} {target}) — not in --allow-client list",
                client_addr.ip(),
                request.method()
            );
        }
        return web::response(
            StatusCode::FORBIDDEN,
            "text/plain; charset=utf-8",
            "easy-charles: this client IP is not in --allow-client".to_string(),
        );
    }

    if let Some(outcome) = runtime.record_request_from(client_addr.ip()) {
        if outcome.is_new {
            eprintln!(
                "client connected: {} (first request)",
                outcome.record.ip
            );
        }
    }

    let started_at = Instant::now();
    let request_id = Uuid::new_v4().to_string();

    let (parts, body) = request.into_parts();
    let request_bytes = body.collect().await?.to_bytes();

    let scheme = parts
        .uri
        .scheme_str()
        .map(ToString::to_string)
        .unwrap_or(default_scheme);
    let host_and_port_str = forced_host
        .unwrap_or_else(|| host_and_port(&parts.uri, &parts.headers).unwrap_or_default());
    let (host, port) = parse_host_port(&host_and_port_str, &scheme);
    let path = upstream_path(&parts.uri);
    let upstream_uri = build_upstream_uri(&scheme, &host, port, &path)?;

    let request_headers = headers_to_vec(&parts.headers);
    let request_body_preview = preview_body(&request_bytes, runtime.config.max_body_bytes);

    let mut builder = Request::builder()
        .method(parts.method.clone())
        .uri(upstream_uri)
        .version(parts.version);
    for (name, value) in &parts.headers {
        if name != HOST {
            builder = builder.header(name, value);
        }
    }
    builder = builder.header(HOST, host_header(&host, port, &scheme));
    let upstream_request = builder.body(Full::new(request_bytes.clone()))?;

    let response_result = runtime.client.request(upstream_request).await;

    match response_result {
        Ok(response) => {
            let status = response.status();
            let response_headers = headers_to_vec(response.headers());
            let response_bytes = response.into_body().collect().await?.to_bytes();
            let response_body_preview =
                preview_body(&response_bytes, runtime.config.max_body_bytes);

            runtime.store.insert(Session {
                id: request_id,
                started_at: rfc3339_now(),
                duration_ms: Some(started_at.elapsed().as_millis()),
                client_addr: client_addr.to_string(),
                scheme,
                method: parts.method.as_str().to_string(),
                host,
                port,
                path,
                status_code: Some(status.as_u16()),
                request_headers,
                request_body_preview,
                response_headers: response_headers.clone(),
                response_body_preview,
                error: None,
            });

            let mut builder = Response::builder().status(status);
            for header in response_headers {
                builder = builder.header(header.name, header.value);
            }
            Ok(builder.body(Full::new(response_bytes))?)
        }
        Err(error) => {
            let description = describe_error_chain(&error);
            runtime.store.insert(Session {
                id: request_id,
                started_at: rfc3339_now(),
                duration_ms: Some(started_at.elapsed().as_millis()),
                client_addr: client_addr.to_string(),
                scheme,
                method: parts.method.as_str().to_string(),
                host,
                port,
                path,
                status_code: None,
                request_headers,
                request_body_preview,
                response_headers: vec![],
                response_body_preview: BodyPreview {
                    size: 0,
                    truncated: false,
                    is_binary: false,
                    summary: "empty".to_string(),
                    text: String::new(),
                },
                error: Some(description.clone()),
            });

            web::response(
                StatusCode::BAD_GATEWAY,
                "text/plain; charset=utf-8",
                format!("proxy error: {description}"),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::describe_error_chain;
    use std::io;

    #[test]
    fn flattens_single_error() {
        let err = io::Error::new(io::ErrorKind::ConnectionRefused, "nope");
        assert_eq!(describe_error_chain(&err), "nope");
    }

    #[test]
    fn walks_source_chain() {
        #[derive(Debug)]
        struct Outer(io::Error);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "client error (SendRequest)")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        let inner = io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "connection closed before message completed",
        );
        let outer = Outer(inner);
        assert_eq!(
            describe_error_chain(&outer),
            "client error (SendRequest) | connection closed before message completed"
        );
    }
}
