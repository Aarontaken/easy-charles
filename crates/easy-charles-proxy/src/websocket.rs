//! WebSocket interception: upgrade interception, bidirectional frame
//! forwarding, per-frame capture, and real-time event publishing.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use easy_charles_core::model::{BodyPreview, Header, Session, WsDirection, WsMessage, WsOpcode};
use easy_charles_core::storage::SessionStore;
use futures_util::{SinkExt, StreamExt};
use http::{HeaderName, Request, Response, StatusCode};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper::upgrade;
use hyper_util::rt::TokioIo;
use tokio_tungstenite::tungstenite::{
    handshake::derive_accept_key, protocol::Role, Message as WsMsg,
};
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
    let upstream_scheme = match scheme {
        "wss" => "https",
        "ws" => "http",
        other => other,
    };
    let (host, port) = parse_host_port(&host_and_port_str, upstream_scheme);
    let path = upstream_path(&parts.uri);
    let upstream_uri = build_upstream_uri(upstream_scheme, &host, port, &path)?;

    let request_headers = headers_to_vec(&parts.headers);
    let client_accept_key = parts
        .headers
        .get(http::header::SEC_WEBSOCKET_KEY)
        .and_then(|v| v.to_str().ok())
        .map(|key| derive_accept_key(key.as_bytes()))
        .ok_or_else(|| anyhow::anyhow!("missing Sec-WebSocket-Key"))?;
    let client_on_upgrade = parts
        .extensions
        .get::<upgrade::OnUpgrade>()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing client upgrade handle"))?;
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
        request_headers: request_headers.clone(),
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
        if should_skip_upstream_header(name) {
            continue;
        }
        builder = builder.header(name, value);
    }
    builder = builder.header(
        http::header::HOST,
        host_header(&host, port, upstream_scheme),
    );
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
        // Upstream didn't upgrade — pass through the response and mark the WS
        // session with the real upstream status instead of leaving it pending.
        let (resp_parts, resp_body) = upstream_response.into_parts();
        let response_headers = headers_to_vec(&resp_parts.headers);
        let status = resp_parts.status;
        eprintln!(
            "upstream WS upgrade for {host}:{port}{path} returned {}",
            status.as_u16()
        );
        runtime.update_session(Session {
            id: request_id,
            started_at: started_at_str,
            duration_ms: Some(started_at.elapsed().as_millis()),
            client_addr: client_addr.to_string(),
            scheme: scheme.to_string(),
            method: parts.method.as_str().to_string(),
            host,
            port,
            path,
            status_code: Some(status.as_u16()),
            request_headers,
            request_body_preview: BodyPreview {
                size: 0,
                truncated: false,
                is_binary: false,
                summary: "empty".into(),
                text: String::new(),
            },
            response_headers,
            response_body_preview: BodyPreview {
                size: 0,
                truncated: false,
                is_binary: false,
                summary: "empty".into(),
                text: String::new(),
            },
            error: Some(format!(
                "upstream WebSocket upgrade returned {}",
                status.as_u16()
            )),
            ws_messages: Some(Vec::new()),
        });
        let body = resp_body.map_err(std::io::Error::other).boxed();
        return Ok(Response::from_parts(resp_parts, body));
    }

    let upstream_protocol = upstream_response
        .headers()
        .get(http::header::SEC_WEBSOCKET_PROTOCOL)
        .cloned();
    let upstream_upgraded = upgrade::on(upstream_response)
        .await
        .map_err(|e| anyhow::anyhow!("upstream upgrade failed: {e}"))?;

    // Build the 101 response to send back to the client.
    let mut client_response_builder = Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(http::header::UPGRADE, "websocket")
        .header(http::header::CONNECTION, "Upgrade")
        .header(http::header::SEC_WEBSOCKET_ACCEPT, client_accept_key);
    if let Some(protocol) = upstream_protocol {
        client_response_builder =
            client_response_builder.header(http::header::SEC_WEBSOCKET_PROTOCOL, protocol);
    }
    let client_response = client_response_builder
        .body(crate::proxy_body::empty())
        .unwrap();

    // Spawn the bidirectional relay loop. The client upgrade future only
    // resolves after this handler returns the 101 response to hyper.
    tokio::spawn({
        let runtime = runtime.clone();
        let scheme = scheme.to_string();
        async move {
            let client_upgraded = match client_on_upgrade.await {
                Ok(upgraded) => upgraded,
                Err(e) => {
                    eprintln!("client upgrade failed: {e}");
                    return;
                }
            };

            // Both HTTP upgrade handshakes are complete; wrap the raw streams
            // without running a second WebSocket handshake.
            let ws_client = tokio_tungstenite::WebSocketStream::from_raw_socket(
                TokioIo::new(client_upgraded),
                Role::Server,
                None,
            )
            .await;
            let ws_upstream = tokio_tungstenite::WebSocketStream::from_raw_socket(
                TokioIo::new(upstream_upgraded),
                Role::Client,
                None,
            )
            .await;

            relay(
                runtime,
                request_id,
                started_at_str,
                started_at,
                client_addr,
                scheme,
                host,
                port,
                path,
                request_headers,
                ws_client,
                ws_upstream,
            )
            .await;
        }
    });

    // Return 101 to the caller. The actual upgraded connection is handled by
    // the spawned relay task.
    Ok(client_response)
}

fn should_skip_upstream_header(name: &HeaderName) -> bool {
    name == http::header::HOST
        || name == http::header::SEC_WEBSOCKET_EXTENSIONS
        || name.as_str().eq_ignore_ascii_case("proxy-connection")
        || name.as_str().eq_ignore_ascii_case("proxy-authorization")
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
    request_headers: Vec<Header>,
    messages: Vec<WsMessage>,
    next_id: u64,
    total_payload_bytes: u64,
}

#[allow(clippy::too_many_arguments)]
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
    request_headers: Vec<Header>,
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
        request_headers,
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
                eprintln!("ws {} evicted {evict_count} old messages", self.session_id);
            }

            self.messages.push(ws_msg.clone());
            self.runtime
                .update_session_ws_messages(&self.session_id, &self.messages);

            self.runtime.events.publish(ProxyEvent::WsMessageReceived {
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
            request_headers: self.request_headers,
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
        self.runtime.events.publish(ProxyEvent::WsConnectionClosed {
            session_id: self.session_id,
        });
    }
}

#[cfg(test)]
mod tests {
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;

    #[test]
    fn filters_headers_that_break_upstream_websocket_handshake() {
        assert!(should_skip_upstream_header(&http::header::HOST));
        assert!(should_skip_upstream_header(
            &http::header::SEC_WEBSOCKET_EXTENSIONS
        ));
        assert!(should_skip_upstream_header(&HeaderName::from_static(
            "proxy-connection"
        )));
        assert!(should_skip_upstream_header(&HeaderName::from_static(
            "proxy-authorization"
        )));
        assert!(!should_skip_upstream_header(
            &http::header::SEC_WEBSOCKET_KEY
        ));
        assert!(!should_skip_upstream_header(
            &http::header::SEC_WEBSOCKET_PROTOCOL
        ));
    }

    #[tokio::test]
    async fn proxies_absolute_form_websocket_upgrade_and_records_frames() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_addr = upstream.local_addr().unwrap();
        let upstream_task = tokio::spawn(async move {
            let (stream, _) = upstream.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(msg) = ws.next().await {
                let msg = msg.unwrap();
                if msg.is_close() {
                    let _ = ws.close(None).await;
                    break;
                }
                ws.send(msg).await.unwrap();
            }
        });

        let test = crate::runtime::test_helpers::test_runtime();
        let store = test.runtime.store.clone();
        let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();
        let proxy_task = tokio::spawn(async move {
            test.runtime
                .run_with_ready(move |addr| {
                    let _ = addr_tx.send(addr);
                })
                .await
        });
        let proxy_addr = addr_rx.await.unwrap();

        let mut client = TcpStream::connect(proxy_addr).await.unwrap();
        let ws_key = "dGhlIHNhbXBsZSBub25jZQ==";
        let request = format!(
            "GET ws://{upstream_addr}/echo?x=1 HTTP/1.1\r\n\
             Host: {upstream_addr}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Extensions: permessage-deflate\r\n\
             \r\n"
        );
        client.write_all(request.as_bytes()).await.unwrap();

        let mut response = Vec::new();
        let mut buf = [0u8; 1];
        while !response.ends_with(b"\r\n\r\n") {
            client.read_exact(&mut buf).await.unwrap();
            response.push(buf[0]);
        }
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 101"), "{response}");
        assert!(
            response
                .to_ascii_lowercase()
                .contains("upgrade: websocket\r\n"),
            "{response}"
        );
        assert!(
            response
                .to_ascii_lowercase()
                .contains("sec-websocket-accept: s3pplmbitxaq9kygzzhzrbk+xoo="),
            "{response}"
        );

        let mut ws =
            tokio_tungstenite::WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        ws.send(WsMsg::Text("hello proxy".into())).await.unwrap();
        let echoed = ws.next().await.unwrap().unwrap();
        assert_eq!(echoed.into_text().unwrap(), "hello proxy");

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if store.all().iter().any(|session| {
                    session
                        .ws_messages
                        .as_ref()
                        .is_some_and(|messages| messages.len() >= 2)
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("active WebSocket messages should be queryable before close");

        let _ = ws.close(None).await;

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let sessions = store.all();
                if sessions.iter().any(|session| {
                    session.path == "/echo?x=1"
                        && session.status_code == Some(101)
                        && session
                            .ws_messages
                            .as_ref()
                            .map(|messages| messages.len() >= 2)
                            .unwrap_or(false)
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();

        proxy_task.abort();
        upstream_task.abort();
    }
}
