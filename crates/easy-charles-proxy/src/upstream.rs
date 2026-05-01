//! Upstream forwarding layer.
//!
//! The upstream HTTP client the proxy uses when it forwards a captured
//! request to the real origin server can operate in two modes:
//!
//! 1. **Direct**: the default. We resolve DNS and open TCP ourselves. This
//!    is what Charles/Proxyman do out of the box.
//!
//! 2. **Via upstream HTTP proxy**: when the user passes
//!    `--upstream-proxy 127.0.0.1:7897` (typically a ClashX/Surge HTTP
//!    proxy), we instead open TCP to that proxy, send `CONNECT host:port`,
//!    wait for a `200 Connection established`, then hand the tunnel back
//!    to hyper-rustls so TLS is negotiated inside the tunnel.
//!
//! That second mode is the only practical way to capture traffic for
//! domains whose DNS is broken in the user's network (GFW, split-horizon
//! DNS, corporate NAT) — the upstream proxy handles name resolution and
//! routing, and we stay a pure MITM.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use easy_charles_core::config::UpstreamProxyConfig;
use http::Uri;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tower_service::Service;

pub(crate) type ConnectorResponse = TokioIo<TcpStream>;
pub(crate) type ConnectorError = Box<dyn std::error::Error + Send + Sync>;

/// A hyper `Service<Uri>` that yields a `TcpStream` either directly or
/// via an HTTP CONNECT tunnel to an upstream proxy.
#[derive(Clone)]
pub(crate) struct MaybeProxyConnector {
    direct: HttpConnector,
    upstream: Option<UpstreamProxyConfig>,
}

impl MaybeProxyConnector {
    pub(crate) fn new(upstream: Option<UpstreamProxyConfig>) -> Self {
        let mut direct = HttpConnector::new();
        direct.enforce_http(false);
        Self { direct, upstream }
    }
}

impl Service<Uri> for MaybeProxyConnector {
    type Response = ConnectorResponse;
    type Error = ConnectorError;
    type Future =
        Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Service::<Uri>::poll_ready(&mut self.direct, cx).map_err(Into::into)
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        match self.upstream.clone() {
            None => {
                let fut = Service::<Uri>::call(&mut self.direct, dst);
                Box::pin(async move { fut.await.map_err(Into::into) })
            }
            Some(upstream) => Box::pin(connect_via_proxy(upstream, dst)),
        }
    }
}

async fn connect_via_proxy(
    upstream: UpstreamProxyConfig,
    dst: Uri,
) -> Result<ConnectorResponse, ConnectorError> {
    let target_host = dst
        .host()
        .ok_or_else(|| "request uri missing host".to_string())?
        .to_string();
    let target_port = dst.port_u16().unwrap_or_else(|| {
        if dst.scheme_str() == Some("https") {
            443
        } else {
            80
        }
    });

    let mut stream = TcpStream::connect((upstream.host.as_str(), upstream.port))
        .await
        .map_err(|error| {
            format!(
                "failed to reach upstream proxy {}: {error}",
                upstream.addr()
            )
        })?;

    let request = build_connect_request(&target_host, target_port);
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|error| format!("writing CONNECT to upstream proxy: {error}"))?;

    read_connect_response(&mut stream).await?;

    Ok(TokioIo::new(stream))
}

fn build_connect_request(host: &str, port: u16) -> String {
    format!(
        "CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\nProxy-Connection: keep-alive\r\n\r\n"
    )
}

async fn read_connect_response<S>(stream: &mut S) -> Result<(), ConnectorError>
where
    S: tokio::io::AsyncRead + Unpin,
{
    let mut buf = Vec::with_capacity(256);
    let mut chunk = [0u8; 256];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err("upstream proxy closed connection before sending CONNECT response".into());
        }
        buf.extend_from_slice(&chunk[..n]);

        if let Some(header_end) = find_header_end(&buf) {
            parse_connect_status(&buf[..header_end])?;
            // We read strictly up to the response header. Reading past
            // `\r\n\r\n` in small chunks means we won't accidentally
            // swallow bytes that belong to the inner protocol (TLS
            // ClientHello, plain HTTP request, ...), because the client
            // hasn't started writing yet.
            if header_end < buf.len() {
                return Err(format!(
                    "upstream proxy sent {} unexpected bytes after CONNECT response header",
                    buf.len() - header_end
                )
                .into());
            }
            return Ok(());
        }

        if buf.len() > 8 * 1024 {
            return Err("upstream proxy CONNECT response header exceeded 8KB".into());
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

fn parse_connect_status(header: &[u8]) -> Result<(), ConnectorError> {
    let first_line_end = header
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(header.len());
    let first_line = std::str::from_utf8(&header[..first_line_end])
        .unwrap_or("<non-utf8>")
        .trim_end_matches(['\r', '\n']);

    // Expected shape: "HTTP/1.1 200 Connection established".
    let mut parts = first_line.splitn(3, ' ');
    let _version = parts.next();
    let status = parts.next().unwrap_or("");
    if status == "200" {
        Ok(())
    } else {
        Err(format!("upstream proxy refused CONNECT: {first_line}").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn builds_standard_connect_request() {
        let req = build_connect_request("www.google.com", 443);
        assert!(req.starts_with("CONNECT www.google.com:443 HTTP/1.1\r\n"));
        assert!(req.contains("Host: www.google.com:443\r\n"));
        assert!(req.ends_with("\r\n\r\n"));
    }

    #[test]
    fn finds_header_terminator() {
        assert_eq!(find_header_end(b"HTTP/1.1 200 OK\r\n\r\n"), Some(19));
        assert_eq!(find_header_end(b"nope"), None);
    }

    #[test]
    fn accepts_200() {
        parse_connect_status(b"HTTP/1.1 200 Connection established\r\n\r\n").unwrap();
        parse_connect_status(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
    }

    #[test]
    fn rejects_non_200() {
        let err = parse_connect_status(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
            .unwrap_err();
        assert!(err.to_string().contains("407"));
    }

    #[tokio::test]
    async fn read_connect_response_accepts_clean_200() {
        let raw = b"HTTP/1.1 200 Connection established\r\nProxy-agent: test\r\n\r\n";
        let mut cursor = Cursor::new(raw.to_vec());
        read_connect_response(&mut cursor).await.unwrap();
    }

    #[tokio::test]
    async fn read_connect_response_rejects_eof() {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        let err = read_connect_response(&mut cursor).await.unwrap_err();
        assert!(err.to_string().contains("closed connection"));
    }

    #[tokio::test]
    async fn read_connect_response_detects_unexpected_trailing_bytes() {
        // If the proxy sends data past the header (e.g. a protocol
        // violation), we must not silently hand it to the TLS layer.
        let raw = b"HTTP/1.1 200 OK\r\n\r\nLEFTOVER";
        let mut cursor = Cursor::new(raw.to_vec());
        let err = read_connect_response(&mut cursor).await.unwrap_err();
        assert!(err.to_string().contains("unexpected bytes"));
    }

    /// End-to-end sanity check: run a tiny fake "HTTP proxy" on localhost,
    /// have the connector CONNECT through it to a fake origin, then exchange
    /// bytes in the tunnel. Guards the wire protocol regardless of hyper
    /// internals.
    #[tokio::test]
    async fn connect_via_proxy_establishes_working_tunnel() {
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            // Read the CONNECT request line + headers.
            let mut buf = Vec::new();
            let mut chunk = [0u8; 256];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let request = std::str::from_utf8(&buf).unwrap();
            assert!(request.starts_with("CONNECT example.test:8443 HTTP/1.1\r\n"));
            stream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .await
                .unwrap();
            // Now echo whatever flows through the tunnel.
            let mut echo = [0u8; 64];
            let n = stream.read(&mut echo).await.unwrap();
            stream.write_all(&echo[..n]).await.unwrap();
        });

        let upstream = UpstreamProxyConfig {
            host: proxy_addr.ip().to_string(),
            port: proxy_addr.port(),
        };
        let uri: Uri = "https://example.test:8443/".parse().unwrap();
        let io = connect_via_proxy(upstream, uri).await.unwrap();
        // Send bytes through the tunnel, expect them echoed back.
        let mut tcp = io.into_inner();
        tcp.write_all(b"PING").await.unwrap();
        let mut pong = [0u8; 4];
        tcp.read_exact(&mut pong).await.unwrap();
        assert_eq!(&pong, b"PING");

        server.await.unwrap();
    }

    #[tokio::test]
    async fn connect_via_proxy_propagates_non_200_status() {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut chunk = [0u8; 256];
            let _ = stream.read(&mut chunk).await.unwrap();
            let _ = stream
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
                .await;
        });

        let upstream = UpstreamProxyConfig {
            host: proxy_addr.ip().to_string(),
            port: proxy_addr.port(),
        };
        let uri: Uri = "https://blocked.test:443/".parse().unwrap();
        let err = connect_via_proxy(upstream, uri).await.unwrap_err();
        assert!(err.to_string().contains("502"));
    }
}
