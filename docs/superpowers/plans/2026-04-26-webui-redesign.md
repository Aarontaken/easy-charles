# easy-charles WebUI 重设计 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild the embedded WebUI (`/app`) into a multi-device debugging surface: top-bar device strip with click-to-filter chips and inline alias editing, full-width compact sessions table, right-side tabbed detail, Hero onboarding when no trusted device is present, and a light/dark theme toggle. Add the minimal backend endpoints to support the new model (`/devices`, `DELETE /sessions`, multi-value `?device=` filter).

**Architecture:**

- **Backend (small, additive)**: `SessionSummary` gains `client_addr`; `SessionFilter` gains `client_ips: Vec<String>`; `SessionStore` gets a `clear()` method; `ProxyRuntime` exposes `clear_sessions()`. Three web routes change: `DELETE /__easy_charles_api/sessions` (clear), `GET /__easy_charles_api/devices` (replaces the `clients` block in `/status`), and `GET /__easy_charles_api/sessions` accepts repeatable `?device=` for IP filtering. Proxy capture core (`runtime.rs`/`connect.rs`/`forward.rs`) is untouched.
- **Frontend (full rewrite of `app.html`)**: top bar (logo + device chips + add-device + theme toggle + pause/resume) → toolbar (search + clear + segmented filter) → main split (sessions table 60% / detail tabs 40%) with draggable splitter. Hero card occupies main split when no device has `cert_downloaded == true`. Aliases live in `localStorage` keyed by IP. Three independent polling loops: `/sessions` 4s, `/devices` 2s, `/status` only while Hero is open.

**Tech Stack:** Rust 2021, `serde_json`, no new deps. Frontend stays vanilla HTML/CSS/JS embedded via `include_str!` — no build step.

---

## File Structure

**Modify**

- `crates/easy-charles-core/src/model.rs` — `SessionSummary.client_addr` field; `SessionFilter.client_ips` field + `is_empty()`/`matches()` updates.
- `crates/easy-charles-core/src/storage.rs` — `SessionStore::clear()` trait method; `MemorySessionStore::clear()` impl.
- `crates/easy-charles-proxy/src/runtime.rs` — `clear_sessions(&self) -> usize` helper that delegates to the store.
- `crates/easy-charles-proxy/src/web/mod.rs` — register `DELETE /__easy_charles_api/sessions` and `GET /__easy_charles_api/devices` (path matcher + dispatch arms).
- `crates/easy-charles-proxy/src/web/api.rs` — `clear_sessions` handler; `devices` handler; `parse_session_filter` extended with multi-value `device=`; trim `clients` from `status` JSON.
- `crates/easy-charles-proxy/src/web/app.html` — full rewrite (top bar, device strip, table, detail tabs, Hero, theme).

**Not modified**

- `runtime.rs` capture loop, `connect.rs`, `forward.rs`, `clients.rs` (its existing `snapshot()` is reused unchanged), `setup.html`, CLI.

---

## Task 1: Add `client_addr` to `SessionSummary`

**Why:** Frontend needs the client IP per row so the table can render the "设备" column and apply alias mapping. Same field already exists on `Session`; we just project it into the summary.

**Files:**

- Modify: `crates/easy-charles-core/src/model.rs:4-15` (`SessionSummary` struct)
- Modify: `crates/easy-charles-core/src/model.rs:51-66` (`Session::summary`)
- Modify: `crates/easy-charles-core/src/storage.rs:146-179` (existing `list_filtered_applies_host_method_status` test — assert new field is present)
- **Step 1: Write the failing test**

Add to `crates/easy-charles-core/src/storage.rs` (inside the existing `tests` module, after `list_filtered_applies_host_method_status`):

```rust
#[test]
fn summary_carries_client_addr() {
    let store = MemorySessionStore::new(10);
    let mut session = session_with("1", "GET", "api.example.com", "/users", Some(200));
    session.client_addr = "192.168.31.55:51328".to_string();
    store.insert(session);

    let summaries = store.list();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].client_addr, "192.168.31.55:51328");
}
```

- **Step 2: Run test to verify it fails**

Run: `cargo test -p easy-charles-core summary_carries_client_addr -- --nocapture`
Expected: compile error or FAIL — `SessionSummary` has no field `client_addr`.

- **Step 3: Add the field to `SessionSummary` and project it in `summary()`**

Edit `crates/easy-charles-core/src/model.rs`. Replace lines 3-15 (`SessionSummary` struct) with:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub started_at: String,
    pub method: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub status_code: Option<u16>,
    pub duration_ms: Option<u128>,
    pub error: Option<String>,
    pub client_addr: String,
}
```

Replace lines 51-66 (`Session::summary` impl) with:

```rust
impl Session {
    pub fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            started_at: self.started_at.clone(),
            method: self.method.clone(),
            scheme: self.scheme.clone(),
            host: self.host.clone(),
            port: self.port,
            path: self.path.clone(),
            status_code: self.status_code,
            duration_ms: self.duration_ms,
            error: self.error.clone(),
            client_addr: self.client_addr.clone(),
        }
    }
}
```

- **Step 4: Run test to verify it passes**

Run: `cargo test -p easy-charles-core summary_carries_client_addr -- --nocapture`
Expected: PASS.

- **Step 5: Run full workspace test to confirm no regressions**

Run: `cargo test --workspace`
Expected: all green. The CLI's `render_sessions_table` doesn't reference `client_addr`, so it stays compatible.

- **Step 6: Commit**

```bash
git add crates/easy-charles-core/src/model.rs crates/easy-charles-core/src/storage.rs
git commit -m "feat(core): expose client_addr on SessionSummary"
```

---

## Task 2: Add multi-IP `client_ips` filter to `SessionFilter`

**Why:** Frontend needs to ask the server "give me sessions from these N device IPs only". List semantics: empty = no filter (all devices); non-empty = OR over IPs (parsed from session's `client_addr` by stripping the `:port` suffix).

**Files:**

- Modify: `crates/easy-charles-core/src/model.rs:68-111` (`SessionFilter`)
- **Step 1: Write the failing test**

Add to `crates/easy-charles-core/src/storage.rs` tests module:

```rust
#[test]
fn list_filtered_applies_client_ips() {
    let store = MemorySessionStore::new(10);
    let mut s1 = session_with("1", "GET", "api.example.com", "/a", Some(200));
    s1.client_addr = "192.168.31.55:51328".to_string();
    let mut s2 = session_with("2", "GET", "api.example.com", "/b", Some(200));
    s2.client_addr = "192.168.31.42:51400".to_string();
    let mut s3 = session_with("3", "GET", "api.example.com", "/c", Some(200));
    s3.client_addr = "192.168.31.99:51500".to_string();
    store.insert(s1);
    store.insert(s2);
    store.insert(s3);

    let two = store.list_filtered(&SessionFilter {
        client_ips: vec!["192.168.31.55".to_string(), "192.168.31.99".to_string()],
        ..Default::default()
    });
    let ids: Vec<_> = two.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["3", "1"]); // newest first

    let empty_filter_returns_all = store.list_filtered(&SessionFilter::default());
    assert_eq!(empty_filter_returns_all.len(), 3);
}
```

- **Step 2: Run test to verify it fails**

Run: `cargo test -p easy-charles-core list_filtered_applies_client_ips`
Expected: compile error — `SessionFilter` has no `client_ips` field.

- **Step 3: Add the field + matches() logic**

Edit `crates/easy-charles-core/src/model.rs` lines 68-111. Replace the entire `SessionFilter` block with:

```rust
/// Server-side filter applied when listing sessions.
///
/// All fields are optional and combine with logical AND. Strings match
/// case-insensitively as substrings; `status_code` matches exactly;
/// `client_ips` empty == no device filter, otherwise OR over the listed
/// IPs (matched against the IP portion of `Session::client_addr`).
#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    pub host: Option<String>,
    pub method: Option<String>,
    pub status_code: Option<u16>,
    pub path_contains: Option<String>,
    pub client_ips: Vec<String>,
}

impl SessionFilter {
    pub fn is_empty(&self) -> bool {
        self.host.is_none()
            && self.method.is_none()
            && self.status_code.is_none()
            && self.path_contains.is_none()
            && self.client_ips.is_empty()
    }

    pub fn matches(&self, session: &Session) -> bool {
        if let Some(ref host) = self.host {
            if !session.host.to_lowercase().contains(&host.to_lowercase()) {
                return false;
            }
        }
        if let Some(ref method) = self.method {
            if !session.method.eq_ignore_ascii_case(method) {
                return false;
            }
        }
        if let Some(status) = self.status_code {
            if session.status_code != Some(status) {
                return false;
            }
        }
        if let Some(ref path) = self.path_contains {
            if !session.path.to_lowercase().contains(&path.to_lowercase()) {
                return false;
            }
        }
        if !self.client_ips.is_empty() {
            let session_ip = session
                .client_addr
                .rsplit_once(':')
                .map(|(host, _port)| host)
                .unwrap_or(session.client_addr.as_str());
            if !self.client_ips.iter().any(|ip| ip == session_ip) {
                return false;
            }
        }
        true
    }
}
```

- **Step 4: Run test to verify it passes**

Run: `cargo test -p easy-charles-core list_filtered_applies_client_ips`
Expected: PASS.

- **Step 5: Confirm full workspace tests**

Run: `cargo test --workspace`
Expected: all green.

- **Step 6: Commit**

```bash
git add crates/easy-charles-core/src/model.rs crates/easy-charles-core/src/storage.rs
git commit -m "feat(core): add multi-IP client_ips filter to SessionFilter"
```

---

## Task 3: Add `clear()` to `SessionStore` trait + memory impl

**Why:** Frontend's clear button needs a server-side reset of the in-memory store. Returning the count cleared lets the UI show "已清空 N 条" toast.

**Files:**

- Modify: `crates/easy-charles-core/src/storage.rs:7-13` (trait)
- Modify: `crates/easy-charles-core/src/storage.rs:38-83` (impl)
- **Step 1: Write the failing test**

Add to `crates/easy-charles-core/src/storage.rs` tests module:

```rust
#[test]
fn clear_drops_all_sessions_and_returns_count() {
    let store = MemorySessionStore::new(10);
    store.insert(session("1"));
    store.insert(session("2"));
    store.insert(session("3"));

    let cleared = store.clear();
    assert_eq!(cleared, 3);
    assert!(store.list().is_empty());
    assert!(store.get("1").is_none());

    assert_eq!(store.clear(), 0);
}
```

- **Step 2: Run test to verify it fails**

Run: `cargo test -p easy-charles-core clear_drops_all_sessions_and_returns_count`
Expected: compile error — `SessionStore` has no `clear()` method.

- **Step 3: Add `clear()` to the trait + memory impl**

Edit `crates/easy-charles-core/src/storage.rs`. Replace lines 7-13 (trait) with:

```rust
pub trait SessionStore: Send + Sync {
    fn list(&self) -> Vec<SessionSummary>;
    fn list_filtered(&self, filter: &SessionFilter) -> Vec<SessionSummary>;
    fn get(&self, id: &str) -> Option<Session>;
    fn all(&self) -> Vec<Session>;
    fn insert(&self, session: Session);
    /// Drop every stored session. Returns the number of sessions
    /// removed (0 if the store was already empty). Implementations
    /// must keep any non-session metadata (e.g. configuration) intact.
    fn clear(&self) -> usize;
}
```

Add to the `MemorySessionStore` impl block (insert after the existing `insert` fn ending at line 82, inside `impl SessionStore for MemorySessionStore`):

```rust
    fn clear(&self) -> usize {
        let mut state = self.inner.write().expect("session store poisoned");
        let count = state.order.len();
        state.order.clear();
        state.sessions.clear();
        count
    }
```

- **Step 4: Run test to verify it passes**

Run: `cargo test -p easy-charles-core clear_drops_all_sessions_and_returns_count`
Expected: PASS.

- **Step 5: Confirm workspace builds (any other SessionStore impl will now fail to compile, signalling required updates)**

Run: `cargo build --workspace`
Expected: success. (The codebase only has `MemorySessionStore` today; if a future test fake exists it would need a one-line `fn clear(&self) -> usize { 0 }` stub — search and patch if `cargo build` complains.)

- **Step 6: Commit**

```bash
git add crates/easy-charles-core/src/storage.rs
git commit -m "feat(core): add clear() to SessionStore trait"
```

---

## Task 4: Add `clear_sessions()` helper to `ProxyRuntime`

**Why:** The web layer holds an `Arc<ProxyRuntime<S>>` (not the raw store), so the API handler needs a runtime-level method.

**Files:**

- Modify: `crates/easy-charles-proxy/src/runtime.rs:147-165` (insert near the other `list_sessions`* methods)
- **Step 1: Write the failing test**

Add to the existing tests in `crates/easy-charles-proxy/src/runtime.rs` (or create a new tests block at the bottom of the file if one doesn't exist; if it does, append):

```rust
#[test]
fn clear_sessions_returns_count_and_empties_store() {
    use easy_charles_core::model::{BodyPreview, Session};

    let runtime = test_runtime(); // existing helper if present; otherwise see Step 1b
    let mk = |id: &str| Session {
        id: id.to_string(),
        started_at: "2026-04-26T00:00:00Z".into(),
        duration_ms: Some(1),
        client_addr: "127.0.0.1:1".into(),
        scheme: "http".into(),
        method: "GET".into(),
        host: "h".into(),
        port: 80,
        path: "/".into(),
        status_code: Some(200),
        request_headers: vec![],
        request_body_preview: BodyPreview { size: 0, truncated: false, is_binary: false, summary: "".into(), text: "".into() },
        response_headers: vec![],
        response_body_preview: BodyPreview { size: 0, truncated: false, is_binary: false, summary: "".into(), text: "".into() },
        error: None,
    };
    runtime.store.insert(mk("a"));
    runtime.store.insert(mk("b"));

    let cleared = runtime.clear_sessions();
    assert_eq!(cleared, 2);
    assert!(runtime.list_sessions().is_empty());
}
```

- **Step 1b: Verify a `test_runtime()` helper exists; if not, add a minimal one**

Run: `rg -n "fn test_runtime|fn runtime_for_tests" crates/easy-charles-proxy/src/runtime.rs`

- If a helper exists with a different name, swap to it in the test above.
- If no helper exists, prepend this minimal builder inside the `#[cfg(test)] mod tests { ... }` block:

```rust
fn test_runtime() -> ProxyRuntime<easy_charles_core::storage::MemorySessionStore> {
    use easy_charles_core::storage::MemorySessionStore;
    use crate::config::ProxyConfig;
    let config = ProxyConfig::default();
    let store = MemorySessionStore::new(100);
    ProxyRuntime::new(config, store).expect("runtime built")
}
```

(If `ProxyConfig::default()` doesn't exist or `ProxyRuntime::new` has a different signature, adapt to match the actual constructor — `rg -n "impl ProxyRuntime" crates/easy-charles-proxy/src/runtime.rs` finds it.)

- **Step 2: Run test to verify it fails**

Run: `cargo test -p easy-charles-proxy clear_sessions_returns_count_and_empties_store`
Expected: compile error — `ProxyRuntime::clear_sessions` does not exist.

- **Step 3: Add the helper**

Edit `crates/easy-charles-proxy/src/runtime.rs`. Insert after the existing `list_sessions_filtered` method (around line 153):

```rust
    pub fn clear_sessions(&self) -> usize {
        self.store.clear()
    }
```

- **Step 4: Run test to verify it passes**

Run: `cargo test -p easy-charles-proxy clear_sessions_returns_count_and_empties_store`
Expected: PASS.

- **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/runtime.rs
git commit -m "feat(proxy): expose clear_sessions on ProxyRuntime"
```

---

## Task 5: Extend `parse_session_filter` to read multi-value `?device=` query

**Why:** Existing `query_param` returns the first match only. Devices need OR semantics over repeated `?device=ip1&device=ip2`. Add a `query_param_all` helper without disturbing other callers.

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/api.rs:172-194` (`parse_session_filter` + add `query_param_all`)
- **Step 1: Write the failing test**

Add to the existing tests module in `crates/easy-charles-proxy/src/web/api.rs`:

```rust
#[test]
fn parses_session_filter_with_multi_device() {
    let filter = parse_session_filter(
        "host=api&device=192.168.31.55&device=192.168.31.42",
    );
    assert_eq!(filter.host.as_deref(), Some("api"));
    assert_eq!(
        filter.client_ips,
        vec!["192.168.31.55".to_string(), "192.168.31.42".to_string()]
    );
}

#[test]
fn parses_session_filter_no_device_yields_empty_list() {
    let filter = parse_session_filter("host=api");
    assert!(filter.client_ips.is_empty());
}
```

- **Step 2: Run test to verify it fails**

Run: `cargo test -p easy-charles-proxy parses_session_filter_with_multi_device`
Expected: FAIL — `client_ips` is empty / not populated.

- **Step 3: Add `query_param_all` and wire it into `parse_session_filter`**

Edit `crates/easy-charles-proxy/src/web/api.rs`. Replace lines 172-194 (`parse_session_filter` and `query_param`) with:

```rust
fn parse_session_filter(query: &str) -> SessionFilter {
    SessionFilter {
        host: query_param(query, "host"),
        method: query_param(query, "method"),
        status_code: query_param(query, "status").and_then(|value| value.parse().ok()),
        path_contains: query_param(query, "path"),
        client_ips: query_param_all(query, "device"),
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    if query.is_empty() {
        return None;
    }
    for pair in query.split('&') {
        let mut parts = pair.splitn(2, '=');
        let name = parts.next()?;
        if name == key {
            let raw = parts.next().unwrap_or("");
            return Some(percent_decode(raw));
        }
    }
    None
}

fn query_param_all(query: &str, key: &str) -> Vec<String> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for pair in query.split('&') {
        let mut parts = pair.splitn(2, '=');
        let Some(name) = parts.next() else { continue };
        if name == key {
            let raw = parts.next().unwrap_or("");
            let decoded = percent_decode(raw);
            if !decoded.is_empty() {
                out.push(decoded);
            }
        }
    }
    out
}
```

- **Step 4: Run tests**

Run: `cargo test -p easy-charles-proxy parses_session_filter`
Expected: PASS for both new tests + existing `parses_session_filter_from_query` and `empty_query_yields_empty_filter`.

- **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/api.rs
git commit -m "feat(web): support repeatable ?device= for sessions filter"
```

---

## Task 6: Add `DELETE /__easy_charles_api/sessions` clear handler

**Why:** Wire the runtime-level `clear_sessions` to a route. Returns `{ "cleared": N }` JSON so the UI can show a toast.

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/api.rs` — append `clear_sessions` handler near other handlers
- Modify: `crates/easy-charles-proxy/src/web/mod.rs:30-72` — register path + dispatch
- **Step 1: Write the failing test**

Add to `crates/easy-charles-proxy/src/web/api.rs` tests:

```rust
#[test]
fn clear_sessions_returns_count_json() {
    use crate::runtime::ProxyRuntime;
    use easy_charles_core::model::{BodyPreview, Session};
    use easy_charles_core::storage::MemorySessionStore;
    use std::sync::Arc;

    let runtime: Arc<ProxyRuntime<MemorySessionStore>> = Arc::new(super::test_runtime_helper());
    let mk = |id: &str| Session {
        id: id.to_string(),
        started_at: "2026-04-26T00:00:00Z".into(),
        duration_ms: Some(1),
        client_addr: "127.0.0.1:1".into(),
        scheme: "http".into(),
        method: "GET".into(),
        host: "h".into(),
        port: 80,
        path: "/".into(),
        status_code: Some(200),
        request_headers: vec![],
        request_body_preview: BodyPreview { size: 0, truncated: false, is_binary: false, summary: "".into(), text: "".into() },
        response_headers: vec![],
        response_body_preview: BodyPreview { size: 0, truncated: false, is_binary: false, summary: "".into(), text: "".into() },
        error: None,
    };
    runtime.store.insert(mk("a"));
    runtime.store.insert(mk("b"));

    let response = clear_sessions(&runtime).expect("response built");
    assert_eq!(response.status(), StatusCode::OK);
    let body = http_body_util::BodyExt::collect(response.into_body()).now_or_never();
    // (Assertion on body content can be skipped if collecting bodies is awkward;
    //  rely on the runtime-level test to confirm the side-effect, and keep this
    //  test focused on the status code + JSON content-type.)
}
```

If awkward, simplify the test to just call `clear_sessions(&runtime)` and assert `StatusCode::OK` + content-type header. The clear semantics are already proven in Task 4.

If a `test_runtime_helper` doesn't exist as a module-level helper accessible to `api.rs`, expose the one from `runtime.rs` via `#[cfg(test)] pub(crate) fn test_runtime() -> ...` and call it as `crate::runtime::test_runtime()`.

- **Step 2: Run test to verify it fails**

Run: `cargo test -p easy-charles-proxy clear_sessions_returns_count_json`
Expected: compile error — `clear_sessions` function doesn't exist.

- **Step 3: Add the handler**

Edit `crates/easy-charles-proxy/src/web/api.rs`. After the `sessions` handler (around line 64), insert:

```rust
pub(super) fn clear_sessions<S>(runtime: &Arc<ProxyRuntime<S>>) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let cleared = runtime.clear_sessions();
    let body = serde_json::to_string(&json!({ "cleared": cleared }))?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}
```

- **Step 4: Register the route**

Edit `crates/easy-charles-proxy/src/web/mod.rs`. Replace lines 30-42 (`is_local_path`) with:

```rust
pub(crate) fn is_local_path(path: &str) -> bool {
    matches!(
        path,
        "/setup"
            | "/app"
            | "/cert"
            | "/check"
            | "/__easy_charles_api/sessions"
            | "/__easy_charles_api/devices"
            | "/__easy_charles_api/export"
            | "/__easy_charles_api/qr"
            | "/__easy_charles_api/status"
    ) || path.starts_with("/__easy_charles_api/sessions/")
}
```

Replace the `match` block (lines 57-71) — add a `Method::DELETE` arm. New full block:

```rust
    match (method, path.as_str()) {
        (Method::GET, "/setup") => Ok(setup::render(local_addr)),
        (Method::GET, "/app") => Ok(app::render(local_addr)),
        (Method::GET, "/check") => api::check(local_addr),
        (Method::GET, "/cert") => Ok(api::cert(runtime, client_addr)),
        (Method::GET, "/__easy_charles_api/sessions") => api::sessions(runtime, &query),
        (Method::DELETE, "/__easy_charles_api/sessions") => api::clear_sessions(runtime),
        (Method::GET, "/__easy_charles_api/export") => api::export(runtime, &query),
        (Method::GET, "/__easy_charles_api/qr") => api::qr(&query),
        (Method::GET, "/__easy_charles_api/status") => api::status(runtime, local_addr),
        (Method::GET, "/__easy_charles_api/devices") => api::devices(runtime),
        (Method::GET, _) if path.starts_with("/__easy_charles_api/sessions/") => {
            let id = path.trim_start_matches("/__easy_charles_api/sessions/");
            Ok(api::session_detail(runtime, id))
        }
        _ => Ok(plain(StatusCode::NOT_FOUND, "not found")),
    }
```

(The `devices` arm references a handler we'll add in Task 7; for now `cargo build` will fail at that line — keep it; Task 7 immediately follows.)

- **Step 5: Run targeted test (will still fail to build until Task 7 wires `devices`)**

Don't worry about a clean build between Task 6 and Task 7. The two routes are paired. Confirm at least the new file changes compile in isolation:

Run: `cargo build -p easy-charles-proxy 2>&1 | rg "devices" | head -5`
Expected: only the missing `api::devices` symbol is the error.

- **Step 6: Defer commit until Task 7 lands** (single commit covering both routes keeps the tree green)

---

## Task 7: Add `GET /__easy_charles_api/devices` handler

**Why:** Replaces the per-IP `clients` block currently embedded inside `/status`. Standalone endpoint lets the UI poll devices on a different cadence than the proxy address.

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/api.rs` — append `devices` handler
- **Step 1: Write the failing test**

Add to `crates/easy-charles-proxy/src/web/api.rs` tests:

```rust
#[test]
fn devices_endpoint_returns_json_array() {
    use crate::runtime::ProxyRuntime;
    use easy_charles_core::storage::MemorySessionStore;
    use std::sync::Arc;

    let runtime: Arc<ProxyRuntime<MemorySessionStore>> = Arc::new(crate::runtime::test_runtime());
    let response = devices(&runtime).expect("response built");
    assert_eq!(response.status(), StatusCode::OK);
    let ct = response.headers().get(CONTENT_TYPE).unwrap().to_str().unwrap();
    assert!(ct.starts_with("application/json"), "got {ct}");
}
```

- **Step 2: Run test to verify it fails**

Run: `cargo test -p easy-charles-proxy devices_endpoint_returns_json_array`
Expected: compile error — `devices` function not defined.

- **Step 3: Add the handler**

Edit `crates/easy-charles-proxy/src/web/api.rs`. After the `clear_sessions` handler (added in Task 6), insert:

```rust
pub(super) fn devices<S>(runtime: &Arc<ProxyRuntime<S>>) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let devices: Vec<_> = runtime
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
    let body = serde_json::to_string_pretty(&json!({ "devices": devices }))?;
    super::response(StatusCode::OK, "application/json; charset=utf-8", body)
}
```

- **Step 4: Run tests for both Task 6 and Task 7**

Run: `cargo test -p easy-charles-proxy clear_sessions_returns_count_json devices_endpoint_returns_json_array`
Expected: both PASS.

- **Step 5: Run full workspace**

Run: `cargo test --workspace && cargo clippy --all-targets -- -D warnings`
Expected: green.

- **Step 6: Commit (covers Tasks 6 + 7)**

```bash
git add crates/easy-charles-proxy/src/web/api.rs crates/easy-charles-proxy/src/web/mod.rs
git commit -m "feat(web): add DELETE /sessions clear and GET /devices endpoints"
```

---

## Task 8: Trim `clients` field from `/status` JSON

**Why:** `/devices` now owns device data. Keeping `clients` in `/status` would duplicate it and force the UI to choose. Remove from `/status`; the response keeps `proxy_addresses` / `primary_address` / `cert_url` / `qr_url` / `allowlist` / `loopback_only`.

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/api.rs:113-155` (`status`)
- **Step 1: Write the failing test**

Add to `crates/easy-charles-proxy/src/web/api.rs` tests:

```rust
#[test]
fn status_does_not_include_clients_field() {
    use crate::runtime::ProxyRuntime;
    use easy_charles_core::storage::MemorySessionStore;
    use std::sync::Arc;
    use http_body_util::BodyExt;

    let runtime: Arc<ProxyRuntime<MemorySessionStore>> = Arc::new(crate::runtime::test_runtime());
    let local: std::net::SocketAddr = "127.0.0.1:8888".parse().unwrap();
    let response = status(&runtime, local).expect("response built");

    let body = futures::executor::block_on(async {
        let collected = response.into_body().collect().await.unwrap();
        let bytes = collected.to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    });
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(parsed.get("clients").is_none(), "expected no clients field, got: {body}");
    assert!(parsed.get("primary_address").is_some());
    assert!(parsed.get("qr_url").is_some());
}
```

If `futures` isn't already a dev dep, swap to a synchronous `tokio::runtime::Builder::new_current_thread()` block; or simpler, use `pollster::block_on`. If neither is available, just inline a one-liner using `tokio::runtime::Runtime::new().unwrap().block_on(...)` (tokio is already in deps for the proxy crate).

- **Step 2: Run test to verify it fails**

Run: `cargo test -p easy-charles-proxy status_does_not_include_clients_field`
Expected: FAIL — `clients` field still present in response.

- **Step 3: Remove the `clients` block**

Edit `crates/easy-charles-proxy/src/web/api.rs`. Replace lines 132-153 (the `clients` collect + the `body` json with `"clients": clients`) with:

```rust
    let body = serde_json::to_string_pretty(&json!({
        "proxy_addresses": proxy_addresses,
        "primary_address": primary,
        "cert_url": cert_url,
        "qr_url": qr_url,
        "allowlist": runtime.client_allowlist_summary(),
        "loopback_only": runtime.is_loopback_only(),
    }))?;
```

- **Step 4: Run test**

Run: `cargo test -p easy-charles-proxy status_does_not_include_clients_field`
Expected: PASS.

- **Step 5: Run full workspace + lint**

Run: `cargo test --workspace && cargo clippy --all-targets -- -D warnings`
Expected: green.

- **Step 6: Commit**

```bash
git add crates/easy-charles-proxy/src/web/api.rs
git commit -m "refactor(web): move clients data from /status to /devices endpoint"
```

---

## Task 9: Frontend — full rewrite of `app.html`

**Why:** Replace the current sidebar+detail card UI with the new top-strip + table + tabs design from the spec. Single-file rewrite (HTML/CSS/JS embedded, included via `include_str!`).

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html` (full replacement)

This task is intentionally one commit because the file is one cohesive unit and intermediate states would be UI-broken. The spec document is the source of truth for visual decisions; this task is the wiring.

- **Step 1: Replace `crates/easy-charles-proxy/src/web/app.html` with the new content**

Open the file and replace the entire content with the markup below. The `{{APP_BASE}}` token is preserved (still used by `app.rs`).

```html
<!doctype html>
<html lang="zh-CN" data-theme="light">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>easy-charles</title>
  <style>
    :root {
      --bg: #f8fafc;
      --surface: #ffffff;
      --surface-2: #fafafa;
      --border: #e5e7eb;
      --border-soft: #f1f5f9;
      --text: #0f172a;
      --muted: #64748b;
      --accent: #2563eb;
      --accent-soft: #eff6ff;
      --ok: #16a34a;
      --warn: #ea580c;
      --err: #dc2626;
      --info: #2563eb;
      --code-bg: #f1f5f9;
      --code-fg: #0f172a;
      --row-active: #eff6ff;
      --row-active-bar: #2563eb;
    }
    [data-theme="dark"] {
      --bg: #0f172a;
      --surface: #0b1220;
      --surface-2: #111a2c;
      --border: #1e293b;
      --border-soft: #1e293b;
      --text: #e2e8f0;
      --muted: #94a3b8;
      --accent: #3b82f6;
      --accent-soft: rgba(59,130,246,0.15);
      --ok: #22c55e;
      --warn: #fb923c;
      --err: #f87171;
      --info: #60a5fa;
      --code-bg: #020617;
      --code-fg: #a5b4fc;
      --row-active: rgba(59,130,246,0.15);
      --row-active-bar: #3b82f6;
    }
    * { box-sizing: border-box; }
    html, body { height: 100%; }
    body {
      margin: 0;
      font-family: ui-sans-serif, -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif;
      color: var(--text);
      background: var(--bg);
      font-size: 13px;
    }
    .app { display: grid; grid-template-rows: 44px 36px 1fr; height: 100vh; }
    .topbar {
      display: flex; align-items: center; gap: 10px;
      padding: 0 14px;
      background: var(--surface); border-bottom: 1px solid var(--border);
    }
    .brand { font-weight: 700; font-size: 14px; letter-spacing: 0.02em; flex: none; }
    .brand .dot { color: var(--accent); }
    .device-strip { display: flex; gap: 6px; flex: 1; overflow-x: auto; min-width: 0; padding: 0 4px; }
    .device-strip::-webkit-scrollbar { height: 4px; }
    .chip {
      display: inline-flex; align-items: center; gap: 6px;
      padding: 5px 10px; border-radius: 999px;
      background: var(--surface); border: 1px solid var(--border);
      font-size: 12px; color: var(--text);
      cursor: pointer; user-select: none; white-space: nowrap;
      transition: opacity .12s ease, background .12s ease;
    }
    .chip[data-on="true"] { background: var(--accent-soft); border-color: var(--accent); }
    .chip[data-on="false"] { opacity: 0.45; }
    .chip .status-dot { width: 6px; height: 6px; border-radius: 50%; flex: none; }
    .chip[data-status="green"] .status-dot { background: var(--ok); }
    .chip[data-status="gray"] .status-dot { background: var(--muted); }
    .chip[data-status="red"] .status-dot { background: var(--err); }
    .chip .alias-edit { background: transparent; border: 0; color: inherit; font: inherit; padding: 0; min-width: 60px; outline: none; }
    .chip .ip-tail { color: var(--muted); }
    .chip .count { color: var(--muted); margin-left: 4px; }
    .chip[data-new] { animation: chip-pulse 0.5s ease; }
    @keyframes chip-pulse {
      0% { transform: scale(0.85); box-shadow: 0 0 0 6px var(--accent-soft); }
      100% { transform: scale(1); box-shadow: none; }
    }

    .topbar .add-btn {
      flex: none; padding: 5px 10px; border-radius: 8px;
      background: var(--accent); color: white; border: 0;
      font-size: 12px; cursor: pointer;
    }
    .topbar .icon-btn {
      flex: none; padding: 4px 8px; border-radius: 6px;
      background: transparent; color: var(--muted);
      border: 1px solid var(--border); cursor: pointer; font-size: 12px;
    }
    .topbar .poll {
      flex: none; display: flex; align-items: center; gap: 6px;
      font-size: 11px; color: var(--muted);
    }
    .topbar .poll button { background: transparent; border: 1px solid var(--border); color: var(--muted); padding: 4px 8px; border-radius: 6px; cursor: pointer; font-size: 11px; }

    .toolbar {
      display: flex; align-items: center; gap: 10px;
      padding: 4px 14px;
      background: var(--surface); border-bottom: 1px solid var(--border);
    }
    .toolbar input[type="search"] {
      flex: 1; max-width: 420px;
      padding: 6px 10px; border-radius: 8px;
      background: var(--surface); color: var(--text);
      border: 1px solid var(--border); font: inherit;
    }
    .toolbar .clear-btn {
      padding: 5px 10px; border-radius: 6px; border: 1px solid var(--border);
      background: var(--surface-2); color: var(--muted);
      font-size: 12px; cursor: pointer;
    }
    .toolbar .seg { display: inline-flex; border: 1px solid var(--border); border-radius: 6px; overflow: hidden; }
    .toolbar .seg button {
      padding: 5px 10px; background: var(--surface); color: var(--muted);
      border: 0; cursor: pointer; font-size: 12px;
    }
    .toolbar .seg button[aria-pressed="true"] { background: var(--accent-soft); color: var(--accent); }

    .main { display: grid; grid-template-columns: 60% 6px 40%; min-height: 0; }
    .main.hero-mode { grid-template-columns: 1fr; }
    .splitter { background: var(--border-soft); cursor: col-resize; }
    .splitter:hover { background: var(--accent); }

    .table-pane { background: var(--surface); overflow: auto; }
    .table-row, .table-head {
      display: grid;
      grid-template-columns: 64px 44px 1fr 110px 50px 56px;
      gap: 0;
      align-items: center;
      padding: 0 14px;
      font-size: 11px;
    }
    .table-head {
      position: sticky; top: 0; background: var(--surface-2);
      color: var(--muted); text-transform: uppercase; letter-spacing: 0.05em;
      padding-top: 6px; padding-bottom: 6px; border-bottom: 1px solid var(--border);
      font-size: 10px;
    }
    .table-row { padding-top: 5px; padding-bottom: 5px; border-bottom: 1px solid var(--border-soft); cursor: pointer; }
    .table-row:hover { background: var(--surface-2); }
    .table-row[aria-selected="true"] { background: var(--row-active); box-shadow: inset 3px 0 0 var(--row-active-bar); }
    .table-row .col-method { font-weight: 600; }
    .col-method[data-m="GET"] { color: var(--ok); }
    .col-method[data-m="POST"] { color: var(--warn); }
    .col-method[data-m="PUT"] { color: var(--info); }
    .col-method[data-m="DELETE"] { color: var(--err); }
    .col-method[data-m="OTHER"] { color: var(--muted); }
    .col-host { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .col-host b { color: var(--text); }
    .col-host span.path { color: var(--muted); font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
    .col-status { font-weight: 600; }
    .col-status[data-c="2"] { color: var(--ok); }
    .col-status[data-c="3"] { color: var(--info); }
    .col-status[data-c="4"] { color: var(--warn); }
    .col-status[data-c="5"], .col-status[data-c="err"] { color: var(--err); }
    .col-device, .col-time, .col-dur { color: var(--muted); }

    .detail-pane { background: var(--surface-2); overflow: auto; min-width: 0; }
    .detail-empty { padding: 40px 20px; text-align: center; color: var(--muted); }
    .detail-header { padding: 10px 14px; border-bottom: 1px solid var(--border); background: var(--surface); }
    .detail-header h2 { margin: 0; font-size: 14px; font-weight: 600; }
    .detail-header .path { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11px; color: var(--muted); margin-top: 3px; word-break: break-all; }
    .detail-header .meta { display: flex; gap: 8px; align-items: center; margin-top: 6px; font-size: 11px; color: var(--muted); }
    .badge { padding: 2px 6px; border-radius: 6px; font-size: 11px; font-weight: 600; }
    .badge.ok { background: rgba(22,163,74,0.12); color: var(--ok); }
    .badge.info { background: rgba(37,99,235,0.12); color: var(--info); }
    .badge.warn { background: rgba(234,88,12,0.12); color: var(--warn); }
    .badge.err { background: rgba(220,38,38,0.12); color: var(--err); }
    .badge.muted { background: var(--border-soft); color: var(--muted); }
    .tabs { display: flex; gap: 0; padding: 0 14px; background: var(--surface); border-bottom: 1px solid var(--border); font-size: 12px; }
    .tabs button { padding: 8px 12px; background: transparent; border: 0; color: var(--muted); cursor: pointer; border-bottom: 2px solid transparent; }
    .tabs button[aria-selected="true"] { color: var(--accent); border-bottom-color: var(--accent); font-weight: 600; }
    .tab-body { padding: 12px 14px; }
    .kv { display: grid; grid-template-columns: 100px 1fr; gap: 6px 10px; font-size: 12px; }
    .kv > div:nth-child(odd) { color: var(--muted); }
    .copy-btn {
      margin-top: 12px; padding: 5px 10px; border-radius: 6px;
      background: var(--surface); border: 1px solid var(--border);
      color: var(--text); font-size: 11px; cursor: pointer;
    }
    pre.code, .code-block {
      margin: 0; padding: 10px 12px;
      background: var(--code-bg); color: var(--code-fg);
      font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
      font-size: 11px; line-height: 1.55;
      border-radius: 8px;
      white-space: pre-wrap; word-break: break-word;
      border: 1px solid var(--border);
    }
    .body-meta { font-size: 11px; color: var(--muted); margin-bottom: 6px; }
    .headers-list { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11px; line-height: 1.7; }
    .headers-list .name { color: var(--accent); }
    .headers-list .value { color: var(--text); word-break: break-all; }

    .hero {
      padding: 40px 20px; text-align: center;
      display: flex; flex-direction: column; align-items: center; gap: 14px;
      max-width: 480px; margin: 32px auto; color: var(--text);
    }
    .hero .qr { width: 200px; height: 200px; padding: 10px; background: white; border-radius: 12px; box-shadow: 0 4px 14px rgba(15,23,42,0.08); }
    .hero .qr svg { width: 100%; height: 100%; }
    .hero h2 { margin: 0; font-size: 18px; }
    .hero .proxy-line { font-size: 14px; color: var(--text); display: flex; align-items: center; gap: 8px; }
    .hero .proxy-line code { background: var(--accent-soft); color: var(--accent); padding: 2px 8px; border-radius: 6px; font-size: 13px; }
    .hero ol { text-align: left; font-size: 13px; line-height: 1.85; margin: 0; padding-left: 22px; color: var(--text); }
    .hero .waiting { padding: 8px 14px; border-radius: 8px; background: var(--accent-soft); color: var(--accent); font-size: 12px; }
    .hero .close-x {
      position: absolute; top: 8px; right: 8px;
      width: 28px; height: 28px; border-radius: 50%;
      background: transparent; border: 1px solid var(--border); color: var(--muted);
      cursor: pointer; font-size: 14px;
    }
    .hero-wrap { position: relative; width: 100%; }

    .toast {
      position: fixed; bottom: 20px; right: 20px; padding: 10px 14px;
      background: var(--surface); border: 1px solid var(--border);
      border-left: 3px solid var(--accent); border-radius: 8px;
      color: var(--text); font-size: 12px; box-shadow: 0 8px 24px rgba(15,23,42,0.10);
      opacity: 0; transform: translateY(8px); transition: opacity .15s, transform .15s;
      pointer-events: none; z-index: 100;
    }
    .toast.show { opacity: 1; transform: translateY(0); }

    /* Narrow window fallbacks */
    @media (max-width: 1100px) {
      .table-row, .table-head { grid-template-columns: 64px 44px 1fr 50px 56px; }
      .col-device { display: none; }
    }
    @media (max-width: 900px) {
      .table-row, .table-head { grid-template-columns: 64px 44px 1fr 50px; }
      .col-dur { display: none; }
    }
  </style>
</head>
<body>
  <div class="app">
    <header class="topbar">
      <div class="brand">easy<span class="dot">·</span>charles</div>
      <div class="device-strip" id="device-strip"></div>
      <button class="add-btn" id="add-btn" type="button">+ 接入新设备</button>
      <button class="icon-btn" id="theme-btn" type="button" title="切换主题">🌙</button>
      <div class="poll">
        <button id="pause-btn" type="button">▶ 实时</button>
        <span id="poll-status">已捕获 0 · 等待中</span>
      </div>
    </header>

    <div class="toolbar">
      <input id="search" type="search" placeholder="搜索 host / path / method / status">
      <button class="clear-btn" id="clear-btn" type="button" title="清空所有 session">🗑 清理</button>
      <div class="seg">
        <button id="seg-all" aria-pressed="true" type="button">全部 (0)</button>
        <button id="seg-err" aria-pressed="false" type="button">错误 (0)</button>
      </div>
    </div>

    <div class="main" id="main">
      <div class="table-pane" id="table-pane">
        <div class="table-head">
          <div>时间</div><div>方法</div><div>Host / Path</div><div>设备</div><div>状态</div><div>耗时</div>
        </div>
        <div id="table-body"></div>
      </div>
      <div class="splitter" id="splitter"></div>
      <aside class="detail-pane" id="detail-pane">
        <div class="detail-empty" id="detail-empty">
          <h3 style="margin:0 0 6px;font-size:14px;color:var(--text);">未选择 session</h3>
          <p style="margin:0;font-size:12px;">点击左侧任意一行查看 headers / body / 耗时</p>
        </div>
      </aside>
    </div>
  </div>

  <div class="toast" id="toast"></div>

  <script>
    const APP_BASE = "{{APP_BASE}}";

    const state = {
      sessions: [],
      devices: [],
      status: null,
      selectedId: null,
      search: "",
      segment: "all",
      paused: false,
      heroOpen: null,
      activeTab: "overview",
      offChips: new Set(),
      lastSessionsAt: null,
    };

    const STORAGE_KEYS = {
      alias: (ip) => `ec.alias.${ip}`,
      theme: "ec.theme",
      splitterCols: "ec.splitter.cols",
      offChips: "ec.offChips",
    };

    const els = {
      devStrip: document.getElementById("device-strip"),
      addBtn: document.getElementById("add-btn"),
      themeBtn: document.getElementById("theme-btn"),
      pauseBtn: document.getElementById("pause-btn"),
      pollStatus: document.getElementById("poll-status"),
      search: document.getElementById("search"),
      clearBtn: document.getElementById("clear-btn"),
      segAll: document.getElementById("seg-all"),
      segErr: document.getElementById("seg-err"),
      main: document.getElementById("main"),
      tablePane: document.getElementById("table-pane"),
      tableBody: document.getElementById("table-body"),
      detailPane: document.getElementById("detail-pane"),
      detailEmpty: document.getElementById("detail-empty"),
      splitter: document.getElementById("splitter"),
      toast: document.getElementById("toast"),
    };

    function escapeHtml(value) {
      return String(value ?? "")
        .replaceAll("&", "&").replaceAll("<", "<")
        .replaceAll(">", ">").replaceAll('"', """);
    }

    function ipFromAddr(addr) {
      if (!addr) return "";
      const idx = addr.lastIndexOf(":");
      return idx >= 0 ? addr.slice(0, idx) : addr;
    }

    function aliasFor(ip) {
      try { return localStorage.getItem(STORAGE_KEYS.alias(ip)) || ""; } catch { return ""; }
    }
    function setAlias(ip, name) {
      try {
        if (name) localStorage.setItem(STORAGE_KEYS.alias(ip), name);
        else localStorage.removeItem(STORAGE_KEYS.alias(ip));
      } catch {}
    }

    function deviceLabel(ip) {
      const alias = aliasFor(ip);
      if (alias) {
        const tail = ip.split(".").slice(-2).join(".");
        return { primary: alias, tail: `·${tail}` };
      }
      return { primary: ip, tail: "" };
    }

    function showToast(msg) {
      els.toast.textContent = msg;
      els.toast.classList.add("show");
      clearTimeout(showToast._t);
      showToast._t = setTimeout(() => els.toast.classList.remove("show"), 2400);
    }

    // ---------- theme ----------
    function applyTheme(mode) {
      document.documentElement.dataset.theme = mode;
      els.themeBtn.textContent = mode === "dark" ? "☀️" : "🌙";
      try { localStorage.setItem(STORAGE_KEYS.theme, mode); } catch {}
    }
    function initTheme() {
      let mode = "light";
      try { mode = localStorage.getItem(STORAGE_KEYS.theme) || ""; } catch {}
      if (!mode) {
        mode = window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light";
      }
      applyTheme(mode);
    }
    els.themeBtn.addEventListener("click", () => {
      applyTheme(document.documentElement.dataset.theme === "dark" ? "light" : "dark");
    });

    // ---------- offChips persistence ----------
    function loadOffChips() {
      try {
        const raw = localStorage.getItem(STORAGE_KEYS.offChips);
        if (raw) state.offChips = new Set(JSON.parse(raw));
      } catch {}
    }
    function persistOffChips() {
      try { localStorage.setItem(STORAGE_KEYS.offChips, JSON.stringify([...state.offChips])); } catch {}
    }

    // ---------- splitter ----------
    function initSplitter() {
      const saved = (() => { try { return localStorage.getItem(STORAGE_KEYS.splitterCols); } catch { return null; } })();
      if (saved) els.main.style.gridTemplateColumns = saved;

      let dragging = false;
      els.splitter.addEventListener("mousedown", (e) => {
        if (els.main.classList.contains("hero-mode")) return;
        dragging = true;
        document.body.style.cursor = "col-resize";
        e.preventDefault();
      });
      window.addEventListener("mousemove", (e) => {
        if (!dragging) return;
        const rect = els.main.getBoundingClientRect();
        const leftPx = Math.max(280, Math.min(rect.width - 280, e.clientX - rect.left));
        const cols = `${leftPx}px 6px 1fr`;
        els.main.style.gridTemplateColumns = cols;
        try { localStorage.setItem(STORAGE_KEYS.splitterCols, cols); } catch {}
      });
      window.addEventListener("mouseup", () => {
        if (dragging) { dragging = false; document.body.style.cursor = ""; }
      });
    }

    // ---------- device strip ----------
    function statusOf(device) {
      if (device.cert_downloaded) return "green";
      // recent error tracking would require more server data; default gray for now
      return "gray";
    }

    function renderDeviceStrip() {
      els.devStrip.innerHTML = "";
      if (!state.devices.length) {
        els.devStrip.innerHTML = `<div style="font-size:11px;color:var(--muted);align-self:center;">暂无设备 — 点击右侧"+ 接入新设备"开始</div>`;
        return;
      }
      const knownIPs = new Set(state.devices.map(d => d.ip));
      // garbage-collect offChips for departed IPs
      for (const ip of [...state.offChips]) if (!knownIPs.has(ip)) state.offChips.delete(ip);

      for (const device of state.devices) {
        const { primary, tail } = deviceLabel(device.ip);
        const on = !state.offChips.has(device.ip);
        const chip = document.createElement("div");
        chip.className = "chip";
        chip.dataset.ip = device.ip;
        chip.dataset.on = String(on);
        chip.dataset.status = statusOf(device);
        if (device._isNew) { chip.dataset.new = "1"; setTimeout(() => delete chip.dataset.new, 600); }
        chip.innerHTML = `
          <span class="status-dot"></span>
          <span class="alias-display">${escapeHtml(primary)}<span class="ip-tail">${escapeHtml(tail)}</span></span>
          <span class="count">${device.request_count}</span>
        `;
        chip.addEventListener("click", () => onChipClick(device.ip));
        chip.addEventListener("dblclick", (e) => { e.stopPropagation(); enterAliasEdit(chip, device.ip); });
        els.devStrip.appendChild(chip);
      }
    }

    function onChipClick(ip) {
      const willTurnOff = !state.offChips.has(ip);
      if (willTurnOff) {
        const onCount = state.devices.filter(d => !state.offChips.has(d.ip)).length;
        if (onCount <= 1) return; // 防呆：不允许全暗
        state.offChips.add(ip);
      } else {
        state.offChips.delete(ip);
      }
      persistOffChips();
      renderDeviceStrip();
      applyFilterAndRender();
    }

    function enterAliasEdit(chip, ip) {
      const display = chip.querySelector(".alias-display");
      const current = aliasFor(ip);
      const input = document.createElement("input");
      input.className = "alias-edit";
      input.value = current || ip;
      input.style.width = `${Math.max(60, (current || ip).length * 8)}px`;
      display.replaceWith(input);
      input.focus();
      input.select();
      const commit = () => {
        const v = input.value.trim();
        setAlias(ip, v && v !== ip ? v : "");
        renderDeviceStrip();
      };
      const cancel = () => renderDeviceStrip();
      input.addEventListener("keydown", (e) => {
        if (e.key === "Enter") { e.preventDefault(); commit(); }
        else if (e.key === "Escape") { e.preventDefault(); cancel(); }
      });
      input.addEventListener("blur", commit);
    }

    // ---------- Hero ----------
    function shouldShowHero() {
      if (state.heroOpen === true) return true;
      if (state.heroOpen === false) return false;
      // auto: show if no device with cert trusted
      return !state.devices.some(d => d.cert_downloaded);
    }

    function renderHero() {
      const host = els.detailPane.parentElement; // .main
      if (!shouldShowHero()) {
        host.classList.remove("hero-mode");
        // restore split if previously hidden
        const saved = (() => { try { return localStorage.getItem(STORAGE_KEYS.splitterCols); } catch { return null; } })();
        host.style.gridTemplateColumns = saved || "60% 6px 40%";
        els.tablePane.style.display = "";
        els.splitter.style.display = "";
        // remove any pre-existing hero
        const existing = document.getElementById("hero");
        if (existing) existing.remove();
        return;
      }
      host.classList.add("hero-mode");
      host.style.gridTemplateColumns = "1fr";
      els.tablePane.style.display = "none";
      els.splitter.style.display = "none";
      let hero = document.getElementById("hero");
      if (!hero) {
        hero = document.createElement("div");
        hero.id = "hero";
        hero.className = "hero-wrap";
        host.appendChild(hero);
      }
      const proxy = state.status?.primary_address || "等待中…";
      hero.innerHTML = `
        ${state.heroOpen === true ? `<button class="close-x" id="hero-close" type="button" title="关闭">×</button>` : ""}
        <div class="hero">
          <div class="qr" id="hero-qr">…</div>
          <h2>扫码下载证书</h2>
          <div class="proxy-line">代理设为 <code id="hero-proxy">${escapeHtml(proxy)}</code>
            <button class="copy-btn" id="hero-copy" type="button">复制</button>
          </div>
          <ol>
            <li>Wi-Fi 代理设为上面这个地址</li>
            <li>用相机扫码下载并安装 CA 证书</li>
            <li>访问任意 HTTPS 站点，设备会出现在上方设备栏</li>
          </ol>
          <div class="waiting" id="hero-waiting">⏳ 等待手机连接…</div>
        </div>
      `;
      hero.querySelector("#hero-close")?.addEventListener("click", () => { state.heroOpen = false; renderHero(); });
      hero.querySelector("#hero-copy")?.addEventListener("click", () => {
        navigator.clipboard.writeText(proxy);
        showToast(`已复制 ${proxy}`);
      });
      // load QR async
      if (state.status?.qr_url) loadHeroQr(state.status.qr_url);
      else fetchStatus().then(() => state.status?.qr_url && loadHeroQr(state.status.qr_url));
    }
    let heroQrUrl = null;
    async function loadHeroQr(url) {
      if (url === heroQrUrl) return;
      try {
        const r = await fetch(url, { cache: "no-store" });
        if (r.ok) {
          document.getElementById("hero-qr").innerHTML = await r.text();
          heroQrUrl = url;
        }
      } catch {}
    }
    els.addBtn.addEventListener("click", () => { state.heroOpen = true; renderHero(); });
    document.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && state.heroOpen === true) { state.heroOpen = false; renderHero(); }
    });

    // ---------- table ----------
    function statusBucket(s) {
      if (s.error) return "err";
      if (typeof s.status_code !== "number") return "muted";
      const first = String(s.status_code).charAt(0);
      return first;
    }
    function methodBucket(m) {
      if (["GET","POST","PUT","DELETE"].includes(m)) return m;
      return "OTHER";
    }
    function fmtTime(iso) {
      try { return new Date(iso).toLocaleTimeString("zh-CN", { hour12: false }); } catch { return iso || ""; }
    }
    function fmtDur(ms) {
      if (typeof ms !== "number") return "-";
      if (ms >= 1000) return `${(ms/1000).toFixed(1)}s`;
      return `${ms}ms`;
    }

    function applyFilterAndRender() {
      const onIPs = new Set(state.devices.filter(d => !state.offChips.has(d.ip)).map(d => d.ip));
      const q = state.search.trim().toLowerCase();
      const seg = state.segment;
      const filtered = state.sessions.filter(s => {
        const ip = ipFromAddr(s.client_addr);
        if (state.devices.length && !onIPs.has(ip)) {
          // include only if device strip currently has at least one chip on AND this row's device is on
          if (!onIPs.size) return true; // all chips off shouldn't happen due to防呆 but be safe
          return false;
        }
        if (q) {
          const hay = `${s.method} ${s.host} ${s.path} ${s.status_code ?? ""} ${s.error ?? ""}`.toLowerCase();
          if (!hay.includes(q)) return false;
        }
        if (seg === "err") {
          const isErr = !!s.error || (typeof s.status_code === "number" && s.status_code >= 400);
          if (!isErr) return false;
        }
        return true;
      });

      const totalAll = state.sessions.length;
      const totalErr = state.sessions.filter(s => !!s.error || (typeof s.status_code === "number" && s.status_code >= 400)).length;
      els.segAll.textContent = `全部 (${totalAll})`;
      els.segErr.textContent = `错误 (${totalErr})`;

      els.tableBody.innerHTML = filtered.map(s => {
        const ip = ipFromAddr(s.client_addr);
        const { primary } = deviceLabel(ip);
        const sb = statusBucket(s);
        const mb = methodBucket(s.method);
        const status = s.error ? "ERR" : (s.status_code ?? "—");
        return `
          <div class="table-row" data-id="${escapeHtml(s.id)}" aria-selected="${s.id === state.selectedId}">
            <div class="col-time">${escapeHtml(fmtTime(s.started_at))}</div>
            <div class="col-method" data-m="${mb}">${escapeHtml(s.method)}</div>
            <div class="col-host"><b>${escapeHtml(s.host)}</b><span class="path"> ${escapeHtml(s.path)}</span></div>
            <div class="col-device">${escapeHtml(primary || ip)}</div>
            <div class="col-status" data-c="${sb}">${escapeHtml(String(status))}</div>
            <div class="col-dur">${escapeHtml(fmtDur(s.duration_ms))}</div>
          </div>`;
      }).join("");

      for (const row of els.tableBody.querySelectorAll(".table-row")) {
        row.addEventListener("click", () => selectSession(row.dataset.id));
      }
    }

    function selectSession(id) {
      state.selectedId = id;
      for (const row of els.tableBody.querySelectorAll(".table-row")) {
        row.setAttribute("aria-selected", row.dataset.id === id ? "true" : "false");
      }
      loadDetail(id);
    }

    // ---------- detail ----------
    async function loadDetail(id) {
      try {
        const r = await fetch(`/__easy_charles_api/sessions/${encodeURIComponent(id)}`, { cache: "no-store" });
        if (!r.ok) { renderDetailEmpty("加载失败"); return; }
        const session = await r.json();
        renderDetail(session);
      } catch (e) {
        renderDetailEmpty(e.message || "加载失败");
      }
    }

    function renderDetailEmpty(msg) {
      els.detailPane.innerHTML = `<div class="detail-empty"><h3 style="margin:0 0 6px;font-size:14px;">${escapeHtml(msg || "未选择 session")}</h3></div>`;
    }

    function renderDetail(session) {
      const ip = ipFromAddr(session.client_addr);
      const { primary } = deviceLabel(ip);
      const sb = statusBucket(session);
      const statusBadge = session.error
        ? `<span class="badge err">ERR</span>`
        : (session.status_code != null
            ? `<span class="badge ${sb === "2" ? "ok" : sb === "3" ? "info" : sb === "4" ? "warn" : sb === "5" ? "err" : "muted"}">${session.status_code}</span>`
            : `<span class="badge muted">pending</span>`);

      els.detailPane.innerHTML = `
        <div class="detail-header">
          <h2>${escapeHtml(session.method)} ${escapeHtml(session.host)}:${session.port}</h2>
          <div class="path">${escapeHtml(session.path)}</div>
          <div class="meta">
            ${statusBadge}
            <span>${escapeHtml(fmtDur(session.duration_ms))}</span>
            <span>·</span><span>${escapeHtml(primary || ip || "-")}</span>
          </div>
        </div>
        <div class="tabs" id="tabs">
          <button data-tab="overview" aria-selected="${state.activeTab === 'overview'}" type="button">概览</button>
          <button data-tab="request" aria-selected="${state.activeTab === 'request'}" type="button">请求</button>
          <button data-tab="response" aria-selected="${state.activeTab === 'response'}" type="button">响应</button>
          <button data-tab="timing" aria-selected="${state.activeTab === 'timing'}" type="button">耗时</button>
        </div>
        <div class="tab-body" id="tab-body"></div>
      `;
      const tabs = els.detailPane.querySelector("#tabs");
      for (const btn of tabs.querySelectorAll("button")) {
        btn.addEventListener("click", () => {
          state.activeTab = btn.dataset.tab;
          for (const b of tabs.querySelectorAll("button")) b.setAttribute("aria-selected", String(b === btn));
          renderTabBody(session);
        });
      }
      renderTabBody(session);
    }

    function renderTabBody(session) {
      const body = els.detailPane.querySelector("#tab-body");
      if (state.activeTab === "overview") {
        body.innerHTML = `
          <div class="kv">
            <div>Session ID</div><div><code>${escapeHtml(session.id)}</code></div>
            <div>Started At</div><div>${escapeHtml(session.started_at)}</div>
            <div>Client</div><div>${escapeHtml(session.client_addr)}</div>
            <div>Duration</div><div>${escapeHtml(fmtDur(session.duration_ms))}</div>
            <div>Error</div><div>${escapeHtml(session.error ?? "-")}</div>
          </div>
          <button class="copy-btn" id="copy-curl" type="button">复制为 cURL</button>
        `;
        body.querySelector("#copy-curl").addEventListener("click", () => {
          const curl = sessionToCurl(session);
          navigator.clipboard.writeText(curl);
          showToast("已复制 cURL");
        });
      } else if (state.activeTab === "request" || state.activeTab === "response") {
        const isReq = state.activeTab === "request";
        const headers = isReq ? session.request_headers : session.response_headers;
        const preview = isReq ? session.request_body_preview : session.response_body_preview;
        body.innerHTML = `
          <div class="block-title" style="font-size:11px;text-transform:uppercase;letter-spacing:.05em;color:var(--muted);margin-bottom:6px;">Headers</div>
          <div class="headers-list">${(headers || []).map(h => `<div><span class="name">${escapeHtml(h.name)}</span>: <span class="value">${escapeHtml(h.value)}</span></div>`).join("") || `<div style="color:var(--muted);">(empty)</div>`}</div>
          <div class="block-title" style="font-size:11px;text-transform:uppercase;letter-spacing:.05em;color:var(--muted);margin:14px 0 6px;">Body</div>
          <div class="body-meta">${escapeHtml(bodySummary(preview))}</div>
          <pre class="code">${escapeHtml(formatBody(preview))}</pre>
        `;
      } else {
        body.innerHTML = `
          <div class="kv">
            <div>Duration</div><div>${escapeHtml(fmtDur(session.duration_ms))}</div>
          </div>
          <p style="margin-top:14px;font-size:12px;color:var(--muted);">更详细的 DNS / Connect / TLS / TTFB 分解将在 v2 提供。</p>
        `;
      }
    }

    function bodySummary(body) {
      if (!body) return "无 preview";
      const size = typeof body.size === "number" ? `${body.size} bytes` : "未知大小";
      const mode = body.summary || (body.is_binary ? "binary preview" : "text preview");
      return `${mode} · ${size}`;
    }
    function formatBody(body) {
      if (!body) return "(empty)";
      const suffix = body.truncated ? "\n\n[truncated]" : "";
      const content = body.text || "(empty)";
      if (body.is_binary && content !== "(empty)") return `Binary (hex):\n\n${content}${suffix}`;
      // try JSON pretty
      try {
        const obj = JSON.parse(content);
        return JSON.stringify(obj, null, 2) + suffix;
      } catch {
        return `${content}${suffix}`;
      }
    }
    function sessionToCurl(s) {
      const url = `${s.scheme}://${s.host}:${s.port}${s.path}`;
      const parts = [`curl -X ${s.method}`, `'${url}'`];
      for (const h of (s.request_headers || [])) parts.push(`-H '${h.name}: ${h.value.replaceAll("'", "\\'")}'`);
      const body = s.request_body_preview;
      if (body && !body.is_binary && body.text && body.text !== "(empty)") {
        parts.push(`--data '${body.text.replaceAll("'", "\\'")}'`);
      }
      return parts.join(" \\\n  ");
    }

    // ---------- search / segment ----------
    els.search.addEventListener("input", (e) => { state.search = e.target.value; applyFilterAndRender(); });
    els.segAll.addEventListener("click", () => { state.segment = "all"; els.segAll.setAttribute("aria-pressed", "true"); els.segErr.setAttribute("aria-pressed", "false"); applyFilterAndRender(); });
    els.segErr.addEventListener("click", () => { state.segment = "err"; els.segAll.setAttribute("aria-pressed", "false"); els.segErr.setAttribute("aria-pressed", "true"); applyFilterAndRender(); });

    // ---------- clear ----------
    els.clearBtn.addEventListener("click", async () => {
      try {
        const r = await fetch("/__easy_charles_api/sessions", { method: "DELETE" });
        if (!r.ok) { showToast(`清理失败 (${r.status})`); return; }
        const data = await r.json();
        state.sessions = [];
        state.selectedId = null;
        applyFilterAndRender();
        renderDetailEmpty("");
        showToast(`已清空 ${data.cleared ?? 0} 条`);
      } catch (e) {
        showToast(`清理失败: ${e.message}`);
      }
    });

    // ---------- pause/resume ----------
    function setPaused(p) {
      state.paused = p;
      els.pauseBtn.textContent = p ? "⏸ 已暂停" : "▶ 实时";
      updatePollStatus();
    }
    els.pauseBtn.addEventListener("click", () => setPaused(!state.paused));

    function updatePollStatus() {
      const total = state.sessions.length;
      if (state.paused) {
        const since = state.lastSessionsAt ? new Date(state.lastSessionsAt).toLocaleTimeString("zh-CN", { hour12: false }) : "-";
        els.pollStatus.textContent = `已捕获 ${total} · 暂停于 ${since}`;
      } else if (state.lastSessionsAt) {
        const ago = Math.max(0, Math.floor((Date.now() - state.lastSessionsAt) / 1000));
        els.pollStatus.textContent = `已捕获 ${total} · ${ago}s 前更新`;
      } else {
        els.pollStatus.textContent = `已捕获 ${total} · 等待中`;
      }
    }
    setInterval(updatePollStatus, 1000);

    // ---------- polling ----------
    function buildSessionsQuery() {
      const ips = state.devices.filter(d => !state.offChips.has(d.ip)).map(d => d.ip);
      if (ips.length === 0 || ips.length === state.devices.length) return "";
      return ips.map(ip => `device=${encodeURIComponent(ip)}`).join("&");
    }
    async function fetchSessions() {
      if (state.paused) return;
      try {
        const q = buildSessionsQuery();
        const url = q ? `/__easy_charles_api/sessions?${q}` : "/__easy_charles_api/sessions";
        const r = await fetch(url, { cache: "no-store" });
        if (!r.ok) return;
        state.sessions = await r.json();
        state.lastSessionsAt = Date.now();
        if (state.selectedId && !state.sessions.some(s => s.id === state.selectedId)) {
          state.selectedId = null;
          renderDetailEmpty("");
        }
        applyFilterAndRender();
        updatePollStatus();
      } catch {}
    }
    async function fetchDevices() {
      if (state.paused) return;
      try {
        const r = await fetch("/__easy_charles_api/devices", { cache: "no-store" });
        if (!r.ok) return;
        const data = await r.json();
        const oldIPs = new Set(state.devices.map(d => d.ip));
        const next = (data.devices || []).map(d => ({ ...d, _isNew: !oldIPs.has(d.ip) }));
        state.devices = next;
        renderDeviceStrip();
        renderHero();
      } catch {}
    }
    async function fetchStatus() {
      try {
        const r = await fetch("/__easy_charles_api/status", { cache: "no-store" });
        if (!r.ok) return;
        state.status = await r.json();
        if (state.heroOpen !== false && shouldShowHero()) renderHero();
      } catch {}
    }

    // ---------- init ----------
    initTheme();
    loadOffChips();
    initSplitter();
    fetchStatus().then(fetchDevices).then(fetchSessions);
    setInterval(fetchSessions, 4000);
    setInterval(fetchDevices, 2000);
    // /status only refresh while hero is potentially shown
    setInterval(() => { if (shouldShowHero()) fetchStatus(); }, 5000);
  </script>
</body>
</html>
```

- **Step 2: Verify the file compiles into the binary**

Run: `cargo build -p easy-charles-proxy`
Expected: success. (`include_str!` validates the path; HTML content isn't parsed at compile time but file existence + the `{{APP_BASE}}` token must remain.)

- **Step 3: Quick render smoke test**

Run: `cargo run --release --bin easy-charles -- --no-open` (in one terminal)

Then in another terminal:

```bash
curl -s http://127.0.0.1:8888/app | head -20
curl -s http://127.0.0.1:8888/__easy_charles_api/devices | jq .
curl -s http://127.0.0.1:8888/__easy_charles_api/sessions | jq 'length'
curl -s -X DELETE http://127.0.0.1:8888/__easy_charles_api/sessions
```

Expected:

- `/app` returns the new HTML (the first 20 lines should show `<html lang="zh-CN" data-theme="light">`)
- `/devices` returns `{"devices": []}` initially
- `/sessions` returns `[]`
- `DELETE /sessions` returns `{"cleared":0}`

Stop the proxy.

- **Step 4: Open the WebUI and walk through the spec verification checklist (manual)**

Run: `cargo run --release --bin easy-charles` (no flags — opens the browser)

Tick off each item from §12 of `docs/superpowers/specs/2026-04-26-webui-redesign-design.md`:

- Hero occupies main area on cold start; QR clearly readable
- Phone scans + sets proxy + visits HTTPS site → device chip appears, status dot turns green, Hero collapses
- Double-click chip → input replaces alias; Enter saves; refresh page → alias persists
- Second device joins → second chip appears with pulse animation
- Click one chip → table immediately shows only that device's requests; "全部 (N)" updates
- Click all chips → last one is uncloseable (防呆)
- Click 清理 → list empties; toast `已清空 N 条`; chips remain
- Resize window 1280px / 1440px / 1920px → table renders correctly; <1100px hides device column; <900px hides duration column
- Click 🌙 → theme switches to dark; refresh → still dark
- Click ⏸ 已暂停 → no new rows for 4s; click ▶ 实时 → new rows arrive
- **Step 5: Lint + final tests**

Run: `cargo test --workspace && cargo clippy --all-targets -- -D warnings`
Expected: green.

- **Step 6: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(web): rebuild WebUI as multi-device debugging surface

- Top-bar device strip with click-toggle filter and double-click alias edit
- Full-width compact sessions table (time/method/host·path/device/status/duration)
- Right-side tabbed detail panel (overview/request/response/timing)
- Hero onboarding when no device has cert trusted
- Light/dark theme toggle persisted in localStorage
- Pause/resume polling indicator
- Clear button calling DELETE /__easy_charles_api/sessions
- Resizable splitter persisted across reloads"
```

---

## Task 10: Final integration sweep

**Why:** Confirm nothing else regressed (CLI, exporters, existing JSON shape consumers).

**Files:** none (verification only)

- **Step 1: CLI smoke**

Run: `cargo run --release --bin easy-charles -- sessions list --help`
Expected: existing flags `--host`, `--method`, `--status`, `--path` still work; we did not change the CLI.

- **Step 2: HAR / JSON export still produce valid output**

Start the proxy briefly, capture one request through it (e.g. `curl --proxy http://127.0.0.1:8888 http://example.com`), then:

```bash
curl -s "http://127.0.0.1:8888/__easy_charles_api/export?format=json" | jq '.[0].id'
curl -s "http://127.0.0.1:8888/__easy_charles_api/export?format=har" | jq '.log.entries | length'
```

Expected: both return non-empty.

- **Step 3: Confirm `cargo doc --no-deps` is clean**

Run: `cargo doc --no-deps -p easy-charles-core -p easy-charles-proxy`
Expected: no broken intra-doc links (we touched `SessionFilter` doc comment).

- **Step 4: Sanity-check git log**

Run: `git log --oneline -10`
Expected: see roughly nine new commits in this order:

```
feat(web): rebuild WebUI as multi-device debugging surface
refactor(web): move clients data from /status to /devices endpoint
feat(web): add DELETE /sessions clear and GET /devices endpoints
feat(web): support repeatable ?device= for sessions filter
feat(proxy): expose clear_sessions on ProxyRuntime
feat(core): add clear() to SessionStore trait
feat(core): add multi-IP client_ips filter to SessionFilter
feat(core): expose client_addr on SessionSummary
```

- **Step 5: No commit needed** — verification only.

---

## Notes / Gotchas

1. `**SessionStore::clear()` propagation.** Adding to a trait is a breaking change for any out-of-tree implementor. There is none today; if a future fake appears in tests, the compile error will signal it explicitly (Task 3 step 5).
2. **Hero close button only when manually opened.** When `state.heroOpen === null` (auto), the close button is omitted because closing it would just leave the user with an empty workspace. Only the explicit "+ 接入新设备" path adds the close affordance.
3. `**localStorage` aliases are per-browser.** Confirmed in spec §13. Switching browser → IP fallback. Acceptable.
4. **Column collapse fallbacks** are CSS-only (`@media`). No JS conditional needed; the browser handles them.
5. **Status dot semantics.** `green` = `cert_downloaded`, `gray` = anything else. The "red on recent 5xx/error" rule from spec §4 is **not** wired in v1 because it requires per-device error tracking that the current `ClientRecord` doesn't carry. This is deferred — flagged in Notes for follow-up. (Spec promises this; if you want it in v1, add a small `error_in_last_30s: bool` field to `ClientRecord` and tick it from `forward.rs` / `connect.rs` when an error path runs. Roughly 30 LOC across `clients.rs` + the two call sites.)
6. `**/status` consumers.** Only `app.html` calls `/status`. CLI does not; nothing else relies on the `clients` field. Safe to remove.

---

## Self-Review

**Spec coverage check:** Walked through spec §3-§10. Each requirement maps:

- §3 layout → Task 9 HTML structure
- §4 device chips (status dot / alias / toggle / pulse / 防呆) → Task 9 JS sections `renderDeviceStrip` / `onChipClick` / `enterAliasEdit`
- §5 Hero → Task 9 `renderHero` + auto-collapse logic
- §6 sessions table → Task 9 `applyFilterAndRender` + columns CSS + Tasks 1, 2, 5 backend support
- §7 detail tabs → Task 9 `renderDetail` / `renderTabBody`
- §8 theme → Task 9 `initTheme` / `applyTheme`
- §9 polling → Task 9 polling section + Task 8 `/status` cleanup
- §10 backend API changes → Tasks 1-8

**Gap identified during review:** spec §4 "red dot on 5xx/error in last 30s" is deferred — see Notes #5. All other spec items have a concrete task.

**Type consistency check:**

- `SessionFilter.client_ips: Vec<String>` consistent in Task 2 (define), Task 5 (parse), Task 9 (frontend builds `device=` query).
- `ProxyRuntime::clear_sessions(&self) -> usize` consistent in Task 4 (define), Task 6 (call site).
- `/devices` JSON shape `{ "devices": [...] }` consistent in Task 7 (server) and Task 9 (frontend `data.devices || []`).
- `DELETE /sessions` returns `{ "cleared": N }` consistent in Task 6 (server) and Task 9 (frontend reads `data.cleared`).

**Placeholder scan:** No "TBD"/"TODO"/"similar to". The "deferred red-dot" gap is marked explicitly in Notes #5 with concrete LOC estimate, not as a placeholder in any task.