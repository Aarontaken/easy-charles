//! Forwards a captured request to its real upstream and records the
//! request/response pair as a [`Session`].

use std::io::{self, Read as _};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use anyhow::Result;
use easy_charles_core::mock::MockRule;
use easy_charles_core::model::{BodyPreview, Session};
use easy_charles_core::storage::SessionStore;
use http::header::HOST;
use http::{Request, Response, StatusCode};
use http_body::{Body, Frame, SizeHint};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::runtime::ProxyRuntime;
use crate::time::rfc3339_now;
use crate::util::{
    build_upstream_uri, headers_to_vec, host_and_port, host_header, parse_host_port, preview_body,
    preview_body_preserving_binary, upstream_path,
};
use crate::web;
use crate::ProxyBody;

/// How long to wait for the upstream to send back the first response byte.
const UPSTREAM_RESPONSE_TIMEOUT: Duration = Duration::from_secs(30);
/// Decompress `data` according to the `Content-Encoding` value (WebUI preview only).
///
/// Supports `gzip`, `x-gzip`, and `deflate`. Any other encoding (including
/// `br` / `zstd`) is returned as-is. The MITM client always receives the
/// upstream wire bytes and original headers unchanged.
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

/// Split a fully-buffered upstream response into session/preview vs client parts.
///
/// The MITM client must receive the wire body and original headers unchanged.
/// Only the WebUI preview is decompressed.
#[cfg(test)]
struct BufferedResponseParts {
    stored_headers: Vec<easy_charles_core::model::Header>,
    response_body_preview: BodyPreview,
    client_headers: Vec<easy_charles_core::model::Header>,
    client_body: bytes::Bytes,
}

#[cfg(test)]
fn prepare_buffered_response(
    response_headers_raw: Vec<easy_charles_core::model::Header>,
    wire_bytes: bytes::Bytes,
    content_encoding: Option<&str>,
    max_body_bytes: usize,
) -> BufferedResponseParts {
    let preview_bytes =
        decompress_body(&wire_bytes, content_encoding).unwrap_or_else(|_| wire_bytes.clone());
    let response_body_preview = if should_preserve_binary_preview(&response_headers_raw) {
        preview_body_preserving_binary(&preview_bytes, max_body_bytes)
    } else {
        preview_body(&preview_bytes, max_body_bytes)
    };
    BufferedResponseParts {
        stored_headers: response_headers_raw.clone(),
        response_body_preview,
        client_headers: response_headers_raw,
        client_body: wire_bytes,
    }
}

struct StreamingCaptureBody<S, B = Incoming>
where
    S: SessionStore + 'static,
{
    inner: B,
    runtime: Arc<ProxyRuntime<S>>,
    request_id: String,
    started_at_str: String,
    started_at: Instant,
    client_addr: SocketAddr,
    scheme: String,
    method: String,
    host: String,
    port: u16,
    path: String,
    status_code: u16,
    request_headers: Vec<easy_charles_core::model::Header>,
    request_body_preview: BodyPreview,
    response_headers: Vec<easy_charles_core::model::Header>,
    content_encoding: Option<String>,
    max_body_bytes: usize,
    max_capture_bytes: usize,
    preserve_binary: bool,
    captured: Vec<u8>,
    total_wire_size: usize,
    capture_truncated: bool,
    finished: bool,
}

struct ResponseChannelBody {
    rx: mpsc::Receiver<io::Result<Frame<bytes::Bytes>>>,
}

impl Body for ResponseChannelBody {
    type Data = bytes::Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Pin::new(&mut self.rx).poll_recv(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.rx.is_closed() && self.rx.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::default()
    }
}

#[derive(Clone)]
struct SharedBodyCapture {
    inner: Arc<Mutex<BodyCaptureState>>,
}

struct BodyCaptureState {
    max_body_bytes: usize,
    preserve_binary: bool,
    captured: Vec<u8>,
    total_size: usize,
    truncated: bool,
    finished: bool,
}

impl SharedBodyCapture {
    fn new(max_body_bytes: usize, preserve_binary: bool) -> Self {
        Self {
            inner: Arc::new(Mutex::new(BodyCaptureState {
                max_body_bytes,
                preserve_binary,
                captured: Vec::new(),
                total_size: 0,
                truncated: false,
                finished: false,
            })),
        }
    }

    fn capture_chunk(&self, chunk: &bytes::Bytes) {
        let mut state = self.inner.lock().expect("body capture poisoned");
        state.total_size = state.total_size.saturating_add(chunk.len());
        let remaining = state.max_body_bytes.saturating_sub(state.captured.len());
        if remaining == 0 {
            state.truncated = true;
            return;
        }
        let take = remaining.min(chunk.len());
        state.captured.extend_from_slice(&chunk[..take]);
        if take < chunk.len() {
            state.truncated = true;
        }
    }

    fn finish(&self) {
        let mut state = self.inner.lock().expect("body capture poisoned");
        state.finished = true;
    }

    fn preview(&self) -> BodyPreview {
        let state = self.inner.lock().expect("body capture poisoned");
        preview_body_with_size(
            &state.captured,
            state.total_size,
            state.truncated,
            state.max_body_bytes,
            state.preserve_binary,
        )
    }
}

struct RequestCaptureBody<B> {
    inner: B,
    capture: SharedBodyCapture,
    finished: bool,
}

impl<B> RequestCaptureBody<B> {
    fn new(inner: B, capture: SharedBodyCapture) -> Self {
        Self {
            inner,
            capture,
            finished: false,
        }
    }

    fn finish(&mut self) {
        if !self.finished {
            self.finished = true;
            self.capture.finish();
        }
    }
}

impl<B> Drop for RequestCaptureBody<B> {
    fn drop(&mut self) {
        self.finish();
    }
}

impl<B> Body for RequestCaptureBody<B>
where
    B: Body<Data = bytes::Bytes> + Unpin,
    B::Error: std::error::Error + 'static,
{
    type Data = bytes::Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if frame.is_data() {
                    let data = frame.into_data().expect("checked is_data");
                    self.capture.capture_chunk(&data);
                    Poll::Ready(Some(Ok(Frame::data(data))))
                } else {
                    Poll::Ready(Some(Ok(frame.map_data(|data| data))))
                }
            }
            Poll::Ready(Some(Err(error))) => {
                let description = describe_error_chain(&error);
                self.finish();
                Poll::Ready(Some(Err(io::Error::other(description))))
            }
            Poll::Ready(None) => {
                self.finish();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.finished || self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl<S, B> StreamingCaptureBody<S, B>
where
    S: SessionStore + 'static,
{
    #[allow(clippy::too_many_arguments)]
    fn new(
        inner: B,
        runtime: Arc<ProxyRuntime<S>>,
        request_id: String,
        started_at_str: String,
        started_at: Instant,
        client_addr: SocketAddr,
        scheme: String,
        method: String,
        host: String,
        port: u16,
        path: String,
        status_code: u16,
        request_headers: Vec<easy_charles_core::model::Header>,
        request_body_preview: BodyPreview,
        response_headers: Vec<easy_charles_core::model::Header>,
        content_encoding: Option<String>,
        max_body_bytes: usize,
        max_wire_body_bytes: usize,
    ) -> Self {
        let max_capture_bytes = if content_encoding.is_some() {
            max_wire_body_bytes
        } else {
            max_body_bytes
        };
        let preserve_binary = should_preserve_binary_preview(&response_headers);
        Self {
            inner,
            runtime,
            request_id,
            started_at_str,
            started_at,
            client_addr,
            scheme,
            method,
            host,
            port,
            path,
            status_code,
            request_headers,
            request_body_preview,
            response_headers,
            content_encoding,
            max_body_bytes,
            max_capture_bytes,
            preserve_binary,
            captured: Vec::new(),
            total_wire_size: 0,
            capture_truncated: false,
            finished: false,
        }
    }

    fn capture_chunk(&mut self, chunk: &bytes::Bytes) {
        self.total_wire_size = self.total_wire_size.saturating_add(chunk.len());
        let remaining = self.max_capture_bytes.saturating_sub(self.captured.len());
        if remaining == 0 {
            self.capture_truncated = true;
            return;
        }
        let take = remaining.min(chunk.len());
        self.captured.extend_from_slice(&chunk[..take]);
        if take < chunk.len() {
            self.capture_truncated = true;
        }
    }

    fn finish(&mut self, error: Option<String>) {
        if self.finished {
            return;
        }
        self.finished = true;
        let response_body_preview = response_preview_from_capture(
            &self.captured,
            self.total_wire_size,
            self.capture_truncated,
            self.content_encoding.as_deref(),
            self.max_body_bytes,
            self.preserve_binary,
        );
        self.runtime.update_session(Session {
            id: self.request_id.clone(),
            started_at: self.started_at_str.clone(),
            duration_ms: Some(self.started_at.elapsed().as_millis()),
            client_addr: self.client_addr.to_string(),
            scheme: self.scheme.clone(),
            method: self.method.clone(),
            host: self.host.clone(),
            port: self.port,
            path: self.path.clone(),
            status_code: Some(self.status_code),
            request_headers: self.request_headers.clone(),
            request_body_preview: self.request_body_preview.clone(),
            response_headers: self.response_headers.clone(),
            response_body_preview,
            ws_messages: None,
            error,
        });
    }
}

impl<S, B> Drop for StreamingCaptureBody<S, B>
where
    S: SessionStore + 'static,
{
    fn drop(&mut self) {
        if !self.finished {
            self.finish(Some(
                "response body stream ended before upstream completed".to_string(),
            ));
        }
    }
}

impl<S, B> Body for StreamingCaptureBody<S, B>
where
    S: SessionStore + 'static,
    B: Body<Data = bytes::Bytes> + Unpin,
    B::Error: std::error::Error + 'static,
{
    type Data = bytes::Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if frame.is_data() {
                    let data = frame.into_data().expect("checked is_data");
                    self.capture_chunk(&data);
                    Poll::Ready(Some(Ok(Frame::data(data))))
                } else {
                    Poll::Ready(Some(Ok(frame.map_data(|data| data))))
                }
            }
            Poll::Ready(Some(Err(error))) => {
                let description = describe_error_chain(&error);
                self.finish(Some(description.clone()));
                Poll::Ready(Some(Err(io::Error::other(description))))
            }
            Poll::Ready(None) => {
                self.finish(None);
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.finished || self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

async fn forward_response_body<S, B>(
    mut body: StreamingCaptureBody<S, B>,
    tx: mpsc::Sender<io::Result<Frame<bytes::Bytes>>>,
    mut media_capture: Option<crate::media::MediaCapture>,
) where
    S: SessionStore + 'static,
    B: Body<Data = bytes::Bytes> + Unpin,
    B::Error: std::error::Error + 'static,
{
    let runtime = Arc::clone(&body.runtime);
    let request_id = body.request_id.clone();
    let mut client_open = true;
    let mut stream_error = None;

    while let Some(frame) = body.frame().await {
        match frame {
            Ok(frame) => {
                if let (Some(capture), Some(data)) = (&mut media_capture, frame.data_ref()) {
                    capture.write_chunk(data).await;
                }
                if client_open && tx.send(Ok(frame)).await.is_err() {
                    client_open = false;
                }
            }
            Err(error) => {
                stream_error = Some(error.to_string());
                if client_open {
                    let _ = tx.send(Err(error)).await;
                }
                break;
            }
        }
    }

    if let Some(capture) = media_capture {
        capture.finish(stream_error).await;
        if let Some(session) = runtime.get_session(&request_id) {
            runtime.update_session(session);
        }
    }
}

fn response_preview_from_capture(
    captured: &[u8],
    total_wire_size: usize,
    capture_truncated: bool,
    content_encoding: Option<&str>,
    max_body_bytes: usize,
    preserve_binary: bool,
) -> BodyPreview {
    if !capture_truncated {
        let preview_bytes = decompress_body(captured, content_encoding)
            .unwrap_or_else(|_| bytes::Bytes::copy_from_slice(captured));
        return preview_body_with_size(
            &preview_bytes,
            preview_bytes.len(),
            false,
            max_body_bytes,
            preserve_binary,
        );
    }

    if content_encoding.is_some() {
        return BodyPreview {
            size: total_wire_size,
            truncated: true,
            is_binary: true,
            summary: "compressed response preview truncated".to_string(),
            text: captured
                .iter()
                .take(64)
                .map(|byte| format!("{byte:02x}"))
                .collect::<Vec<_>>()
                .join(" "),
        };
    }

    preview_body_with_size(
        captured,
        total_wire_size,
        true,
        max_body_bytes,
        preserve_binary,
    )
}

fn preview_body_with_size(
    body: &[u8],
    actual_size: usize,
    force_truncated: bool,
    max_body_bytes: usize,
    preserve_binary: bool,
) -> BodyPreview {
    let mut preview = if preserve_binary {
        preview_body_preserving_binary(body, max_body_bytes)
    } else {
        preview_body(body, max_body_bytes)
    };
    preview.size = actual_size;
    preview.truncated = force_truncated || actual_size > max_body_bytes;
    preview
}

fn should_preserve_binary_preview(headers: &[easy_charles_core::model::Header]) -> bool {
    let content_type = headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case("content-type"))
        .map(|header| {
            header
                .value
                .split(';')
                .next()
                .unwrap_or(&header.value)
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    content_type.starts_with("multipart/")
        || content_type.starts_with("image/")
        || content_type.starts_with("audio/")
        || content_type.starts_with("video/")
        || content_type == "application/pdf"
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
    request_body_preview: SharedBodyCapture,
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

/// Drain a mocked request body, wait for the configured latency, record the
/// completed session, and return the synthetic response. Like upstream work,
/// this runs in its own task so capture still completes if the client leaves.
async fn do_mock_and_record<S>(
    runtime: Arc<ProxyRuntime<S>>,
    body: Incoming,
    meta: RequestMeta,
    rule: MockRule,
    tx: oneshot::Sender<Response<ProxyBody>>,
) where
    S: SessionStore + 'static,
{
    let mut body = RequestCaptureBody::new(body, meta.request_body_preview.clone());
    while let Some(frame) = body.frame().await {
        if let Err(error) = frame {
            let description = describe_error_chain(&error);
            runtime.update_session(Session {
                id: meta.id,
                started_at: meta.started_at_str,
                duration_ms: Some(meta.started_at.elapsed().as_millis()),
                client_addr: meta.client_addr.to_string(),
                scheme: meta.scheme,
                method: meta.method,
                host: meta.host,
                port: meta.port,
                path: meta.path,
                status_code: None,
                request_headers: meta.request_headers,
                request_body_preview: meta.request_body_preview.preview(),
                response_headers: vec![],
                response_body_preview: empty_body_preview(),
                ws_messages: None,
                error: Some(description.clone()),
            });
            let response = web::response(
                StatusCode::BAD_REQUEST,
                "text/plain; charset=utf-8",
                format!("proxy error while reading mocked request: {description}"),
            )
            .unwrap_or_else(|_| gateway_error_response());
            let _ = tx.send(response);
            return;
        }
    }

    if rule.response.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(rule.response.delay_ms)).await;
    }

    let response_body = rule.response.body_bytes();
    let mut builder = Response::builder().status(rule.response.status);
    let has_content_type = rule
        .response
        .headers
        .keys()
        .any(|name| name.eq_ignore_ascii_case("content-type"));
    for (name, value) in &rule.response.headers {
        builder = builder.header(name, value);
    }
    if !has_content_type {
        if rule.response.json.is_some() {
            builder = builder.header("Content-Type", "application/json; charset=utf-8");
        } else if rule.response.body.is_some() {
            builder = builder.header("Content-Type", "text/plain; charset=utf-8");
        }
    }
    builder = builder
        .header("Content-Length", response_body.len().to_string())
        .header("X-Easy-Charles-Mock", "true")
        .header("X-Easy-Charles-Mock-Rule-Id", &rule.id)
        .header(
            "X-Easy-Charles-Mock-Rule",
            encode_mock_rule_header(&rule.name),
        );

    let response = match builder.body(crate::proxy_body::fixed(response_body.clone())) {
        Ok(response) => response,
        Err(error) => {
            let description = format!("failed to build mock response: {error}");
            runtime.update_session(Session {
                id: meta.id,
                started_at: meta.started_at_str,
                duration_ms: Some(meta.started_at.elapsed().as_millis()),
                client_addr: meta.client_addr.to_string(),
                scheme: meta.scheme,
                method: meta.method,
                host: meta.host,
                port: meta.port,
                path: meta.path,
                status_code: None,
                request_headers: meta.request_headers,
                request_body_preview: meta.request_body_preview.preview(),
                response_headers: vec![],
                response_body_preview: empty_body_preview(),
                ws_messages: None,
                error: Some(description),
            });
            let _ = tx.send(gateway_error_response());
            return;
        }
    };
    let response_headers = headers_to_vec(response.headers());
    let response_body_preview = if should_preserve_binary_preview(&response_headers) {
        preview_body_preserving_binary(&response_body, runtime.config.max_body_bytes)
    } else {
        preview_body(&response_body, runtime.config.max_body_bytes)
    };
    runtime.update_session(Session {
        id: meta.id,
        started_at: meta.started_at_str,
        duration_ms: Some(meta.started_at.elapsed().as_millis()),
        client_addr: meta.client_addr.to_string(),
        scheme: meta.scheme,
        method: meta.method,
        host: meta.host,
        port: meta.port,
        path: meta.path,
        status_code: Some(rule.response.status),
        request_headers: meta.request_headers,
        request_body_preview: meta.request_body_preview.preview(),
        response_headers,
        response_body_preview,
        ws_messages: None,
        error: None,
    });
    let _ = tx.send(response);
}

/// Header values must be ASCII. Percent-encoding keeps arbitrary user-facing
/// rule names diagnosable without rejecting names such as Chinese text.
fn encode_mock_rule_header(name: &str) -> String {
    let mut encoded = String::with_capacity(name.len());
    for byte in name.bytes() {
        if matches!(byte, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b' ' | b'-' | b'_' | b'.') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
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
        request_body_preview: meta.request_body_preview.preview(),
        response_headers: vec![],
        response_body_preview: empty_body_preview(),
        ws_messages: None,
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

    crate::throttle::delay_before_upstream_request(&runtime.throttle).await;

    // --- upstream request with timeout ---
    let response_result = tokio::time::timeout(
        UPSTREAM_RESPONSE_TIMEOUT,
        runtime.client.request(upstream_request),
    )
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
                request_body_preview: request_body_preview.preview(),
                response_headers: vec![],
                response_body_preview: empty_body_preview(),
                ws_messages: None,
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

            let response_content_type =
                easy_charles_core::model::parse_content_type(&response_headers_raw);
            let media_capture = match response_content_type.as_deref() {
                Some(content_type) => {
                    runtime
                        .media_bodies
                        .begin_capture(&request_id, content_type, content_encoding.as_deref())
                        .await
                }
                None => None,
            };

            let response_body = StreamingCaptureBody::new(
                response.into_body(),
                Arc::clone(runtime),
                request_id,
                started_at_str,
                started_at,
                client_addr,
                scheme,
                method,
                host,
                port,
                path,
                status.as_u16(),
                request_headers,
                request_body_preview.preview(),
                response_headers_raw.clone(),
                content_encoding,
                runtime.config.max_body_bytes,
                runtime.config.max_wire_body_bytes,
            );
            let (body_tx, body_rx) = mpsc::channel(8);
            tokio::spawn(forward_response_body(response_body, body_tx, media_capture));
            let mut builder = Response::builder().status(status);
            for header in &response_headers_raw {
                builder = builder.header(&header.name, &header.value);
            }
            builder
                .body(ResponseChannelBody { rx: body_rx }.boxed())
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
                request_body_preview: request_body_preview.preview(),
                response_headers: vec![],
                response_body_preview: empty_body_preview(),
                ws_messages: None,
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

    let (parts, body) = request.into_parts();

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
    let request_body_preview = SharedBodyCapture::new(
        runtime.config.max_body_bytes,
        should_preserve_binary_preview(&request_headers),
    );

    let matched_mock = runtime.mocks.find_match(
        &scheme,
        &parts.method,
        &host,
        port,
        parts.uri.path(),
        parts.uri.query(),
        &parts.headers,
    );

    let meta = RequestMeta {
        id: request_id,
        started_at_str: rfc3339_now(),
        started_at,
        client_addr,
        scheme: scheme.clone(),
        method: parts.method.as_str().to_string(),
        host: host.clone(),
        port,
        path,
        request_headers,
        request_body_preview: request_body_preview.clone(),
    };

    // Insert a pending session immediately so both real and mocked requests
    // appear in the WebUI as soon as they arrive.
    runtime.record_session(pending_session(&meta));

    if let Some(rule) = matched_mock {
        let (tx, rx) = oneshot::channel();
        tokio::spawn(do_mock_and_record(
            Arc::clone(runtime),
            body,
            meta,
            rule,
            tx,
        ));
        let response = rx.await.unwrap_or_else(|_| gateway_error_response());
        let (parts, body) = response.into_parts();
        let throttled = crate::throttle::ThrottledBody::new(body, runtime.throttle.clone());
        return Ok(http::Response::from_parts(parts, throttled.boxed()));
    }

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
    let upstream_body = RequestCaptureBody::new(body, request_body_preview.clone());
    let upstream_body =
        crate::throttle::UploadThrottledBody::new(upstream_body, runtime.throttle.clone()).boxed();
    let upstream_request = builder.body(upstream_body)?;

    // Spawn the upstream round-trip and session update in an independent
    // task. This task is NOT tied to the client connection — even if the
    // phone drops the connection before the server responds, the task keeps
    // running and updates the session with the final result.
    let (tx, rx) = oneshot::channel();
    tokio::spawn(do_upstream_and_record(
        Arc::clone(runtime),
        upstream_request,
        meta,
        tx,
    ));

    // Wrap the response body with throttling when enabled.
    let response = rx.await.unwrap_or_else(|_| gateway_error_response());
    let (parts, body) = response.into_parts();
    let throttled = crate::throttle::ThrottledBody::new(body, runtime.throttle.clone());
    Ok(http::Response::from_parts(parts, throttled.boxed()))
}
#[cfg(test)]
mod tests {
    use super::{
        describe_error_chain, forward_response_body, prepare_buffered_response,
        response_preview_from_capture, StreamingCaptureBody,
    };
    use easy_charles_core::config::ProxyConfig;
    use easy_charles_core::model::Header;
    use easy_charles_core::storage::{MemorySessionStore, SessionStore};
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use http_body_util::{BodyExt, Full};
    use std::io::{self, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::Arc;
    use std::sync::Once;
    use std::time::Instant;
    use tokio::sync::mpsc;

    static RUSTLS_PROVIDER: Once = Once::new();

    fn gzip_bytes(plain: &str) -> bytes::Bytes {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(plain.as_bytes()).expect("gzip write");
        bytes::Bytes::from(enc.finish().expect("gzip finish"))
    }

    fn header(name: &str, value: &str) -> Header {
        Header {
            name: name.to_string(),
            value: value.to_string(),
        }
    }

    fn has_header<'a>(headers: &'a [Header], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value.as_str())
    }

    fn ensure_rustls_provider() {
        RUSTLS_PROVIDER.call_once(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
    }

    /// Regression for 0dce79d: must not strip TE / rewrite CL while forwarding.
    #[test]
    fn buffered_chunked_gzip_keeps_wire_body_and_original_headers_for_client() {
        let plain = r#"{"ok":true}"#;
        let wire = gzip_bytes(plain);
        let headers = vec![
            header("Transfer-Encoding", "chunked"),
            header("Content-Encoding", "gzip"),
            header("Content-Type", "application/json"),
        ];

        let parts = prepare_buffered_response(headers, wire.clone(), Some("gzip"), 1024 * 1024);

        assert_eq!(parts.client_body, wire);
        assert_eq!(
            has_header(&parts.client_headers, "Transfer-Encoding"),
            Some("chunked")
        );
        assert_eq!(
            has_header(&parts.client_headers, "Content-Encoding"),
            Some("gzip")
        );
        assert!(has_header(&parts.client_headers, "Content-Length").is_none());

        assert_eq!(parts.response_body_preview.text, plain);
        assert_eq!(
            has_header(&parts.stored_headers, "Transfer-Encoding"),
            Some("chunked")
        );
    }

    #[test]
    fn streaming_preview_truncates_large_plain_body_without_error() {
        let preview = response_preview_from_capture(b"abcdef", 20, true, None, 6, false);

        assert_eq!(preview.size, 20);
        assert!(preview.truncated);
        assert!(!preview.is_binary);
        assert_eq!(preview.text, "abcdef");
    }

    #[test]
    fn request_capture_tracks_large_upload_without_wire_limit_error() {
        let capture = super::SharedBodyCapture::new(4, false);

        capture.capture_chunk(&bytes::Bytes::from_static(b"abc"));
        capture.capture_chunk(&bytes::Bytes::from_static(b"defgh"));
        capture.finish();
        let preview = capture.preview();

        assert_eq!(preview.size, 8);
        assert!(preview.truncated);
        assert_eq!(preview.text, "abcd");
    }

    #[test]
    fn multipart_request_capture_preserves_binary_preview_for_webui() {
        let capture = super::SharedBodyCapture::new(1024, true);
        capture.capture_chunk(&bytes::Bytes::from_static(
            b"--demo\r\nContent-Disposition: form-data; name=\"image\"; filename=\"a.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n\xff\xd8\xff\xe0\r\n--demo--\r\n",
        ));
        capture.finish();

        let preview = capture.preview();
        assert!(preview.is_binary);
        assert_eq!(preview.summary, "binary preview (base64)");
        assert!(preview.text.starts_with("base64:"));
    }

    #[test]
    fn renderable_content_types_opt_into_full_binary_preview() {
        assert!(super::should_preserve_binary_preview(&[header(
            "Content-Type",
            "multipart/form-data; boundary=demo"
        )]));
        assert!(super::should_preserve_binary_preview(&[header(
            "Content-Type",
            "image/png"
        )]));
        assert!(!super::should_preserve_binary_preview(&[header(
            "Content-Type",
            "application/octet-stream"
        )]));
    }

    #[tokio::test]
    async fn response_body_drain_finishes_session_after_receiver_drops() {
        ensure_rustls_provider();
        let store = Arc::new(MemorySessionStore::new(8));
        let tempdir = tempfile::tempdir().unwrap();
        let config = ProxyConfig {
            data_dir: tempdir.path().to_path_buf(),
            ..ProxyConfig::default()
        };
        let runtime = Arc::new(crate::ProxyRuntime::new(config, store.clone()).unwrap());
        let request_id = "drop-receiver".to_string();
        let response_body = StreamingCaptureBody::new(
            Full::new(bytes::Bytes::from_static(b"ok")).boxed(),
            runtime,
            request_id.clone(),
            "2026-06-05T00:00:00Z".to_string(),
            Instant::now(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 12345),
            "https".to_string(),
            "POST".to_string(),
            "sentry-internet-next.yuanfudao.com".to_string(),
            443,
            "/api/1189/envelope/".to_string(),
            200,
            vec![],
            super::empty_body_preview(),
            vec![],
            None,
            1024,
            1024,
        );
        let (tx, rx) = mpsc::channel(1);
        drop(rx);

        forward_response_body(response_body, tx, None).await;

        let session = store.get(&request_id).expect("session updated");
        assert_eq!(session.error, None);
        assert_eq!(session.response_body_preview.text, "ok");
        assert_eq!(session.response_body_preview.size, 2);
    }

    #[test]
    fn streaming_preview_decodes_complete_gzip_body() {
        let plain = "hello from gzip";
        let wire = gzip_bytes(plain);

        let preview =
            response_preview_from_capture(&wire, wire.len(), false, Some("gzip"), 1024, false);

        assert_eq!(preview.size, plain.len());
        assert!(!preview.truncated);
        assert_eq!(preview.text, plain);
    }

    #[test]
    fn streaming_preview_marks_truncated_compressed_body() {
        let wire = gzip_bytes("this payload is bigger than the capture limit");

        let preview =
            response_preview_from_capture(&wire[..8], wire.len(), true, Some("gzip"), 4, false);

        assert_eq!(preview.size, wire.len());
        assert!(preview.truncated);
        assert!(preview.is_binary);
        assert_eq!(preview.summary, "compressed response preview truncated");
        assert!(!preview.text.is_empty());
    }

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
