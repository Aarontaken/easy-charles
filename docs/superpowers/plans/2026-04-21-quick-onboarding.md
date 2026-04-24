# Easy-Charles Quick Onboarding Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make easy-charles trivial to use for Android capture: one command starts everything, the WebUI opens automatically, and the WebUI itself walks you through "scan QR → install cert → see your phone connect" with live feedback.

**Architecture:**
- CLI gets a frictionless default mode (no subcommand needed; sane defaults; auto-open WebUI in browser).
- Proxy gains a small per-IP `ClientRegistry` (first-seen, last-seen, request count, cert-downloaded?) and a QR SVG endpoint so the WebUI can render an "onboarding" panel.
- WebUI app.html grows a new collapsible "快速接入" panel that shows the proxy address, a QR for the cert URL, and a live status badge ("等待手机连接…" → "✅ 192.168.31.55 已连接, 32 个请求"). The panel polls `/__easy_charles_api/status` every 2s — deliberately avoiding SSE so we don't have to change the existing `ProxyBody = Full<Bytes>` type.

**Tech Stack:** Rust 2021, `clap` 4, `hyper` 1, `tokio` 1, new deps `qrcode` 0.14 (SVG output, pure Rust) and `webbrowser` 1 (cross-platform `open`).

---

## File Structure

**Create**
- `crates/easy-charles-proxy/src/qr.rs` — pure SVG QR renderer (`render_svg(text, scale, dark, light) -> String`).
- `crates/easy-charles-proxy/src/clients.rs` — `ClientRegistry` tracking per-IP onboarding state.

**Modify**
- `Cargo.toml` (workspace) — add `qrcode` workspace dep; `webbrowser` is CLI-only and lives in the CLI crate's own `[dependencies]`.
- `crates/easy-charles-proxy/Cargo.toml` — add `qrcode`.
- `crates/easy-charles-proxy/src/lib.rs` — declare `qr` and `clients` modules.
- `crates/easy-charles-proxy/src/runtime.rs` — own a `ClientRegistry`; add `record_request_from`, `record_cert_downloaded_by`, `client_overview`; expose new `run_with_ready` helper that fires a callback after `bind`.
- `crates/easy-charles-proxy/src/forward.rs` — call `runtime.record_request_from(client_addr.ip())` after the allowlist check passes.
- `crates/easy-charles-proxy/src/connect.rs` — same.
- `crates/easy-charles-proxy/src/web/mod.rs` — route `/__easy_charles_api/status` and `/__easy_charles_api/qr`; pass client IP into `cert` handler.
- `crates/easy-charles-proxy/src/web/api.rs` — add `status`, `qr`, accept `client_addr` in `cert`.
- `crates/easy-charles-proxy/src/web/app.html` — add quick-access panel + polling logic.
- `crates/easy-charles-cli/Cargo.toml` — add `webbrowser`.
- `crates/easy-charles-cli/src/main.rs` — sensible defaults, `--no-open`, no-subcommand entry.
- `README.md` — document the new one-liner workflow.

---

## Task 1: Add dependencies

**Files:**
- Modify: `Cargo.toml`
- Modify: `crates/easy-charles-proxy/Cargo.toml`
- Modify: `crates/easy-charles-cli/Cargo.toml`

- [ ] **Step 1: Add `qrcode` to workspace deps**

In `Cargo.toml` `[workspace.dependencies]`, append (alphabetical position, just after `libc`):

```toml
qrcode = { version = "0.14", default-features = false, features = ["svg"] }
```

- [ ] **Step 2: Wire `qrcode` into the proxy crate**

In `crates/easy-charles-proxy/Cargo.toml`, add (alphabetical):

```toml
qrcode.workspace = true
```

- [ ] **Step 3: Add `webbrowser` to the CLI crate**

In `crates/easy-charles-cli/Cargo.toml` under `[dependencies]`, add:

```toml
webbrowser = "1"
```

- [ ] **Step 4: Verify everything compiles**

Run: `cargo build`
Expected: build succeeds, no new warnings beyond unused-deps for `qrcode` / `webbrowser` (we'll consume them in later tasks).

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/easy-charles-proxy/Cargo.toml crates/easy-charles-cli/Cargo.toml Cargo.lock
git commit -m "chore: add qrcode and webbrowser deps"
```

---

## Task 2: QR SVG renderer (`qr.rs`)

**Files:**
- Create: `crates/easy-charles-proxy/src/qr.rs`
- Modify: `crates/easy-charles-proxy/src/lib.rs`

This module is pure. It exists so `web::api::qr` stays a one-liner and the rendering is unit-testable without spinning up the server.

- [ ] **Step 1: Declare the new module in `lib.rs`**

In `crates/easy-charles-proxy/src/lib.rs`, in the module list (currently `mod addr; mod cert; ...`) insert (alphabetical):

```rust
mod clients;
```

…and:

```rust
mod qr;
```

(Both go in this task because Task 3 needs `clients` declared too. We add the file in Task 3.)

- [ ] **Step 2: Write the failing test**

Create `crates/easy-charles-proxy/src/qr.rs` with just the test for now:

```rust
//! SVG QR-code rendering for onboarding URLs (cert download, etc.).

use qrcode::render::svg;
use qrcode::QrCode;

/// Render `text` as a minimal SVG QR code. `module_size` controls the
/// per-cell pixel size; 6 is a reasonable default for phone scanning.
pub fn render_svg(text: &str, module_size: u32) -> Result<String, qrcode::types::QrError> {
    let code = QrCode::new(text)?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(module_size * 21, module_size * 21)
        .quiet_zone(true)
        .dark_color(svg::Color("#1f2937"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_valid_svg_for_url() {
        let svg = render_svg("http://192.168.31.86:8888/cert", 6).expect("qr renders");
        assert!(svg.starts_with("<?xml") || svg.starts_with("<svg"), "got: {svg:.80}");
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));
    }

    #[test]
    fn fails_on_excessively_long_input() {
        let huge = "a".repeat(10_000);
        assert!(render_svg(&huge, 6).is_err());
    }
}
```

- [ ] **Step 3: Run test to verify it passes**

Run: `cargo test -p easy-charles-proxy qr::`
Expected: 2 passed.

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/qr.rs crates/easy-charles-proxy/src/lib.rs
git commit -m "feat(proxy): add SVG QR renderer module"
```

---

## Task 3: Per-IP client registry (`clients.rs`)

**Files:**
- Create: `crates/easy-charles-proxy/src/clients.rs`

The registry tracks every non-loopback client IP that has hit the proxy. The WebUI uses it to render the "phone connected" badge. Loopback is excluded so the WebUI itself doesn't show as a "connected device".

- [ ] **Step 1: Write the failing test**

Create `crates/easy-charles-proxy/src/clients.rs`:

```rust
//! Per-IP onboarding state used by the WebUI's quick-access panel.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientRecord {
    pub ip: String,
    pub first_seen_unix: u64,
    pub last_seen_unix: u64,
    pub request_count: u64,
    pub cert_downloaded: bool,
}

/// Outcome of registering a request.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordOutcome {
    pub is_new: bool,
    pub record: ClientRecord,
}

#[derive(Default)]
pub struct ClientRegistry {
    inner: Mutex<BTreeMap<IpAddr, ClientRecord>>,
}

impl ClientRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a proxied request from `ip`. Loopback IPs are ignored
    /// because they almost certainly come from the local WebUI itself.
    pub fn record_request(&self, ip: IpAddr) -> Option<RecordOutcome> {
        if ip.is_loopback() {
            return None;
        }
        Some(self.upsert(ip, |rec| {
            rec.request_count += 1;
        }))
    }

    /// Mark that `ip` downloaded the CA certificate.
    pub fn record_cert_download(&self, ip: IpAddr) -> Option<RecordOutcome> {
        if ip.is_loopback() {
            return None;
        }
        Some(self.upsert(ip, |rec| {
            rec.cert_downloaded = true;
        }))
    }

    pub fn snapshot(&self) -> Vec<ClientRecord> {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard.values().cloned().collect()
    }

    fn upsert(&self, ip: IpAddr, mut update: impl FnMut(&mut ClientRecord)) -> RecordOutcome {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let entry = guard.entry(ip).or_insert_with(|| ClientRecord {
            ip: ip.to_string(),
            first_seen_unix: now,
            last_seen_unix: now,
            request_count: 0,
            cert_downloaded: false,
        });
        let was_new = entry.request_count == 0 && !entry.cert_downloaded && entry.last_seen_unix == entry.first_seen_unix;
        entry.last_seen_unix = now;
        update(entry);
        let is_new = was_new && entry.first_seen_unix == now;
        RecordOutcome {
            is_new,
            record: entry.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_loopback() {
        let reg = ClientRegistry::new();
        assert!(reg.record_request("127.0.0.1".parse().unwrap()).is_none());
        assert!(reg.record_request("::1".parse().unwrap()).is_none());
        assert!(reg.snapshot().is_empty());
    }

    #[test]
    fn first_request_is_new_then_subsequent_are_not() {
        let reg = ClientRegistry::new();
        let ip: IpAddr = "192.168.31.55".parse().unwrap();
        let first = reg.record_request(ip).expect("non-loopback recorded");
        assert!(first.is_new);
        assert_eq!(first.record.request_count, 1);
        let second = reg.record_request(ip).expect("non-loopback recorded");
        assert!(!second.is_new);
        assert_eq!(second.record.request_count, 2);
    }

    #[test]
    fn cert_download_is_tracked_separately() {
        let reg = ClientRegistry::new();
        let ip: IpAddr = "192.168.31.55".parse().unwrap();
        reg.record_request(ip);
        let outcome = reg.record_cert_download(ip).expect("recorded");
        assert!(outcome.record.cert_downloaded);
        assert_eq!(outcome.record.request_count, 1);
    }

    #[test]
    fn snapshot_lists_all_known_clients_sorted_by_ip() {
        let reg = ClientRegistry::new();
        reg.record_request("192.168.31.99".parse().unwrap());
        reg.record_request("192.168.31.10".parse().unwrap());
        let snapshot = reg.snapshot();
        let ips: Vec<_> = snapshot.iter().map(|r| r.ip.as_str()).collect();
        assert_eq!(ips, vec!["192.168.31.10", "192.168.31.99"]);
    }
}
```

- [ ] **Step 2: Run test to verify it passes**

Run: `cargo test -p easy-charles-proxy clients::`
Expected: 4 passed.

- [ ] **Step 3: Commit**

```bash
git add crates/easy-charles-proxy/src/clients.rs
git commit -m "feat(proxy): track per-IP onboarding state in ClientRegistry"
```

---

## Task 4: Plug `ClientRegistry` into `ProxyRuntime`

**Files:**
- Modify: `crates/easy-charles-proxy/src/runtime.rs`

- [ ] **Step 1: Add the field and accessors**

In `crates/easy-charles-proxy/src/runtime.rs`:

1. Add the import at the top of the imports block (alphabetical):

```rust
use crate::clients::{ClientRecord, ClientRegistry, RecordOutcome};
```

2. Add a field to `ProxyRuntime`:

```rust
    pub(crate) clients: Arc<ClientRegistry>,
```

3. In `Clone for ProxyRuntime`, clone it too:

```rust
            clients: self.clients.clone(),
```

4. In `ProxyRuntime::new`, initialize after `reported_denials`:

```rust
            clients: Arc::new(ClientRegistry::new()),
```

5. Add public methods (just before `pub fn cert_pem`):

```rust
    /// Record a proxied request from `ip`. Returns the resulting
    /// onboarding record, or `None` if `ip` is loopback (we ignore
    /// the local WebUI's own traffic).
    pub(crate) fn record_request_from(&self, ip: IpAddr) -> Option<RecordOutcome> {
        self.clients.record_request(ip)
    }

    pub(crate) fn record_cert_downloaded_by(&self, ip: IpAddr) -> Option<RecordOutcome> {
        self.clients.record_cert_download(ip)
    }

    pub fn client_overview(&self) -> Vec<ClientRecord> {
        self.clients.snapshot()
    }
```

- [ ] **Step 2: Add a `run_with_ready` helper for CLI auto-open**

Replace the existing `pub async fn run(self)` signature with both wrappers. Find the line `pub async fn run(self) -> Result<()> {` and change it to:

```rust
    pub async fn run(self) -> Result<()> {
        self.run_with_ready(|_| {}).await
    }

    /// Same as [`run`] but invokes `on_ready` exactly once after the
    /// listener has bound successfully. Used by the CLI to open the
    /// WebUI in the user's default browser at the right moment.
    pub async fn run_with_ready<F>(self, on_ready: F) -> Result<()>
    where
        F: FnOnce(SocketAddr) + Send + 'static,
    {
```

(i.e. the existing body becomes the body of `run_with_ready`.) Then, immediately after the `local_addr = listener.local_addr()?;` line and before `let runtime = Arc::new(self);`, insert:

```rust
        on_ready(local_addr);
```

- [ ] **Step 3: Verify everything still builds and existing tests pass**

Run: `cargo test -p easy-charles-proxy`
Expected: all existing tests still pass; no new failures.

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/runtime.rs
git commit -m "feat(proxy): own ClientRegistry and add run_with_ready hook"
```

---

## Task 5: Record requests inside `forward.rs` and `connect.rs`

**Files:**
- Modify: `crates/easy-charles-proxy/src/forward.rs`
- Modify: `crates/easy-charles-proxy/src/connect.rs`

- [ ] **Step 1: Hook `forward_request`**

In `crates/easy-charles-proxy/src/forward.rs`, immediately *after* the existing `if !runtime.is_forward_allowed(client_addr.ip()) { ... return ... }` block (and before `let started_at = Instant::now();`), add:

```rust
    if let Some(outcome) = runtime.record_request_from(client_addr.ip()) {
        if outcome.is_new {
            eprintln!(
                "client connected: {} (first request)",
                outcome.record.ip
            );
        }
    }
```

- [ ] **Step 2: Hook `handle_connect`**

In `crates/easy-charles-proxy/src/connect.rs`, immediately *after* the `if !runtime.is_forward_allowed(client_addr.ip()) { ... return ... }` block (and before the `tokio::spawn(async move { ... });`), add:

```rust
    if let Some(outcome) = runtime.record_request_from(client_addr.ip()) {
        if outcome.is_new {
            eprintln!(
                "client connected: {} (CONNECT {authority})",
                outcome.record.ip
            );
        }
    }
```

- [ ] **Step 3: Build and run all tests**

Run: `cargo test`
Expected: all green.

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/forward.rs crates/easy-charles-proxy/src/connect.rs
git commit -m "feat(proxy): register client IPs on first request"
```

---

## Task 6: QR endpoint `/__easy_charles_api/qr`

**Files:**
- Modify: `crates/easy-charles-proxy/src/web/mod.rs`
- Modify: `crates/easy-charles-proxy/src/web/api.rs`

- [ ] **Step 1: Wire the route**

In `crates/easy-charles-proxy/src/web/mod.rs`, update `is_local_path` to include the new endpoints:

```rust
pub(crate) fn is_local_path(path: &str) -> bool {
    matches!(
        path,
        "/setup"
            | "/app"
            | "/cert"
            | "/check"
            | "/__easy_charles_api/sessions"
            | "/__easy_charles_api/export"
            | "/__easy_charles_api/qr"
            | "/__easy_charles_api/status"
    ) || path.starts_with("/__easy_charles_api/sessions/")
}
```

In the same file's `match` inside `handle_local_request`, add the new arms (place them next to the other API routes):

```rust
        (Method::GET, "/__easy_charles_api/qr") => api::qr(&query),
        (Method::GET, "/__easy_charles_api/status") => api::status(runtime, local_addr),
```

- [ ] **Step 2: Implement `api::qr`**

In `crates/easy-charles-proxy/src/web/api.rs`, add at the end of the file (before `#[cfg(test)]`):

```rust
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
```

- [ ] **Step 3: Add a test for the parser side**

Append to the `#[cfg(test)] mod tests` block in `api.rs`:

```rust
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
            .get(http::header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ct.starts_with("image/svg+xml"), "got {ct}");
    }
```

- [ ] **Step 4: Run tests**

Run: `cargo test -p easy-charles-proxy web::api::tests`
Expected: all 6 tests in that module pass (the 4 existing + 2 new).

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/mod.rs crates/easy-charles-proxy/src/web/api.rs
git commit -m "feat(web): add /__easy_charles_api/qr SVG endpoint"
```

---

## Task 7: Status endpoint `/__easy_charles_api/status`

**Files:**
- Modify: `crates/easy-charles-proxy/src/web/api.rs`

This is the JSON the WebUI polls every 2 seconds.

- [ ] **Step 1: Add the handler**

Append to `crates/easy-charles-proxy/src/web/api.rs` (before `#[cfg(test)]`):

```rust
pub(super) fn status<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    local_addr: SocketAddr,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let proxy_addresses = runtime.suggested_bind_addresses();
    let primary = proxy_addresses
        .iter()
        .find(|addr| !addr.starts_with("127.0.0.1") && !addr.starts_with("[::1"))
        .cloned()
        .or_else(|| proxy_addresses.first().cloned())
        .unwrap_or_else(|| local_addr.to_string());
    let cert_url = format!("http://{primary}/cert");
    let qr_url = format!(
        "/__easy_charles_api/qr?text={}",
        crate::web::api::url_encode(&cert_url)
    );
    let clients: Vec<_> = runtime
        .client_overview()
        .into_iter()
        .map(|rec| {
            json!({
                "ip": rec.ip,
                "first_seen_unix": rec.first_seen_unix,
                "last_seen_unix": rec.last_seen_unix,
                "request_count": rec.request_count,
                "cert_downloaded": rec.cert_downloaded,
            })
        })
        .collect();
    let body = serde_json::to_string_pretty(&json!({
        "proxy_addresses": proxy_addresses,
        "primary_address": primary,
        "cert_url": cert_url,
        "qr_url": qr_url,
        "allowlist": runtime.client_allowlist_summary(),
        "loopback_only": runtime.is_loopback_only(),
        "clients": clients,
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
```

- [ ] **Step 2: Add a test**

Append to the `#[cfg(test)] mod tests` block:

```rust
    #[test]
    fn url_encoder_roundtrips_safe_and_escapes_others() {
        assert_eq!(url_encode("AZaz09-_.~"), "AZaz09-_.~");
        assert_eq!(
            url_encode("http://192.168.0.1:8888/cert"),
            "http%3A%2F%2F192.168.0.1%3A8888%2Fcert"
        );
    }
```

- [ ] **Step 3: Run tests**

Run: `cargo test -p easy-charles-proxy web::api::tests`
Expected: all tests pass (3 new + previous).

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/web/api.rs
git commit -m "feat(web): add /__easy_charles_api/status JSON endpoint"
```

---

## Task 8: Cert handler records the downloader IP

**Files:**
- Modify: `crates/easy-charles-proxy/src/web/mod.rs`
- Modify: `crates/easy-charles-proxy/src/web/api.rs`

- [ ] **Step 1: Thread the client address into `handle_local_request`**

In `crates/easy-charles-proxy/src/web/mod.rs`, change the `handle_local_request` signature:

```rust
pub(crate) async fn handle_local_request<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    request: Request<Incoming>,
    local_addr: SocketAddr,
    client_addr: SocketAddr,
) -> Result<Response<ProxyBody>>
```

…and replace the `(Method::GET, "/cert")` arm with:

```rust
        (Method::GET, "/cert") => Ok(api::cert(runtime, client_addr)),
```

- [ ] **Step 2: Update the only caller in `runtime.rs`**

In `crates/easy-charles-proxy/src/runtime.rs`, change the call inside `handle_request`:

```rust
    if is_local_request(&request) {
        return web::handle_local_request(&runtime, request, local_addr, client_addr).await;
    }
```

- [ ] **Step 3: Update `api::cert`**

In `crates/easy-charles-proxy/src/web/api.rs`, replace the existing `pub(super) fn cert` with:

```rust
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
    super::response(
        StatusCode::OK,
        "application/x-pem-file",
        runtime.cert_pem().to_string(),
    )
    .unwrap_or_else(super::error_response)
}
```

- [ ] **Step 4: Build & test**

Run: `cargo test`
Expected: all green.

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/mod.rs crates/easy-charles-proxy/src/web/api.rs crates/easy-charles-proxy/src/runtime.rs
git commit -m "feat(web): record cert downloads per client IP"
```

---

## Task 9: Quick-access panel in `app.html`

**Files:**
- Modify: `crates/easy-charles-proxy/src/web/app.html`

Add a new top panel that polls `/__easy_charles_api/status` every 2s, shows a QR for the cert URL, and displays each connected client with green / amber state.

- [ ] **Step 1: Add new CSS rules**

In `app.html`, inside the existing `<style>` block, append (just before `@media (max-width: 960px)`):

```css
    .quick {
      padding: 18px;
      margin-bottom: 16px;
      display: grid;
      grid-template-columns: 180px 1fr;
      gap: 18px;
      align-items: center;
    }
    .quick.collapsed { grid-template-columns: 1fr; }
    .quick-qr { width: 180px; height: 180px; background: #fff; border-radius: 14px; padding: 8px; box-shadow: 0 4px 14px rgba(31,41,55,0.08); }
    .quick-qr svg { width: 100%; height: 100%; }
    .quick h2 { margin: 0 0 6px; font-size: 18px; }
    .quick p { margin: 0 0 8px; color: var(--muted); font-size: 13px; }
    .quick code { background: var(--accent-soft); color: var(--accent); padding: 2px 6px; border-radius: 6px; font-size: 13px; }
    .quick-toggle { background: transparent; color: var(--muted); padding: 6px 10px; border: 1px solid var(--line); }
    .clients { display: grid; gap: 6px; margin-top: 10px; }
    .client {
      display: flex; justify-content: space-between; align-items: center;
      padding: 8px 12px; border-radius: 10px;
      background: rgba(22, 101, 52, 0.08); color: var(--ok);
      font-size: 13px;
    }
    .client.no-cert { background: rgba(180, 83, 9, 0.10); color: var(--accent); }
    .client small { color: inherit; opacity: 0.7; }
    .waiting { padding: 8px 12px; border-radius: 10px; background: var(--accent-soft); color: var(--accent); font-size: 13px; }
```

- [ ] **Step 2: Add the panel markup**

In the same file, replace the `<aside class="sidebar">` opening section so the quick-access card appears *before* the existing `<section class="hero card">`. Find:

```html
    <aside class="sidebar">
      <section class="hero card">
```

Replace with:

```html
    <aside class="sidebar">
      <section class="quick card" id="quick" hidden>
        <div class="quick-qr" id="quick-qr">QR</div>
        <div>
          <h2>快速接入 / Quick Access</h2>
          <p>1. 手机 Wi-Fi 设代理 <code id="quick-proxy">…</code></p>
          <p>2. 用手机相机扫右侧二维码下载 CA 证书并安装</p>
          <p>3. 安装后访问任意 HTTPS 站点，下方会出现已连接设备</p>
          <div id="quick-clients" class="clients"></div>
          <button class="quick-toggle" id="quick-toggle" type="button">收起</button>
        </div>
      </section>
      <section class="hero card">
```

- [ ] **Step 3: Add the polling JS**

Inside the existing `<script>` block, immediately after the line `const statusEl = document.getElementById("status");`, add:

```javascript
    const quickEl = document.getElementById("quick");
    const quickQrEl = document.getElementById("quick-qr");
    const quickProxyEl = document.getElementById("quick-proxy");
    const quickClientsEl = document.getElementById("quick-clients");
    const quickToggleEl = document.getElementById("quick-toggle");

    let quickCollapsed = false;
    quickToggleEl.addEventListener("click", () => {
      quickCollapsed = !quickCollapsed;
      quickEl.classList.toggle("collapsed", quickCollapsed);
      quickQrEl.style.display = quickCollapsed ? "none" : "block";
      quickToggleEl.textContent = quickCollapsed ? "展开" : "收起";
    });

    let lastQrUrl = null;
    async function refreshQuick() {
      try {
        const response = await fetch("/__easy_charles_api/status", { cache: "no-store" });
        if (!response.ok) return;
        const data = await response.json();
        quickEl.hidden = false;
        quickProxyEl.textContent = data.primary_address;
        if (data.qr_url !== lastQrUrl) {
          lastQrUrl = data.qr_url;
          const svg = await fetch(data.qr_url, { cache: "no-store" }).then((r) => r.text());
          quickQrEl.innerHTML = svg;
        }
        if (!data.clients?.length) {
          quickClientsEl.innerHTML = `<div class="waiting">⏳ 等待手机连接…（设代理 + 装证书后这里会自动出现）</div>`;
        } else {
          quickClientsEl.innerHTML = data.clients.map((client) => `
            <div class="client ${client.cert_downloaded ? "" : "no-cert"}">
              <span>${client.cert_downloaded ? "✅" : "⚠️"} ${escapeHtml(client.ip)}</span>
              <small>${client.request_count} 个请求 · ${client.cert_downloaded ? "证书已下载" : "未下载证书"}</small>
            </div>
          `).join("");
        }
      } catch (error) {
        console.warn("quick poll failed", error);
      }
    }
    refreshQuick();
    setInterval(refreshQuick, 2000);
```

- [ ] **Step 4: Manual smoke test**

Run: `cargo run --bin easy-charles -- start --listen 0.0.0.0:8888 --allow-client lan`
Open `http://127.0.0.1:8888/app` in the Mac browser.
Expected:
- Quick-access panel renders with proxy address (e.g. `192.168.31.86:8888`).
- A scannable QR code appears.
- "等待手机连接…" badge is visible.
- Hit `http://127.0.0.1:8888/cert` from a phone (or any non-loopback host) → within 2s the badge flips to a green client row.

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(web): add quick-access onboarding panel with QR + live status"
```

---

## Task 10: CLI defaults — auto-add `lan` allowlist when binding `0.0.0.0`

**Files:**
- Modify: `crates/easy-charles-cli/src/main.rs`

- [ ] **Step 1: Add the auto-allowlist logic**

In `crates/easy-charles-cli/src/main.rs`, inside `start_command`, immediately *after* the `client_allowlist` line is built (`let client_allowlist = allow_client.iter()...collect::<Result<Vec<_>>>()?;`), insert:

```rust
    // Friendly default: when the proxy listens on a LAN-reachable
    // address but the user didn't pass --allow-client, restrict it to
    // RFC1918 LAN clients automatically. This keeps the WebUI usable
    // (loopback bypass still applies) while filtering out the noisy
    // mac-side traffic that would otherwise drown the session list.
    let auto_lan = client_allowlist.is_empty()
        && !easy_charles_core::config::is_listen_loopback_only(&listen);
    let client_allowlist = if auto_lan {
        vec![ClientMatcher::Lan]
    } else {
        client_allowlist
    };
```

- [ ] **Step 2: Expose the helper in `easy-charles-core`**

In `crates/easy-charles-core/src/config.rs`, add a small public helper near the bottom (just before the existing `#[cfg(test)]` block):

```rust
/// True when `listen` (a `host:port` string) binds only to a loopback
/// address. Mirrors the proxy crate's check so the CLI can pick a
/// sensible default without depending on the proxy crate.
pub fn is_listen_loopback_only(listen: &str) -> bool {
    let host = listen
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or(listen);
    matches!(host, "127.0.0.1" | "::1" | "localhost")
}
```

…and add a unit test inside the existing `mod tests` block:

```rust
    #[test]
    fn loopback_classifier_matches_proxy_helper() {
        assert!(is_listen_loopback_only("127.0.0.1:8888"));
        assert!(is_listen_loopback_only("localhost:8888"));
        assert!(!is_listen_loopback_only("0.0.0.0:8888"));
        assert!(!is_listen_loopback_only("192.168.1.5:8888"));
    }
```

- [ ] **Step 3: Update the banner so users see what got applied**

Still in `start_command`, *replace* the `if !allowlist_summary.is_empty()` block with:

```rust
    if !allowlist_summary.is_empty() {
        let label = if auto_lan {
            "automatically restricting to LAN clients (override with --allow-client):"
        } else {
            "only forwarding traffic from clients matching:"
        };
        println!("{label}");
        for rule in &allowlist_summary {
            println!("  - {rule}");
        }
    }
```

Note that `allowlist_summary` was computed earlier from the *runtime's* config — make sure the runtime sees the rewritten allowlist. So replace the block that constructs `let config = ProxyConfig { ... }` so it uses the post-default `client_allowlist`:

```rust
    let config = ProxyConfig {
        listen_addr: listen.clone(),
        upstream_proxy: upstream_proxy.clone(),
        client_allowlist: client_allowlist.clone(),
        ..ProxyConfig::default()
    };
```

- [ ] **Step 4: Build & run the existing core tests**

Run: `cargo test -p easy-charles-core` and `cargo build -p easy-charles-cli`
Expected: tests pass; CLI builds cleanly.

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-cli/src/main.rs crates/easy-charles-core/src/config.rs
git commit -m "feat(cli): auto-restrict to LAN clients when bound to 0.0.0.0"
```

---

## Task 11: CLI auto-opens the WebUI

**Files:**
- Modify: `crates/easy-charles-cli/src/main.rs`

- [ ] **Step 1: Add the `--no-open` flag**

In the `Command::Start` enum variant in `main.rs`, add a new field:

```rust
        /// Do NOT open the WebUI in the default browser after startup.
        #[arg(long = "no-open", default_value_t = false)]
        no_open: bool,
```

…then update the destructuring in `main()`:

```rust
        Command::Start {
            listen,
            upstream_proxy,
            allow_client,
            no_open,
        } => start_command(listen, upstream_proxy, allow_client, no_open).await,
```

…and the `start_command` signature:

```rust
async fn start_command(
    listen: String,
    upstream_proxy: Option<String>,
    allow_client: Vec<String>,
    no_open: bool,
) -> Result<()> {
```

- [ ] **Step 2: Open the browser via the new `run_with_ready` hook**

Replace the final line `runtime.run().await` of `start_command` with:

```rust
    let primary_for_browser = suggested.first().cloned();
    runtime
        .run_with_ready(move |_local_addr| {
            if no_open {
                return;
            }
            let Some(addr) = primary_for_browser else {
                return;
            };
            let url = format!("http://{addr}/app");
            match webbrowser::open(&url) {
                Ok(_) => println!("opening {url} in your default browser (use --no-open to skip)"),
                Err(error) => eprintln!("could not open browser ({error}); visit {url} manually"),
            }
        })
        .await
```

- [ ] **Step 3: Manual smoke test**

Run: `cargo run --bin easy-charles -- start`
Expected: terminal banner appears AND your default browser opens to `http://127.0.0.1:8888/app` (or the LAN IP if any) within ~1 second.

Run: `cargo run --bin easy-charles -- start --no-open`
Expected: terminal banner appears, browser does NOT open.

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-cli/src/main.rs
git commit -m "feat(cli): auto-open WebUI on startup, add --no-open opt-out"
```

---

## Task 12: Make `easy-charles` (no subcommand) start with defaults

**Files:**
- Modify: `crates/easy-charles-cli/src/main.rs`

- [ ] **Step 1: Make the subcommand optional**

In the `Cli` struct in `main.rs`, change:

```rust
struct Cli {
    #[command(subcommand)]
    command: Command,
}
```

to:

```rust
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}
```

- [ ] **Step 2: Treat "no subcommand" as `start` with defaults**

In `main()`, replace the `match cli.command { ... }` block with:

```rust
    let command = cli.command.unwrap_or(Command::Start {
        listen: "0.0.0.0:8888".to_string(),
        upstream_proxy: None,
        allow_client: Vec::new(),
        no_open: false,
    });

    match command {
        Command::Start {
            listen,
            upstream_proxy,
            allow_client,
            no_open,
        } => start_command(listen, upstream_proxy, allow_client, no_open).await,
        Command::Cert { command } => cert_command(command),
        Command::Sessions { command } => sessions_command(command).await,
    }
```

- [ ] **Step 3: Manual smoke test**

Run: `cargo run --bin easy-charles`
Expected: starts as if you'd typed `easy-charles start` — listens on 0.0.0.0:8888, restricts to LAN clients, opens the browser.

Run: `cargo run --bin easy-charles -- --help`
Expected: clap shows the subcommands (Start / Cert / Sessions) but does not error on missing subcommand.

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-cli/src/main.rs
git commit -m "feat(cli): make 'easy-charles' (no args) the zero-config entry point"
```

---

## Task 13: Update README

**Files:**
- Modify: `README.md`

- [ ] **Step 1: Add a "Quick Start (Android)" section near the top**

Insert a new section right under the project description / before any existing "Usage" or "Commands" section:

```markdown
## 60-Second Android Quick Start

```bash
cargo run --release --bin easy-charles
```

That's it. The proxy starts on `0.0.0.0:8888`, restricts to LAN clients (so your Mac apps don't drown the log), and opens the WebUI in your default browser. The WebUI now shows a "快速接入" panel with:

- The exact proxy host:port to put in your phone's Wi-Fi settings.
- A QR code your phone can scan to download `easy-charles`'s CA certificate.
- A live list of devices that have connected — green if the cert is installed, amber if not.

Pass `--no-open` if you don't want the browser to launch. Pass `--allow-client <SPEC>` (repeatable) to override the auto-LAN allowlist (for example `--allow-client 192.168.31.42` to capture only one phone).
```

- [ ] **Step 2: Document the new endpoints under the existing "Web Endpoints" / "Commands" area**

Append (or merge into the existing endpoints list):

```markdown
- `GET /__easy_charles_api/status` — JSON snapshot of proxy address, cert URL, allowlist, and connected clients (polled by the WebUI every 2s).
- `GET /__easy_charles_api/qr?text=<url>&scale=<1-20>` — SVG QR code for arbitrary text; used by the WebUI to render the cert-download QR.
```

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "docs: document 60-second Android quick start and new endpoints"
```

---

## Task 14: Final end-to-end verification

**Files:** none

- [ ] **Step 1: Run the full test suite**

Run: `cargo test --workspace`
Expected: all green.

- [ ] **Step 2: Lint**

Run: `cargo clippy --workspace --all-targets -- -D warnings`
Expected: no warnings.

- [ ] **Step 3: Manual end-to-end on a real phone**

1. `cargo run --release --bin easy-charles`
2. Browser opens to `http://127.0.0.1:8888/app`. Quick-access panel renders with a QR pointing at the LAN cert URL.
3. On Android: Wi-Fi → modify network → manual proxy → host = the LAN IP shown in the panel, port = 8888.
4. Open the camera app, scan the QR → tap the link → install the cert.
5. Within ~2s, the WebUI panel flips from "等待手机连接…" to a green client row showing the phone's IP and request count.
6. Browse a few HTTPS sites on the phone → sessions appear in the main list.

- [ ] **Step 4: Commit nothing (verification-only) and stop**

If any of the above fails, debug and fix before declaring done.

---

## Self-Review Notes (recorded by author)

- **Spec coverage**: simpler command (T10–T12), auto-open WebUI (T11), QR cert download (T6+T9), connection feedback (T3–T5+T7+T9), README (T13). Covered.
- **Placeholders**: none — every step ships real code.
- **Type consistency**: `record_request_from` / `record_cert_downloaded_by` / `client_overview` defined in T4 and consumed verbatim in T5/T7/T8. `RecordOutcome` / `ClientRecord` defined once in T3. `is_listen_loopback_only` defined in T10 and consumed in T10. `qr::render_svg` defined in T2 and consumed in T6.
- **Risk**: the `clients.rs` heuristic for `is_new` is intentionally weak (we only need it to log "client connected" once); the WebUI relies on the snapshot, not the bool.
