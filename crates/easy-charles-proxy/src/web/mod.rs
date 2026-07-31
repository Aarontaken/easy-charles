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
mod events;
mod setup;

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use bytes::Bytes;
use easy_charles_core::storage::SessionStore;
use http::header::{CONTENT_TYPE, LOCATION};
use http::{Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use percent_encoding::percent_decode_str;

use crate::runtime::ProxyRuntime;
use crate::ProxyBody;

/// Stable list of paths that should be served by the local web surface
/// instead of being forwarded to an upstream server.
pub(crate) fn is_local_path(path: &str) -> bool {
    matches!(
        path,
        "/" | "/setup"
            | "/app"
            | "/cert"
            | "/check"
            | "/favicon.ico"
            | "/__easy_charles_api/sessions"
            | "/__easy_charles_api/devices"
            | "/__easy_charles_api/events"
            | "/__easy_charles_api/export"
            | "/__easy_charles_api/qr"
            | "/__easy_charles_api/status"
            | "/__easy_charles_api/throttle"
            | "/__easy_charles_api/mocks"
    ) || path.starts_with("/__easy_charles_api/sessions/")
        || path.starts_with("/__easy_charles_api/mocks/")
        || path.starts_with("/.well-known/")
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
    if !is_local_path(&path) {
        return Ok(plain(StatusCode::NOT_FOUND, "not found"));
    }
    let query = request
        .uri()
        .query()
        .map(ToOwned::to_owned)
        .unwrap_or_default();
    let range_header = request
        .headers()
        .get(http::header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map(ToOwned::to_owned);

    match (method, path.as_str()) {
        (Method::GET, "/") => Ok(app_redirect()),
        (Method::GET, "/setup") => Ok(setup::render(local_addr)),
        (Method::GET, "/app") => Ok(app::render(local_addr)),
        (Method::GET, "/check") => api::check(local_addr),
        (Method::GET, "/cert") => Ok(api::cert(runtime, client_addr)),
        (Method::GET, "/favicon.ico") => Ok(favicon()),
        (Method::GET, _) if path.starts_with("/.well-known/") => Ok(well_known_404()),
        (Method::GET, "/__easy_charles_api/sessions") => api::sessions(runtime, &query),
        (Method::DELETE, "/__easy_charles_api/sessions") => {
            let body_bytes = request.into_body().collect().await?.to_bytes();
            let body_str = std::str::from_utf8(&body_bytes).unwrap_or("");
            api::clear_sessions(runtime, body_str)
        }
        (Method::GET, "/__easy_charles_api/devices") => api::devices(runtime),
        (Method::GET, "/__easy_charles_api/export") => api::export(runtime, &query),
        (Method::GET, "/__easy_charles_api/qr") => api::qr(&query),
        (Method::GET, "/__easy_charles_api/status") => api::status(runtime, local_addr),
        (Method::GET, "/__easy_charles_api/events") => Ok(events::handle(runtime)),
        (Method::GET, "/__easy_charles_api/throttle") => api::throttle_get(runtime),
        (Method::PUT, "/__easy_charles_api/throttle") => {
            let body_bytes = request.into_body().collect().await?.to_bytes();
            let body_str = std::str::from_utf8(&body_bytes).unwrap_or("");
            api::throttle_put(runtime, body_str)
        }
        (Method::GET, "/__easy_charles_api/mocks") => api::mocks_list(runtime),
        (Method::PUT, "/__easy_charles_api/mocks") => {
            let body_bytes = request.into_body().collect().await?.to_bytes();
            api::mocks_replace(runtime, std::str::from_utf8(&body_bytes).unwrap_or(""))
        }
        (Method::POST, "/__easy_charles_api/mocks") => {
            let body_bytes = request.into_body().collect().await?.to_bytes();
            api::mocks_create(runtime, std::str::from_utf8(&body_bytes).unwrap_or(""))
        }
        (Method::POST, "/__easy_charles_api/mocks/reorder") => {
            let body_bytes = request.into_body().collect().await?.to_bytes();
            api::mocks_reorder(runtime, std::str::from_utf8(&body_bytes).unwrap_or(""))
        }
        (Method::PUT, _) if path.starts_with("/__easy_charles_api/mocks/") => {
            let id = percent_decode_str(path.trim_start_matches("/__easy_charles_api/mocks/"))
                .decode_utf8_lossy();
            let body_bytes = request.into_body().collect().await?.to_bytes();
            api::mocks_update(runtime, &id, std::str::from_utf8(&body_bytes).unwrap_or(""))
        }
        (Method::DELETE, _) if path.starts_with("/__easy_charles_api/mocks/") => {
            let id = percent_decode_str(path.trim_start_matches("/__easy_charles_api/mocks/"))
                .decode_utf8_lossy();
            api::mocks_delete(runtime, &id)
        }
        (Method::GET, _)
            if path.starts_with("/__easy_charles_api/sessions/") && path.ends_with("/body") =>
        {
            Ok(api::session_body(runtime, &path, &query, range_header.as_deref()).await)
        }
        (Method::GET, _) if path.starts_with("/__easy_charles_api/sessions/") => {
            let id = path.trim_start_matches("/__easy_charles_api/sessions/");
            Ok(api::session_detail(runtime, id))
        }
        _ => Ok(plain(StatusCode::NOT_FOUND, "not found")),
    }
}

fn app_redirect() -> Response<ProxyBody> {
    Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header(LOCATION, "/app")
        .header("Cache-Control", "no-store")
        .body(crate::proxy_body::empty())
        .unwrap_or_else(|err| error_response(err.into()))
}

pub(crate) fn response(
    status: StatusCode,
    content_type: &str,
    body: impl Into<String>,
) -> Result<Response<ProxyBody>> {
    Ok(Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(crate::proxy_body::fixed(body.into()))?)
}

pub(crate) fn plain(status: StatusCode, body: &str) -> Response<ProxyBody> {
    response(status, "text/plain; charset=utf-8", body).unwrap_or_else(|_| {
        Response::new(crate::proxy_body::fixed(Bytes::from_static(
            b"internal error",
        )))
    })
}

/// Empty `204` response with a long Cache-Control so browsers stop hammering
/// the proxy for a favicon that doesn't exist (otherwise some browsers retry
/// on every navigation / poll, eventually exhausting the proxy's FD budget).
fn favicon() -> Response<ProxyBody> {
    Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header("Cache-Control", "public, max-age=86400, immutable")
        .body(crate::proxy_body::empty())
        .unwrap_or_else(|err| error_response(err.into()))
}

/// Same idea for `/.well-known/*` (Chrome DevTools, PWA manifests, etc.):
/// return a cacheable 404 so browsers stop poking the proxy and we don't
/// pollute the captured-session list.
fn well_known_404() -> Response<ProxyBody> {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("Cache-Control", "public, max-age=86400, immutable")
        .body(crate::proxy_body::fixed(Bytes::from_static(b"not found")))
        .unwrap_or_else(|err| error_response(err.into()))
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
    fn root_is_local_and_redirects_to_app() {
        assert!(is_local_path("/"));
        let response = app_redirect();
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(response.headers().get(LOCATION).unwrap(), "/app");
    }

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

    #[test]
    fn favicon_is_local_so_browser_pings_dont_get_captured_or_forwarded() {
        assert!(is_local_path("/favicon.ico"));
    }

    #[test]
    fn favicon_handler_returns_204_with_long_cache() {
        let resp = favicon();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);
        let cc = resp
            .headers()
            .get("Cache-Control")
            .expect("Cache-Control")
            .to_str()
            .unwrap();
        assert!(cc.contains("max-age=86400"), "got: {cc}");
    }

    #[test]
    fn well_known_paths_are_local_so_chrome_devtools_pings_dont_get_captured() {
        assert!(is_local_path(
            "/.well-known/appspecific/com.chrome.devtools.json"
        ));
        assert!(is_local_path("/.well-known/security.txt"));
    }

    #[test]
    fn events_endpoint_is_local() {
        assert!(is_local_path("/__easy_charles_api/events"));
    }

    #[test]
    fn mock_crud_endpoints_are_local() {
        assert!(is_local_path("/__easy_charles_api/mocks"));
        assert!(is_local_path("/__easy_charles_api/mocks/reorder"));
        assert!(is_local_path("/__easy_charles_api/mocks/rule-id"));
    }

    #[tokio::test]
    async fn events_endpoint_responds_with_sse_content_type_and_pushes_snapshot_frame() {
        use crate::runtime::test_helpers::test_runtime;
        use http_body_util::BodyExt;
        use std::sync::Arc;
        use std::time::Duration;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);

        let mut response = events::handle(&runtime);
        assert_eq!(response.status(), StatusCode::OK);
        let ct = response
            .headers()
            .get(CONTENT_TYPE)
            .expect("Content-Type")
            .to_str()
            .unwrap();
        assert!(ct.starts_with("text/event-stream"), "got: {ct}");

        let cache = response
            .headers()
            .get("Cache-Control")
            .expect("Cache-Control")
            .to_str()
            .unwrap();
        assert!(
            cache.contains("no-store"),
            "expected no-store, got: {cache}"
        );

        let frame = tokio::time::timeout(Duration::from_millis(500), response.body_mut().frame())
            .await
            .expect("frame within 500ms")
            .expect("body open")
            .expect("frame ok");
        let bytes = frame.into_data().expect("data frame");
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(
            text.contains("event: snapshot"),
            "first frame must be snapshot, got: {text}"
        );
        assert!(
            text.contains("\"sessions\""),
            "snapshot must have sessions: {text}"
        );
        assert!(
            text.contains("\"devices\""),
            "snapshot must have devices: {text}"
        );
    }

    #[tokio::test]
    async fn session_created_propagates_through_sse_stream() {
        use crate::runtime::test_helpers::{mk_session, test_runtime};
        use http_body_util::BodyExt;
        use std::sync::Arc;
        use std::time::Duration;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);

        let mut response = events::handle(&runtime);

        // Drain the snapshot frame first so we don't read it as the event.
        let _snapshot =
            tokio::time::timeout(Duration::from_millis(300), response.body_mut().frame())
                .await
                .expect("snapshot in time")
                .expect("body open")
                .expect("frame ok");

        runtime.record_session(mk_session("xyz"));

        let frame = tokio::time::timeout(Duration::from_millis(500), response.body_mut().frame())
            .await
            .expect("event in time")
            .expect("body open")
            .expect("frame ok");
        let bytes = frame.into_data().expect("data frame");
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("event: session-created"), "got: {text}");
        assert!(text.contains("\"id\":\"xyz\""), "got: {text}");
    }

    #[test]
    fn well_known_handler_returns_cached_404() {
        let resp = well_known_404();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        let cc = resp
            .headers()
            .get("Cache-Control")
            .expect("Cache-Control")
            .to_str()
            .unwrap();
        assert!(cc.contains("max-age=86400"), "got: {cc}");
    }
}
