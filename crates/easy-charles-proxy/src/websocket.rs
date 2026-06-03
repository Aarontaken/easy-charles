//! WebSocket interception: upgrade interception, bidirectional frame
//! forwarding, per-frame capture, and real-time event publishing.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use easy_charles_core::model::{BodyPreview, Session, WsDirection, WsMessage, WsOpcode};
use easy_charles_core::storage::SessionStore;
use futures_util::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::upgrade;
use hyper_util::rt::TokioIo;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use uuid::Uuid;

use crate::events::ProxyEvent;
use crate::runtime::ProxyRuntime;
use crate::time::rfc3339_now;
use crate::util::{
    build_upstream_uri, headers_to_vec, host_and_port, host_header, parse_host_port,
    preview_body_tail, upstream_path,
};

/// Idle timeout for an active WebSocket connection with no frame activity.
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) async fn handle_websocket_upgrade<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    request: Request<Incoming>,
    client_addr: SocketAddr,
    scheme: &str,
    forced_host: Option<String>,
) -> Result<Response<crate::ProxyBody>>
where
    S: SessionStore + 'static,
{
    let (parts, _body) = request.into_parts();

    let host_and_port_str = forced_host
        .clone()
        .unwrap_or_else(|| host_and_port(&parts.uri, &parts.headers).unwrap_or_default());
    let (host, port) = parse_host_port(&host_and_port_str, scheme);
    let path = upstream_path(&parts.uri);
    let upstream_uri = build_upstream_uri(scheme, &host, port, &path)?;

    let request_headers = headers_to_vec(&parts.headers);
    let request_id = Uuid::new_v4().to_string();
    let started_at_str = rfc3339_now();
    let started_at = Instant::now();

    // Insert a pending WS session so the WebUI sees it immediately.
    let pending = Session {
        id: request_id.clone(),
        started_at: started_at_str.clone(),
        duration_ms: None,
        client_addr: client_addr.to_string(),
        scheme: scheme.to_string(),
        method: parts.method.as_str().to_string(),
        host: host.clone(),
        port,
        path: path.clone(),
        status_code: Some(101),
        request_headers,
        request_body_preview: BodyPreview {
            size: 0,
            truncated: false,
            is_binary: false,
            summary: "empty".into(),
            text: String::new(),
        },
        response_headers: vec![],
        response_body_preview: BodyPreview {
            size: 0,
            truncated: false,
            is_binary: false,
            summary: "empty".into(),
            text: String::new(),
        },
        error: None,
        ws_messages: Some(Vec::new()),
    };
    runtime.record_session(pending);

    // Build the upstream upgrade request.
    let mut builder = Request::builder()
        .method(parts.method.clone())
        .uri(upstream_uri)
        .version(parts.version);
    for (name, value) in &parts.headers {
        builder = builder.header(name, value);
    }
    builder = builder.header(http::header::HOST, host_header(&host, port, scheme));
    let upstream_request = builder
        .body(crate::proxy_body::empty())
        .map_err(|e| anyhow::anyhow!("build upstream WS request: {e}"))?;

    // Upgrade to upstream.
    let upstream_response = runtime
        .client
        .request(upstream_request)
        .await
        .map_err(|e| anyhow::anyhow!("upstream WS upgrade failed: {e}"))?;

    if upstream_response.status() != StatusCode::SWITCHING_PROTOCOLS {
        // Upstream didn't upgrade — pass through the response.
        let (resp_parts, resp_body) = upstream_response.into_parts();
        let body = resp_body
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))
            .boxed();
        return Ok(Response::from_parts(resp_parts, body));
    }

    let upstream_upgraded = upgrade::on(upstream_response)
        .await
        .map_err(|e| anyhow::anyhow!("upstream upgrade failed: {e}"))?;

    // Build the 101 response to send back to the client.
    let client_response = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .body(crate::proxy_body::empty())
        .unwrap();

    // Upgrade the client side.
    let client_upgraded = upgrade::on(client_response)
        .await
        .map_err(|e| anyhow::anyhow!("client upgrade failed: {e}"))?;

    // Build WebSocket streams using tokio-tungstenite.
    let ws_client = tokio_tungstenite::accept_async(TokioIo::new(client_upgraded))
        .await
        .map_err(|e| anyhow::anyhow!("WS accept client: {e}"))?;

    let request_uri = format!("{}://{}:{}{}", scheme, host, port, path);
    let ws_upstream = tokio_tungstenite::client_async(request_uri, TokioIo::new(upstream_upgraded))
        .await
        .map_err(|e| anyhow::anyhow!("WS connect upstream: {e}"))?
        .0;

    // Spawn the bidirectional relay loop.
    tokio::spawn(relay(
        runtime.clone(),
        request_id,
        started_at_str,
        started_at,
        client_addr,
        scheme.to_string(),
        host,
        port,
        path,
        ws_client,
        ws_upstream,
    ));

    // Return 101 to the caller. The actual upgraded connection is handled
    // by the spawned relay task.
    Ok(Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .body(crate::proxy_body::empty())
        .unwrap())
}

struct RelayState<S: SessionStore + 'static> {
    runtime: Arc<ProxyRuntime<S>>,
    session_id: String,
    started_at_str: String,
    started_at: Instant,
    client_addr: SocketAddr,
    scheme: String,
    host: String,
    port: u16,
    path: String,
    messages: Vec<WsMessage>,
    next_id: u64,
    total_payload_bytes: u64,
}

async fn relay<S>(
    runtime: Arc<ProxyRuntime<S>>,
    session_id: String,
    started_at_str: String,
    started_at: Instant,
    client_addr: SocketAddr,
    scheme: String,
    host: String,
    port: u16,
    path: String,
    mut ws_client: tokio_tungstenite::WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>,
    mut ws_upstream: tokio_tungstenite::WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>,
) where
    S: SessionStore + 'static,
{
    let mut state = RelayState {
        runtime: runtime.clone(),
        session_id,
        started_at_str,
        started_at,
        client_addr,
        scheme,
        host,
        port,
        path,
        messages: Vec::new(),
        next_id: 0,
        total_payload_bytes: 0,
    };

    let idle = tokio::time::sleep(WS_IDLE_TIMEOUT);
    tokio::pin!(idle);

    loop {
        tokio::select! {
            result = ws_client.next() => {
                match result {
                    Some(Ok(msg)) => {
                        idle.as_mut().reset(tokio::time::Instant::now() + WS_IDLE_TIMEOUT);
                        let is_close = matches!(&msg, WsMsg::Close(_));
                        state.record_and_forward(msg, WsDirection::ClientToServer, &mut ws_upstream).await;
                        if is_close {
                            state.flush_and_close().await;
                            break;
                        }
                    }
                    Some(Err(e)) => {
                        eprintln!("ws client read error: {e}");
                        state.flush_and_close().await;
                        break;
                    }
                    None => {
                        state.flush_and_close().await;
                        break;
                    }
                }
            }
            result = ws_upstream.next() => {
                match result {
                    Some(Ok(msg)) => {
                        idle.as_mut().reset(tokio::time::Instant::now() + WS_IDLE_TIMEOUT);
                        let is_close = matches!(&msg, WsMsg::Close(_));
                        state.record_and_forward(msg, WsDirection::ServerToClient, &mut ws_client).await;
                        if is_close {
                            state.flush_and_close().await;
                            break;
                        }
                    }
                    Some(Err(e)) => {
                        eprintln!("ws upstream read error: {e}");
                        state.flush_and_close().await;
                        break;
                    }
                    None => {
                        state.flush_and_close().await;
                        break;
                    }
                }
            }
            _ = &mut idle => {
                eprintln!("ws idle timeout for {}", state.session_id);
                let _ = ws_client.close(None).await;
                let _ = ws_upstream.close(None).await;
                state.flush_and_close().await;
                break;
            }
        }
    }
}

impl<S: SessionStore + 'static> RelayState<S> {
    async fn record_and_forward<W>(
        &mut self,
        msg: WsMsg,
        direction: WsDirection,
        target: &mut tokio_tungstenite::WebSocketStream<W>,
    ) where
        W: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let (opcode, payload) = match &msg {
            WsMsg::Text(t) => (WsOpcode::Text, Some(t.as_bytes().to_vec())),
            WsMsg::Binary(b) => (WsOpcode::Binary, Some(b.clone())),
            WsMsg::Ping(_) => (WsOpcode::Ping, None),
            WsMsg::Pong(_) => (WsOpcode::Pong, None),
            WsMsg::Close(_) => (WsOpcode::Close, None),
            WsMsg::Frame(_) => return,
        };

        if let Some(data) = &payload {
            let max_bytes = self.runtime.config.max_body_bytes;
            let preview = preview_body_tail(data, max_bytes);

            let ws_msg = WsMessage {
                id: self.next_id,
                timestamp: rfc3339_now(),
                direction: direction.clone(),
                opcode: opcode.clone(),
                payload_size: data.len() as u64,
                payload_preview: preview,
            };
            self.next_id += 1;
            self.total_payload_bytes += data.len() as u64;

            let max = self.runtime.config.max_body_bytes as u64;
            let mut evict_count = 0u64;
            while self.total_payload_bytes > max && !self.messages.is_empty() {
                let old = self.messages.remove(0);
                self.total_payload_bytes -= old.payload_size;
                evict_count += 1;
            }
            if evict_count > 0 {
                eprintln!(
                    "ws {} evicted {evict_count} old messages",
                    self.session_id
                );
            }

            self.messages.push(ws_msg.clone());

            self.runtime
                .events
                .publish(ProxyEvent::WsMessageReceived {
                    session_id: self.session_id.clone(),
                    message: ws_msg,
                });
        }

        if let Err(e) = target.send(msg).await {
            eprintln!("ws forward error: {e}");
        }
    }

    async fn flush_and_close(self) {
        let duration_ms = Some(self.started_at.elapsed().as_millis());
        let session = Session {
            id: self.session_id.clone(),
            started_at: self.started_at_str,
            duration_ms,
            client_addr: self.client_addr.to_string(),
            scheme: self.scheme,
            method: "GET".to_string(),
            host: self.host,
            port: self.port,
            path: self.path,
            status_code: Some(101),
            request_headers: vec![],
            request_body_preview: BodyPreview {
                size: 0,
                truncated: false,
                is_binary: false,
                summary: "empty".into(),
                text: String::new(),
            },
            response_headers: vec![],
            response_body_preview: BodyPreview {
                size: 0,
                truncated: false,
                is_binary: false,
                summary: "empty".into(),
                text: String::new(),
            },
            error: None,
            ws_messages: Some(self.messages),
        };
        self.runtime.update_session(session);
        self.runtime
            .events
            .publish(ProxyEvent::WsConnectionClosed {
                session_id: self.session_id,
            });
    }
}
