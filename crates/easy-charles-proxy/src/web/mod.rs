//! Built-in web surface served on the same port as the proxy itself.
//!
//! Three flavours of endpoint live here:
//!
//! - human-friendly HTML (`/setup`, `/app`)
//! - operational helpers (`/check`, `/cert`)
//! - JSON API consumed by both the embedded UI and the CLI
//!   (`/__easy_charles_api/...`)

mod api;
mod app;
mod setup;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use bytes::Bytes;
use easy_charles_core::storage::SessionStore;
use http::header::CONTENT_TYPE;
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::Incoming;

use crate::runtime::ProxyRuntime;
use crate::ProxyBody;

/// Stable list of paths that should be served by the local web surface
/// instead of being forwarded to an upstream server.
pub(crate) fn is_local_path(path: &str) -> bool {
    matches!(
        path,
        "/setup"
            | "/app"
            | "/cert"
            | "/check"
            | "/__easy_charles_api/sessions"
            | "/__easy_charles_api/devices"
            | "/__easy_charles_api/export"
            | "/__easy_charles_api/qr"
            | "/__easy_charles_api/status"
    ) || path.starts_with("/__easy_charles_api/sessions/")
}

pub(crate) async fn handle_local_request<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    request: Request<Incoming>,
    local_addr: SocketAddr,
    client_addr: SocketAddr,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let query = request
        .uri()
        .query()
        .map(ToOwned::to_owned)
        .unwrap_or_default();

    match (method, path.as_str()) {
        (Method::GET, "/setup") => Ok(setup::render(local_addr)),
        (Method::GET, "/app") => Ok(app::render(local_addr)),
        (Method::GET, "/check") => api::check(local_addr),
        (Method::GET, "/cert") => Ok(api::cert(runtime, client_addr)),
        (Method::GET, "/__easy_charles_api/sessions") => api::sessions(runtime, &query),
        (Method::DELETE, "/__easy_charles_api/sessions") => api::clear_sessions(runtime),
        (Method::GET, "/__easy_charles_api/devices") => api::devices(runtime),
        (Method::GET, "/__easy_charles_api/export") => api::export(runtime, &query),
        (Method::GET, "/__easy_charles_api/qr") => api::qr(&query),
        (Method::GET, "/__easy_charles_api/status") => api::status(runtime, local_addr),
        (Method::GET, _)
            if path.starts_with("/__easy_charles_api/sessions/") && path.ends_with("/body") =>
        {
            Ok(api::session_body(runtime, &path, &query))
        }
        (Method::GET, _) if path.starts_with("/__easy_charles_api/sessions/") => {
            let id = path.trim_start_matches("/__easy_charles_api/sessions/");
            Ok(api::session_detail(runtime, id))
        }
        _ => Ok(plain(StatusCode::NOT_FOUND, "not found")),
    }
}

pub(crate) fn response(
    status: StatusCode,
    content_type: &str,
    body: impl Into<String>,
) -> Result<Response<ProxyBody>> {
    Ok(Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(Full::new(Bytes::from(body.into())))?)
}

pub(crate) fn plain(status: StatusCode, body: &str) -> Response<ProxyBody> {
    response(status, "text/plain; charset=utf-8", body)
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from_static(b"internal error"))))
}

pub(crate) fn error_response(error: anyhow::Error) -> Response<ProxyBody> {
    plain(
        StatusCode::INTERNAL_SERVER_ERROR,
        &format!("internal error: {error:#}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_path_is_local() {
        assert!(is_local_path("/__easy_charles_api/sessions/abc/body"));
        assert!(is_local_path(
            "/__easy_charles_api/sessions/123-456-deadbeef/body"
        ));
    }

    #[test]
    fn body_path_is_distinct_from_detail() {
        assert!(is_local_path("/__easy_charles_api/sessions/abc"));
        assert!(is_local_path("/__easy_charles_api/sessions/abc/body"));
    }
}
