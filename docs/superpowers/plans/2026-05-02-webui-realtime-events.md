# WebUI 实时事件推送（轮询 → SSE）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 WebUI 当前的 2s/4s/5s 三个 `setInterval` 轮询全部替换为单一 SSE 长连接 (`/__easy_charles_api/events`)，让"新捕获的请求 / 新接入的设备 / 状态变化"在 UI 上几十毫秒级可见，同时不破坏 CLI 与外部脚本依赖的 JSON API 兼容性。

**Architecture:**

- **Backend**：把 `ProxyBody` 从定长 `Full<Bytes>` 升级为 `BoxBody<Bytes, std::io::Error>`，以便同一返回类型同时承载固定 body 和 SSE 流式 body；所有现有 `Full::new(bytes)` 收口到 `proxy_body::fixed(bytes)` helper。新增 `events.rs` 定义 `ProxyEvent` 枚举与 `EventBus`（薄包 `tokio::sync::broadcast`）。`ProxyRuntime` 持有 `EventBus`，对外暴露 `record_session(session)`、`broadcast_devices_changed()`、`broadcast_sessions_cleared()` 三个方法。`forward.rs` / `web::api::clear_sessions` / `clients::record_*` 改为通过这些方法发布事件。新增 `web/events.rs` 实现 SSE handler：连接时先推一帧 `snapshot`，之后通过 `BroadcastStream` 把 broadcast::Receiver 转成 `Stream<Item = io::Result<Frame<Bytes>>>`，30s 间隔写心跳注释行。
- **Frontend**：`app.html` 删除三个 `setInterval`，新增 `connectEvents()`：`new EventSource(url)` + `addEventListener('snapshot' / 'session-created' / 'sessions-cleared' / 'device-updated')`。`state.sessions` 维持"server-filter 后的全量数组"语义不变；`session-created` 事件先经 `matchesServerFilter` 本地判断（复刻 `buildSessionsQuery` 的同构逻辑）后再 `unshift` 到 `state.sessions`。filter 变化时仍走一次 `fetchSessions()` 全量重置。`#poll-status` 改名为"实时连接"指示器（已连接 / 重连中 / 已暂停）。

**Tech Stack:** Rust 2021；新增依赖 `tokio-stream = "0.1"`（一行，tokio 官方）；前端纯 vanilla JS，使用浏览器原生 `EventSource`（无 polyfill）。

**Spec / Design 引用：** 无（直接由 README 与现有 plan 衍生的小型功能改造）。

---

## File Structure

**Modify**

- `Cargo.toml` — workspace 加 `tokio-stream`。
- `crates/easy-charles-proxy/Cargo.toml` — 增加 `tokio-stream`、`futures` 依赖（`futures-core` 即可，提供 `Stream` trait）。实际只用 `tokio-stream` 与 `http-body-util`，无需 `futures`。
- `crates/easy-charles-proxy/src/lib.rs` — `ProxyBody` 类型改为 `BoxBody`；新增 `proxy_body` 模块，导出 `fixed` / `stream` helper；`pub mod events;` 暴露事件类型给 `runtime`。
- `crates/easy-charles-proxy/src/runtime.rs` — `ProxyRuntime` 持有 `EventBus`；新增 `record_session` / `broadcast_devices_changed` / `broadcast_sessions_cleared` / `event_subscriber` / `current_devices` 方法；`record_request_from` / `record_cert_downloaded_by` / `record_cert_trusted_by` 在状态变更时触发 `broadcast_devices_changed()`。
- `crates/easy-charles-proxy/src/forward.rs` — 把两处 `runtime.store.insert(Session { ... })` 替换为 `runtime.record_session(session)`。
- `crates/easy-charles-proxy/src/connect.rs` — `Full::new(...)` → `crate::proxy_body::fixed(...)`。
- `crates/easy-charles-proxy/src/web/mod.rs` — 注册新路由 `GET /__easy_charles_api/events` → `events::handle`；`is_local_path` 加新路径；本文件内部所有 `Full::new(...)` → `crate::proxy_body::fixed(...)`。
- `crates/easy-charles-proxy/src/web/api.rs` — `clear_sessions` 调用 `runtime.broadcast_sessions_cleared()`；本文件内部所有 `Full::new(...)` → `crate::proxy_body::fixed(...)`。
- `crates/easy-charles-proxy/src/web/app.rs` — `Full::new(...)` 替换（如有）；无功能改动。
- `crates/easy-charles-proxy/src/web/setup.rs` — `Full::new(...)` 替换（如有）；无功能改动。
- `crates/easy-charles-proxy/src/web/app.html` — 主战场：删除三个 `setInterval`、新增 `EventSource` 客户端、`matchesServerFilter` 本地复刻、连接状态指示。
- `README.md` — 在 JSON API 列表添加 `/__easy_charles_api/events` 一行；`What works today` 段落把"WebUI 每 2s 轮询"描述改为"WebUI 通过 SSE 实时接收 session/device 事件"。

**Create**

- `crates/easy-charles-proxy/src/events.rs` — `ProxyEvent` 枚举（`SessionCreated` / `SessionsCleared` / `DeviceUpdated`）+ `EventBus` 包装。
- `crates/easy-charles-proxy/src/web/events.rs` — SSE handler：snapshot 帧 + broadcast → SSE 流转换 + 心跳。

**Not modified**

- `crates/easy-charles-core/*` — Session/Storage 模型、CLI 不依赖事件。
- `crates/easy-charles-cli/*` — 仍走 `/sessions` HTTP endpoint。
- `crates/easy-charles-proxy/src/cert.rs` / `addr.rs` / `time.rs` / `util.rs` / `qr.rs` / `upstream.rs` / `fdlimit.rs`。

---

## Task 1：把 `ProxyBody` 升级为 `BoxBody` 并提供 `proxy_body` helper

**Why:** SSE handler 需要返回流式 body，但当前 `pub type ProxyBody = Full<Bytes>` 是定长 body，无法承载 `StreamBody`。统一抽象为 `BoxBody` 后，固定响应与流式响应能在同一返回类型里共存。所有现有的 `Full::new(...)` 收口到一个 helper，避免后续 task 散落 `BoxBody::new(Full::new(...).map_err(...))` 这种长长的咒语。

**Files:**

- Modify: `crates/easy-charles-proxy/Cargo.toml`
- Modify: `Cargo.toml`（workspace）
- Modify: `crates/easy-charles-proxy/src/lib.rs`

- [ ] **Step 1：workspace 增加 `tokio-stream`**

把 `Cargo.toml` 的 `[workspace.dependencies]` 段在 `tokio = ...` 行下方追加：

```toml
tokio-stream = "0.1"
```

然后 `crates/easy-charles-proxy/Cargo.toml` 的 `[dependencies]` 增加：

```toml
tokio-stream = { workspace = true }
```

- [ ] **Step 2：改 `lib.rs` 中的 `ProxyBody` 与新增 helper 模块**

把 `crates/easy-charles-proxy/src/lib.rs` 末尾的：

```rust
use bytes::Bytes;
use http_body_util::Full;

pub use runtime::ProxyRuntime;

/// Body type used by every response the proxy emits.
pub type ProxyBody = Full<Bytes>;
```

替换为：

```rust
use bytes::Bytes;
use http_body_util::combinators::BoxBody;

pub use runtime::ProxyRuntime;

/// Body type used by every response the proxy emits.
///
/// Boxed so the same type can carry both fixed-size HTTP responses
/// (`/cert`, JSON list, HTML pages) and the streaming SSE body served
/// from `/__easy_charles_api/events`. Error type is `io::Error` because
/// streaming sources (broadcast → bytes) can fail at write time;
/// fixed bodies are infallible and use `proxy_body::fixed`.
pub type ProxyBody = BoxBody<Bytes, std::io::Error>;

pub mod events;
pub mod proxy_body {
    //! Helpers for building [`crate::ProxyBody`] values from either a
    //! fixed byte buffer or an async stream of frames.

    use std::convert::Infallible;
    use std::io;

    use bytes::Bytes;
    use http_body::Frame;
    use http_body_util::combinators::BoxBody;
    use http_body_util::{BodyExt, Full, StreamBody};
    use tokio_stream::Stream;

    use crate::ProxyBody;

    /// Build a fixed-size [`ProxyBody`] from already-collected bytes.
    pub fn fixed(bytes: impl Into<Bytes>) -> ProxyBody {
        Full::new(bytes.into())
            .map_err(|never: Infallible| match never {})
            .boxed()
    }

    /// Empty 0-byte body. Equivalent to `fixed(Bytes::new())`.
    pub fn empty() -> ProxyBody {
        fixed(Bytes::new())
    }

    /// Wrap an async byte-frame stream into a [`ProxyBody`]. The stream's
    /// error type must already be `io::Error`; SSE handlers map their
    /// `BroadcastStreamRecvError` to `io::Error::other` upstream.
    pub fn stream<S>(stream: S) -> ProxyBody
    where
        S: Stream<Item = io::Result<Frame<Bytes>>> + Send + 'static,
    {
        StreamBody::new(stream).boxed()
    }
}
```

- [ ] **Step 3：跑 cargo check 看到所有 `Full::new(...)` 调用点报错（这是预期）**

Run: `cargo check -p easy-charles-proxy 2>&1 | rg -n "Full::new|expected.*BoxBody" | head -40`

Expected: 一系列 `expected struct BoxBody, found struct Full` 错误，集中在 `connect.rs`、`web/mod.rs`、`web/api.rs`，每处对应现有 `Full::new(...)` 表达式。这些错误**保留到 Task 2 一起修**。

- [ ] **Step 4：Commit**

```bash
git add Cargo.toml crates/easy-charles-proxy/Cargo.toml crates/easy-charles-proxy/src/lib.rs
git commit -m "refactor(proxy): switch ProxyBody to BoxBody to allow streaming responses"
```

---

## Task 2：把所有 `Full::new(...)` 替换为 `proxy_body::fixed(...)`

**Why:** Task 1 已经把 `ProxyBody = BoxBody<...>`，所有现存响应构造点必须切到新 helper 才能编译通过。这一步纯机械替换，不引入新行为。

**Files:**

- Modify: `crates/easy-charles-proxy/src/connect.rs`
- Modify: `crates/easy-charles-proxy/src/web/mod.rs`
- Modify: `crates/easy-charles-proxy/src/web/api.rs`
- Modify: `crates/easy-charles-proxy/src/web/app.rs`
- Modify: `crates/easy-charles-proxy/src/web/setup.rs`

- [ ] **Step 1：枚举所有 `Full::new(` 调用点**

Run: `rg -n "Full::new\(" crates/easy-charles-proxy/src/`

Expected: 命中 `connect.rs`(2)、`web/mod.rs`(3)、`web/api.rs`(3)。无命中的文件可跳过。

- [ ] **Step 2：批量替换 `Full::new(` → `crate::proxy_body::fixed(`**

对每个命中文件做：

1. 删除 `use http_body_util::Full;` 与 `use bytes::Bytes;`（保留 Bytes 使用处的 import）—— 实际操作是先做替换，再删除编译警告里被报为 unused 的 import。
2. 把 `Full::new(Bytes::from_static(b"..."))` 改成 `crate::proxy_body::fixed(Bytes::from_static(b"..."))`。
3. 把 `Full::new(Bytes::new())` 改成 `crate::proxy_body::empty()`。
4. 把 `Full::new(Bytes::from(...))` 或 `Full::new(bytes_var)` 改成 `crate::proxy_body::fixed(...)`。

`web/mod.rs` 中 `response()` helper 内部的 `Full::new(Bytes::from(body.into()))` 改为 `crate::proxy_body::fixed(body.into())`。

`web/api.rs` 中三处 `.body(Full::new(Bytes::from(...)))` 同样替换为 `.body(crate::proxy_body::fixed(...))`。

`connect.rs` 中两处 `.body(Full::new(...))` 同样。

`web/api.rs` 中 `cert_response`：
- 旧：`.body(Full::new(Bytes::from(pem)))?`
- 新：`.body(crate::proxy_body::fixed(pem))?`（`Bytes: From<String>` 由 `Into<Bytes>` 兜住）

- [ ] **Step 3：跑 `cargo check` 验证全部消失**

Run: `cargo check -p easy-charles-proxy 2>&1 | rg "Full|BoxBody" || echo "clean"`

Expected: `clean`（没有任何关于 `Full` / `BoxBody` 类型的错误）。

- [ ] **Step 4：跑现有单元测试，确保没回归**

Run: `cargo test -p easy-charles-proxy --lib 2>&1 | tail -15`

Expected: 全部测试通过（`test result: ok. N passed; 0 failed; ...`）。包含 `body_path_is_local`、`favicon_handler_returns_204_with_long_cache`、`session_body_returns_octet_stream_by_default` 等所有现有用例。

- [ ] **Step 5：Commit**

```bash
git add crates/easy-charles-proxy/src/
git commit -m "refactor(proxy): collapse Full::new call sites onto proxy_body::fixed"
```

---

## Task 3：新建 `events.rs` 模块定义事件类型与 EventBus

**Why:** 后端要广播三类事件给所有 SSE 订阅者，但又不能让 `easy-charles-core`（model/storage）依赖 tokio runtime。把事件类型与 broadcast 包装放在 proxy crate 的新模块里，由 `ProxyRuntime` 持有并在写入 store / 修改 ClientRegistry 时主动发布。

**Files:**

- Create: `crates/easy-charles-proxy/src/events.rs`

- [ ] **Step 1：写失败测试 —— `EventBus` 多订阅者收同一条事件**

新建 `crates/easy-charles-proxy/src/events.rs`，先只写测试：

```rust
//! Process-internal event bus for pushing real-time updates to WebUI
//! SSE subscribers. Pure proxy-crate concern: core / CLI never see it.

#[cfg(test)]
mod tests {
    use super::*;
    use easy_charles_core::model::SessionSummary;

    fn mk_summary(id: &str) -> SessionSummary {
        SessionSummary {
            id: id.to_string(),
            started_at: "2026-05-02T00:00:00Z".into(),
            method: "GET".into(),
            scheme: "http".into(),
            host: "h".into(),
            port: 80,
            path: "/".into(),
            status_code: Some(200),
            duration_ms: Some(1),
            error: None,
            client_addr: "127.0.0.1:1".into(),
            response_content_type: None,
            response_body_size: Some(0),
        }
    }

    #[tokio::test]
    async fn two_subscribers_receive_the_same_session_created_event() {
        let bus = EventBus::new(16);
        let mut a = bus.subscribe();
        let mut b = bus.subscribe();

        bus.publish(ProxyEvent::SessionCreated(mk_summary("abc")));

        let ea = a.recv().await.expect("a got event");
        let eb = b.recv().await.expect("b got event");
        match (ea, eb) {
            (
                ProxyEvent::SessionCreated(sa),
                ProxyEvent::SessionCreated(sb),
            ) => {
                assert_eq!(sa.id, "abc");
                assert_eq!(sb.id, "abc");
            }
            other => panic!("wrong event variants: {other:?}"),
        }
    }

    #[tokio::test]
    async fn publish_with_no_subscribers_does_not_panic() {
        let bus = EventBus::new(4);
        bus.publish(ProxyEvent::SessionsCleared);
    }
}
```

- [ ] **Step 2：跑测试看到失败**

Run: `cargo test -p easy-charles-proxy --lib events:: 2>&1 | tail -15`

Expected: `error[E0432]: unresolved import` 或者 `cannot find type EventBus`。

注意：还需要在 `lib.rs` 已经有 `pub mod events;`（Task 1 已经加了），如果忘了的话此时会报 `module file not found`。

- [ ] **Step 3：写最小实现**

把 `events.rs` 内容补齐：

```rust
//! Process-internal event bus for pushing real-time updates to WebUI
//! SSE subscribers. Pure proxy-crate concern: core / CLI never see it.

use easy_charles_core::model::SessionSummary;
use serde::Serialize;
use tokio::sync::broadcast;

use crate::clients::ClientRecord;

/// Events broadcast from the proxy runtime to any number of UI
/// subscribers. Variants are kept small and `Clone` so a subscriber
/// can fan them straight out to a network socket without locking the
/// runtime back.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ProxyEvent {
    /// A new captured request finished and was inserted into the store.
    SessionCreated(SessionSummary),
    /// The store was cleared (DELETE /sessions). Subscribers should
    /// drop their local list.
    SessionsCleared,
    /// A device's onboarding state changed (new request, cert trusted,
    /// etc.). The full record is included so subscribers can patch
    /// without a follow-up snapshot fetch.
    DeviceUpdated(ClientRecord),
}

/// Multi-producer, multi-consumer broadcast bus. Lossy by design:
/// slow subscribers see `RecvError::Lagged` and reconnect via SSE
/// retry, which is exactly what we want for real-time UI updates.
#[derive(Clone)]
pub struct EventBus {
    sender: broadcast::Sender<ProxyEvent>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity);
        Self { sender }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ProxyEvent> {
        self.sender.subscribe()
    }

    /// Send an event to every current subscriber. Returns the number
    /// of subscribers that received it (0 is fine — events with no
    /// listeners are simply dropped).
    pub fn publish(&self, event: ProxyEvent) -> usize {
        self.sender.send(event).unwrap_or(0)
    }
}
```

`ClientRecord` 需要 `Serialize`。看一下 `clients.rs` 里 `ClientRecord` 有没有 `Serialize` derive ——目前没有，但它在 `web/api.rs::devices` 里是手动 `json!()` 拼出来的。给它加上 `Serialize` derive：在 `clients.rs` 里把 `#[derive(Debug, Clone, Default, PartialEq)]` 改成 `#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]`。同时确保 `easy-charles-proxy/Cargo.toml` 已有 `serde` 依赖（看现状没有，需要加）。

实际操作：把 `easy-charles-proxy/Cargo.toml` `[dependencies]` 加：

```toml
serde = { workspace = true }
```

（`workspace.dependencies` 已有 `serde = { version = "1", features = ["derive"] }`。）

- [ ] **Step 4：跑测试通过**

Run: `cargo test -p easy-charles-proxy --lib events:: 2>&1 | tail -10`

Expected:

```
running 2 tests
test events::tests::publish_with_no_subscribers_does_not_panic ... ok
test events::tests::two_subscribers_receive_the_same_session_created_event ... ok

test result: ok. 2 passed; 0 failed; ...
```

- [ ] **Step 5：Commit**

```bash
git add crates/easy-charles-proxy/Cargo.toml crates/easy-charles-proxy/src/events.rs crates/easy-charles-proxy/src/clients.rs
git commit -m "feat(proxy): add ProxyEvent / EventBus for real-time UI updates"
```

---

## Task 4：让 `ProxyRuntime` 持有 `EventBus` 并在写入 store / 修改 clients 时发布事件

**Why:** 现有写入 session 的入口在 `forward.rs`（两处 `runtime.store.insert(Session { ... })`），写入 client 状态的入口在 `clients::record_request` / `record_cert_download` / `record_cert_trusted`（被 `ProxyRuntime::record_request_from` 等包装）。把广播逻辑集中在 runtime 上，避免散落到 forward / connect / web。

**Files:**

- Modify: `crates/easy-charles-proxy/src/runtime.rs`
- Modify: `crates/easy-charles-proxy/src/forward.rs`

- [ ] **Step 1：写失败测试 —— `record_session` 同时写 store 与广播**

把测试加到 `runtime.rs` 文件末尾的 `mod tests` 内（紧接 `clear_sessions_returns_count_and_empties_store`）：

```rust
    #[tokio::test]
    async fn record_session_writes_store_and_publishes_session_created() {
        use crate::events::ProxyEvent;
        let test = test_helpers::test_runtime();
        let runtime = std::sync::Arc::new(test.runtime);

        let mut rx = runtime.event_subscriber();
        let session = test_helpers::mk_session("abc");
        runtime.record_session(session);

        assert_eq!(runtime.list_sessions().len(), 1);
        let event = rx.recv().await.expect("event delivered");
        match event {
            ProxyEvent::SessionCreated(summary) => assert_eq!(summary.id, "abc"),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn broadcast_sessions_cleared_publishes_event() {
        use crate::events::ProxyEvent;
        let test = test_helpers::test_runtime();
        let runtime = std::sync::Arc::new(test.runtime);
        runtime.store.insert(test_helpers::mk_session("a"));

        let mut rx = runtime.event_subscriber();
        runtime.broadcast_sessions_cleared();

        assert!(matches!(
            rx.recv().await.expect("event"),
            ProxyEvent::SessionsCleared
        ));
    }

    #[tokio::test]
    async fn record_request_from_emits_device_updated() {
        use crate::events::ProxyEvent;
        use std::net::IpAddr;
        let test = test_helpers::test_runtime();
        let runtime = std::sync::Arc::new(test.runtime);

        let mut rx = runtime.event_subscriber();
        let phone: IpAddr = "192.168.31.55".parse().unwrap();
        runtime.record_request_from(phone);

        match rx.recv().await.expect("event") {
            ProxyEvent::DeviceUpdated(rec) => assert_eq!(rec.ip, "192.168.31.55"),
            other => panic!("unexpected event: {other:?}"),
        }
    }
```

`test_helpers::test_runtime` 需要给新建的 `ProxyRuntime` 注入 EventBus —— 由下一步实现保证。

- [ ] **Step 2：跑测试看到失败**

Run: `cargo test -p easy-charles-proxy --lib runtime:: 2>&1 | rg "no method named|error\[E" | head -15`

Expected: 类似 `no method named record_session found`、`no method named event_subscriber`、`no method named broadcast_sessions_cleared`。

- [ ] **Step 3：实现新 API**

在 `runtime.rs` 里做下列修改：

A) `ProxyRuntime` 结构体新增字段：

```rust
pub(crate) events: crate::events::EventBus,
```

B) `Clone for ProxyRuntime` 内补 `events: self.events.clone(),`。

C) `ProxyRuntime::new` 内构造 `EventBus`：

在 `Ok(Self { ... })` 里追加：

```rust
events: crate::events::EventBus::new(256),
```

D) `record_request_from` 改为：

```rust
pub(crate) fn record_request_from(&self, ip: IpAddr) -> Option<RecordOutcome> {
    let outcome = self.clients.record_request(ip)?;
    self.events
        .publish(crate::events::ProxyEvent::DeviceUpdated(outcome.record.clone()));
    Some(outcome)
}
```

`record_cert_downloaded_by` 与 `record_cert_trusted_by` 同样：拿到 `Some(outcome)` 后 `self.events.publish(DeviceUpdated(...))` 再返回。

E) 新增公共方法：

```rust
pub fn record_session(&self, session: Session) {
    let summary = session.summary();
    self.store.insert(session);
    self.events
        .publish(crate::events::ProxyEvent::SessionCreated(summary));
}

pub fn broadcast_sessions_cleared(&self) {
    self.events
        .publish(crate::events::ProxyEvent::SessionsCleared);
}

pub fn event_subscriber(&self) -> tokio::sync::broadcast::Receiver<crate::events::ProxyEvent> {
    self.events.subscribe()
}

/// Snapshot of the device list at this moment, suitable for the
/// initial SSE `snapshot` frame.
pub fn current_devices(&self) -> Vec<crate::clients::ClientRecord> {
    self.clients.snapshot()
}
```

- [ ] **Step 4：把 `forward.rs` 两处 `runtime.store.insert(Session { ... })` 替换为 `runtime.record_session(Session { ... })`**

在 `forward.rs` 中，找到 `runtime.store.insert(Session {` 两处（成功分支 + 错误分支），把 `runtime.store.insert(...)` 改成 `runtime.record_session(...)`。

- [ ] **Step 5：跑测试通过**

Run: `cargo test -p easy-charles-proxy --lib 2>&1 | tail -20`

Expected: 包括 Task 3 的 2 条测试 + Task 4 新增的 3 条测试 + 现有所有测试 全部 PASS。

- [ ] **Step 6：Commit**

```bash
git add crates/easy-charles-proxy/src/runtime.rs crates/easy-charles-proxy/src/forward.rs
git commit -m "feat(proxy): emit ProxyEvent on session insert and device state change"
```

---

## Task 5：让 `web::api::clear_sessions` 触发 `SessionsCleared` 事件

**Why:** 前端通过 `DELETE /__easy_charles_api/sessions` 清空时，所有其它打开的 WebUI tab 也应当实时清空 —— 同样的事件总线只是入口换成 HTTP handler。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/api.rs`

- [ ] **Step 1：写失败测试**

把以下测试加到 `web/api.rs` 现有 `mod tests` 末尾：

```rust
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

        match rx.recv().await.expect("event") {
            ProxyEvent::SessionsCleared => {}
            other => panic!("unexpected event: {other:?}"),
        }
    }
```

- [ ] **Step 2：跑测试看到失败**

Run: `cargo test -p easy-charles-proxy --lib clear_sessions_publishes 2>&1 | tail -10`

Expected: 测试 hang 或超时（没人发布事件，`rx.recv()` 永不返回）。tokio 测试默认 60s 超时，体感慢但确定失败。**为加速失败**，可以把 `rx.recv()` 包成 `tokio::time::timeout(Duration::from_millis(200), rx.recv()).await` 并 expect Ok —— 直接更新测试代码：

```rust
        let event = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("event arrived within 200ms")
            .expect("event channel still open");
```

重跑应在 ~200ms 内看到 `event arrived within 200ms` panic。

- [ ] **Step 3：实现**

修改 `web/api.rs::clear_sessions`：

```rust
pub(super) fn clear_sessions<S>(runtime: &Arc<ProxyRuntime<S>>) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let cleared = runtime.clear_sessions();
    runtime.broadcast_sessions_cleared();
    let body = serde_json::to_string(&json!({ "cleared": cleared }))?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}
```

注意：当 `cleared == 0` 时仍然广播是有意为之 —— 让前端无脑清空，避免边缘 case。

- [ ] **Step 4：测试通过**

Run: `cargo test -p easy-charles-proxy --lib clear_sessions_publishes 2>&1 | tail -10`

Expected: PASS。

- [ ] **Step 5：Commit**

```bash
git add crates/easy-charles-proxy/src/web/api.rs
git commit -m "feat(proxy): broadcast SessionsCleared on DELETE /sessions"
```

---

## Task 6：实现 SSE handler `/__easy_charles_api/events`

**Why:** 这是整个改造的服务端核心：把 broadcast 事件序列化成 SSE 帧推给浏览器，第一帧推 snapshot 让前端拿到完整初始状态。

**Files:**

- Create: `crates/easy-charles-proxy/src/web/events.rs`
- Modify: `crates/easy-charles-proxy/src/web/mod.rs`

- [ ] **Step 1：在 `web/mod.rs` 路由表里加 `events`**

a) 在文件顶部 `mod api;` 行下方追加：

```rust
mod events;
```

b) `is_local_path` 的 `matches!` 宏增加一个 `| "/__easy_charles_api/events"` 分支。

c) `handle_local_request` 的 match 表加：

```rust
        (Method::GET, "/__easy_charles_api/events") => Ok(events::handle(runtime)),
```

放在 `(Method::GET, "/__easy_charles_api/status")` 这一行的下面。

d) 给 `is_local_path` 的测试模块新增：

```rust
    #[test]
    fn events_endpoint_is_local() {
        assert!(is_local_path("/__easy_charles_api/events"));
    }
```

- [ ] **Step 2：跑这个测试看到通过（路由表更新即可）**

Run: `cargo test -p easy-charles-proxy --lib events_endpoint_is_local 2>&1 | tail -5`

Expected: PASS（is_local_path 是纯字符串匹配，加一行就好）。

- [ ] **Step 3：写 SSE handler 失败测试**

把以下测试加到 `web/mod.rs::tests` 末尾（暂时不创建 events.rs 文件让它编译失败）：

```rust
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
        assert!(cache.contains("no-store"), "expected no-store, got: {cache}");

        // First non-comment frame must be the snapshot. We bound the wait
        // because the body is a long-lived stream.
        let frame = tokio::time::timeout(
            Duration::from_millis(500),
            response.body_mut().frame(),
        )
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
        assert!(text.contains("\"sessions\""), "snapshot must have sessions: {text}");
        assert!(text.contains("\"devices\""), "snapshot must have devices: {text}");
    }
```

- [ ] **Step 4：跑测试看到 build error**

Run: `cargo test -p easy-charles-proxy --lib events_endpoint_responds 2>&1 | rg "error\[E|cannot find" | head -10`

Expected: `cannot find function handle in module events` 之类的错误，因为 `web/events.rs` 文件还不存在。

- [ ] **Step 5：实现 `web/events.rs`**

新建 `crates/easy-charles-proxy/src/web/events.rs`：

```rust
//! Server-Sent Events stream that pushes session/device updates to the
//! WebUI in real time. One client = one persistent HTTP/1.1 response
//! whose body is a long-lived `text/event-stream`.
//!
//! Wire format (RFC eventsource-style):
//!
//! ```text
//! event: snapshot
//! data: {"sessions":[...],"devices":[...]}
//!
//! event: session-created
//! data: {"id":"...", ... }
//!
//! : heartbeat               <- comment line, keeps connection open
//! ```
//!
//! Slow subscribers that fall behind the broadcast capacity get a
//! single `event: lagged` frame and the stream continues — the
//! browser's `EventSource` will recover state on the next snapshot
//! after re-connect; here we just make sure the per-frame error
//! doesn't kill the response.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use easy_charles_core::storage::SessionStore;
use http::header::{CACHE_CONTROL, CONTENT_TYPE};
use http::{Response, StatusCode};
use http_body::Frame;
use serde_json::json;
use tokio_stream::{wrappers::BroadcastStream, Stream, StreamExt};

use crate::events::ProxyEvent;
use crate::runtime::ProxyRuntime;
use crate::ProxyBody;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

pub(super) fn handle<S>(runtime: &Arc<ProxyRuntime<S>>) -> Response<ProxyBody>
where
    S: SessionStore + 'static,
{
    let snapshot_payload = build_snapshot(runtime);
    let snapshot_bytes = encode_event("snapshot", &snapshot_payload);
    let receiver = runtime.event_subscriber();

    let event_stream = BroadcastStream::new(receiver).map(|item| match item {
        Ok(event) => Ok(Frame::data(encode_proxy_event(&event))),
        Err(_lagged) => Ok(Frame::data(encode_event(
            "lagged",
            &json!({ "reason": "broadcast capacity overrun; client should refresh" }).to_string(),
        ))),
    });

    let heartbeat_stream = tokio_stream::wrappers::IntervalStream::new(
        tokio::time::interval(HEARTBEAT_INTERVAL),
    )
    .skip(1)
    .map(|_| Ok(Frame::data(Bytes::from_static(b": heartbeat\n\n"))));

    let snapshot_stream =
        tokio_stream::once(Ok::<Frame<Bytes>, std::io::Error>(Frame::data(snapshot_bytes)));

    let body_stream = snapshot_stream
        .chain(event_stream.merge(heartbeat_stream));
    let body = crate::proxy_body::stream(body_stream);

    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header("X-Accel-Buffering", "no") // disable any reverse-proxy buffering
        .body(body)
        .unwrap_or_else(|err| super::error_response(err.into()))
}

fn build_snapshot<S>(runtime: &Arc<ProxyRuntime<S>>) -> String
where
    S: SessionStore + 'static,
{
    let sessions = runtime.list_sessions();
    let devices = runtime.current_devices();
    serde_json::to_string(&json!({
        "sessions": sessions,
        "devices": devices,
    }))
    .unwrap_or_else(|_| "{\"sessions\":[],\"devices\":[]}".to_string())
}

fn encode_proxy_event(event: &ProxyEvent) -> Bytes {
    let (name, payload) = match event {
        ProxyEvent::SessionCreated(summary) => (
            "session-created",
            serde_json::to_string(summary).unwrap_or_else(|_| "{}".into()),
        ),
        ProxyEvent::SessionsCleared => ("sessions-cleared", "{}".to_string()),
        ProxyEvent::DeviceUpdated(record) => (
            "device-updated",
            serde_json::to_string(record).unwrap_or_else(|_| "{}".into()),
        ),
    };
    encode_event(name, &payload)
}

/// SSE-encode a single named event. The payload may contain newlines —
/// SSE supports multi-line `data:` but our JSON never has bare LFs in
/// the fields we emit, so a single `data:` line is fine.
fn encode_event(name: &str, payload: &str) -> Bytes {
    let mut out = String::with_capacity(payload.len() + name.len() + 16);
    out.push_str("event: ");
    out.push_str(name);
    out.push('\n');
    out.push_str("data: ");
    out.push_str(payload);
    out.push_str("\n\n");
    Bytes::from(out)
}

/// Helper required by `tokio_stream::once` and friends — wrap a value
/// into a single-item stream. We use `tokio_stream::once` directly
/// from the `tokio_stream` crate so this is just a re-export of intent.
fn _ensure_tokio_stream_features_compile() {
    // Ensures `tokio-stream` is built with default features (`time`).
    // tokio-stream re-exports its own `once`/`StreamExt::merge`/`chain`.
}
```

注意几个 tokio-stream 的 feature 要求：

- `BroadcastStream` 在 `tokio-stream` 默认 features 里。
- `IntervalStream` 需要 `time` feature。`tokio-stream = "0.1"` 默认包含。
- `once` 在 `tokio-stream::once` 中。

如果编译时报 `cannot find function once in tokio_stream`，说明该 feature 不在默认里。**Plan B**：手写一个 `once` —— 用 `futures_util` 的话又得引入新 crate，所以更可控的写法是把 snapshot 也丢进 `BroadcastStream`：开始就发布 snapshot……但 snapshot 是 per-subscriber 的，不能广播。最简单可靠的 fallback：

```rust
let snapshot_stream = async_stream::stream! {
    yield Ok::<_, std::io::Error>(Frame::data(snapshot_bytes));
};
```

但这要 `async-stream` 依赖。**最稳的 fallback**：直接使用 `futures_util::stream::once` 也是新依赖。

**实际方案**：用 `tokio_stream::iter(vec![Ok(Frame::data(snapshot_bytes))])`，`tokio_stream::iter` 默认就有。如果 `chain`/`merge` 也有 feature 门控，则换成手写一个 enum-based stream（Plan B）。

执行时**先按上面写法编译**：`cargo check -p easy-charles-proxy 2>&1 | head -30`，根据实际错误调整：
- 若 `tokio_stream::once` 不存在 → 改成 `tokio_stream::iter([Ok::<_, std::io::Error>(Frame::data(snapshot_bytes))])`。
- 若 `IntervalStream` 不存在 → 给 Cargo.toml 的 `tokio-stream` 显式开 `features = ["time", "sync"]`。

- [ ] **Step 6：跑测试通过**

Run: `cargo test -p easy-charles-proxy --lib events_endpoint_responds 2>&1 | tail -15`

Expected: PASS。注意：测试 `body_mut().frame()` 是从 BoxBody 取下一帧，必须能 100ms 内拿到第一帧（snapshot），因为我们 `chain` 把 snapshot_stream 放在了最前面。

- [ ] **Step 7：再写一个测试 —— SessionCreated 通过 SSE 推到客户端**

把以下测试加到 `web/mod.rs::tests`：

```rust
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
        let _snapshot = tokio::time::timeout(
            Duration::from_millis(300),
            response.body_mut().frame(),
        )
        .await
        .expect("snapshot in time")
        .expect("body open")
        .expect("frame ok");

        runtime.record_session(mk_session("xyz"));

        let frame = tokio::time::timeout(
            Duration::from_millis(500),
            response.body_mut().frame(),
        )
        .await
        .expect("event in time")
        .expect("body open")
        .expect("frame ok");
        let bytes = frame.into_data().expect("data frame");
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("event: session-created"), "got: {text}");
        assert!(text.contains("\"id\":\"xyz\""), "got: {text}");
    }
```

Run: `cargo test -p easy-charles-proxy --lib session_created_propagates 2>&1 | tail -10`

Expected: PASS。

- [ ] **Step 8：Commit**

```bash
git add crates/easy-charles-proxy/src/web/events.rs crates/easy-charles-proxy/src/web/mod.rs
git commit -m "feat(proxy): add SSE endpoint /__easy_charles_api/events"
```

---

## Task 7：前端 `app.html` —— 引入 EventSource，删除 `setInterval` 轮询

**Why:** 后端已经能流式推送，前端必须切换成订阅模式。要小步走：先加 SSE 客户端、保留旧轮询并行运行 → 验证一致 → 删除旧轮询。但这是单文件 HTML 改造，分两次 commit 反而碎，所以**一次性替换** + 大量保留性 fallback：如果 EventSource 在客户端不可用（极少数浏览器），fallback 回老的 `fetchSessions()` + 轮询。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1：在 `<script>` 顶部 state 里加事件连接相关字段**

把 `state` 对象（搜 `state = {` 找定义处，约 2278 行的 `function buildSessionsQuery` 之前）补上：

```javascript
state.eventConn = null;        // EventSource 实例
state.eventStatus = "init";    // 'init' | 'open' | 'reconnecting' | 'fallback'
```

如果 state 之前用 `const state = { ... };` 一次性声明，则把这两个字段加到对象字面量里；否则 `state.eventConn = null;` 这种点赋值就够了。**实际操作**：grep 搜 `^\s*const state = ` 或 `^\s*let state = ` 找到原始定义点，在末尾追加两字段。

- [ ] **Step 2：把 `buildSessionsQuery` 拆分出 `matchesServerFilter`**

紧接 `function buildSessionsQuery() { ... }` 末尾，新增：

```javascript
/**
 * Mirror of buildSessionsQuery's predicate side: given a SessionSummary
 * and the same view state, return whether server-side filter would
 * have included this session. Used when pushing a fresh session via
 * SSE — we don't want to bypass the server-side filter just because
 * we're now real-time.
 */
function matchesServerFilter(s) {
  const types = [...(getState().typeFilter ?? new Set())];
  const ct = s.response_content_type ?? '';
  const TYPE_TO_MIMES = {
    api:   ['application/json', 'application/x-www-form-urlencoded'],
    html:  ['text/html'],
    js:    ['application/javascript', 'text/javascript'],
    css:   ['text/css'],
    img:   ['image/'],
    font:  ['font/', 'application/font-'],
    media: ['video/', 'audio/'],
    other: [],
  };

  // Type chip: at least one type must accept the session's mime
  // (mirror of the OR-of-prefixes server filter).
  const explicitTypes = types.filter(t => t !== 'other' && (TYPE_TO_MIMES[t] || []).length);
  if (explicitTypes.length > 0) {
    const accept = explicitTypes.some(t =>
      (TYPE_TO_MIMES[t] || []).some(prefix => ct.startsWith(prefix))
    );
    if (!accept) return false;
  }

  // Device chips: only enabled when at least one device toggled off.
  const ips = state.devices.filter(d => !state.offChips.has(d.ip)).map(d => d.ip);
  if (ips.length && ips.length !== state.devices.length) {
    const ip = ipFromAddr(s.client_addr);
    if (!ips.includes(ip)) return false;
  }

  // Search prefixes (host:/method:/status:/path:/mime:/device:).
  const parsed = parseSearch(state.search);
  if (parsed.host && !s.host.toLowerCase().includes(parsed.host.toLowerCase())) return false;
  if (parsed.method && s.method.toUpperCase() !== parsed.method.toUpperCase()) return false;
  if (parsed.status != null && s.status_code !== parsed.status) return false;
  if (parsed.path && !s.path.toLowerCase().includes(parsed.path.toLowerCase())) return false;
  if (parsed.mime && !ct.startsWith(parsed.mime.toLowerCase())) return false;
  if (parsed.device) {
    const ip = ipFromAddr(s.client_addr);
    if (ip !== parsed.device) return false;
  }

  // Adv filter (the parts that actually go to the server: single-method,
  // single-status-class, min duration, min size, since window).
  const f = getState().advFilter ?? {};
  if (f.minDurationMs && (s.duration_ms ?? 0) < f.minDurationMs) return false;
  if (f.minSizeKb && (s.response_body_size ?? 0) < f.minSizeKb * 1024) return false;
  if (f.windowMinutes) {
    const cutoff = Date.now() - f.windowMinutes * 60000;
    const t = Date.parse(s.started_at);
    if (!isNaN(t) && t < cutoff) return false;
  }
  if (f.statusClasses?.length === 1) {
    const cls = s.status_code != null ? Math.floor(s.status_code / 100) : null;
    if (String(cls) !== f.statusClasses[0]) return false;
  }
  if (f.methods?.length === 1) {
    if (s.method.toUpperCase() !== f.methods[0].toUpperCase()) return false;
  }
  return true;
}
```

注意：`parseSearch` 返回的字段（host/method/status/path/mime/device）需要和现有实现匹配。**先查一下 `parseSearch` 的返回结构**：在 app.html 里 grep `function parseSearch` —— 用其实际字段名替换 `parsed.host` 等。如果当前 parseSearch 返回的是 `{ host, method, status, path, mime, device, hasOr }`，则上面代码 OK；否则按实际命名修正。

- [ ] **Step 3：实现 `connectEvents`**

紧接 `async function fetchStatus() { ... }` 末尾（现有第三个 fetch 后）新增：

```javascript
function connectEvents() {
  if (state.eventConn) {
    try { state.eventConn.close(); } catch {}
    state.eventConn = null;
  }
  if (typeof EventSource !== 'function') {
    state.eventStatus = 'fallback';
    startFallbackPolling();
    return;
  }
  const es = new EventSource('/__easy_charles_api/events');
  state.eventConn = es;

  es.addEventListener('snapshot', (ev) => {
    state.eventStatus = 'open';
    try {
      const snap = JSON.parse(ev.data);
      state.sessions = Array.isArray(snap.sessions) ? snap.sessions : [];
      state.devices = Array.isArray(snap.devices)
        ? snap.devices.map(d => ({ ...d }))
        : [];
      state.lastSessionsAt = Date.now();
      renderDeviceStrip();
      renderHero();
      applyFilterAndRender();
      updatePollStatus();
    } catch (err) {
      // bad payload — pretend we never saw it; next reconnect will retry
      console.warn('snapshot parse failed', err);
    }
  });

  es.addEventListener('session-created', (ev) => {
    if (state.paused) return;            // user is in 'paused' mode
    try {
      const s = JSON.parse(ev.data);
      if (!matchesServerFilter(s)) return;
      state.sessions.unshift(s);
      // Keep state.sessions size bounded — server caps at max_sessions.
      if (state.sessions.length > 5000) state.sessions.length = 5000;
      state.lastSessionsAt = Date.now();
      applyFilterAndRender();
      updatePollStatus();
    } catch (err) {
      console.warn('session-created parse failed', err);
    }
  });

  es.addEventListener('sessions-cleared', () => {
    const starredCache = getState().starredSessions ?? new Map();
    const kept = [...starredCache.values()].map(s => s.summary ?? s);
    state.sessions = kept;
    state.selectedId = null;
    applyFilterAndRender();
    renderDetailEmpty('');
    updatePollStatus();
  });

  es.addEventListener('device-updated', (ev) => {
    try {
      const rec = JSON.parse(ev.data);
      const ip = (() => {
        // Match the IPv6 bracketing the /devices endpoint applies, so
        // chip equality survives device-strip rendering.
        try {
          const isV6 = rec.ip && rec.ip.includes(':') && !rec.ip.startsWith('[');
          return isV6 ? `[${rec.ip}]` : rec.ip;
        } catch { return rec.ip; }
      })();
      const idx = state.devices.findIndex(d => d.ip === ip);
      const next = { ...rec, ip, _isNew: idx < 0 };
      if (idx < 0) state.devices.push(next);
      else state.devices[idx] = next;
      renderDeviceStrip();
      renderHero();
    } catch (err) {
      console.warn('device-updated parse failed', err);
    }
  });

  es.addEventListener('lagged', () => {
    // Server tells us we missed events. The cleanest fix is a hard
    // refetch of /sessions to resync.
    fetchSessions();
  });

  es.onopen = () => { state.eventStatus = 'open'; updatePollStatus(); };
  es.onerror = () => {
    state.eventStatus = 'reconnecting';
    updatePollStatus();
    // EventSource auto-reconnects on close; nothing else to do.
  };
}

function startFallbackPolling() {
  // Old behaviour for environments without EventSource (rare).
  setInterval(fetchSessions, 4000);
  setInterval(fetchDevices, 2000);
  setInterval(() => { if (shouldShowHero()) fetchStatus(); }, 5000);
}
```

- [ ] **Step 4：替换底部启动逻辑**

把现有的：

```javascript
    fetchStatus().then(fetchDevices).then(fetchSessions);
    setInterval(fetchSessions, 4000);
    setInterval(fetchDevices, 2000);
    // /status only refresh while hero is potentially shown
    setInterval(() => { if (shouldShowHero()) fetchStatus(); }, 5000);
```

替换为：

```javascript
    // /status changes rarely; fetch once at boot, refresh only when
    // hero is visible (every 30s instead of 5s — SSE doesn't carry it
    // because it's mostly static config).
    fetchStatus();
    setInterval(() => { if (shouldShowHero()) fetchStatus(); }, 30000);

    // Real-time sessions + devices via SSE. Snapshot frame seeds
    // state.sessions / state.devices, so we don't pre-fetch them.
    connectEvents();
```

- [ ] **Step 5：更新 `updatePollStatus` 反映 SSE 状态**

替换现有 `updatePollStatus`：

```javascript
function updatePollStatus() {
  const total = state.sessions.length;
  if (state.paused) {
    const since = state.lastSessionsAt ? new Date(state.lastSessionsAt).toLocaleTimeString('zh-CN', { hour12: false }) : '-';
    els.pollStatus.textContent = `已捕获 ${total} · 暂停于 ${since}`;
    return;
  }
  switch (state.eventStatus) {
    case 'open':
      els.pollStatus.textContent = `已捕获 ${total} · 实时`;
      break;
    case 'reconnecting':
      els.pollStatus.textContent = `已捕获 ${total} · 重连中…`;
      break;
    case 'fallback':
      els.pollStatus.textContent = `已捕获 ${total} · 兼容轮询`;
      break;
    default:
      els.pollStatus.textContent = `已捕获 ${total} · 等待中`;
  }
}
```

- [ ] **Step 6：让 pause/resume 在恢复时强制 refetch**

`els.pauseBtn.addEventListener('click', ...)` 内部 `if (!state.paused) {` 分支改为：

```javascript
els.pauseBtn.addEventListener("click", () => {
  setPaused(!state.paused);
  if (!state.paused) {
    // Hard resync after un-pause: we may have missed events while paused.
    fetchSessions();
    fetchDevices();
    if (state.eventStatus !== 'open') connectEvents();
  }
});
```

`fetchSessions` / `fetchDevices` 仍保留作为手动 resync 的"瑞士军刀"；只是不再被 setInterval 周期调用。

- [ ] **Step 7：手工 smoke test**

启动 daemon：

```bash
cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888
```

另开一个 terminal：

```bash
curl -N http://127.0.0.1:8888/__easy_charles_api/events 2>&1 | head -20
```

Expected: 立刻看到一行 `event: snapshot` + 一行 `data: {"sessions":[],"devices":[]}` + 空行。30s 内偶尔出现 `: heartbeat` 注释行。

然后用浏览器打开 `http://127.0.0.1:8888/app`，再用 curl 手动触发一个请求经过 proxy（任意 IP 列入 `--allow-client`，或者临时设环境）：

```bash
curl -x http://127.0.0.1:8888 http://example.com -A 'smoke-test'
```

WebUI 上应当**立刻**（<200ms 体感）出现新行；右上角 `#poll-status` 应显示 `已捕获 1 · 实时`。

把 daemon 杀掉再启动，UI 应自动重连（先短暂显示 `重连中…`，然后恢复 `实时`）。

- [ ] **Step 8：Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): replace polling with EventSource subscription"
```

---

## Task 8：README 与文档同步

**Why:** README 中明确写着 `polled by the WebUI every 2s`，新 endpoint 与新行为应当如实反映，避免日后再有 contributor 误以为还在轮询。

**Files:**

- Modify: `README.md`

- [ ] **Step 1：JSON API 列表加 `events` 端点**

把现有 README 中：

```markdown
- JSON API:
  - `/__easy_charles_api/sessions[?host=..&method=..&status=..&path=..]`
  - `/__easy_charles_api/sessions/<id>`
  - `/__easy_charles_api/export?format=json|har`
  - `/__easy_charles_api/status` — JSON snapshot of proxy address, cert
    URL, allowlist, and connected clients (polled by the WebUI every 2s).
  - `/__easy_charles_api/qr?text=<url>&scale=<1-20>` — SVG QR code for
    arbitrary text; used by the WebUI to render the cert-download QR.
```

替换为：

```markdown
- JSON API:
  - `/__easy_charles_api/sessions[?host=..&method=..&status=..&path=..]`
  - `/__easy_charles_api/sessions/<id>`
  - `/__easy_charles_api/export?format=json|har`
  - `/__easy_charles_api/status` — JSON snapshot of proxy address, cert
    URL, allowlist, and connected clients.
  - `/__easy_charles_api/events` — `text/event-stream` (SSE). On
    connect, the server writes one `event: snapshot` frame with the
    full sessions + devices state, then pushes `event: session-created`
    / `event: sessions-cleared` / `event: device-updated` frames as
    state changes. The WebUI consumes this directly; agents can also
    `curl -N` it. Heartbeat comment line every 30s.
  - `/__easy_charles_api/qr?text=<url>&scale=<1-20>` — SVG QR code for
    arbitrary text; used by the WebUI to render the cert-download QR.
```

- [ ] **Step 2：Embedded web UI 段落更新**

把：

```markdown
- Embedded web UI at `/app` with a quick-access onboarding panel (live
  proxy address, scan-to-install cert QR code, live connected-clients
  list). Android onboarding page at `/setup`, cert download at `/cert`,
  health check at `/check`.
```

改为：

```markdown
- Embedded web UI at `/app` with a quick-access onboarding panel (live
  proxy address, scan-to-install cert QR code, live connected-clients
  list). Sessions and devices update in real time over an SSE
  subscription to `/__easy_charles_api/events` — captured requests
  appear within the connection's RTT (<100ms on LAN). Android
  onboarding page at `/setup`, cert download at `/cert`, health check
  at `/check`.
```

- [ ] **Step 3：Commit**

```bash
git add README.md
git commit -m "docs: describe SSE-based real-time WebUI updates"
```

---

## Task 9：跑全量测试 + clippy 收尾

**Why:** 最后一道闸门 —— 整体回归保证。

- [ ] **Step 1：跑所有测试**

Run: `cargo test --workspace 2>&1 | tail -20`

Expected: 所有 crate 全部 PASS。统计前需要的新增测试至少：
- `events::tests::two_subscribers_receive_the_same_session_created_event`
- `events::tests::publish_with_no_subscribers_does_not_panic`
- `runtime::tests::record_session_writes_store_and_publishes_session_created`
- `runtime::tests::broadcast_sessions_cleared_publishes_event`
- `runtime::tests::record_request_from_emits_device_updated`
- `web::api::tests::clear_sessions_publishes_sessions_cleared_event`
- `web::tests::events_endpoint_is_local`
- `web::tests::events_endpoint_responds_with_sse_content_type_and_pushes_snapshot_frame`
- `web::tests::session_created_propagates_through_sse_stream`

- [ ] **Step 2：Clippy 干净**

Run: `cargo clippy --all-targets --workspace 2>&1 | tail -30`

Expected: 0 warning。常见可能：

- `tokio_stream` 引入但仅用于一处，可能触发 `clippy::single_match` —— 改成 `if let`。
- `unwrap_or` 在 `serde_json::to_string` fallback 上，有时被建议 `unwrap_or_else` —— 按建议改。

- [ ] **Step 3：手工端到端体验**

```bash
cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888
```

打开 `http://127.0.0.1:8888/app`，用 `curl -x http://127.0.0.1:8888 http://example.com` 触发请求，观察：

1. `已捕获 1 · 实时` 在 <200ms 出现。
2. 多 tab 打开 `/app`，任一 tab 点击"清理"按钮，所有其它 tab 同步清空。
3. 关闭 daemon 进程，UI 显示"重连中…"，重启 daemon 后自动恢复"实时"且重新拿到 snapshot。

- [ ] **Step 4：最终 git status 干净**

Run: `git status --short`

Expected: 空（所有改动已 commit）。

---

## Self-Review

- [x] **Spec 覆盖**：用户原始诉求"现在 webui 上展示的请求不是实时的，而是轮询的，改造下"——核心 sessions 列表轮询（4s）→ SSE，devices 列表轮询（2s）→ SSE，status 轮询（5s）保留为 30s（理由在 Task 7 step 4 注释中说明）。三个 setInterval 全部覆盖。
- [x] **占位扫描**：所有"实现"步骤都贴了完整 Rust / JS 代码或精确 diff 描述，没有 `TBD` / "类似" / "添加适当错误处理" 这种话。Plan B（tokio_stream features 不全）也写了具体的兜底替换代码而不是"按情况调整"。
- [x] **类型一致性**：
    - `ProxyEvent` 在 events.rs 定义 → web/events.rs 引用 → runtime.rs 引用 → web/api.rs 引用，全部走 `crate::events::ProxyEvent`。
    - `EventBus::publish` 签名一致（`-> usize`，丢弃错误）。
    - `event_subscriber()` 返回类型 `tokio::sync::broadcast::Receiver<ProxyEvent>`，所有调用点一致。
    - 前端 `connectEvents` 监听的事件名 `snapshot` / `session-created` / `sessions-cleared` / `device-updated` / `lagged` 与服务端 `encode_event` / `encode_proxy_event` 输出严格对齐。
    - `ProxyBody = BoxBody<Bytes, std::io::Error>` 在 lib.rs 定义后所有 handler 返回类型保持一致。
- [x] **新依赖最小化**：仅 `tokio-stream`（一行），未引入 `futures` / `async-stream` / `tokio-tungstenite` 等更重的 crate，符合项目"少依赖"的工程口味。
- [x] **CLI 兼容**：`/__easy_charles_api/sessions` 等旧 endpoint 完全保留，CLI 无需改动。本 plan 不修改 `easy-charles-cli`。
- [x] **退化路径**：`startFallbackPolling` 给极少数无 EventSource 的环境兜底；`event-source` 自带浏览器侧 reconnect；服务端 `lagged` event 让前端能从溢出中恢复。
