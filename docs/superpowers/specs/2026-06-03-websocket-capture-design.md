# WebSocket 抓包支持 — 设计文档

日期: 2026-06-03

## 概述

为 easy-charles 代理添加 WebSocket 抓包能力：记录升级握手（101 Switching Protocols），抓取每条 text/binary/close/ping/pong 帧的 payload preview、方向和时间戳，在 WebUI 中通过消息时间线视图浏览和搜索。

**范围**: 仅 HTTP/1.1 WebSocket upgrade（包括 HTTPS MITM 隧道内和明文 HTTP）。不支持 HTTP/2 server-sent events 或其他持久连接协议。

## 架构

```
handle_request()
  -> is_local_request?          -> web 模块（不变）
  -> CONNECT?                   -> connect.rs（不变）
  -> Upgrade: websocket?        -> websocket.rs  <- 新增
  -> 其它                       -> forward.rs（不变）
```

新增 `crates/easy-charles-proxy/src/websocket.rs`，与 `forward.rs`、`connect.rs` 平级。不新建 crate。

HTTPS 隧道内的路径完全一致：TLS 解密后的 HTTP 请求如果携带 `Upgrade: websocket`，走相同的 `websocket.rs` 分支。

**全程中介模式**：代理对客户端是 WebSocket server，对上游是 WebSocket client。每条帧到达 -> 记录 -> 转发到对端。用 `tokio-tungstenite` 处理帧的 masking、解析和序列化。

## 数据模型（easy-charles-core）

### 新增结构

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsMessage {
    pub id: u64,
    pub timestamp: String,          // RFC3339
    pub direction: WsDirection,
    pub opcode: WsOpcode,
    pub payload_size: u64,
    pub payload_preview: BodyPreview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WsDirection { ClientToServer, ServerToClient }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum WsOpcode { Text, Binary, Close, Ping, Pong }
```

### Session 扩展

`Session` 新增字段：

```rust
pub ws_messages: Option<Vec<WsMessage>>  // None = 普通 HTTP, Some = WebSocket 连接
```

### SessionSummary 扩展

WS 连接的 scheme 写为 `"ws"` 或 `"wss"`，沿用现有 `scheme` 字段。列表 row 中通过 scheme + status_code(101) 区分。

## Proxy 层（easy-charles-proxy）

### 入口: `websocket::handle_websocket_upgrade()`

签名：

```rust
pub(crate) async fn handle_websocket_upgrade<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    request: Request<Incoming>,
    client_addr: SocketAddr,
    scheme: &str,
    forced_host: Option<String>,
) -> Result<Response<ProxyBody>>
```

流程：

1. **记录握手** — 从 request 提取 host/path/headers，insert pending session（`status_code = Some(101)`，`ws_messages = Some(vec![])`），通过 EventBus 发布 `SessionCreated`。WebUI 列表中即刻可见。
2. **升级上游** — 用 hyper 客户端发送 upgrade 请求到上游。成功后获得 upgraded TCP stream。
3. **升级客户端** — `hyper::upgrade::on(request)` 升级客户端连接。
4. **构建 WS 对** — 用 `tokio-tungstenite`：
   - 客户端方向：`tokio_tungstenite::accept_async()` 自动处理 frame masking。
   - 上游方向：`tokio_tungstenite::client_async()`。
5. **双向转发 loop** — `tokio::select!`:
   - 客户端 -> 服务器：读帧 -> 记录（payload unmask 后做 preview）-> 发到上游。
   - 服务器 -> 客户端：读帧 -> 记录 -> 发到客户端。
   - close frame 退出 loop。
6. **完成记录** — loop 退出后 buffer 写入 `Session.ws_messages`，`update_session` + `WsConnectionClosed` 事件。
7. **实时推送** — 每条消息记录后通过 `ProxyEvent::WsMessageReceived` 推给 SSE 订阅者。

### 消息截断

每条消息的 payload 做 preview 时沿用现有 `preview_body()`（截取 `max_body_bytes` 长度，默认 256KB）。**截断方向：保留尾部**——新内容优先可见。

消息级别的 FIFO 淘汰：当 buffer 中 payload 总字节数超过 `max_body_bytes` 时，从头部丢弃旧消息。

### 超时

- WebSocket 连接整体空闲超时：60s。
- 复用 `forward.rs` 中的现有常量命名风格。

### 依赖

`Cargo.toml` 增加：

```toml
tokio-tungstenite = { version = "0.24", features = ["__rustls-tls-webpki-roots"] }
```

Hyper 的 `upgrade` 特性已经包含在现有 `hyper-util` 中，不需要额外 feature。

## 事件模型

`ProxyEvent` 新增两个变体：

```rust
WsMessageReceived { session_id: String, message: WsMessage }
WsConnectionClosed { session_id: String }
```

- `WsMessageReceived`: 实时推送，不经过 session store。SSE handler 编码为 `event: ws-message`。
- `WsConnectionClosed`: 连接结束后推送，告知 WebUI 该 session 不再有新消息（可停止 loading 动画）。

## WebUI

### Session 列表

- WS 连接的 row 显示 status `101`、scheme `ws` 或 `wss`。
- 用图标区分 WS 和普通 HTTP 连接（沿用 icons.svg 中的现有风格）。
- 现有的 host/device/method 等过滤照常工作。

### 详情面板 — 消息时间线视图

打开 WS 连接时切换为：
- 消息卡片流，最新消息在底部，自动滚到底。
- 每条卡片标注：方向（箭头符号）、opcode（text/binary/close/ping/pong）、时间戳、payload 大小。
- text 消息显示内容预览；binary 显示大小 + 类型摘要；点击展开完整内容。
- 顶部搜索栏：过滤 text 内容（子串匹配）或 opcode / direction。
- 已有消息从 `session.ws_messages` 加载；连接活跃时通过 SSE `ws-message` 事件实时追加。

### SSE 编码

`web/events.rs` 的 `encode_proxy_event()` 新增对两个 WS 事件的 JSON 编码。复用现有 `event:` 分帧模式。

## 存储

`MemorySessionStore` 不需要改动——`Session.ws_messages` 作为可选字段随 session 一起存储。导出（JSON/HAR）暂不处理 WS 消息（后续单独设计）。

## 测试

- `websocket.rs` 单元测试：用 `tokio-tungstenite` 的 test helpers 模拟客户端和上游 WebSocket server，验证帧转发和记录。
- E2E 测试：CLI 启动代理 -> 客户端开 WebSocket -> 通过 WebUI API 验证 session 和消息可见。
- 现有 `forward.rs` 测试不应受影响（不修改 HTTP 路径）。

## 不做

- HTTP/2 server-sent events（超出范围）
- 消息重放/修改（超出范围）
- HAR/JSON 导出中的 WS 消息（后续设计）
- 消息级别的速率限制（沿用连接级别空闲超时）
