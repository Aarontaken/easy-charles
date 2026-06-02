use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use easy_charles_core::model::SessionFilter;
use easy_charles_core::throttle::ThrottleConfig;
use easy_charles_core::storage::SessionStore;
use http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use http::{Response, StatusCode};
use serde_json::json;

use crate::runtime::ProxyRuntime;
use crate::ProxyBody;

pub(super) fn check(local_addr: SocketAddr) -> Result<Response<ProxyBody>> {
    let body = serde_json::to_string_pretty(&json!({
        "status": "ok",
        "listen": local_addr.to_string(),
        "message": "Open this URL from Android to verify LAN access, then configure Wi-Fi proxy to this host and port.",
    }))?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}

pub(super) fn cert<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    client_addr: SocketAddr,
) -> Response<ProxyBody>
where
    S: SessionStore + 'static,
{
    if let Some(outcome) = runtime.record_cert_downloaded_by(client_addr.ip()) {
        eprintln!(
            "cert downloaded by {} ({} requests so far)",
            outcome.record.ip, outcome.record.request_count
        );
    }
    cert_response(runtime.cert_pem().to_string()).unwrap_or_else(super::error_response)
}

/// Build the cert download response with the headers Android & iOS need
/// to recognise the file as an installable CA. Without an explicit
/// filename, browsers save the file as `cert` with no extension and the
/// system's "install certificate" picker can't pick it up.
fn cert_response(pem: String) -> Result<Response<ProxyBody>> {
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/x-x509-ca-cert")
        .header(
            CONTENT_DISPOSITION,
            "attachment; filename=\"easy-charles-ca.crt\"",
        )
        .body(crate::proxy_body::fixed(pem))?)
}

pub(super) fn sessions<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    query: &str,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let filter = parse_session_filter(query);
    let summaries = runtime.list_sessions_filtered(&filter);
    let body = serde_json::to_string_pretty(&summaries)?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}

pub(super) fn clear_sessions<S>(runtime: &Arc<ProxyRuntime<S>>) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let cleared = runtime.clear_sessions();
    runtime.broadcast_sessions_cleared();
    let body = serde_json::to_string(&json!({ "cleared": cleared }))?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}

pub(super) fn devices<S>(runtime: &Arc<ProxyRuntime<S>>) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let devices: Vec<_> = runtime
        .client_overview()
        .into_iter()
        .map(|rec| {
            json!({
                // Normalize IPv6 to bracketed form (`[::1]`) so the string the
                // frontend sees and echoes back via `?device=` matches the host
                // portion that the server's filter extracts from a bracketed
                // SocketAddr like `[::1]:54321`. IPv4 stays unbracketed.
                "ip": crate::util::bracket_ipv6_for_wire(&rec.ip),
                "first_seen_unix": rec.first_seen_unix,
                "last_seen_unix": rec.last_seen_unix,
                "request_count": rec.request_count,
                "cert_downloaded": rec.cert_downloaded,
            })
        })
        .collect();
    let body = serde_json::to_string_pretty(&json!({ "devices": devices }))?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}

pub(super) fn session_detail<S>(runtime: &Arc<ProxyRuntime<S>>, id: &str) -> Response<ProxyBody>
where
    S: SessionStore + 'static,
{
    match runtime.get_session(id) {
        Some(session) => {
            let body = match serde_json::to_string_pretty(&session) {
                Ok(body) => body,
                Err(error) => return super::error_response(error.into()),
            };
            super::response(StatusCode::OK, "application/json; charset=utf-8", body)
                .unwrap_or_else(super::error_response)
        }
        None => super::plain(StatusCode::NOT_FOUND, "session not found"),
    }
}

/// Serve the raw request or response body bytes for one session.
///
/// Query: `?dir=req|resp[&inline=0|1]`. Default `inline=0` returns the
/// payload as `application/octet-stream` + `Content-Disposition: attachment`,
/// guaranteed safe to download or stream regardless of original mime.
/// `inline=1` returns the original mime so `<img>` / `<video>` / `<audio>`
/// can render it directly; both modes set `X-Content-Type-Options: nosniff`.
pub(super) fn session_body<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    path: &str,
    query: &str,
) -> Response<ProxyBody>
where
    S: SessionStore + 'static,
{
    let id = extract_id_from_body_path(path);
    let dir = query_param(query, "dir").unwrap_or_default();
    let inline = query_param(query, "inline").as_deref() == Some("1");

    let Some(session) = runtime.get_session(id) else {
        return super::plain(StatusCode::NOT_FOUND, "session not found");
    };

    let preview = match dir.as_str() {
        "req" => &session.request_body_preview,
        "resp" => &session.response_body_preview,
        _ => {
            return super::plain(
                StatusCode::BAD_REQUEST,
                "dir query parameter must be 'req' or 'resp'",
            );
        }
    };
    if preview.size == 0 {
        return super::plain(StatusCode::NOT_FOUND, "no body for this direction");
    }

    let bytes = decode_preview_bytes(preview);
    let (content_type, disposition) = if inline {
        let mime = effective_mime(&session, dir.as_str())
            .unwrap_or_else(|| "application/octet-stream".to_string());
        (mime, format!("inline; filename=\"{id}-{dir}.bin\""))
    } else {
        (
            "application/octet-stream".to_string(),
            format!("attachment; filename=\"{id}-{dir}.bin\""),
        )
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type)
        .header(CONTENT_DISPOSITION, disposition)
        .header("X-Content-Type-Options", "nosniff")
        .body(crate::proxy_body::fixed(bytes))
        .unwrap_or_else(|err| super::error_response(err.into()))
}

/// Strip the `/__easy_charles_api/sessions/` prefix and `/body` suffix.
fn extract_id_from_body_path(path: &str) -> &str {
    path.trim_start_matches("/__easy_charles_api/sessions/")
        .trim_end_matches("/body")
}

/// Pick the `Content-Type` for inline preview from the original request /
/// response headers. None when no Content-Type was captured.
fn effective_mime(session: &easy_charles_core::model::Session, dir: &str) -> Option<String> {
    let headers = if dir == "req" {
        &session.request_headers
    } else {
        &session.response_headers
    };
    easy_charles_core::model::parse_content_type(headers)
}

/// `BodyPreview.text` carries either UTF-8 text (when `is_binary=false`) or
/// a lowercase hex dump (when `is_binary=true`). Reverse both into raw bytes.
fn decode_preview_bytes(preview: &easy_charles_core::model::BodyPreview) -> Vec<u8> {
    if !preview.is_binary {
        return preview.text.as_bytes().to_vec();
    }
    let hex = preview.text.as_bytes();
    let mut out = Vec::with_capacity(hex.len() / 2);
    let mut i = 0;
    while i + 1 < hex.len() {
        let hi = hex_nibble(hex[i]);
        let lo = hex_nibble(hex[i + 1]);
        match (hi, lo) {
            (Some(h), Some(l)) => out.push((h << 4) | l),
            _ => break,
        }
        i += 2;
    }
    out
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(super) fn export<S>(runtime: &Arc<ProxyRuntime<S>>, query: &str) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let format = query_param(query, "format").unwrap_or_else(|| "json".to_string());
    let body = match format.as_str() {
        "har" => runtime.export_sessions_har()?,
        _ => runtime.export_sessions_json()?,
    };
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}

pub(super) fn qr(query: &str) -> Result<Response<ProxyBody>> {
    let target = query_param(query, "text").unwrap_or_default();
    if target.is_empty() {
        return super::response(
            StatusCode::BAD_REQUEST,
            "text/plain; charset=utf-8",
            "missing ?text= query parameter",
        );
    }
    let scale = query_param(query, "scale")
        .and_then(|raw| raw.parse::<u32>().ok())
        .filter(|n| (1..=20).contains(n))
        .unwrap_or(6);
    let svg = crate::qr::render_svg(&target, scale)
        .map_err(|err| anyhow::anyhow!("qr render failed: {err}"))?;
    super::response(StatusCode::OK, "image/svg+xml; charset=utf-8", svg)
}

pub(super) fn status<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    local_addr: SocketAddr,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let proxy_addresses = runtime.suggested_bind_addresses();
    let primary = crate::addr::pick_primary_address(&proxy_addresses)
        .unwrap_or_else(|| local_addr.to_string());
    let cert_url = format!("http://{primary}/cert");
    let qr_url = format!(
        "/__easy_charles_api/qr?text={}",
        crate::web::api::url_encode(&cert_url)
    );
    let body = serde_json::to_string_pretty(&json!({
        "proxy_addresses": proxy_addresses,
        "primary_address": primary,
        "cert_url": cert_url,
        "qr_url": qr_url,
        "allowlist": runtime.client_allowlist_summary(),
        "loopback_only": runtime.is_loopback_only(),
    }))?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}

/// Minimal URL encoder so `/qr?text=...` round-trips http URLs without
/// pulling in `percent-encoding`. Public to this module only.
pub(super) fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn parse_session_filter(query: &str) -> SessionFilter {
    SessionFilter {
        host: query_param(query, "host"),
        method: query_param(query, "method"),
        status_code: query_param(query, "status").and_then(|value| value.parse().ok()),
        status_class: query_param(query, "status_class")
            .and_then(|value| value.parse::<u8>().ok())
            .filter(|c| (1..=5).contains(c)),
        path_contains: query_param(query, "path"),
        client_ips: query_param_all(query, "device"),
        mime_prefixes: query_param_all(query, "mime"),
        min_duration_ms: query_param(query, "min_duration_ms")
            .and_then(|value| value.parse::<u128>().ok()),
        min_response_size: query_param(query, "min_size")
            .and_then(|value| value.parse::<u64>().ok()),
        since: query_param(query, "since"),
        until: query_param(query, "until"),
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    for pair in query.split('&') {
        let mut parts = pair.splitn(2, '=');
        let name = parts.next()?;
        if name == key {
            let raw = parts.next().unwrap_or("");
            return Some(percent_decode(raw));
        }
    }
    None
}

/// Collects all percent-decoded values for `key` in `query`, preserving order.
/// Repeated `?key=a&key=b` yields `vec!["a", "b"]`. Empty values (e.g. `key=`)
/// are skipped.
fn query_param_all(query: &str, key: &str) -> Vec<String> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for pair in query.split('&') {
        let mut parts = pair.splitn(2, '=');
        let Some(name) = parts.next() else { continue };
        if name == key {
            let raw = parts.next().unwrap_or("");
            let decoded = percent_decode(raw);
            if !decoded.is_empty() {
                out.push(decoded);
            }
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(byte) =
                    u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
                {
                    out.push(byte);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::header::CONTENT_TYPE;

    #[test]
    fn parses_session_filter_from_query() {
        let filter = parse_session_filter("host=api.example.com&method=POST&status=401");
        assert_eq!(filter.host.as_deref(), Some("api.example.com"));
        assert_eq!(filter.method.as_deref(), Some("POST"));
        assert_eq!(filter.status_code, Some(401));
        assert!(filter.path_contains.is_none());
    }

    #[test]
    fn empty_query_yields_empty_filter() {
        let filter = parse_session_filter("");
        assert!(filter.is_empty());
    }

    #[test]
    fn parses_session_filter_with_multi_device() {
        let filter = parse_session_filter("host=api&device=192.168.31.55&device=192.168.31.42");
        assert_eq!(filter.host.as_deref(), Some("api"));
        assert_eq!(
            filter.client_ips,
            vec!["192.168.31.55".to_string(), "192.168.31.42".to_string()]
        );
    }

    #[test]
    fn parses_session_filter_no_device_yields_empty_list() {
        let filter = parse_session_filter("host=api");
        assert!(filter.client_ips.is_empty());
    }

    #[test]
    fn parses_session_filter_with_mime_thresholds_and_window() {
        let filter = parse_session_filter(
            "mime=application%2Fjson&mime=image%2F\
             &min_duration_ms=500&min_size=10240\
             &since=2026-04-30T10:00:00Z&until=2026-04-30T11:00:00Z\
             &status_class=5",
        );
        assert_eq!(
            filter.mime_prefixes,
            vec!["application/json".to_string(), "image/".to_string()]
        );
        assert_eq!(filter.min_duration_ms, Some(500));
        assert_eq!(filter.min_response_size, Some(10240));
        assert_eq!(filter.since.as_deref(), Some("2026-04-30T10:00:00Z"));
        assert_eq!(filter.until.as_deref(), Some("2026-04-30T11:00:00Z"));
        assert_eq!(filter.status_class, Some(5));
    }

    #[test]
    fn parses_session_filter_ignores_invalid_thresholds() {
        let filter = parse_session_filter("min_duration_ms=abc&min_size=-1&status_class=12");
        assert!(filter.min_duration_ms.is_none(), "unparsable u128 → None");
        assert!(filter.min_response_size.is_none(), "unparsable u64 → None");
        assert!(filter.status_class.is_none(), "out-of-range class → None");
    }

    #[test]
    fn parses_session_filter_skips_blank_devices() {
        let with_blank = parse_session_filter("device=&device=10.0.0.1&device=");
        assert_eq!(with_blank.client_ips, vec!["10.0.0.1".to_string()]);
    }

    #[test]
    fn percent_decode_handles_plus_and_hex() {
        assert_eq!(percent_decode("hello+world"), "hello world");
        assert_eq!(percent_decode("%2Fapi%2Fv1"), "/api/v1");
    }

    #[test]
    fn ignores_invalid_status_code() {
        let filter = parse_session_filter("status=not-a-number");
        assert!(filter.status_code.is_none());
    }

    #[test]
    fn qr_endpoint_rejects_empty_text() {
        let response = qr("scale=6").expect("response built");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn qr_endpoint_serves_svg() {
        let response = qr("text=http%3A%2F%2F192.168.31.10%3A8888%2Fcert").expect("response built");
        assert_eq!(response.status(), StatusCode::OK);
        let ct = response
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.starts_with("image/svg+xml"), "got {ct}");
    }

    #[test]
    fn cert_response_advertises_crt_filename_and_ca_mime() {
        let response =
            cert_response("-----BEGIN CERTIFICATE-----\n".into()).expect("response built");
        assert_eq!(response.status(), StatusCode::OK);
        let ct = response
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(ct, "application/x-x509-ca-cert");
        let disposition = response
            .headers()
            .get(CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            disposition.contains("filename=\"easy-charles-ca.crt\""),
            "missing filename in {disposition}"
        );
    }

    #[test]
    fn url_encoder_roundtrips_safe_and_escapes_others() {
        assert_eq!(url_encode("AZaz09-_.~"), "AZaz09-_.~");
        assert_eq!(
            url_encode("http://192.168.0.1:8888/cert"),
            "http%3A%2F%2F192.168.0.1%3A8888%2Fcert"
        );
    }

    #[tokio::test]
    async fn clear_sessions_returns_count_json() {
        use crate::runtime::test_helpers::{mk_session, test_runtime};
        use http_body_util::BodyExt;
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        runtime.store.insert(mk_session("a"));
        runtime.store.insert(mk_session("b"));

        let response = clear_sessions(&runtime).expect("response built");
        assert_eq!(response.status(), StatusCode::OK);
        let ct = response
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.starts_with("application/json"), "got {ct}");

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["cleared"], serde_json::json!(2));
        assert!(runtime.list_sessions().is_empty());
    }

    #[tokio::test]
    async fn devices_endpoint_returns_json_array() {
        use crate::runtime::test_helpers::test_runtime;
        use http_body_util::BodyExt;
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);

        let response = devices(&runtime).expect("response built");
        assert_eq!(response.status(), StatusCode::OK);
        let ct = response
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.starts_with("application/json"), "got {ct}");

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(parsed["devices"].is_array());
        assert_eq!(parsed["devices"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn session_body_returns_octet_stream_by_default() {
        use crate::runtime::test_helpers::{mk_session, test_runtime};
        use http_body_util::BodyExt;
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        let mut session = mk_session("abc");
        session.response_headers = vec![easy_charles_core::model::Header {
            name: "Content-Type".to_string(),
            value: "image/png".to_string(),
        }];
        session.response_body_preview.size = 4;
        session.response_body_preview.is_binary = false;
        session.response_body_preview.text = "PNG!".to_string();
        runtime.store.insert(session);

        let response = session_body(
            &runtime,
            "/__easy_charles_api/sessions/abc/body",
            "dir=resp",
        );
        assert_eq!(response.status(), StatusCode::OK);

        let ct = response
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(
            ct, "application/octet-stream",
            "default must be octet-stream"
        );
        let nosniff = response
            .headers()
            .get("X-Content-Type-Options")
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(nosniff, "nosniff");
        let disp = response
            .headers()
            .get(CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            disp.starts_with("attachment"),
            "default must be attachment, got {disp}"
        );

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"PNG!");
    }

    #[tokio::test]
    async fn session_body_inline_keeps_mime_with_nosniff() {
        use crate::runtime::test_helpers::{mk_session, test_runtime};
        use http_body_util::BodyExt;
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        let mut session = mk_session("img1");
        session.response_headers = vec![easy_charles_core::model::Header {
            name: "Content-Type".to_string(),
            value: "image/png".to_string(),
        }];
        session.response_body_preview.size = 3;
        session.response_body_preview.is_binary = false;
        session.response_body_preview.text = "abc".to_string();
        runtime.store.insert(session);

        let response = session_body(
            &runtime,
            "/__easy_charles_api/sessions/img1/body",
            "dir=resp&inline=1",
        );
        assert_eq!(response.status(), StatusCode::OK);
        let ct = response
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(ct, "image/png", "inline=1 must keep original mime");
        let nosniff = response
            .headers()
            .get("X-Content-Type-Options")
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(nosniff, "nosniff", "nosniff is mandatory in both modes");
        let disp = response
            .headers()
            .get(CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(disp.starts_with("inline"), "got {disp}");

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], b"abc");
    }

    #[tokio::test]
    async fn session_body_404_when_session_missing() {
        use crate::runtime::test_helpers::test_runtime;
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        let response = session_body(
            &runtime,
            "/__easy_charles_api/sessions/missing/body",
            "dir=resp",
        );
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn session_body_404_when_no_body() {
        use crate::runtime::test_helpers::{mk_session, test_runtime};
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        let session = mk_session("empty");
        runtime.store.insert(session);

        let response = session_body(
            &runtime,
            "/__easy_charles_api/sessions/empty/body",
            "dir=resp",
        );
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn session_body_400_on_invalid_dir() {
        use crate::runtime::test_helpers::{mk_session, test_runtime};
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        runtime.store.insert(mk_session("x"));

        let response = session_body(
            &runtime,
            "/__easy_charles_api/sessions/x/body",
            "dir=banana",
        );
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn session_body_handles_binary_hex_decoding() {
        use crate::runtime::test_helpers::{mk_session, test_runtime};
        use http_body_util::BodyExt;
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        let mut session = mk_session("bin");
        session.response_body_preview.size = 4;
        session.response_body_preview.is_binary = true;
        session.response_body_preview.text = "deadbeef".to_string();
        runtime.store.insert(session);

        let response = session_body(
            &runtime,
            "/__easy_charles_api/sessions/bin/body",
            "dir=resp",
        );
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&bytes[..], &[0xde, 0xad, 0xbe, 0xef]);
    }

    #[tokio::test]
    async fn status_does_not_include_clients_field() {
        use crate::runtime::test_helpers::test_runtime;
        use http_body_util::BodyExt;
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);

        let response = status(&runtime, "127.0.0.1:8888".parse().unwrap()).expect("response built");
        assert_eq!(response.status(), StatusCode::OK);

        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            parsed.get("clients").is_none(),
            "expected `clients` field to be removed from /status (now lives at /devices), got: {parsed}"
        );
        for field in [
            "proxy_addresses",
            "primary_address",
            "cert_url",
            "qr_url",
            "allowlist",
            "loopback_only",
        ] {
            assert!(
                parsed.get(field).is_some(),
                "expected `{field}` retained in /status, got: {parsed}"
            );
        }
    }

    #[tokio::test]
    async fn clear_sessions_publishes_sessions_cleared_event() {
        use crate::events::ProxyEvent;
        use crate::runtime::test_helpers::{mk_session, test_runtime};
        use std::sync::Arc;

        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        runtime.store.insert(mk_session("x"));

        let mut rx = runtime.event_subscriber();
        let _ = clear_sessions(&runtime).expect("response built");

        let event = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("event arrived within 200ms")
            .expect("event channel still open");
        assert!(matches!(event, ProxyEvent::SessionsCleared));
    }
}

// ---- throttle ----

pub(super) fn throttle_get<S>(runtime: &Arc<ProxyRuntime<S>>) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let config = runtime.throttle_config();
    let body = serde_json::to_string_pretty(&config)?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}

pub(super) fn throttle_put<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    body: &str,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let config: ThrottleConfig = serde_json::from_str(body)
        .map_err(|e| anyhow::anyhow!("invalid throttle config: {e}"))?;
    runtime.update_throttle(config);
    let result = serde_json::to_string_pretty(&json!({"status": "ok"}))?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", result)
}
