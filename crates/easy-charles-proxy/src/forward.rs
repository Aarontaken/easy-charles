//! Forwards a captured request to its real upstream and records the
//! request/response pair as a [`Session`].

use std::io::Read as _;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use easy_charles_core::model::{BodyPreview, Session};
use easy_charles_core::storage::SessionStore;
use http::header::HOST;
use http::{Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::runtime::ProxyRuntime;
use crate::time::rfc3339_now;
use crate::util::{
    build_upstream_uri, headers_to_vec, host_and_port, host_header, parse_host_port, preview_body,
    upstream_path,
};
use crate::web;
use crate::ProxyBody;

/// How long to wait for the upstream to send back the first response byte.
const UPSTREAM_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long to wait for the upstream to finish streaming the response body
/// after the headers have arrived.
const UPSTREAM_BODY_TIMEOUT: Duration = Duration::from_secs(30);

/// Decompress `data` according to the `Content-Encoding` value.
///
/// Supports `gzip`, `x-gzip`, and `deflate`. Any other encoding (including
/// `br` / `zstd`) is returned as-is; the caller falls back to the raw bytes.
fn decompress_body(data: &[u8], encoding: Option<&str>) -> std::io::Result<bytes::Bytes> {
    match encoding {
        Some(enc) if enc == "gzip" || enc == "x-gzip" => {
            let mut decoder = flate2::read::GzDecoder::new(data);
            let mut out = Vec::new();
            decoder.read_to_end(&mut out)?;
            Ok(bytes::Bytes::from(out))
        }
        Some("deflate") => {
            let mut decoder = flate2::read::DeflateDecoder::new(data);
            let mut out = Vec::new();
            decoder.read_to_end(&mut out)?;
            Ok(bytes::Bytes::from(out))
        }
        _ => Ok(bytes::Bytes::copy_from_slice(data)),
    }
}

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

/// Metadata collected from the request before the upstream round-trip.
struct RequestMeta {
    id: String,
    /// Wall-clock time the request arrived, captured once and reused by
    /// both the pending insert and the final update so `started_at` is
    /// always the moment the request reached the proxy, not when it was
    /// recorded.
    started_at_str: String,
    /// Monotonic clock for measuring `duration_ms`.
    started_at: Instant,
    client_addr: SocketAddr,
    scheme: String,
    method: String,
    host: String,
    port: u16,
    path: String,
    request_headers: Vec<easy_charles_core::model::Header>,
    request_body_preview: BodyPreview,
}

/// Perform the upstream HTTP round-trip, update the session, and send the
/// response back through `tx`.
///
/// This function runs inside a `tokio::spawn`-ed task so it is **not**
/// cancelled when the client (phone) closes its connection early. Every
/// request that reaches this function will produce a completed session entry,
/// regardless of whether the client is still waiting for the reply.
async fn do_upstream_and_record<S>(
    runtime: Arc<ProxyRuntime<S>>,
    upstream_request: Request<ProxyBody>,
    meta: RequestMeta,
    tx: oneshot::Sender<Response<ProxyBody>>,
) where
    S: SessionStore + 'static,
{
    let response = run_upstream(&runtime, upstream_request, meta).await;
    // If the client already disconnected, the receiver has been dropped and
    // `tx.send` will return Err — that is expected and fine.
    let _ = tx.send(response);
}

/// Build a pending (in-flight) `Session` record from known request metadata.
/// Fields that require the upstream response are left at their zero/None values.
fn pending_session(meta: &RequestMeta) -> Session {
    Session {
        id: meta.id.clone(),
        started_at: meta.started_at_str.clone(),
        duration_ms: None,
        client_addr: meta.client_addr.to_string(),
        scheme: meta.scheme.clone(),
        method: meta.method.clone(),
        host: meta.host.clone(),
        port: meta.port,
        path: meta.path.clone(),
        status_code: None,
        request_headers: meta.request_headers.clone(),
        request_body_preview: meta.request_body_preview.clone(),
        response_headers: vec![],
        response_body_preview: empty_body_preview(),
        error: None,
    }
}

/// Inner workhorse: send the request upstream, handle timeout / error, decompress,
/// update the already-inserted pending session, and return the response to forward
/// to the client.
async fn run_upstream<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    upstream_request: Request<ProxyBody>,
    meta: RequestMeta,
) -> Response<ProxyBody>
where
    S: SessionStore + 'static,
{
    let RequestMeta {
        id: request_id,
        started_at_str,
        started_at,
        client_addr,
        scheme,
        method,
        host,
        port,
        path,
        request_headers,
        request_body_preview,
    } = meta;

    // --- upstream request with timeout ---
    let response_result =
        tokio::time::timeout(UPSTREAM_RESPONSE_TIMEOUT, runtime.client.request(upstream_request))
            .await;

    let response_result = match response_result {
        Ok(inner) => inner,
        Err(_elapsed) => {
            let description = format!(
                "upstream timed out after {}s (no response received)",
                UPSTREAM_RESPONSE_TIMEOUT.as_secs()
            );
            runtime.update_session(Session {
                id: request_id,
                started_at: started_at_str.clone(),
                duration_ms: Some(started_at.elapsed().as_millis()),
                client_addr: client_addr.to_string(),
                scheme,
                method,
                host,
                port,
                path,
                status_code: None,
                request_headers,
                request_body_preview,
                response_headers: vec![],
                response_body_preview: empty_body_preview(),
                error: Some(description.clone()),
            });
            return web::response(
                StatusCode::GATEWAY_TIMEOUT,
                "text/plain; charset=utf-8",
                format!("proxy error: {description}"),
            )
            .unwrap_or_else(|_| gateway_error_response());
        }
    };

    match response_result {
        Ok(response) => {
            let status = response.status();
            let response_headers_raw = headers_to_vec(response.headers());

            // Read Content-Encoding from the RESPONSE headers before consuming
            // the body. This must happen here, not from request metadata.
            let content_encoding = response
                .headers()
                .get(http::header::CONTENT_ENCODING)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_ascii_lowercase());

            // --- response body with timeout ---
            let body_result =
                tokio::time::timeout(UPSTREAM_BODY_TIMEOUT, response.into_body().collect()).await;
            let wire_bytes = match body_result {
                Ok(Ok(collected)) => collected.to_bytes(),
                Ok(Err(e)) => {
                    let description = describe_error_chain(&e);
                    runtime.update_session(Session {
                        id: request_id,
                        started_at: started_at_str.clone(),
                        duration_ms: Some(started_at.elapsed().as_millis()),
                        client_addr: client_addr.to_string(),
                        scheme,
                        method,
                        host,
                        port,
                        path,
                        status_code: Some(status.as_u16()),
                        request_headers,
                        request_body_preview,
                        response_headers: vec![],
                        response_body_preview: empty_body_preview(),
                        error: Some(description.clone()),
                    });
                    return web::response(
                        StatusCode::BAD_GATEWAY,
                        "text/plain; charset=utf-8",
                        format!("proxy error: {description}"),
                    )
                    .unwrap_or_else(|_| gateway_error_response());
                }
                Err(_elapsed) => {
                    let description = format!(
                        "upstream timed out after {}s (reading response body)",
                        UPSTREAM_BODY_TIMEOUT.as_secs()
                    );
                    runtime.update_session(Session {
                        id: request_id,
                        started_at: started_at_str.clone(),
                        duration_ms: Some(started_at.elapsed().as_millis()),
                        client_addr: client_addr.to_string(),
                        scheme,
                        method,
                        host,
                        port,
                        path,
                        status_code: Some(status.as_u16()),
                        request_headers,
                        request_body_preview,
                        response_headers: vec![],
                        response_body_preview: empty_body_preview(),
                        error: Some(description.clone()),
                    });
                    return web::response(
                        StatusCode::GATEWAY_TIMEOUT,
                        "text/plain; charset=utf-8",
                        format!("proxy error: {description}"),
                    )
                    .unwrap_or_else(|_| gateway_error_response());
                }
            };

            // Decompress the response body for storage and forwarding.
            let response_bytes = decompress_body(&wire_bytes, content_encoding.as_deref())
                .unwrap_or_else(|_| wire_bytes.clone());

            // Strip Content-Encoding (body is now decoded) and Content-Length
            // (will be re-added below with the correct decompressed size).
            let response_headers: Vec<_> = response_headers_raw
                .into_iter()
                .filter(|h| {
                    !h.name.eq_ignore_ascii_case("content-encoding")
                        && !h.name.eq_ignore_ascii_case("content-length")
                })
                .collect();

            let response_body_preview =
                preview_body(&response_bytes, runtime.config.max_body_bytes);

            runtime.update_session(Session {
                id: request_id,
                started_at: started_at_str.clone(),
                duration_ms: Some(started_at.elapsed().as_millis()),
                client_addr: client_addr.to_string(),
                scheme,
                method,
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
            for header in &response_headers {
                builder = builder.header(&header.name, &header.value);
            }
            builder = builder.header(
                http::header::CONTENT_LENGTH,
                response_bytes.len().to_string(),
            );
            builder
                .body(crate::proxy_body::fixed(response_bytes))
                .unwrap_or_else(|_| gateway_error_response())
        }
        Err(error) => {
            let description = describe_error_chain(&error);
            runtime.update_session(Session {
                id: request_id,
                started_at: started_at_str.clone(),
                duration_ms: Some(started_at.elapsed().as_millis()),
                client_addr: client_addr.to_string(),
                scheme,
                method,
                host,
                port,
                path,
                status_code: None,
                request_headers,
                request_body_preview,
                response_headers: vec![],
                response_body_preview: empty_body_preview(),
                error: Some(description.clone()),
            });

            web::response(
                StatusCode::BAD_GATEWAY,
                "text/plain; charset=utf-8",
                format!("proxy error: {description}"),
            )
            .unwrap_or_else(|_| gateway_error_response())
        }
    }
}

fn empty_body_preview() -> BodyPreview {
    BodyPreview {
        size: 0,
        truncated: false,
        is_binary: false,
        summary: "empty".to_string(),
        text: String::new(),
    }
}

fn gateway_error_response() -> Response<ProxyBody> {
    Response::builder()
        .status(StatusCode::BAD_GATEWAY)
        .body(crate::proxy_body::empty())
        .expect("static response is always valid")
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
            eprintln!("client connected: {} (first request)", outcome.record.ip);
        }
    }

    let started_at = Instant::now();
    let request_id = Uuid::new_v4().to_string();

    // Read the request body while still connected to the client.
    // Everything after this point is spawned independently.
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
    let upstream_request = builder.body(crate::proxy_body::fixed(request_bytes.clone()))?;

    let meta = RequestMeta {
        id: request_id,
        started_at_str: rfc3339_now(),
        started_at,
        client_addr,
        scheme,
        method: parts.method.as_str().to_string(),
        host,
        port,
        path,
        request_headers,
        request_body_preview,
    };

    // Insert a pending session immediately so the request is visible in the
    // WebUI as soon as it arrives, before the upstream responds.
    runtime.record_session(pending_session(&meta));

    // Spawn the upstream round-trip and session update in an independent
    // task. This task is NOT tied to the client connection — even if the
    // phone drops the connection before the server responds, the task keeps
    // running and updates the session with the final result.
    let (tx, rx) = oneshot::channel();
    tokio::spawn(do_upstream_and_record(Arc::clone(runtime), upstream_request, meta, tx));

    // Await the response via the channel. If the client disconnects and hyper
    // cancels this future, the `rx` is dropped but the spawned task continues.
    Ok(rx.await.unwrap_or_else(|_| gateway_error_response()))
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
