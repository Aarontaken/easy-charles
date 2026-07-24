//! Pure helpers shared by the request forwarding pipeline.
//!
//! Everything in this module is `pub(crate)`, side-effect free, and unit
//! tested so the higher level proxy logic stays focused on orchestration.

use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use easy_charles_core::model::{BodyPreview, Header};
use http::header::HOST;
use http::{HeaderMap, Uri};
use url::Url;

pub(crate) fn parse_host_port(value: &str, scheme: &str) -> (String, u16) {
    if let Some(rest) = value.strip_prefix('[') {
        if let Some((host, port)) = rest.split_once("]:") {
            if let Ok(port) = port.parse::<u16>() {
                return (host.to_string(), port);
            }
        }
    }
    if let Some((host, port)) = value.rsplit_once(':') {
        if let Ok(port) = port.parse::<u16>() {
            return (host.to_string(), port);
        }
    }
    (value.to_string(), default_port(scheme))
}

/// Host portion of a CONNECT `:authority` value (`host:port` or `[host]:port`).
pub(crate) fn parse_connect_host(authority: &str) -> Result<String> {
    if let Some(rest) = authority.strip_prefix('[') {
        let host = rest
            .split(']')
            .next()
            .ok_or_else(|| anyhow!("CONNECT authority missing closing bracket"))?;
        return Ok(host.to_string());
    }
    authority
        .split(':')
        .next()
        .map(ToString::to_string)
        .ok_or_else(|| anyhow!("CONNECT request missing host"))
}

pub(crate) fn default_port(scheme: &str) -> u16 {
    if scheme == "https" {
        443
    } else {
        80
    }
}

pub(crate) fn host_and_port(uri: &Uri, headers: &HeaderMap) -> Option<String> {
    uri.authority()
        .map(|authority| authority.as_str().to_string())
        .or_else(|| {
            headers
                .get(HOST)
                .and_then(|value| value.to_str().ok())
                .map(ToString::to_string)
        })
}

pub(crate) fn upstream_path(uri: &Uri) -> String {
    if uri.scheme().is_some() {
        if let Ok(url) = Url::parse(&uri.to_string()) {
            let mut path = url.path().to_string();
            if let Some(query) = url.query() {
                path.push('?');
                path.push_str(query);
            }
            return if path.is_empty() {
                "/".to_string()
            } else {
                path
            };
        }
    }

    let mut path = uri.path().to_string();
    if let Some(query) = uri.query() {
        path.push('?');
        path.push_str(query);
    }
    if path.is_empty() {
        "/".to_string()
    } else {
        path
    }
}

pub(crate) fn build_upstream_uri(scheme: &str, host: &str, port: u16, path: &str) -> Result<Uri> {
    Ok(format!("{scheme}://{host}:{port}{path}").parse()?)
}

pub(crate) fn host_header(host: &str, port: u16, scheme: &str) -> String {
    if port == default_port(scheme) {
        host.to_string()
    } else {
        format!("{host}:{port}")
    }
}

pub(crate) fn headers_to_vec(headers: &HeaderMap) -> Vec<Header> {
    headers
        .iter()
        .map(|(name, value)| Header {
            name: name.as_str().to_string(),
            value: value.to_str().unwrap_or("<binary>").to_string(),
        })
        .collect()
}

pub(crate) fn preview_body(body: &[u8], max_body_bytes: usize) -> BodyPreview {
    preview_body_with_binary_mode(body, max_body_bytes, false)
}

/// Build a body preview while preserving renderable binary payloads as base64.
///
/// The default preview deliberately keeps only a short hex sample for arbitrary
/// binary bodies. Multipart uploads and directly renderable request/response
/// media need the captured bytes in the WebUI, so callers opt into this fuller
/// representation while remaining bounded by `max_body_bytes`.
pub(crate) fn preview_body_preserving_binary(body: &[u8], max_body_bytes: usize) -> BodyPreview {
    preview_body_with_binary_mode(body, max_body_bytes, true)
}

fn preview_body_with_binary_mode(
    body: &[u8],
    max_body_bytes: usize,
    preserve_binary: bool,
) -> BodyPreview {
    let preview_bytes = body
        .iter()
        .copied()
        .take(max_body_bytes)
        .collect::<Vec<_>>();
    let is_binary = looks_binary(&preview_bytes);
    let text = if is_binary {
        if preserve_binary {
            format!("base64:{}", BASE64_STANDARD.encode(&preview_bytes))
        } else {
            preview_bytes
                .iter()
                .take(64)
                .map(|byte| format!("{byte:02x}"))
                .collect::<Vec<_>>()
                .join(" ")
        }
    } else {
        String::from_utf8_lossy(&preview_bytes).into_owned()
    };
    BodyPreview {
        size: body.len(),
        truncated: body.len() > max_body_bytes,
        is_binary,
        summary: if body.is_empty() {
            "empty".to_string()
        } else if is_binary && preserve_binary {
            "binary preview (base64)".to_string()
        } else if is_binary {
            "binary preview (hex)".to_string()
        } else {
            "utf-8 text".to_string()
        },
        text,
    }
}

/// Like [`preview_body`] but truncates from the **head** of the payload
/// so the most recent content (tail) is preserved in the preview.
/// Used for WebSocket text messages where the latest data is more
/// interesting than the opening message.
pub(crate) fn preview_body_tail(body: &[u8], max_body_bytes: usize) -> BodyPreview {
    if body.len() <= max_body_bytes {
        return preview_body(body, max_body_bytes);
    }
    let start = body.len() - max_body_bytes;
    let preview_bytes = &body[start..];
    let is_binary = looks_binary(preview_bytes);
    let text = if is_binary {
        preview_bytes
            .iter()
            .take(64)
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        String::from_utf8_lossy(preview_bytes).into_owned()
    };
    BodyPreview {
        size: body.len(),
        truncated: true,
        is_binary,
        summary: if is_binary {
            "binary preview (hex)".to_string()
        } else {
            "utf-8 text".to_string()
        },
        text,
    }
}

/// Normalize a parsed IP string to the canonical wire form the WebUI
/// expects. IPv6 addresses are wrapped in square brackets (`::1` →
/// `[::1]`) so the JS frontend can compare device identity strings
/// against the host portion of `SocketAddr` strings (which already
/// brace IPv6). IPv4 stays as-is. Unparseable strings pass through
/// unchanged so the helper never panics on an unexpected payload.
pub(crate) fn bracket_ipv6_for_wire(ip: &str) -> String {
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(_)) => format!("[{}]", ip),
        _ => ip.to_string(),
    }
}

pub(crate) fn looks_binary(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if std::str::from_utf8(bytes).is_err() {
        return true;
    }

    let mut suspicious = 0usize;
    for &byte in bytes {
        if byte == 0 {
            return true;
        }
        let is_allowed_control = matches!(byte, b'\n' | b'\r' | b'\t' | 0x08 | 0x0C);
        if byte < 0x20 && !is_allowed_control {
            suspicious += 1;
        }
    }

    suspicious * 8 > bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn parses_bracketed_ipv6_host_port() {
        assert_eq!(
            parse_host_port("[::1]:8443", "https"),
            ("::1".to_string(), 8443)
        );
    }

    #[test]
    fn parse_connect_host_handles_bracketed_ipv6() {
        assert_eq!(parse_connect_host("[::1]:443").unwrap(), "::1".to_string());
        assert_eq!(
            parse_connect_host("api.example.com:443").unwrap(),
            "api.example.com".to_string()
        );
    }

    #[test]
    fn parses_host_port_with_explicit_port() {
        assert_eq!(
            parse_host_port("api.example.com:8443", "https"),
            ("api.example.com".to_string(), 8443)
        );
    }

    #[test]
    fn parses_host_port_falls_back_to_default() {
        assert_eq!(
            parse_host_port("api.example.com", "https"),
            ("api.example.com".to_string(), 443)
        );
        assert_eq!(
            parse_host_port("api.example.com", "http"),
            ("api.example.com".to_string(), 80)
        );
    }

    #[test]
    fn host_header_omits_default_port() {
        assert_eq!(host_header("a", 80, "http"), "a");
        assert_eq!(host_header("a", 443, "https"), "a");
        assert_eq!(host_header("a", 8443, "https"), "a:8443");
    }

    #[test]
    fn upstream_path_handles_query_and_empty() {
        let uri: Uri = "/foo?x=1".parse().unwrap();
        assert_eq!(upstream_path(&uri), "/foo?x=1");

        let uri: Uri = "http://h/?q=1".parse().unwrap();
        assert_eq!(upstream_path(&uri), "/?q=1");

        let uri: Uri = "/".parse().unwrap();
        assert_eq!(upstream_path(&uri), "/");
    }

    #[test]
    fn host_and_port_prefers_uri_then_header() {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static("fallback.example:1234"));

        let with_authority: Uri = "http://primary.example:8080/abc".parse().unwrap();
        assert_eq!(
            host_and_port(&with_authority, &headers).as_deref(),
            Some("primary.example:8080")
        );

        let without_authority: Uri = "/abc".parse().unwrap();
        assert_eq!(
            host_and_port(&without_authority, &headers).as_deref(),
            Some("fallback.example:1234")
        );
    }

    #[test]
    fn build_upstream_uri_round_trips() {
        let uri = build_upstream_uri("https", "api.example.com", 443, "/v1/x?a=1").unwrap();
        assert_eq!(uri.to_string(), "https://api.example.com:443/v1/x?a=1");
    }

    #[test]
    fn looks_binary_detects_null_byte() {
        assert!(looks_binary(b"hello\x00world"));
    }

    #[test]
    fn looks_binary_accepts_utf8() {
        assert!(!looks_binary("hello world\nplain text".as_bytes()));
    }

    #[test]
    fn preview_body_truncates_and_marks_text() {
        let preview = preview_body(b"hello world", 5);
        assert!(preview.truncated);
        assert_eq!(preview.size, 11);
        assert_eq!(preview.text, "hello");
        assert!(!preview.is_binary);
        assert_eq!(preview.summary, "utf-8 text");
    }

    #[test]
    fn preview_body_handles_binary() {
        let preview = preview_body(&[0u8, 1, 2, 3], 64);
        assert!(preview.is_binary);
        assert!(preview.text.starts_with("00 01 02 03"));
    }

    #[test]
    fn preserving_binary_preview_keeps_all_captured_bytes_as_base64() {
        let preview = preview_body_preserving_binary(&[0u8, 1, 2, 3, 0xff], 64);
        assert!(preview.is_binary);
        assert_eq!(preview.summary, "binary preview (base64)");
        assert_eq!(preview.text, "base64:AAECA/8=");
    }

    #[test]
    fn invalid_utf8_is_binary_even_without_control_bytes() {
        assert!(looks_binary(&[0xff, 0xd8, 0xff, 0xe0]));
    }

    #[test]
    fn bracket_ipv6_for_wire_brackets_v6_only() {
        assert_eq!(bracket_ipv6_for_wire("::1"), "[::1]");
        assert_eq!(bracket_ipv6_for_wire("fe80::1234%eth0"), "fe80::1234%eth0");
        assert_eq!(bracket_ipv6_for_wire("192.168.1.1"), "192.168.1.1");
        assert_eq!(bracket_ipv6_for_wire("nonsense"), "nonsense");
    }

    #[test]
    fn preview_body_handles_empty() {
        let preview = preview_body(&[], 16);
        assert_eq!(preview.size, 0);
        assert!(!preview.truncated);
        assert_eq!(preview.summary, "empty");
    }
}
