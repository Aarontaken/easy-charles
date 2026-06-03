# WebSocket 抓包支持 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为 easy-charles 代理添加 WebSocket 抓包：记录升级握手为 session，抓取每条帧消息（text/binary/close/ping/pong），在 WebUI 中以消息时间线视图展示、搜索。

**Architecture:** 新增 `websocket.rs` 模块（全程中介模式），客户端与上游各建一条 `tokio-tungstenite` WebSocket 连接，每条帧到达 → 记录 → 转发到对端。新模型类型放在 `easy-charles-core` 的 `model.rs`，ProxyEvent 加两个新变体，WebUI 的 `app.html` 加 WS 消息时间线视图和实时 SSE 推送。

**Tech Stack:** Rust (tokio, hyper, tokio-tungstenite), vanilla HTML/CSS/JS (SSE EventSource)

---

### Task 1: 添加依赖和模型类型

**Files:**
- Modify: `Cargo.toml:1-99`
- Modify: `crates/easy-charles-core/src/model.rs:1-179`
- Modify: `crates/easy-charles-core/src/lib.rs:1-6`

- [ ] **Step 1: 在 workspace Cargo.toml 添加 tokio-tungstenite 依赖**

在 `Cargo.toml` 的 `[workspace.dependencies]` 段末尾添加：

```toml
tokio-tungstenite = { version = "0.24", features = ["__rustls-tls-webpki-roots"] }
```

- [ ] **Step 2: 在 easy-charles-proxy Cargo.toml 引用新依赖**

在 `crates/easy-charles-proxy/Cargo.toml` 的 `[dependencies]` 段末尾添加：

```toml
tokio-tungstenite.workspace = true
```

- [ ] **Step 3: 在 model.rs 添加 WsMessage / WsDirection / WsOpcode 类型**

在 `crates/easy-charles-core/src/model.rs` 文件末尾（`parse_content_type` 函数之后）添加：

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsMessage {
    /// Per-connection auto-incrementing frame number.
    pub id: u64,
    /// RFC3339 timestamp when the frame was captured.
    pub timestamp: String,
    /// Direction of the message.
    pub direction: WsDirection,
    /// WebSocket opcode.
    pub opcode: WsOpcode,
    /// Raw payload size in bytes.
    pub payload_size: u64,
    /// Preview of the payload. Tail-truncated text for text messages,
    /// hex dump for binary.
    #[serde(flatten)]
    pub payload_preview: BodyPreview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WsDirection {
    ClientToServer,
    ServerToClient,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WsOpcode {
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}
```

- [ ] **Step 4: 在 Session 结构体添加 ws_messages 字段**

在 `Session` struct 的 `error` 字段之后添加：

```rust
    /// WebSocket messages captured during this connection.
    /// `None` for regular HTTP requests; `Some(vec![])` for a
    /// pending WS connection before any messages arrive.
    pub ws_messages: Option<Vec<WsMessage>>,
```

注意：`Session` 是 `#[derive(Serialize, Deserialize)]` 的，`serde` 处理 `Option` 会自动让旧数据（没有该字段）反序列化为 `None`。

- [ ] **Step 5: 编译验证 core crate**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo check -p easy-charles-core
```

Expected: 编译通过，无错误。

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml crates/easy-charles-proxy/Cargo.toml crates/easy-charles-core/src/model.rs
git commit -m "feat(core): add WebSocket message model types"
```

---

### Task 2: 编译 proxy crate 验证依赖，添加 preview_body_tail

**Files:**
- Modify: `crates/easy-charles-proxy/src/util.rs:115-141`

- [ ] **Step 1: 编译验证 proxy crate 能引用 tokio-tungstenite**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo check -p easy-charles-proxy
```

Expected: 编译通过（虽然还没用到 tokio-tungstenite）。

- [ ] **Step 2: 在 util.rs 添加 preview_body_tail 函数**

在 `preview_body` 函数之后添加，从尾部截断以保留最新内容：

```rust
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
```

- [ ] **Step 3: 运行 util 模块的现有测试确保没破坏**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo test -p easy-charles-proxy -- util::
```

Expected: 全部现有测试通过。

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/util.rs
git commit -m "feat(proxy): add preview_body_tail for WS message tail-truncation"
```

---

### Task 3: 添加 ProxyEvent 变体 + SSE 编码

**Files:**
- Modify: `crates/easy-charles-proxy/src/events.rs:26-50`
- Modify: `crates/easy-charles-proxy/src/web/events.rs:100-121`

- [ ] **Step 1: 在 ProxyEvent 枚举添加 WsMessageReceived 和 WsConnectionClosed**

在 `events.rs` 的 `ProxyEvent` 枚举末尾（`ThrottleUpdated` 之后）添加两个变体：

```rust
    /// A new WebSocket frame was captured on an active connection.
    WsMessageReceived {
        session_id: String,
        #[serde(flatten)]
        message: easy_charles_core::model::WsMessage,
    },
    /// A WebSocket connection has closed; no more messages will arrive
    /// for this session.
    WsConnectionClosed { session_id: String },
```

注意：`WsMessage` 的 `#[serde(flatten)]` 与变体的 inline 标记配合使用，需要调整。实际上用嵌套结构更安全：

```rust
    /// A new WebSocket frame was captured on an active connection.
    WsMessageReceived {
        session_id: String,
        message: easy_charles_core::model::WsMessage,
    },
    /// A WebSocket connection has closed; no more messages will arrive
    /// for this session.
    WsConnectionClosed { session_id: String },
```

- [ ] **Step 2: 在 web/events.rs 的 encode_proxy_event 添加 WS 事件编码**

在 `encode_proxy_event` 函数的 match 分支末尾（`ThrottleUpdated` 之后，闭合 `};` 之前）添加：

```rust
        ProxyEvent::WsMessageReceived {
            session_id,
            message,
        } => {
            let payload = serde_json::to_string(&json!({
                "session_id": session_id,
                "message": message,
            }))
            .unwrap_or_else(|_| "{}".into());
            ("ws-message", payload)
        }
        ProxyEvent::WsConnectionClosed { session_id } => {
            let payload = serde_json::to_string(&json!({
                "session_id": session_id,
            }))
            .unwrap_or_else(|_| "{}".into());
            ("ws-connection-closed", payload)
        }
```

- [ ] **Step 3: 编译验证**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo check -p easy-charles-proxy
```

Expected: 编译通过（match 需要覆盖所有变体，新变体已处理）。

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/events.rs crates/easy-charles-proxy/src/web/events.rs
git commit -m "feat(proxy): add WsMessageReceived / WsConnectionClosed events and SSE encoding"
```

---

### Task 4: 实现 WebSocket 代理核心模块

**Files:**
- Create: `crates/easy-charles-proxy/src/websocket.rs`
- Modify: `crates/easy-charles-proxy/src/lib.rs:1-32`

- [ ] **Step 1: 在 lib.rs 添加 mod websocket**

在 `crates/easy-charles-proxy/src/lib.rs` 的模块声明区域（`pub mod addr;` 之前）添加：

```rust
mod websocket;
```

- [ ] **Step 2: 编写 websocket.rs 核心实现**

创建 `crates/easy-charles-proxy/src/websocket.rs`：

```rust
//! WebSocket interception: upgrade interception, bidirectional frame
//! forwarding, per-frame capture, and real-time event publishing.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use bytes::Bytes;
use easy_charles_core::model::{BodyPreview, Session, WsDirection, WsMessage, WsOpcode};
use easy_charles_core::storage::SessionStore;
use http::{Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::upgrade;
use hyper_util::rt::TokioIo;
use tokio_tungstenite::tungstenite::protocol::Message as WsMsg;
use uuid::Uuid;

use crate::events::ProxyEvent;
use crate::runtime::ProxyRuntime;
use crate::time::rfc3339_now;
use crate::util::{build_upstream_uri, headers_to_vec, host_and_port, host_header,
    parse_host_port, preview_body_tail, upstream_path};
use crate::{web, ProxyBody};

/// Idle timeout for an active WebSocket connection with no frame activity.
const WS_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) async fn handle_websocket_upgrade<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    request: Request<Incoming>,
    client_addr: SocketAddr,
    scheme: &str,
    forced_host: Option<String>,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let (parts, body) = request.into_parts();

    let host_and_port_str = forced_host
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
        return Ok(upstream_response.map(|b| b.map_err(|e| {
            std::io::Error::new(std::io::ErrorKind::Other, e)
        }).boxed()));
    }

    let upstream_upgraded = upgrade::on(upstream_response)
        .await
        .map_err(|e| anyhow::anyhow!("upstream upgrade failed: {e}"))?;

    // Upgrade the client side.
    let client_upgraded = upgrade::on(
        Response::from_parts(parts, body.map(|_| unreachable!())),
    )
    .await
    .map_err(|e| anyhow::anyhow!("client upgrade failed: {e}"))?;

    // Build WebSocket streams.
    let ws_client = tokio_tungstenite::accept_async(TokioIo::new(client_upgraded))
        .await
        .map_err(|e| anyhow::anyhow!("WS accept client: {e}"))?;

    let ws_upstream = tokio_tungstenite::client_async(
        format!("{}://{}:{}{}", scheme, host, port, path),
        TokioIo::new(upstream_upgraded),
    )
    .await
    .map_err(|e| anyhow::anyhow!("WS connect upstream: {e}"))?
    .0;

    // Bidirectional relay loop.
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
        ws_client,
        ws_upstream,
    )
    .await;

    // We can't return a response body here because the connection is
    // already upgraded. Return an empty 101 to match the caller's
    // expectation that we handled it (the spawned relay task owns
    // the actual upgraded streams).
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
    /// Buffer of captured messages, written into the session on close.
    messages: Vec<WsMessage>,
    next_id: u64,
    /// Running total of payload bytes in `messages`, used for FIFO
    /// eviction.
    total_payload_bytes: u64,
}

async fn relay<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    session_id: String,
    started_at_str: String,
    started_at: Instant,
    client_addr: SocketAddr,
    scheme: &str,
    host: String,
    port: u16,
    path: String,
    mut ws_client: tokio_tungstenite::WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>,
    mut ws_upstream: tokio_tungstenite::WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>,
) where
    S: SessionStore + 'static,
{
    use tokio_tungstenite::tungstenite::Error as WsError;

    let mut state = RelayState {
        runtime: runtime.clone(),
        session_id,
        started_at_str,
        started_at,
        client_addr,
        scheme: scheme.to_string(),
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
            result = ws_client.read() => {
                match result {
                    Ok(msg) => {
                        idle.as_mut().reset(tokio::time::Instant::now() + WS_IDLE_TIMEOUT);
                        if let WsMsg::Close(_) = &msg {
                            state.flush_and_close().await;
                            break;
                        }
                        state.record_and_forward(msg, WsDirection::ClientToServer, &mut ws_upstream).await;
                    }
                    Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => {
                        state.flush_and_close().await;
                        break;
                    }
                    Err(e) => {
                        eprintln!("ws client read error: {e}");
                        state.flush_and_close().await;
                        break;
                    }
                }
            }
            result = ws_upstream.read() => {
                match result {
                    Ok(msg) => {
                        idle.as_mut().reset(tokio::time::Instant::now() + WS_IDLE_TIMEOUT);
                        if let WsMsg::Close(_) = &msg {
                            state.flush_and_close().await;
                            break;
                        }
                        state.record_and_forward(msg, WsDirection::ServerToClient, &mut ws_client).await;
                    }
                    Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => {
                        state.flush_and_close().await;
                        break;
                    }
                    Err(e) => {
                        eprintln!("ws upstream read error: {e}");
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
            WsMsg::Frame(_) => return, // raw frames: forward but don't record
        };

        // Record the message.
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

            // FIFO eviction: drop old messages when total exceeds limit.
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

            // Real-time push: publish event for SSE subscribers.
            self.runtime
                .events
                .publish(ProxyEvent::WsMessageReceived {
                    session_id: self.session_id.clone(),
                    message: ws_msg,
                });
        }

        // Forward to target.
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
```

- [ ] **Step 3: 在 runtime.rs 添加 upgrade dispatch**

在 `crates/easy-charles-proxy/src/runtime.rs` 的 `handle_request` 函数中，`Method::CONNECT` 判断之前或之后添加 WebSocket upgrade 检测：

```rust
    // Detect WebSocket upgrade before CONNECT / forward.
    {
        let upgrade_header = request
            .headers()
            .get(http::header::UPGRADE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if upgrade_header.eq_ignore_ascii_case("websocket") {
            let scheme = if is_local_request(&request, local_addr) {
                // Tunneled inside HTTPS MITM -> scheme is "wss"
                // Actually, for HTTPS tunnels this comes through connect.rs
                // which calls forward_request with scheme="https".
                // For plain HTTP: scheme="http", so WS is "ws".
                // We detect at call site. Add scheme detection logic:
                request
                    .uri()
                    .scheme_str()
                    .map(|s| format!("{s}s").replace("https", "wss").replace("http", "ws"))
                    .unwrap_or_else(|| "ws".to_string())
            } else {
                "ws".to_string()
            };
            return crate::websocket::handle_websocket_upgrade(
                &runtime,
                request,
                client_addr,
                &scheme,
                None,
            )
            .await;
        }
    }
```

更准确的做法——在 `forward_request` 的 scheme 推导之后，但判断发生在 `handle_request` 层级。简化版：在 `is_local_request` 检查和 `Method::CONNECT` 之后，添加检测：

```rust
    // --- WebSocket upgrade detection ---
    if let Some(upgrade) = request
        .headers()
        .get(http::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
    {
        if upgrade.eq_ignore_ascii_case("websocket") {
            return crate::websocket::handle_websocket_upgrade(
                &runtime,
                request,
                client_addr,
                "ws",
                None,
            )
            .await;
        }
    }

    crate::forward::forward_request(&runtime, request, client_addr, "http".to_string(), None).await
```

- [ ] **Step 4: 编译验证**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo check -p easy-charles-proxy 2>&1
```

Expected: 编译通过。如果 `TokioIo` 类型不匹配或 trait bound 有问题，按编译错误调整。

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/websocket.rs crates/easy-charles-proxy/src/lib.rs crates/easy-charles-proxy/src/runtime.rs
git commit -m "feat(proxy): implement WebSocket proxy with frame capture"
```

---

### Task 5: 修复编译问题并添加 tests

**Files:**
- Modify: `crates/easy-charles-proxy/src/websocket.rs` (按编译错误修复)
- Create tests 在同一个文件

- [ ] **Step 1: 用 cargo check 定位编译错误**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo check -p easy-charles-proxy 2>&1
```

按错误逐项修复。预期可能需要调整的：
- `use` 路径
- `TokioIo` 泛型参数
- `upgrade::on` 的类型参数

- [ ] **Step 2: 确认 proxy 完整编译通过**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo check -p easy-charles-proxy
```

Expected: `Finished` 无错误。

- [ ] **Step 3: Commit**

```bash
git add crates/easy-charles-proxy/src/websocket.rs crates/easy-charles-proxy/src/runtime.rs
git commit -m "fix(proxy): resolve WebSocket module compilation issues"
```

---

### Task 6: WebUI — 添加 WS 图标和 classifyType

**Files:**
- Modify: `crates/easy-charles-proxy/src/web/icons.svg`
- Modify: `crates/easy-charles-proxy/src/web/app.html:941-956`

- [ ] **Step 1: 在 icons.svg 添加 WS 图标**

在 `crates/easy-charles-proxy/src/web/icons.svg` 的 `<svg>` 内（`ic-star-fill` 之后或其他合适位置）添加：

```xml
  <g id="ic-plug">
    <path d="M12 22s-3-2-3-6V8h6v8c0 4-3 6-3 6Z" stroke="currentColor" stroke-width="2" fill="none"/>
    <path d="M9 8V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v4" stroke="currentColor" stroke-width="2" fill="none"/>
    <path d="M8 14h8" stroke="currentColor" stroke-width="2"/>
  </g>
```

- [ ] **Step 2: 在 classifyType 函数中处理 WebSocket 连接**

在 `app.html` 的 `classifyType` 函数开头（return 语句之前，image/ 检测之前）添加：

```javascript
      // Detect WebSocket by scheme
      if (summary.scheme === 'ws' || summary.scheme === 'wss') {
        return { code: 'WS', cls: 'ws' };
      }
```

同时在 CSS 中已有 `--ec-type-*` 变量的区域（`:root` 段），添加 WS 颜色 token（放在 HTML `<style>` 里的 `--ec-type-*` 组中）：

```css
      --ec-type-ws: #3b82f6;
```

并在 `.type-badge.ws` 样式区（搜索 `.type-badge.oth`）添加：

```css
    .type-badge.ws { color: var(--ec-type-ws); }
```

- [ ] **Step 3: Commit**

```bash
git add crates/easy-charles-proxy/src/web/icons.svg crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): add WS icon and type classification for WebSocket sessions"
```

---

### Task 7: WebUI — SSE 事件处理和消息时间线

**Files:**
- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 添加 ws-message 和 ws-connection-closed SSE 事件处理**

在 `app.html` 的 `es.addEventListener('throttle-updated', ...)` 之后，`es.addEventListener('lagged', ...)` 之前，添加：

```javascript
      es.addEventListener('ws-message', (ev) => {
        if (state.paused) return;
        try {
          const payload = JSON.parse(ev.data);
          const sid = payload.session_id;
          const msg = payload.message;
          // Append to in-memory buffer for the active detail view.
          if (!state._wsBuffers) state._wsBuffers = {};
          if (!state._wsBuffers[sid]) state._wsBuffers[sid] = [];
          state._wsBuffers[sid].push(msg);
          // If this session is currently open in the detail pane, rerender.
          if (state.selectedId === sid) {
            // The full session from the store won't have ws_messages yet
            // (they flush on close), so build a composite view.
            renderWsTimelineFor(sid);
          }
        } catch (err) {
          console.warn('ws-message parse failed', err);
        }
      });

      es.addEventListener('ws-connection-closed', (ev) => {
        try {
          const payload = JSON.parse(ev.data);
          const sid = payload.session_id;
          // Reload the session from the store so ws_messages is complete.
          if (state.selectedId === sid) loadDetail(sid);
        } catch (err) {
          console.warn('ws-connection-closed parse failed', err);
        }
      });
```

- [ ] **Step 2: 添加 state 初始化**

在 JS 初始 `const state = { ... }` 中添加：

```javascript
    _wsBuffers: {},
```

- [ ] **Step 3: 修改 renderDetail 支持 WS 消息时间线视图**

在 `renderDetail` 函数中，`const statusBadge = ...` 之后和 `els.detailPane.innerHTML = ...` 之前，添加判断：

```javascript
      // WebSocket session: render message timeline instead of standard tabs.
      if (session.ws_messages || (session.scheme === 'ws' || session.scheme === 'wss')) {
        renderWsDetail(session);
        return;
      }
```

- [ ] **Step 4: 添加 renderWsDetail 函数**

在同文件 JS 区域（`renderDetail` 之后）添加：

```javascript
    function renderWsDetail(session) {
      const ip = ipFromAddr(session.client_addr);
      const { primary } = deviceLabel(ip);
      const statusBadge = `<span class="badge ok">101</span>`;

      els.detailPane.innerHTML = `
        <div class="detail-header">
          <button class="ec-btn ec-detail-collapse" data-detail-act="close" title="收起详情">
            收起 <svg class="ic"><use href="#ic-chevron-right"/></svg>
          </button>
          <h2>${escapeHtml(session.method)} ${escapeHtml(session.host)}:${session.port}</h2>
          <div class="path">${escapeHtml(session.path)}</div>
          <div class="meta">
            ${statusBadge}
            <span class="badge ws">WS</span>
            <span>${escapeHtml(primary || ip || "-")}</span>
          </div>
          <div class="ec-detail-actions">
            <button class="ec-btn primary" data-detail-act="close">
              <svg class="ic"><use href="#ic-x"/></svg> 关闭
            </button>
            <span class="ec-spacer"></span>
            <span class="ec-meta-time">${escapeHtml(fmtTime(session.started_at))}</span>
          </div>
        </div>
        <div class="ws-timeline" id="ws-timeline">
          <div class="ws-search-bar">
            <input type="text" id="ws-search" placeholder="搜索消息内容..." class="ec-input">
            <select id="ws-dir-filter">
              <option value="">全部方向</option>
              <option value="client_to_server">客户端 → 服务器</option>
              <option value="server_to_client">服务器 → 客户端</option>
            </select>
          </div>
          <div class="ws-messages" id="ws-messages"></div>
        </div>
      `;

      // Wire search/filter.
      const searchInput = els.detailPane.querySelector('#ws-search');
      const dirFilter = els.detailPane.querySelector('#ws-dir-filter');
      const onFilter = () => renderWsMessages(session);
      searchInput.addEventListener('input', onFilter);
      dirFilter.addEventListener('change', onFilter);

      renderWsMessages(session);

      // Tear down the tab click listeners (regular detail installs these
      // but WS view doesn't have tabs).
    }

    function renderWsMessages(session) {
      const container = els.detailPane.querySelector('#ws-messages');
      if (!container) return;

      // Merge store messages + live buffer.
      let messages = (session.ws_messages || []).slice();
      const buf = (state._wsBuffers || {})[session.id] || [];
      // Deduplicate by id.
      const seen = new Set(messages.map(m => m.id));
      for (const m of buf) {
        if (!seen.has(m.id)) { messages.push(m); seen.add(m.id); }
      }

      // Apply filters.
      const q = (els.detailPane.querySelector('#ws-search')?.value || '').toLowerCase();
      const dir = els.detailPane.querySelector('#ws-dir-filter')?.value || '';
      messages = messages.filter(m => {
        if (dir && m.direction !== dir) return false;
        if (q && m.payload_preview && m.payload_preview.text) {
          if (!m.payload_preview.text.toLowerCase().includes(q)) return false;
        }
        return true;
      });

      if (messages.length === 0) {
        container.innerHTML = '<div class="ws-empty">暂无消息</div>';
        return;
      }

      container.innerHTML = messages.map(m => {
        const dirLabel = m.direction === 'client_to_server' ? '→' : '←';
        const dirClass = m.direction === 'client_to_server' ? 'ws-dir-up' : 'ws-dir-down';
        const opClass = `ws-op-${m.opcode}`;
        const time = formatWsTime(m.timestamp);
        const size = fmtBytes(m.payload_size);
        const preview = (m.payload_preview?.text || '').substring(0, 500);
        const isJson = m.opcode === 'text' && preview.trim().startsWith('{');
        const displayText = isJson
          ? '<pre class="ws-json">' + escapeHtml(tryPrettyJson(preview)) + '</pre>'
          : '<pre>' + escapeHtml(preview) + '</pre>';

        return `
          <div class="ws-msg ${dirClass} ${opClass}" data-id="${m.id}">
            <div class="ws-msg-meta">
              <span class="ws-dir ${dirClass}">${dirLabel}</span>
              <span class="ws-opcode">${m.opcode}</span>
              <span class="ws-time">${time}</span>
              <span class="ws-size">${size}</span>
            </div>
            <div class="ws-msg-body">${displayText}</div>
          </div>
        `;
      }).join('');

      // Auto-scroll to bottom.
      container.scrollTop = container.scrollHeight;
    }

    function formatWsTime(ts) {
      if (!ts) return '';
      try { return new Date(ts).toLocaleTimeString(); } catch { return ts; }
    }

    function tryPrettyJson(text) {
      try { return JSON.stringify(JSON.parse(text), null, 2); }
      catch { return text; }
    }
```

- [ ] **Step 5: 添加 WS 时间线 CSS**

在 `app.html` 的 `<style>` 段末尾（`</style>` 之前）添加：

```css
    .ws-timeline { display: flex; flex-direction: column; height: 100%; overflow: hidden; }
    .ws-search-bar {
      display: flex; gap: 8px; padding: 10px 14px;
      background: var(--surface-2); border-bottom: 1px solid var(--border);
    }
    .ws-search-bar input { flex: 1; }
    .ws-search-bar select { width: 160px; }
    .ws-messages {
      flex: 1; overflow-y: auto; padding: 10px 14px;
      display: flex; flex-direction: column; gap: 4px;
    }
    .ws-msg {
      border: 1px solid var(--border-soft); border-radius: 6px;
      padding: 8px 10px; background: var(--surface);
    }
    .ws-msg.ws-dir-up { border-left: 3px solid var(--accent); }
    .ws-msg.ws-dir-down { border-left: 3px solid var(--ok); }
    .ws-msg-meta {
      display: flex; gap: 10px; align-items: center;
      font-size: 11px; color: var(--muted); margin-bottom: 4px;
    }
    .ws-dir { font-weight: 700; font-size: 13px; }
    .ws-dir.ws-dir-up { color: var(--accent); }
    .ws-dir.ws-dir-down { color: var(--ok); }
    .ws-msg-body pre {
      margin: 0; padding: 6px 8px; background: var(--code-bg);
      border-radius: 4px; font-size: 12px; max-height: 200px;
      overflow: auto; white-space: pre-wrap; word-break: break-all;
    }
    .ws-json pre { max-height: 400px; }
    .ws-empty {
      text-align: center; padding: 40px; color: var(--muted);
      font-size: 13px;
    }
    .badge.ws {
      background: var(--accent-soft); color: var(--accent);
    }
```

- [ ] **Step 6: 在 clearSelection / sessions-cleared 中清理 WS buffer**

在 `clearSelection` 函数末尾添加：

```javascript
      // Clear WS live buffers for the deselected session.
      if (state._wsBuffers && state.selectedId) {
        delete state._wsBuffers[state.selectedId];
      }
```

在 `sessions-cleared` 事件处理中（`state.sessions = kept;` 之后）添加：

```javascript
      state._wsBuffers = {};
```

- [ ] **Step 7: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): add WebSocket message timeline view with real-time SSE updates"
```

---

### Task 8: 集成测试和验证

**Files:**
- Create: `crates/easy-charles-proxy/tests/websocket_e2e.rs`（可选，先做编译验证）

- [ ] **Step 1: 全量编译**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo build --release 2>&1
```

Expected: 编译通过，无错误。

- [ ] **Step 2: 运行所有现有测试**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo test 2>&1
```

Expected: 所有现有测试通过。

- [ ] **Step 3: 手动验证**

启动代理：`cargo run --release`，用浏览器打开 WebUI，用一个 WebSocket 客户端（如 `wscat` 或浏览器 console）连接经过代理的 WebSocket 服务器，确认：
- session 列表中出现 WS 连接（101 status + WS type badge）
- 点开后显示消息时间线
- 消息实时出现
- 搜索能过滤

- [ ] **Step 4: Commit**

```bash
git add -A && git commit -m "test: final validation for WebSocket capture feature"
```

---

---

### Task 4a: HTTPS 隧道内 WebSocket upgrade 支持

**Files:**
- Modify: `crates/easy-charles-proxy/src/connect.rs:90-118`

- [ ] **Step 1: 在 connect.rs 的 service_fn 中添加 Upgrade 检测**

找到 `connect.rs` 中 `intercept_tls` 函数里 `forward_request` 调用的位置（约第 110 行），将其替换为先检测 Upgrade 头的逻辑：

之前的代码：
```rust
    let service = service_fn(move |request| {
        let runtime = runtime.clone();
        let authority = authority.clone();
        async move {
            Ok::<_, Infallible>(
                forward_request(
                    &runtime,
                    request,
                    client_addr,
                    "https".to_string(),
                    Some(authority),
                )
                .await
                .unwrap_or_else(web::error_response),
            )
        }
    });
```

修改为：
```rust
    let service = service_fn(move |request| {
        let runtime = runtime.clone();
        let authority = authority.clone();
        async move {
            // Detect WebSocket upgrade inside the TLS tunnel.
            if let Some(upgrade) = request
                .headers()
                .get(http::header::UPGRADE)
                .and_then(|v| v.to_str().ok())
            {
                if upgrade.eq_ignore_ascii_case("websocket") {
                    use crate::websocket;
                    return Ok::<_, Infallible>(
                        websocket::handle_websocket_upgrade(
                            &runtime,
                            request,
                            client_addr,
                            "wss",
                            Some(authority),
                        )
                        .await
                        .unwrap_or_else(web::error_response),
                    );
                }
            }
            Ok::<_, Infallible>(
                forward_request(
                    &runtime,
                    request,
                    client_addr,
                    "https".to_string(),
                    Some(authority),
                )
                .await
                .unwrap_or_else(web::error_response),
            )
        }
    });
```

- [ ] **Step 2: 编译验证**

```bash
cd /Users/wangzg/cursor-workspace/easy-charles && cargo check -p easy-charles-proxy 2>&1
```

Expected: 编译通过。

- [ ] **Step 3: Commit**

```bash
git add crates/easy-charles-proxy/src/connect.rs
git commit -m "feat(proxy): detect WebSocket upgrade inside HTTPS tunnels"
```
