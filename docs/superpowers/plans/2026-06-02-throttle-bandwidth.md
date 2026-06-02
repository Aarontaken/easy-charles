# 限速功能 (Bandwidth Throttling) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add bandwidth throttling to easy-charles so users can simulate slow network conditions (2G/3G/4G/custom) on captured HTTP and HTTPS traffic.

**Architecture:** A `ThrottleConfig` (held in the runtime behind a `RwLock`) controls a global enable flag and upload/download byte-rate limits. HTTP response bodies are wrapped in a `ThrottledBody` that rate-limits frame emission; CONNECT tunnel streams are wrapped in a bidirectional `ThrottledStream` that rate-limits reads and writes. Presets are defined in the core model. A new JSON API endpoint lets the WebUI read and update the throttle config, and an SSE event notifies all clients when the config changes.

**Tech Stack:** Rust (tokio, hyper, rustls), the existing easy-charles-proxy + easy-charles-core crates.

---

## File Map

| File | Responsibility |
|---|---|
| `crates/easy-charles-core/src/throttle.rs` | **NEW** — `ThrottleConfig`, presets, serialisation |
| `crates/easy-charles-core/src/lib.rs` | Register `throttle` module |
| `crates/easy-charles-proxy/src/throttle.rs` | **NEW** — `ThrottledBody` (HTTP response wrapper), `ThrottledStream` (raw TCP wrapper), rate-limiting helpers |
| `crates/easy-charles-proxy/src/lib.rs` | Register `throttle` module |
| `crates/easy-charles-proxy/src/runtime.rs` | Store `Arc<RwLock<ThrottleConfig>>` in `ProxyRuntime`, expose getter/setter, broadcast SSE on change |
| `crates/easy-charles-proxy/src/events.rs` | Add `ProxyEvent::ThrottleUpdated(ThrottleConfig)` variant |
| `crates/easy-charles-proxy/src/forward.rs` | Wrap response body with `ThrottledBody` when throttle is enabled |
| `crates/easy-charles-proxy/src/connect.rs` | Wrap TLS tunnel with `ThrottledStream` when throttle is enabled |
| `crates/easy-charles-proxy/src/web/api.rs` | Add `GET /__easy_charles_api/throttle` and `PUT /__easy_charles_api/throttle` |
| `crates/easy-charles-proxy/src/web/mod.rs` | Register throttle routes in `is_local_path` and `handle_local_request` |
| `crates/easy-charles-proxy/src/web/events.rs` | Emit `throttle-updated` SSE frame when config changes |
| `crates/easy-charles-proxy/src/web/app.html` | Add throttle UI in toolbar: preset selector, custom rate inputs, enable toggle |

---

### Task 1: Core throttle model + presets

**Files:**
- Create: `crates/easy-charles-core/src/throttle.rs`
- Modify: `crates/easy-charles-core/src/lib.rs`

- [ ] **Step 1: Write the throttle config types**

```rust
// crates/easy-charles-core/src/throttle.rs

use serde::{Deserialize, Serialize};

/// A named bandwidth preset.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThrottlePreset {
    pub name: String,
    /// Bytes per second download limit. `None` = unlimited.
    pub download_bps: Option<u64>,
    /// Bytes per second upload limit. `None` = unlimited.
    pub upload_bps: Option<u64>,
}

impl ThrottlePreset {
    pub fn all() -> Vec<Self> {
        vec![
            Self { name: "Off".into(),        download_bps: None,      upload_bps: None },
            Self { name: "2G (EDGE)".into(),   download_bps: Some(296 * 1000 / 8), upload_bps: Some(236 * 1000 / 8) },
            Self { name: "3G (HSPA)".into(),   download_bps: Some(7_200 * 1000 / 8), upload_bps: Some(2_000 * 1000 / 8) },
            Self { name: "4G (LTE)".into(),    download_bps: Some(100_000 * 1000 / 8), upload_bps: Some(50_000 * 1000 / 8) },
            Self { name: "Slow WiFi".into(),   download_bps: Some(10_000 * 1000 / 8), upload_bps: Some(5_000 * 1000 / 8) },
            Self { name: "Custom".into(),      download_bps: Some(100_000), upload_bps: Some(50_000) },
        ]
    }
}

/// Runtime throttle configuration, shared behind an `Arc<RwLock<…>>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThrottleConfig {
    /// When `true`, rate-limiting is active.
    pub enabled: bool,
    /// Download limit in bytes per second. `None` = unlimited.
    pub download_bps: Option<u64>,
    /// Upload limit in bytes per second. `None` = unlimited.
    pub upload_bps: Option<u64>,
    /// Name of the active preset, or `"Custom"` when the user has tweaked values.
    pub preset_name: String,
}

impl Default for ThrottleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            download_bps: None,
            upload_bps: None,
            preset_name: "Off".to_string(),
        }
    }
}

impl ThrottleConfig {
    /// Select a preset by name, returning the new config (enabled=true if
    /// the preset has any limit, false if "Off").
    pub fn from_preset(name: &str) -> Option<Self> {
        ThrottlePreset::all()
            .into_iter()
            .find(|p| p.name == name)
            .map(|p| Self {
                enabled: p.download_bps.is_some() || p.upload_bps.is_some(),
                download_bps: p.download_bps,
                upload_bps: p.upload_bps,
                preset_name: p.name,
            })
    }
}
```

- [ ] **Step 2: Write the unit tests**

```rust
// at bottom of crates/easy-charles-core/src/throttle.rs

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_disabled() {
        let cfg = ThrottleConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.download_bps, None);
        assert_eq!(cfg.upload_bps, None);
    }

    #[test]
    fn preset_off_has_no_limits() {
        let cfg = ThrottleConfig::from_preset("Off").unwrap();
        assert!(!cfg.enabled);
        assert_eq!(cfg.download_bps, None);
        assert_eq!(cfg.upload_bps, None);
    }

    #[test]
    fn preset_2g_has_sensible_limits() {
        let cfg = ThrottleConfig::from_preset("2G (EDGE)").unwrap();
        assert!(cfg.enabled);
        assert!(cfg.download_bps.unwrap() > 0);
        assert!(cfg.upload_bps.unwrap() > 0);
    }

    #[test]
    fn preset_4g_has_higher_limits_than_2g() {
        let g2 = ThrottleConfig::from_preset("2G (EDGE)").unwrap();
        let g4 = ThrottleConfig::from_preset("4G (LTE)").unwrap();
        assert!(g4.download_bps.unwrap() > g2.download_bps.unwrap());
    }

    #[test]
    fn unknown_preset_returns_none() {
        assert!(ThrottleConfig::from_preset("8G").is_none());
    }

    #[test]
    fn custom_preset_exists() {
        let cfg = ThrottleConfig::from_preset("Custom").unwrap();
        assert_eq!(cfg.preset_name, "Custom");
        assert!(cfg.enabled);
    }

    #[test]
    fn throttle_config_serializes_and_deserializes() {
        let cfg = ThrottleConfig {
            enabled: true,
            download_bps: Some(500_000),
            upload_bps: Some(100_000),
            preset_name: "3G (HSPA)".to_string(),
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let roundtrip: ThrottleConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, cfg);
    }
}
```

- [ ] **Step 3: Register the module in core's lib.rs**

```rust
// In crates/easy-charles-core/src/lib.rs, add:
pub mod throttle;
```

- [ ] **Step 4: Run tests, verify they pass**

Run: `cargo test -p easy-charles-core -- throttle`
Expected: 7 tests pass

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-core/src/throttle.rs crates/easy-charles-core/src/lib.rs
git commit -m "feat(core): add ThrottleConfig model with bandwidth presets"
```

---

### Task 2: ThrottledBody — rate-limited HTTP response stream

**Files:**
- Create: `crates/easy-charles-proxy/src/throttle.rs`
- Modify: `crates/easy-charles-proxy/src/lib.rs`

- [ ] **Step 1: Implement ThrottledBody**

```rust
// crates/easy-charles-proxy/src/throttle.rs

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use tokio::sync::RwLock;
use tokio::time::Instant;

use easy_charles_core::throttle::ThrottleConfig;

/// Shared throttle state, cheaply clonable for every stream.
pub(crate) type ThrottleState = Arc<RwLock<ThrottleConfig>>;

/// Wraps an `http_body::Body<Data = Bytes>` and rate-limits the data frames
/// according to the download limit in [`ThrottleConfig`].
///
/// When throttling is disabled or the rate is unlimited, frames pass through
/// without delay. Otherwise, every data frame inserts a sleep proportional
/// to `frame_size / download_bps`.
pub(crate) struct ThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin,
{
    inner: B,
    state: ThrottleState,
    last_emit: Option<Instant>,
}

impl<B> ThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin,
{
    pub fn new(inner: B, state: ThrottleState) -> Self {
        Self {
            inner,
            state,
            last_emit: None,
        }
    }
}

impl<B> Body for ThrottledBody<B>
where
    B: Body<Data = Bytes> + Unpin + Send + 'static,
    B::Error: Send,
{
    type Data = Bytes;
    type Error = B::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        // First, poll the inner body.
        let frame = match Pin::new(&mut self.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => frame,
            other => return other,
        };

        // Only rate-limit data frames.
        if let Ok(data) = frame.into_data() {
            let cfg = match self.state.try_read() {
                Ok(guard) => guard,
                Err(_) => {
                    // Lock is poisoned or write-locked — skip throttling
                    // rather than blocking the hot path.
                    return Poll::Ready(Some(Ok(Frame::data(data))));
                }
            };

            if cfg.enabled {
                if let Some(bps) = cfg.download_bps {
                    if bps > 0 {
                        let now = Instant::now();
                        if let Some(last) = self.last_emit {
                            let elapsed = now.duration_since(last);
                            let expected = Duration::from_secs_f64(
                                data.len() as f64 / bps as f64,
                            );
                            if elapsed < expected {
                                let delay = expected - elapsed;
                                // Schedule a wake-up after the delay.
                                let waker = cx.waker().clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(delay).await;
                                    waker.wake();
                                });
                                // Put the frame back and return Pending.
                                self.last_emit = Some(now + delay);
                                return Poll::Pending;
                            }
                        }
                        self.last_emit = Some(now);
                    }
                }
            }
            return Poll::Ready(Some(Ok(Frame::data(data))));
        }

        // Trailers or other frames pass through immediately.
        Poll::Ready(Some(Ok(frame)))
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use http_body_util::BodyExt;
    use std::sync::Arc;

    #[tokio::test]
    async fn disabled_throttle_passes_frames_immediately() {
        let state = Arc::new(RwLock::new(ThrottleConfig::default()));
        let data = Bytes::from("hello world");
        let inner = http_body_util::Full::new(data.clone());
        let mut body = ThrottledBody::new(inner, state);

        let collected = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(collected, data);
    }

    #[tokio::test]
    async fn enabled_throttle_delays_frames() {
        let state = Arc::new(RwLock::new(ThrottleConfig {
            enabled: true,
            download_bps: Some(100), // 100 bytes per second
            upload_bps: None,
            preset_name: "Custom".into(),
        }));
        let data = Bytes::from(&[0u8; 200]); // 200 bytes → should take ~2s
        let inner = http_body_util::Full::new(data.clone());
        let mut body = ThrottledBody::new(inner, state);

        let start = tokio::time::Instant::now();
        let mut collected = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.unwrap();
            if let Ok(d) = frame.into_data() {
                collected.extend_from_slice(&d);
            }
        }
        let elapsed = start.elapsed();
        // 200 bytes at 100 Bps ≈ 2s; allow 1.5s–3s for scheduling jitter.
        assert!(elapsed.as_millis() > 1500, "expected >1.5s, got {}ms", elapsed.as_millis());
        assert_eq!(collected.len(), 200);
    }

    #[tokio::test]
    async fn unlimited_bps_passes_immediately() {
        let state = Arc::new(RwLock::new(ThrottleConfig {
            enabled: true,
            download_bps: None,
            upload_bps: None,
            preset_name: "Off".into(),
        }));
        let data = Bytes::from("hello");
        let inner = http_body_util::Full::new(data.clone());
        let mut body = ThrottledBody::new(inner, state);

        let start = tokio::time::Instant::now();
        let frame = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert!(start.elapsed().as_millis() < 100);
        assert_eq!(frame, data);
    }
}
```

- [ ] **Step 2: Register the module in proxy's lib.rs**

```rust
// In crates/easy-charles-proxy/src/lib.rs, add:
mod throttle;
```

- [ ] **Step 3: Run tests**

Run: `cargo test -p easy-charles-proxy -- throttle`
Expected: 3 tests pass

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/throttle.rs crates/easy-charles-proxy/src/lib.rs
git commit -m "feat(proxy): add ThrottledBody for rate-limiting HTTP responses"
```

---

### Task 3: Wire throttle into ProxyRuntime

**Files:**
- Modify: `crates/easy-charles-proxy/src/runtime.rs`
- Modify: `crates/easy-charles-proxy/src/events.rs`

- [ ] **Step 1: Add ProxyEvent::ThrottleUpdated variant**

```rust
// In crates/easy-charles-proxy/src/events.rs, add to the ProxyEvent enum:

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data")]
pub(crate) enum ProxyEvent {
    SessionCreated(SessionSummary),
    SessionUpdated(SessionSummary),
    SessionsCleared,
    DeviceUpdated(ClientRecord),
    /// Fired when the throttle configuration changes (WebUI toggle / API call).
    ThrottleUpdated(ThrottleConfig),
}
```

- [ ] **Step 2: Add ThrottleState to ProxyRuntime**

In `runtime.rs`, add the import and field:

```rust
// Add to imports at the top of runtime.rs:
use easy_charles_core::throttle::ThrottleConfig;

// Add field to ProxyRuntime struct (after `pub(crate) events`):
pub(crate) throttle: Arc<RwLock<ThrottleConfig>>,
```

In `ProxyRuntime::new()`:

```rust
// Add after `events: crate::events::EventBus::new(EVENT_BUS_CAPACITY)`:
throttle: Arc::new(RwLock::new(ThrottleConfig::default())),
```

- [ ] **Step 3: Add getter/setter methods to ProxyRuntime**

```rust
// Add to `impl<S> ProxyRuntime<S>` block:

pub fn throttle_config(&self) -> ThrottleConfig {
    self.throttle.blocking_read().clone()
}

pub fn update_throttle(&self, config: ThrottleConfig) {
    if let Ok(mut guard) = self.throttle.write() {
        *guard = config.clone();
    }
    self.events
        .publish(crate::events::ProxyEvent::ThrottleUpdated(config));
}
```

- [ ] **Step 4: Run tests to verify compilation**

Run: `cargo test -p easy-charles-proxy`
Expected: All existing tests pass (ThrottleConfig import and field are additive)

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/runtime.rs crates/easy-charles-proxy/src/events.rs
git commit -m "feat(proxy): add ThrottleState to ProxyRuntime with getter/setter"
```

---

### Task 4: Apply throttling in forward.rs (HTTP responses)

**Files:**
- Modify: `crates/easy-charles-proxy/src/forward.rs`

- [ ] **Step 1: Wrap response body in forward_request**

In `forward_request()`, after the `rx.await` that receives the response from the spawned task, wrap the body:

Find the code in `forward_request()` that does:
```rust
let response = rx.await.map_err(|_| {
    ...
})?;
Ok(response)
```

Replace with:
```rust
let response = rx.await.map_err(|_| {
    anyhow::anyhow!(
        "upstream task dropped response channel for {} {}",
        parts.method,
        parts.uri
    )
})?;

// Wrap the response body with throttling when enabled.
let throttle_state = runtime.throttle.clone();
let (parts, body) = response.into_parts();
let body = ProxyBody::new(crate::throttle::ThrottledBody::new(body, throttle_state));
Ok(Response::from_parts(parts, body))
```

> **NOTE:** `forward_request` currently ends with `rx.await...?.map(...)` — the exact refactoring depends on how `rx.await` is consumed. The key change is: after obtaining the upstream response, wrap its body in `ThrottledBody::new(body, runtime.throttle.clone())`.

- [ ] **Step 2: Verify compilation**

Run: `cargo build -p easy-charles-proxy 2>&1 | tail -5`
Expected: Compilation succeeds

- [ ] **Step 3: Commit**

```bash
git add crates/easy-charles-proxy/src/forward.rs
git commit -m "feat(proxy): apply ThrottledBody to forwarded HTTP responses"
```

---

### Task 5: Apply throttling in connect.rs (HTTPS tunnels)

**Files:**
- Modify: `crates/easy-charles-proxy/src/connect.rs`

- [ ] **Step 1: Wrap the TLS stream with ThrottledStream**

In `connect.rs`, inside `intercept_tls()`, after the TLS handshake succeeds, wrap the `tls_stream`:

```rust
// After: acceptor.accept(TokioIo::new(upgraded))
// Wrap the TLS stream for throttling.
use tokio::io::{AsyncRead, AsyncWrite};

let io = TokioIo::new(tls_stream);
// The TLS stream is already bidirectional; we wrap it in a throttled adapter.
let io = crate::throttle::ThrottledStream::new(io, runtime.throttle.clone());

// Then use this `io` instead of the raw TokioIo in `serve_connection`.
```

- [ ] **Step 2: Implement ThrottledStream in throttle.rs**

Add to `crates/easy-charles-proxy/src/throttle.rs`:

```rust
use std::pin::Pin;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Bidirectional rate limiter that wraps any `AsyncRead + AsyncWrite` stream
/// and throttles reads according to `download_bps` and writes according to
/// `upload_bps`.
pub(crate) struct ThrottledStream<S> {
    inner: S,
    state: ThrottleState,
}

impl<S> ThrottledStream<S> {
    pub fn new(inner: S, state: ThrottleState) -> Self {
        Self { inner, state }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for ThrottledStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &result {
            let read = buf.filled().len() - before;
            if read > 0 {
                if let Ok(cfg) = self.state.try_read() {
                    if cfg.enabled {
                        if let Some(bps) = cfg.download_bps {
                            if bps > 0 {
                                let delay = Duration::from_secs_f64(read as f64 / bps as f64);
                                let waker = cx.waker().clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(delay).await;
                                    waker.wake();
                                });
                                return Poll::Pending;
                            }
                        }
                    }
                }
            }
        }
        result
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for ThrottledStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, std::io::Error>> {
        let result = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &result {
            if *n > 0 {
                if let Ok(cfg) = self.state.try_read() {
                    if cfg.enabled {
                        if let Some(bps) = cfg.upload_bps {
                            if bps > 0 {
                                let delay = Duration::from_secs_f64(*n as f64 / bps as f64);
                                let waker = cx.waker().clone();
                                tokio::spawn(async move {
                                    tokio::time::sleep(delay).await;
                                    waker.wake();
                                });
                                return Poll::Pending;
                            }
                        }
                    }
                }
            }
        }
        result
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), std::io::Error>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
```

- [ ] **Step 3: Build and fix any type errors**

Run: `cargo build -p easy-charles-proxy 2>&1 | tail -10`
Expected: Compilation succeeds (may need `use tokio::io::...` imports in connect.rs)

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/throttle.rs crates/easy-charles-proxy/src/connect.rs
git commit -m "feat(proxy): add ThrottledStream for CONNECT tunnel rate-limiting"
```

---

### Task 6: Throttle JSON API endpoints

**Files:**
- Modify: `crates/easy-charles-proxy/src/web/api.rs`
- Modify: `crates/easy-charles-proxy/src/web/mod.rs`

- [ ] **Step 1: Add GET/PUT throttle handlers to api.rs**

```rust
// In crates/easy-charles-proxy/src/web/api.rs, add:

use easy_charles_core::throttle::ThrottleConfig;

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
```

- [ ] **Step 2: Register routes in web/mod.rs**

In `is_local_path()`:
```rust
// Add to the matches!() macro:
| "/__easy_charles_api/throttle"
```

In `handle_local_request()`:
```rust
// Add before the fallback `_ =>` arm:
(Method::GET, "/__easy_charles_api/throttle") => api::throttle_get(runtime),
(Method::PUT, "/__easy_charles_api/throttle") => {
    let body = String::from_utf8(
        request.into_body().collect().await?.to_bytes().to_vec(),
    )?;
    api::throttle_put(runtime, &body)
}
```

- [ ] **Step 3: Add SSE forwarding for throttle-updated events**

In `crates/easy-charles-proxy/src/web/events.rs`, add a match arm for the new event:

```rust
// In the match statement that converts ProxyEvent → SSE frame:
ProxyEvent::ThrottleUpdated(config) => {
    let json = serde_json::to_string(&config)?;
    format!("event: throttle-updated\ndata: {json}\n\n")
}
```

- [ ] **Step 4: Test the API manually**

Run the proxy, then:
```bash
# GET current config (should be disabled by default)
curl -sS http://127.0.0.1:8888/__easy_charles_api/throttle | python3 -m json.tool

# Enable 2G preset
curl -sS -X PUT http://127.0.0.1:8888/__easy_charles_api/throttle \
  -H "Content-Type: application/json" \
  -d '{"enabled":true,"download_bps":37000,"upload_bps":29500,"preset_name":"2G (EDGE)"}'

# Verify
curl -sS http://127.0.0.1:8888/__easy_charles_api/throttle | python3 -m json.tool
```

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/api.rs crates/easy-charles-proxy/src/web/mod.rs crates/easy-charles-proxy/src/web/events.rs
git commit -m "feat(web): add GET/PUT /__easy_charles_api/throttle API + SSE event"
```

---

### Task 7: Throttle UI in WebUI toolbar

**Files:**
- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: Add throttle HTML controls to the toolbar**

Insert after the `<div class="toolbar-row2" id="type-chips">` section. In the `<div class="toolbar">` section, add a throttle toggle group before the search input:

```html
<!-- Insert after the header section, before the search input in the toolbar -->
<div class="throttle-group" id="throttle-group">
  <select id="throttle-preset" title="限速预设">
    <option value="Off">不限速</option>
    <option value="2G (EDGE)">2G (EDGE)</option>
    <option value="3G (HSPA)">3G (HSPA)</option>
    <option value="4G (LTE)">4G (LTE)</option>
    <option value="Slow WiFi">Slow WiFi</option>
    <option value="Custom">自定义</option>
  </select>
  <input type="number" id="throttle-down" placeholder="kB/s ↓" min="0" step="1" title="下载限速 (kB/s)" style="width:72px" hidden>
  <input type="number" id="throttle-up" placeholder="kB/s ↑" min="0" step="1" title="上传限速 (kB/s)" style="width:72px" hidden>
  <span id="throttle-indicator" title="限速状态" hidden>🐢</span>
</div>
```

And add the corresponding CSS at the top:

```css
.throttle-group {
  display: flex;
  align-items: center;
  gap: 6px;
}
.throttle-group select {
  font-size: 12px;
  padding: 2px 4px;
  border: 1px solid var(--border);
  border-radius: 4px;
  background: var(--bg);
  color: var(--fg);
  height: 26px;
}
.throttle-group input[type="number"] {
  font-size: 12px;
  padding: 2px 4px;
  border: 1px solid var(--border);
  border-radius: 4px;
  background: var(--bg);
  color: var(--fg);
  height: 26px;
}
```

- [ ] **Step 2: Add JavaScript to sync UI with throttle state**

Add to the global `els` object:
```javascript
throttlePreset: document.getElementById("throttle-preset"),
throttleDown: document.getElementById("throttle-down"),
throttleUp: document.getElementById("throttle-up"),
throttleIndicator: document.getElementById("throttle-indicator"),
```

Add event listeners after the DOM is ready:
```javascript
// --- throttle UI ---
els.throttlePreset.addEventListener("change", () => {
  const preset = els.throttlePreset.value;
  if (preset === "Custom") {
    els.throttleDown.hidden = false;
    els.throttleUp.hidden = false;
  } else {
    els.throttleDown.hidden = true;
    els.throttleUp.hidden = true;
    applyThrottlePreset(preset);
  }
});

function applyThrottlePreset(name) {
  const presets = {
    "Off":        { enabled: false, download_bps: null, upload_bps: null },
    "2G (EDGE)":  { enabled: true,  download_bps: 37000, upload_bps: 29500 },
    "3G (HSPA)":  { enabled: true,  download_bps: 900000, upload_bps: 250000 },
    "4G (LTE)":   { enabled: true,  download_bps: 12500000, upload_bps: 6250000 },
    "Slow WiFi":  { enabled: true,  download_bps: 1250000, upload_bps: 625000 },
  };
  const cfg = presets[name] || presets["Off"];
  cfg.preset_name = name;
  fetch("/__easy_charles_api/throttle", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(cfg),
  });
}
```

Listen for `throttle-updated` SSE events to sync the UI from any source (including API changes from CLI):
```javascript
// In the SSE event handler:
if (event === "throttle-updated") {
  const cfg = JSON.parse(data);
  syncThrottleUI(cfg);
}

function syncThrottleUI(cfg) {
  els.throttlePreset.value = cfg.preset_name;
  els.throttleIndicator.hidden = !cfg.enabled;
  if (cfg.preset_name === "Custom") {
    els.throttleDown.hidden = false;
    els.throttleUp.hidden = false;
    if (cfg.download_bps) els.throttleDown.value = Math.round(cfg.download_bps / 1000);
    if (cfg.upload_bps) els.throttleUp.value = Math.round(cfg.upload_bps / 1000);
  }
}
```

- [ ] **Step 3: Verify visually**

Run the proxy, open `/app`, select "2G (EDGE)" from the dropdown, verify:
- The turtle indicator appears
- The API returns enabled config
- Browsing captured traffic feels slower

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(web): add throttle preset selector and custom rate inputs to toolbar"
```

---

### Task 8: End-to-end integration test

**Files:**
- Modify: `crates/easy-charles-proxy/src/throttle.rs` (add test)

- [ ] **Step 1: Write integration test for throttle pipeline**

```rust
// Add to tests in throttle.rs:

#[cfg(test)]
mod integration {
    use super::*;
    use crate::runtime::test_helpers::test_runtime;
    use std::sync::Arc;

    #[tokio::test]
    async fn throttle_config_defaults_to_disabled() {
        let test = test_runtime();
        let cfg = test.throttle_config();
        assert!(!cfg.enabled);
    }

    #[tokio::test]
    async fn update_and_read_throttle_config() {
        let test = test_runtime();
        let runtime = Arc::new(test.runtime);
        let cfg = ThrottleConfig {
            enabled: true,
            download_bps: Some(500_000),
            upload_bps: Some(100_000),
            preset_name: "3G (HSPA)".into(),
        };
        runtime.update_throttle(cfg.clone());
        assert_eq!(runtime.throttle_config(), cfg);
    }

    #[tokio::test]
    async fn throttle_update_publishes_sse_event() {
        use crate::events::ProxyEvent;
        let test = test_runtime();
        let runtime = Arc::new(test.runtime);

        let mut rx = runtime.event_subscriber();
        let cfg = ThrottleConfig {
            enabled: true,
            download_bps: Some(37_000),
            upload_bps: Some(29_500),
            preset_name: "2G (EDGE)".into(),
        };
        runtime.update_throttle(cfg.clone());

        // Drain snapshot if any
        let event = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await;
        if let Ok(Ok(ProxyEvent::ThrottleUpdated(c))) = event {
            assert_eq!(c, cfg);
        } else {
            panic!("expected ThrottleUpdated event");
        }
    }
}
```

- [ ] **Step 2: Run the integration tests**

Run: `cargo test -p easy-charles-proxy -- throttle`
Expected: 6 tests pass (3 unit + 3 integration)

- [ ] **Step 3: Run full test suite**

Run: `cargo test`
Expected: All existing tests pass, no regressions

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/throttle.rs
git commit -m "test(proxy): add integration tests for throttle pipeline"
```

---
