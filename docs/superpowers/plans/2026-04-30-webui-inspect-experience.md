# easy-charles WebUI 看包体验改进 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 WebUI 从"能看包"升级到"看得爽"——给表格加类型/大小列、hover/右键上下文化操作、JSON 树视图、图片/字体/视频媒体预览、屏蔽规则、字段语法搜索、虚拟滚动，cURL 提权到首屏，按钮全部走 lucide 线性图标，键盘交互一概不引入。

**Architecture:**

- **Backend (additive)**: `SessionSummary` 加 2 个字段 (`response_content_type` / `response_body_size`)；`SessionFilter` 加 5 个字段 (`mime_prefixes` / `min_duration_ms` / `min_response_size` / `since` / `until` / `status_class`)；新增 `GET /__easy_charles_api/sessions/<id>/body?dir=req|resp&inline=0|1` 走 raw 字节流（带 `X-Content-Type-Options: nosniff`）。抓包内核 (`runtime.rs` / `connect.rs` / `forward.rs`) 不动。
- **Frontend (大改 `app.html`)**: 文件保持单文件 `include_str!` 嵌入，但内部分区段（mini store / icons / api / search lexer / mute rules / json tree / ctx menu / table renderer / detail renderer / bootstrap）。新增 `icons.svg` lucide sprite via `include_str!`。屏蔽规则 / 收藏 / 预设 / 别名全部走 localStorage。

**Tech Stack:** Rust 2021，无新依赖（hex 解码手写）。前端纯 vanilla HTML/CSS/JS，引入 lucide-static SVG sprite（一次性 build 工具用 Node，结果 commit 进 repo，CI 不需要 Node）。

**Spec / Design 引用:**

- Spec: `docs/superpowers/specs/2026-04-30-webui-inspect-experience.md`
- Design: `docs/superpowers/specs/2026-04-30-webui-inspect-experience-design.md`

---

## File Structure

**Modify**

- `crates/easy-charles-core/src/model.rs` — `SessionSummary` 加 2 字段 + `Session::summary()` 投影；`SessionFilter` 加 5 字段 + `is_empty()`/`matches()` 同步；新增 helper `parse_content_type`。
- `crates/easy-charles-core/src/storage.rs` — 仅追加测试（5 个新 test）。
- `crates/easy-charles-proxy/src/web/mod.rs` — `is_local_path` 与 `handle_local_request` 加 `/sessions/<id>/body` 分支。
- `crates/easy-charles-proxy/src/web/api.rs` — 新增 `session_body` handler；扩展 `parse_session_filter`；新增辅助 `parse_content_type_header` / `effective_mime` / `decode_preview_bytes`。
- `crates/easy-charles-proxy/src/web/app.rs` — `include_str!("icons.svg")` 占位替换。
- `crates/easy-charles-proxy/src/web/app.html` — 大幅重构，按区段组织（最终预计 2200 行）。

**Create**

- `crates/easy-charles-proxy/src/web/icons.svg` — lucide SVG sprite。
- `scripts/build-icons.mjs` — 维护期 Node 脚本，从 `lucide-static` 拼接 sprite。
- `scripts/README.md` — 一次性脚本说明。

**Not modified**

- `runtime.rs` / `connect.rs` / `forward.rs` / `clients.rs` 抓包内核
- `setup.html` / `setup.rs` 旧入口
- CLI

---

## Task 1: 给 `SessionSummary` 加 `response_content_type` 和 `response_body_size`

**Why:** 前端表格新增"类型"和"大小"列依赖 summary 自带这两个字段。`Content-Type` 还要 strip 掉 `;charset=...` 等参数后落小写。

**Files:**

- Modify: `crates/easy-charles-core/src/model.rs`
- Modify: `crates/easy-charles-core/src/storage.rs`（测试）

- [ ] **Step 1: 写失败测试**

在 `crates/easy-charles-core/src/storage.rs` 的 `tests` 模块（`mod tests` 内、紧接 `summary_carries_client_addr` 之后）追加：

```rust
#[test]
fn summary_carries_response_content_type_lowered_and_stripped() {
    use crate::model::Header;
    let store = MemorySessionStore::new(10);
    let mut session = session_with("1", "GET", "api.example.com", "/users", Some(200));
    session.response_headers = vec![Header {
        name: "Content-Type".to_string(),
        value: "Application/JSON; charset=UTF-8".to_string(),
    }];
    session.response_body_preview.size = 1234;
    store.insert(session);

    let summaries = store.list();
    assert_eq!(summaries.len(), 1);
    assert_eq!(
        summaries[0].response_content_type.as_deref(),
        Some("application/json"),
        "should be lowercased and have ;charset= stripped"
    );
    assert_eq!(summaries[0].response_body_size, Some(1234));
}

#[test]
fn summary_response_content_type_is_none_when_header_missing() {
    let store = MemorySessionStore::new(10);
    let session = session_with("2", "GET", "h", "/", Some(204));
    store.insert(session);
    let summaries = store.list();
    assert!(summaries[0].response_content_type.is_none());
    assert_eq!(summaries[0].response_body_size, Some(0));
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p easy-charles-core summary_carries_response_content_type -- --nocapture`
Expected: compile error — `SessionSummary` 没有 `response_content_type` / `response_body_size` 字段。

- [ ] **Step 3: 给 `SessionSummary` 加字段**

编辑 `crates/easy-charles-core/src/model.rs`，把 `SessionSummary` 结构体（约 3-16 行）替换为：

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
    /// Lowercased `type/subtype`（已 strip `;charset=...` 等参数），来自响应 `Content-Type`。
    /// `None` 表示响应 header 中没有 Content-Type。
    pub response_content_type: Option<String>,
    /// 响应 body 原始字节数（即 `response_body_preview.size`，即使 preview 被截断也保持原大小）。
    pub response_body_size: Option<u64>,
}
```

- [ ] **Step 4: 加 `parse_content_type` helper**

在 `model.rs` 文件**末尾**追加：

```rust
/// 从 headers 列表中取响应 `Content-Type` 的"主类型/子类型"形式，
/// 移除任何 `; charset=...` / `; boundary=...` 参数，并统一小写。
/// 找不到时返回 `None`。
pub fn parse_content_type(headers: &[Header]) -> Option<String> {
    for h in headers {
        if h.name.eq_ignore_ascii_case("content-type") {
            let raw = h.value.split(';').next().unwrap_or(h.value.as_str());
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            return Some(trimmed.to_ascii_lowercase());
        }
    }
    None
}
```

- [ ] **Step 5: 更新 `Session::summary()` 投影新字段**

替换 `model.rs` 中 `impl Session { pub fn summary(&self) -> SessionSummary { ... } }`（约 52-68 行）为：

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
            response_content_type: parse_content_type(&self.response_headers),
            response_body_size: Some(self.response_body_preview.size as u64),
        }
    }
}
```

- [ ] **Step 6: 跑测试确认通过 + 全量回归**

Run: `cargo test -p easy-charles-core summary_carries_response_content_type summary_response_content_type_is_none_when_header_missing -- --nocapture`
Expected: 两个新 test PASS，旧的 `summary_carries_client_addr` 仍 PASS。

Run: `cargo test --workspace`
Expected: 全部 PASS（CLI 的 `render_sessions_table` 不依赖新字段，零回归）。

- [ ] **Step 7: Commit**

```bash
git add crates/easy-charles-core/src/model.rs crates/easy-charles-core/src/storage.rs
git commit -m "feat(core): expose response_content_type and response_body_size on SessionSummary

Adds two new fields needed by the WebUI's '类型' and '大小' columns.
parse_content_type strips ;charset= parameters and lowercases the result."
```

---

## Task 2: 给 `SessionFilter` 加 5 个新字段（mime / 阈值 / 时间窗口 / status_class）

**Why:** 让 `/sessions` 可以在服务端做"只看 image/*"、"只看 > 500ms"、"只看 > 1MB"、"只看最近 5 分钟"、"只看 5xx 整段"等过滤。比 sessions 拉到前端再筛选省带宽，也让 CLI 受益。

**Files:**

- Modify: `crates/easy-charles-core/src/model.rs`
- Modify: `crates/easy-charles-core/src/storage.rs`（测试）

- [ ] **Step 1: 写失败测试（一次写齐 4 个，用一个 setup helper）**

在 `crates/easy-charles-core/src/storage.rs` 的 `tests` 模块追加：

```rust
fn session_with_mime_dur_size(
    id: &str,
    mime: Option<&str>,
    duration_ms: Option<u128>,
    body_size: usize,
    started_at: &str,
) -> Session {
    use crate::model::Header;
    let mut s = session_with(id, "GET", "api.example.com", "/x", Some(200));
    s.duration_ms = duration_ms;
    s.response_body_preview.size = body_size;
    if let Some(m) = mime {
        s.response_headers = vec![Header {
            name: "Content-Type".to_string(),
            value: m.to_string(),
        }];
    }
    s.started_at = started_at.to_string();
    s
}

#[test]
fn list_filtered_applies_mime_prefixes() {
    let store = MemorySessionStore::new(10);
    store.insert(session_with_mime_dur_size("1", Some("application/json"), Some(10), 100, "2026-04-30T10:00:00Z"));
    store.insert(session_with_mime_dur_size("2", Some("image/png"),       Some(20), 200, "2026-04-30T10:00:01Z"));
    store.insert(session_with_mime_dur_size("3", Some("text/html"),       Some(30), 300, "2026-04-30T10:00:02Z"));

    let json_only = store.list_filtered(&SessionFilter {
        mime_prefixes: vec!["application/json".to_string()],
        ..Default::default()
    });
    assert_eq!(json_only.len(), 1);
    assert_eq!(json_only[0].id, "1");

    let img_or_html = store.list_filtered(&SessionFilter {
        mime_prefixes: vec!["image/".to_string(), "text/html".to_string()],
        ..Default::default()
    });
    let ids: Vec<_> = img_or_html.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["3", "2"]);
}

#[test]
fn list_filtered_applies_min_duration_and_size() {
    let store = MemorySessionStore::new(10);
    store.insert(session_with_mime_dur_size("1", None, Some(50),  100,    "2026-04-30T10:00:00Z"));
    store.insert(session_with_mime_dur_size("2", None, Some(500), 1000,   "2026-04-30T10:00:01Z"));
    store.insert(session_with_mime_dur_size("3", None, Some(900), 100000, "2026-04-30T10:00:02Z"));

    let slow = store.list_filtered(&SessionFilter {
        min_duration_ms: Some(500),
        ..Default::default()
    });
    let ids: Vec<_> = slow.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["3", "2"]);

    let big = store.list_filtered(&SessionFilter {
        min_response_size: Some(10_000),
        ..Default::default()
    });
    assert_eq!(big.len(), 1);
    assert_eq!(big[0].id, "3");
}

#[test]
fn list_filtered_applies_since_until_lex_compare() {
    let store = MemorySessionStore::new(10);
    store.insert(session_with_mime_dur_size("1", None, Some(10), 0, "2026-04-30T10:00:00Z"));
    store.insert(session_with_mime_dur_size("2", None, Some(10), 0, "2026-04-30T10:05:00Z"));
    store.insert(session_with_mime_dur_size("3", None, Some(10), 0, "2026-04-30T10:10:00Z"));

    let mid = store.list_filtered(&SessionFilter {
        since: Some("2026-04-30T10:03:00Z".to_string()),
        until: Some("2026-04-30T10:08:00Z".to_string()),
        ..Default::default()
    });
    assert_eq!(mid.len(), 1);
    assert_eq!(mid[0].id, "2");
}

#[test]
fn list_filtered_applies_status_class() {
    let store = MemorySessionStore::new(10);
    store.insert(session_with("1", "GET", "h", "/", Some(200)));
    store.insert(session_with("2", "GET", "h", "/", Some(404)));
    store.insert(session_with("3", "GET", "h", "/", Some(503)));

    let server_err = store.list_filtered(&SessionFilter {
        status_class: Some(5),
        ..Default::default()
    });
    let ids: Vec<_> = server_err.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["3"]);

    let client_err = store.list_filtered(&SessionFilter {
        status_class: Some(4),
        ..Default::default()
    });
    let ids: Vec<_> = client_err.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["2"]);
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p easy-charles-core list_filtered_applies_mime_prefixes list_filtered_applies_min_duration_and_size list_filtered_applies_since_until_lex_compare list_filtered_applies_status_class`
Expected: compile error —— `SessionFilter` 没有这 5 个字段。

- [ ] **Step 3: 扩展 `SessionFilter`**

替换 `crates/easy-charles-core/src/model.rs` 中整个 `SessionFilter` + `impl SessionFilter`（从 `pub struct SessionFilter` 到对应 impl 末尾）为：

```rust
/// Server-side filter applied when listing sessions.
///
/// 所有字段都是 optional，组合时 AND。字符串子串匹配大小写不敏感；
/// `status_code` 精确匹配；`status_class` 匹配整段（2/3/4/5）；
/// `client_ips` 空 == 不过滤设备，否则按 IP OR；
/// `mime_prefixes` 空 == 不过滤 mime，否则前缀 OR 匹配
/// `SessionSummary::response_content_type`；
/// `since` / `until` 是 RFC3339 字符串，按字典序比较（RFC3339 词法序 = 时间序）。
#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    pub host: Option<String>,
    pub method: Option<String>,
    pub status_code: Option<u16>,
    pub status_class: Option<u8>,
    pub path_contains: Option<String>,
    pub client_ips: Vec<String>,
    pub mime_prefixes: Vec<String>,
    pub min_duration_ms: Option<u128>,
    pub min_response_size: Option<u64>,
    pub since: Option<String>,
    pub until: Option<String>,
}

impl SessionFilter {
    pub fn is_empty(&self) -> bool {
        self.host.is_none()
            && self.method.is_none()
            && self.status_code.is_none()
            && self.status_class.is_none()
            && self.path_contains.is_none()
            && self.client_ips.is_empty()
            && self.mime_prefixes.is_empty()
            && self.min_duration_ms.is_none()
            && self.min_response_size.is_none()
            && self.since.is_none()
            && self.until.is_none()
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
        if let Some(class) = self.status_class {
            match session.status_code {
                Some(code) if (code / 100) as u8 == class => {}
                _ => return false,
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
        if !self.mime_prefixes.is_empty() {
            let mime = parse_content_type(&session.response_headers);
            let Some(mime) = mime else { return false };
            if !self.mime_prefixes.iter().any(|p| mime.starts_with(p)) {
                return false;
            }
        }
        if let Some(min_dur) = self.min_duration_ms {
            if session.duration_ms.unwrap_or(0) < min_dur {
                return false;
            }
        }
        if let Some(min_size) = self.min_response_size {
            if (session.response_body_preview.size as u64) < min_size {
                return false;
            }
        }
        if let Some(ref since) = self.since {
            if session.started_at.as_str() < since.as_str() {
                return false;
            }
        }
        if let Some(ref until) = self.until {
            if session.started_at.as_str() > until.as_str() {
                return false;
            }
        }
        true
    }
}
```

- [ ] **Step 4: 跑新测试确认通过**

Run: `cargo test -p easy-charles-core list_filtered_applies_mime_prefixes list_filtered_applies_min_duration_and_size list_filtered_applies_since_until_lex_compare list_filtered_applies_status_class`
Expected: 4 个新 test 全 PASS。

- [ ] **Step 5: 跑 workspace 全量回归**

Run: `cargo test --workspace`
Expected: 全部 PASS。已有的 `list_filtered_applies_host_method_status` / `list_filtered_applies_client_ips` 仍 PASS（因为字段都用 `..Default::default()` 兜底）。

- [ ] **Step 6: Commit**

```bash
git add crates/easy-charles-core/src/model.rs crates/easy-charles-core/src/storage.rs
git commit -m "feat(core): extend SessionFilter with mime/threshold/time-window predicates

Adds mime_prefixes (OR prefix match), status_class (2/3/4/5),
min_duration_ms, min_response_size, since/until (RFC3339 instant comparison).
All optional, all AND-combined."
```

---

## Task 3: 扩展 `parse_session_filter` 把新 query 参数下沉到 `SessionFilter`

**Why:** 后端 filter 已经能识别新字段了，HTTP 入口必须能读出来。多值用现成的 `query_param_all`，单值用 `query_param`。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/api.rs`

- [ ] **Step 1: 写失败测试**

在 `crates/easy-charles-proxy/src/web/api.rs` 的 `mod tests` 内、紧接 `parses_session_filter_with_multi_device` 之后追加：

```rust
#[test]
fn parses_session_filter_with_mime_thresholds_and_window() {
    let filter = parse_session_filter(
        "mime=application%2Fjson&mime=image%2F\
         &min_duration_ms=500&min_size=10240\
         &since=2026-04-30T10:00:00Z&until=2026-04-30T11:00:00Z\
         &status_class=5",
    );
    assert_eq!(
        filter.mime_prefixes,
        vec!["application/json".to_string(), "image/".to_string()]
    );
    assert_eq!(filter.min_duration_ms, Some(500));
    assert_eq!(filter.min_response_size, Some(10240));
    assert_eq!(filter.since.as_deref(), Some("2026-04-30T10:00:00Z"));
    assert_eq!(filter.until.as_deref(), Some("2026-04-30T11:00:00Z"));
    assert_eq!(filter.status_class, Some(5));
}

#[test]
fn parses_session_filter_ignores_invalid_thresholds() {
    let filter = parse_session_filter(
        "min_duration_ms=abc&min_size=-1&status_class=12",
    );
    assert!(filter.min_duration_ms.is_none(), "unparsable u128 → None");
    assert!(filter.min_response_size.is_none(), "unparsable u64 → None");
    assert!(filter.status_class.is_none(), "out-of-range class → None");
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p easy-charles-proxy parses_session_filter_with_mime_thresholds_and_window parses_session_filter_ignores_invalid_thresholds -- --nocapture`
Expected: FAIL —— `SessionFilter` 字段是有的，但 `parse_session_filter` 还没把这些 query 读进去。

- [ ] **Step 3: 扩展 `parse_session_filter`**

编辑 `crates/easy-charles-proxy/src/web/api.rs`，把 `parse_session_filter` 函数（当前约 195-203 行）替换为：

```rust
fn parse_session_filter(query: &str) -> SessionFilter {
    SessionFilter {
        host: query_param(query, "host"),
        method: query_param(query, "method"),
        status_code: query_param(query, "status").and_then(|value| value.parse().ok()),
        status_class: query_param(query, "status_class")
            .and_then(|value| value.parse::<u8>().ok())
            .filter(|c| (1..=5).contains(c)),
        path_contains: query_param(query, "path"),
        client_ips: query_param_all(query, "device"),
        mime_prefixes: query_param_all(query, "mime"),
        min_duration_ms: query_param(query, "min_duration_ms")
            .and_then(|value| value.parse::<u128>().ok()),
        min_response_size: query_param(query, "min_size")
            .and_then(|value| value.parse::<u64>().ok()),
        since: query_param(query, "since"),
        until: query_param(query, "until"),
    }
}
```

- [ ] **Step 4: 跑新测试确认通过 + 旧测试无回归**

Run: `cargo test -p easy-charles-proxy parses_session_filter`
Expected: 全部 PASS（包括 4 个旧测试 + 2 个新测试）。

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/api.rs
git commit -m "feat(proxy): parse mime/threshold/since-until/status_class from /sessions query

mime= and device= are repeatable (OR semantics). Invalid threshold values
are silently dropped to None to match existing 'status' behavior."
```

---

## Task 4: 新增 `session_body` handler（raw body endpoint，含 `nosniff`）

**Why:** 媒体预览（图片/视频/音频/字体/PDF）需要直接拿到原始字节流。前端 `<img src=...>` 会指向这个 endpoint 走浏览器原生加载，避免 base64 撑大 JSON。强制 `X-Content-Type-Options: nosniff` + `inline=0` 默认 `octet-stream` 是 XSS 防线。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/api.rs`

- [ ] **Step 1: 写失败测试**

在 `crates/easy-charles-proxy/src/web/api.rs` 的 `mod tests` 末尾追加：

```rust
#[tokio::test]
async fn session_body_returns_octet_stream_by_default() {
    use crate::runtime::test_helpers::{mk_session, test_runtime};
    use http_body_util::BodyExt;
    use std::sync::Arc;

    let test = test_runtime();
    let runtime = Arc::new(test.runtime);
    let mut session = mk_session("abc");
    session.response_headers = vec![easy_charles_core::model::Header {
        name: "Content-Type".to_string(),
        value: "image/png".to_string(),
    }];
    session.response_body_preview.size = 4;
    session.response_body_preview.is_binary = false;
    session.response_body_preview.text = "PNG!".to_string();
    runtime.store.insert(session);

    let response = session_body(&runtime, "/__easy_charles_api/sessions/abc/body", "dir=resp");
    assert_eq!(response.status(), StatusCode::OK);

    let ct = response.headers().get(CONTENT_TYPE).unwrap().to_str().unwrap();
    assert_eq!(ct, "application/octet-stream", "default must be octet-stream");
    let nosniff = response.headers().get("X-Content-Type-Options").unwrap().to_str().unwrap();
    assert_eq!(nosniff, "nosniff");
    let disp = response.headers().get(CONTENT_DISPOSITION).unwrap().to_str().unwrap();
    assert!(disp.starts_with("attachment"), "default must be attachment, got {disp}");

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&bytes[..], b"PNG!");
}

#[tokio::test]
async fn session_body_inline_keeps_mime_with_nosniff() {
    use crate::runtime::test_helpers::{mk_session, test_runtime};
    use http_body_util::BodyExt;
    use std::sync::Arc;

    let test = test_runtime();
    let runtime = Arc::new(test.runtime);
    let mut session = mk_session("img1");
    session.response_headers = vec![easy_charles_core::model::Header {
        name: "Content-Type".to_string(),
        value: "image/png".to_string(),
    }];
    session.response_body_preview.size = 3;
    session.response_body_preview.is_binary = false;
    session.response_body_preview.text = "abc".to_string();
    runtime.store.insert(session);

    let response = session_body(
        &runtime,
        "/__easy_charles_api/sessions/img1/body",
        "dir=resp&inline=1",
    );
    assert_eq!(response.status(), StatusCode::OK);
    let ct = response.headers().get(CONTENT_TYPE).unwrap().to_str().unwrap();
    assert_eq!(ct, "image/png", "inline=1 must keep original mime");
    let nosniff = response.headers().get("X-Content-Type-Options").unwrap().to_str().unwrap();
    assert_eq!(nosniff, "nosniff", "nosniff is mandatory in both modes");
    let disp = response.headers().get(CONTENT_DISPOSITION).unwrap().to_str().unwrap();
    assert!(disp.starts_with("inline"), "got {disp}");

    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&bytes[..], b"abc");
}

#[tokio::test]
async fn session_body_404_when_session_missing() {
    use crate::runtime::test_helpers::test_runtime;
    use std::sync::Arc;

    let test = test_runtime();
    let runtime = Arc::new(test.runtime);
    let response = session_body(&runtime, "/__easy_charles_api/sessions/missing/body", "dir=resp");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn session_body_404_when_no_body() {
    use crate::runtime::test_helpers::{mk_session, test_runtime};
    use std::sync::Arc;

    let test = test_runtime();
    let runtime = Arc::new(test.runtime);
    let session = mk_session("empty"); // mk_session 默认 size=0
    runtime.store.insert(session);

    let response = session_body(&runtime, "/__easy_charles_api/sessions/empty/body", "dir=resp");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn session_body_400_on_invalid_dir() {
    use crate::runtime::test_helpers::{mk_session, test_runtime};
    use std::sync::Arc;

    let test = test_runtime();
    let runtime = Arc::new(test.runtime);
    runtime.store.insert(mk_session("x"));

    let response = session_body(&runtime, "/__easy_charles_api/sessions/x/body", "dir=banana");
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn session_body_handles_binary_hex_decoding() {
    use crate::runtime::test_helpers::{mk_session, test_runtime};
    use http_body_util::BodyExt;
    use std::sync::Arc;

    let test = test_runtime();
    let runtime = Arc::new(test.runtime);
    let mut session = mk_session("bin");
    session.response_body_preview.size = 4;
    session.response_body_preview.is_binary = true;
    // BodyPreview 里 binary 时 text 存的是 hex string（参考 forward.rs 的 preview 生成逻辑）
    session.response_body_preview.text = "deadbeef".to_string();
    runtime.store.insert(session);

    let response = session_body(&runtime, "/__easy_charles_api/sessions/bin/body", "dir=resp");
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&bytes[..], &[0xde, 0xad, 0xbe, 0xef]);
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test -p easy-charles-proxy session_body -- --nocapture`
Expected: compile error —— `session_body` 函数不存在。

- [ ] **Step 3: 实现 `session_body` 与三个 helper**

编辑 `crates/easy-charles-proxy/src/web/api.rs`，在 `pub(super) fn session_detail<S>` 函数**之后**追加：

```rust
/// Serve the raw request or response body bytes for one session.
///
/// Query: `?dir=req|resp[&inline=0|1]`. Default `inline=0` returns the
/// payload as `application/octet-stream` + `Content-Disposition: attachment`,
/// guaranteed safe to download or stream regardless of original mime.
/// `inline=1` returns the original mime so `<img>` / `<video>` / `<audio>`
/// can render it directly; both modes set `X-Content-Type-Options: nosniff`.
pub(super) fn session_body<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    path: &str,
    query: &str,
) -> Response<ProxyBody>
where
    S: SessionStore + 'static,
{
    let id = extract_id_from_body_path(path);
    let dir = query_param(query, "dir").unwrap_or_default();
    let inline = query_param(query, "inline").as_deref() == Some("1");

    let Some(session) = runtime.get_session(id) else {
        return super::plain(StatusCode::NOT_FOUND, "session not found");
    };

    let preview = match dir.as_str() {
        "req" => &session.request_body_preview,
        "resp" => &session.response_body_preview,
        _ => {
            return super::plain(
                StatusCode::BAD_REQUEST,
                "dir query parameter must be 'req' or 'resp'",
            );
        }
    };
    if preview.size == 0 {
        return super::plain(StatusCode::NOT_FOUND, "no body for this direction");
    }

    let bytes = decode_preview_bytes(preview);
    let (content_type, disposition) = if inline {
        let mime = effective_mime(&session, dir.as_str())
            .unwrap_or_else(|| "application/octet-stream".to_string());
        (mime, format!("inline; filename=\"{id}-{dir}.bin\""))
    } else {
        (
            "application/octet-stream".to_string(),
            format!("attachment; filename=\"{id}-{dir}.bin\""),
        )
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type)
        .header(CONTENT_DISPOSITION, disposition)
        .header("X-Content-Type-Options", "nosniff")
        .body(Full::new(Bytes::from(bytes)))
        .unwrap_or_else(|err| super::error_response(err.into()))
}

/// Strip the `/__easy_charles_api/sessions/` prefix and `/body` suffix.
fn extract_id_from_body_path(path: &str) -> &str {
    path.trim_start_matches("/__easy_charles_api/sessions/")
        .trim_end_matches("/body")
}

/// Pick the `Content-Type` for inline preview from the original request /
/// response headers. None when no Content-Type was captured.
fn effective_mime(session: &easy_charles_core::model::Session, dir: &str) -> Option<String> {
    let headers = if dir == "req" {
        &session.request_headers
    } else {
        &session.response_headers
    };
    easy_charles_core::model::parse_content_type(headers)
}

/// `BodyPreview.text` carries either UTF-8 text (when `is_binary=false`) or
/// a lowercase hex dump (when `is_binary=true`). Reverse both into raw bytes.
fn decode_preview_bytes(preview: &easy_charles_core::model::BodyPreview) -> Vec<u8> {
    if !preview.is_binary {
        return preview.text.as_bytes().to_vec();
    }
    // 手写 hex 解码，避免引入 hex crate
    let hex = preview.text.as_bytes();
    let mut out = Vec::with_capacity(hex.len() / 2);
    let mut i = 0;
    while i + 1 < hex.len() {
        let hi = hex_nibble(hex[i]);
        let lo = hex_nibble(hex[i + 1]);
        match (hi, lo) {
            (Some(h), Some(l)) => out.push((h << 4) | l),
            _ => break, // 遇到非 hex 字符就停（preview 截断处可能有 trailing 文字）
        }
        i += 2;
    }
    out
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test -p easy-charles-proxy session_body -- --nocapture`
Expected: 6 个新 test 全 PASS。

- [ ] **Step 5: 跑 workspace 全量回归**

Run: `cargo test --workspace`
Expected: 全部 PASS。

- [ ] **Step 6: Commit**

```bash
git add crates/easy-charles-proxy/src/web/api.rs
git commit -m "feat(proxy): add raw body endpoint for media preview

GET /__easy_charles_api/sessions/<id>/body?dir=req|resp[&inline=0|1]

Default inline=0 returns octet-stream + attachment Disposition (safe download).
inline=1 keeps original mime so <img>/<video>/<audio> can render directly.
Both modes add X-Content-Type-Options: nosniff. Hex-encoded binary previews
are reversed back to raw bytes via a small hand-written decoder."
```

---

## Task 5: 注册 `session_body` 到路由 + `is_local_path`

**Why:** Handler 写好了但没人调用，必须在 `mod.rs` 的 dispatcher 里加一条匹配。`is_local_path` 也要让该路径不被 forward 出去。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/mod.rs`

- [ ] **Step 1: 写失败测试**

在 `crates/easy-charles-proxy/src/web/mod.rs` 文件**末尾**追加（这个文件目前没有 `mod tests`，新增）：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_path_is_local() {
        assert!(is_local_path("/__easy_charles_api/sessions/abc/body"));
        assert!(is_local_path("/__easy_charles_api/sessions/123-456-deadbeef/body"));
    }

    #[test]
    fn body_path_is_distinct_from_detail() {
        assert!(is_local_path("/__easy_charles_api/sessions/abc")); // 已有的 detail
        assert!(is_local_path("/__easy_charles_api/sessions/abc/body"));
    }
}
```

- [ ] **Step 2: 跑测试确认通过（旧测试已通过）**

Run: `cargo test -p easy-charles-proxy --lib body_path_is_local body_path_is_distinct_from_detail`
Expected: PASS（因为 `is_local_path` 用了 `path.starts_with("/__easy_charles_api/sessions/")` 已经覆盖了 `/body` 子路径）。

> 这一步本质是回归测试，验证现有逻辑无意中已经覆盖。如果 FAIL（路径前缀写得更严），跳到 Step 3 加分支。

- [ ] **Step 3: 在 dispatch match 里追加 `/body` 分支**

编辑 `crates/easy-charles-proxy/src/web/mod.rs`，把 `handle_local_request` 函数里的 match 块（约 58-74 行）替换为：

```rust
    match (method, path.as_str()) {
        (Method::GET, "/setup") => Ok(setup::render(local_addr)),
        (Method::GET, "/app") => Ok(app::render(local_addr)),
        (Method::GET, "/check") => api::check(local_addr),
        (Method::GET, "/cert") => Ok(api::cert(runtime, client_addr)),
        (Method::GET, "/__easy_charles_api/sessions") => api::sessions(runtime, &query),
        (Method::DELETE, "/__easy_charles_api/sessions") => api::clear_sessions(runtime),
        (Method::GET, "/__easy_charles_api/devices") => api::devices(runtime),
        (Method::GET, "/__easy_charles_api/export") => api::export(runtime, &query),
        (Method::GET, "/__easy_charles_api/qr") => api::qr(&query),
        (Method::GET, "/__easy_charles_api/status") => api::status(runtime, local_addr),
        (Method::GET, _) if path.starts_with("/__easy_charles_api/sessions/") && path.ends_with("/body") => {
            Ok(api::session_body(runtime, &path, &query))
        }
        (Method::GET, _) if path.starts_with("/__easy_charles_api/sessions/") => {
            let id = path.trim_start_matches("/__easy_charles_api/sessions/");
            Ok(api::session_detail(runtime, id))
        }
        _ => Ok(plain(StatusCode::NOT_FOUND, "not found")),
    }
```

> **顺序很关键**：`/body` 后缀分支必须在通用 `sessions/` 前缀分支**之前**，否则 `extract_id_from_body_path` 会拿到 `<id>/body` 当作 id 去查 detail（返回 404）。

- [ ] **Step 4: 端到端跑一次冒烟**

Run: `cargo test --workspace`
Expected: 全部 PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/mod.rs
git commit -m "feat(proxy): wire session_body handler into the local dispatcher

Order matters: the /body suffix arm must come before the generic /sessions/<id>
arm, otherwise the id would include the trailing '/body' segment."
```

---

## Task 6: 创建 `icons.svg` lucide sprite + 注入 `app.html`

**Why:** 后续所有前端按钮都要用 `<svg class="ic"><use href="#ic-..."/></svg>` 引图标。集中管理一份 sprite 比每处内联 SVG 干净得多，也方便统一改 stroke 粗细。

**Files:**

- Create: `crates/easy-charles-proxy/src/web/icons.svg`
- Create: `scripts/build-icons.mjs`
- Create: `scripts/README.md`
- Modify: `crates/easy-charles-proxy/src/web/app.rs`
- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 手动创建 `icons.svg`（v1 直接 commit 现成 sprite，build 脚本作为可选维护工具）**

创建文件 `crates/easy-charles-proxy/src/web/icons.svg`，内容（共 26 个 lucide 图标，所有 path data 来自 lucide v1 静态版，stroke="currentColor" fill="none"）：

```xml
<svg xmlns="http://www.w3.org/2000/svg" hidden style="position:absolute;width:0;height:0">
  <defs>
    <symbol id="ic-search" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="8"/><path d="m21 21-4.35-4.35"/></symbol>
    <symbol id="ic-filter" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="22 3 2 3 10 12.46 10 19 14 21 14 12.46 22 3"/></symbol>
    <symbol id="ic-ban" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="m4.9 4.9 14.2 14.2"/></symbol>
    <symbol id="ic-trash" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/><line x1="10" y1="11" x2="10" y2="17"/><line x1="14" y1="11" x2="14" y2="17"/></symbol>
    <symbol id="ic-clipboard" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="2" width="8" height="4" rx="1" ry="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/></symbol>
    <symbol id="ic-link" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></symbol>
    <symbol id="ic-terminal" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></symbol>
    <symbol id="ic-code" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="16 18 22 12 16 6"/><polyline points="8 6 2 12 8 18"/></symbol>
    <symbol id="ic-external-link" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><polyline points="15 3 21 3 21 9"/><line x1="10" y1="14" x2="21" y2="3"/></symbol>
    <symbol id="ic-download" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></symbol>
    <symbol id="ic-star" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></symbol>
    <symbol id="ic-star-fill" viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></symbol>
    <symbol id="ic-arrow-down" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="3" x2="12" y2="21"/><polyline points="6 15 12 21 18 15"/></symbol>
    <symbol id="ic-chevron-down" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="6 9 12 15 18 9"/></symbol>
    <symbol id="ic-chevron-right" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></symbol>
    <symbol id="ic-expand" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="7 8 12 3 17 8"/><polyline points="17 16 12 21 7 16"/></symbol>
    <symbol id="ic-collapse" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="7 4 12 9 17 4"/><polyline points="17 20 12 15 7 20"/></symbol>
    <symbol id="ic-x" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></symbol>
    <symbol id="ic-eye" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3-7 10-7 10 7 10 7-3 7-10 7-10-7-10-7Z"/><circle cx="12" cy="12" r="3"/></symbol>
    <symbol id="ic-eye-off" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9.88 9.88a3 3 0 1 0 4.24 4.24"/><path d="M10.73 5.08A10.43 10.43 0 0 1 12 5c7 0 10 7 10 7a13.16 13.16 0 0 1-1.67 2.68"/><path d="M6.61 6.61A13.526 13.526 0 0 0 2 12s3 7 10 7a9.74 9.74 0 0 0 5.39-1.61"/><line x1="2" y1="2" x2="22" y2="22"/></symbol>
    <symbol id="ic-pause" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="4" width="4" height="16"/><rect x="14" y="4" width="4" height="16"/></symbol>
    <symbol id="ic-play" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="5 3 19 12 5 21 5 3"/></symbol>
    <symbol id="ic-sun" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2"/><path d="M12 20v2"/><path d="m4.93 4.93 1.41 1.41"/><path d="m17.66 17.66 1.41 1.41"/><path d="M2 12h2"/><path d="M20 12h2"/><path d="m6.34 17.66-1.41 1.41"/><path d="m19.07 4.93-1.41 1.41"/></symbol>
    <symbol id="ic-moon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"/></symbol>
    <symbol id="ic-plus" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="M12 5v14"/></symbol>
    <symbol id="ic-spinner" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></symbol>
  </defs>
</svg>
```

> 上述 SVG path data 全部来自 lucide v1 静态版（MIT），仅 ID 改为 `ic-*` 命名空间。

- [ ] **Step 2: 创建 `scripts/build-icons.mjs`（一次性维护脚本）**

```bash
mkdir -p scripts
```

写文件 `scripts/build-icons.mjs`：

```javascript
#!/usr/bin/env node
// 一次性脚本：从 npm 包 lucide-static 拼接出 sprite。
// 用法：
//   npm install -g lucide-static@1
//   node scripts/build-icons.mjs > crates/easy-charles-proxy/src/web/icons.svg
//
// 添加新图标：在下方 ICONS 数组追加，重新跑该脚本，把输出 commit。

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));

const ICONS = [
  ['ic-search', 'search'],
  ['ic-filter', 'filter'],
  ['ic-ban', 'ban'],
  ['ic-trash', 'trash-2'],
  ['ic-clipboard', 'clipboard'],
  ['ic-link', 'link'],
  ['ic-terminal', 'terminal'],
  ['ic-code', 'code-2'],
  ['ic-external-link', 'external-link'],
  ['ic-download', 'download'],
  ['ic-star', 'star'],
  ['ic-arrow-down', 'arrow-down-to-line'],
  ['ic-chevron-down', 'chevron-down'],
  ['ic-chevron-right', 'chevron-right'],
  ['ic-expand', 'unfold-vertical'],
  ['ic-collapse', 'fold-vertical'],
  ['ic-x', 'x'],
  ['ic-eye', 'eye'],
  ['ic-eye-off', 'eye-off'],
  ['ic-pause', 'pause'],
  ['ic-play', 'play'],
  ['ic-sun', 'sun'],
  ['ic-moon', 'moon'],
  ['ic-plus', 'plus'],
  ['ic-spinner', 'loader-2'],
];

const root = path.resolve(__dirname, '..');
const lucideRoot = path.resolve(root, 'node_modules/lucide-static/icons');

let body = '';
for (const [id, lucideName] of ICONS) {
  const svgPath = path.join(lucideRoot, `${lucideName}.svg`);
  const svg = fs.readFileSync(svgPath, 'utf8');
  // 把 <svg ...>...</svg> 内层提取出来，外面包 <symbol id="ic-...">
  const inner = svg.replace(/^<svg[^>]*>/, '').replace(/<\/svg>\s*$/, '');
  body += `    <symbol id="${id}" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${inner.trim()}</symbol>\n`;
}

// star-fill 是 star 的特殊变体，单独追加
const starSvg = fs.readFileSync(path.join(lucideRoot, 'star.svg'), 'utf8');
const starInner = starSvg.replace(/^<svg[^>]*>/, '').replace(/<\/svg>\s*$/, '').trim();
body += `    <symbol id="ic-star-fill" viewBox="0 0 24 24" fill="currentColor" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">${starInner}</symbol>\n`;

const out = `<svg xmlns="http://www.w3.org/2000/svg" hidden style="position:absolute;width:0;height:0">\n  <defs>\n${body}  </defs>\n</svg>\n`;
process.stdout.write(out);
```

- [ ] **Step 3: 创建 `scripts/README.md`**

```markdown
# 维护脚本

这里是一次性的开发工具，**不参与 cargo 构建**。

## build-icons.mjs

把 `lucide-static` 里的 SVG 拼接成 `crates/easy-charles-proxy/src/web/icons.svg`
（一份 SVG sprite，前端用 `<use href="#ic-...">` 引用）。

只在新增图标时跑一次，输出 commit 进 repo。CI 不需要 Node。

```bash
npm install --no-save lucide-static@1
node scripts/build-icons.mjs > crates/easy-charles-proxy/src/web/icons.svg
```

新增图标：编辑 `scripts/build-icons.mjs` 顶部的 `ICONS` 数组，再跑一次。
```

- [ ] **Step 4: 修改 `app.rs` 注入 sprite**

把 `crates/easy-charles-proxy/src/web/app.rs` 全文替换为：

```rust
use std::net::SocketAddr;

use http::{Response, StatusCode};

use crate::ProxyBody;

const APP_HTML: &str = include_str!("app.html");
const ICONS_SVG: &str = include_str!("icons.svg");

pub(super) fn render(local_addr: SocketAddr) -> Response<ProxyBody> {
    let app_base = format!("http://{}/app", local_addr);
    let html = APP_HTML
        .replace("{{APP_BASE}}", &app_base)
        .replace("{{ICONS_SVG}}", ICONS_SVG);
    super::response(StatusCode::OK, "text/html; charset=utf-8", html)
        .unwrap_or_else(super::error_response)
}
```

- [ ] **Step 5: 在 `app.html` 的 `<body>` 顶部插入占位**

打开 `crates/easy-charles-proxy/src/web/app.html`，找到 `<body>` 行（约 244 行），把它替换为：

```html
<body>
  {{ICONS_SVG}}
```

> 注意：`{{ICONS_SVG}}` 要和 `<body>` 同行内或紧跟一行，确保 sprite 在 DOM 第一个位置（这样所有 `<use href="#ic-..."/>` 引用都能解析）。

- [ ] **Step 6: 写一个 smoke 测试**

在 `crates/easy-charles-proxy/src/web/app.rs` 文件末尾追加：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    #[tokio::test]
    async fn render_inlines_icons_sprite_and_app_base() {
        let response = render("127.0.0.1:8888".parse().unwrap());
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains("http://127.0.0.1:8888/app"), "APP_BASE not substituted");
        assert!(html.contains("ic-search"), "icons.svg not inlined");
        assert!(!html.contains("{{ICONS_SVG}}"), "placeholder still present");
        assert!(!html.contains("{{APP_BASE}}"), "placeholder still present");
    }
}
```

- [ ] **Step 7: 跑测试**

Run: `cargo test -p easy-charles-proxy render_inlines_icons_sprite_and_app_base -- --nocapture`
Expected: PASS。

Run: `cargo test --workspace`
Expected: 全部 PASS。

- [ ] **Step 8: Commit**

```bash
git add crates/easy-charles-proxy/src/web/icons.svg \
        crates/easy-charles-proxy/src/web/app.rs \
        crates/easy-charles-proxy/src/web/app.html \
        scripts/build-icons.mjs \
        scripts/README.md
git commit -m "feat(proxy): embed lucide SVG sprite into app.html

- icons.svg: 26 lucide icons under ic-* IDs, inlined via include_str!
- scripts/build-icons.mjs: one-shot maintenance tool, not in CI
- app.rs substitutes {{ICONS_SVG}} placeholder at request time
- smoke test verifies sprite + APP_BASE substitution"
```

---

## Task 7: 扩展 CSS tokens（类型调色板 / 间距 / 按钮规格 / 动效）

**Why:** 后续所有按钮、徽章、浮层、菜单都要按统一规格出现。先把变量注入到 `app.html` 的 `<style>` 里，后续 task 直接引用。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 在 `<style>` 顶部 `:root` 块追加新 tokens**

打开 `crates/easy-charles-proxy/src/web/app.html`，找到 `:root {` 块（约 8-26 行）。在该块的**结尾 `}` 之前**追加：

```css
      /* ====== ec-inspect tokens (added by task 7) ====== */
      --ec-type-api: #6366f1;
      --ec-type-htm: #f43f5e;
      --ec-type-js:  #eab308;
      --ec-type-css: #06b6d4;
      --ec-type-img: #10b981;
      --ec-type-fnt: #a855f7;
      --ec-type-vid: #f97316;
      --ec-type-aud: #f97316;
      --ec-type-oth: #94a3b8;

      --ec-sp-1: 4px;
      --ec-sp-2: 8px;
      --ec-sp-3: 12px;
      --ec-sp-4: 16px;
      --ec-sp-5: 20px;

      --ec-dur-fast: 120ms;
      --ec-dur-base: 180ms;
      --ec-ease: cubic-bezier(0.2, 0.8, 0.2, 1);

      --ec-btn-h: 28px;
      --ec-btn-radius: 6px;
      --ec-btn-pad: 10px;

      --ec-shadow-pop: 0 4px 12px rgba(15,23,42,0.10);
```

dark theme 不需要重新声明类型色板（暗色下仍可读），但要补 shadow：在 `[data-theme="dark"] {` 块的 `}` 之前追加：

```css
      --ec-shadow-pop: 0 4px 12px rgba(0,0,0,0.45);
```

- [ ] **Step 2: 在 `<style>` 末尾追加按钮基础类**

找到 `</style>` 之前最后一个有效的 CSS 规则（约 241 行的 `@media (max-width: 900px)` 之后），追加：

```css
    /* ====== ec-inspect components (added by task 7) ====== */
    .ec-btn {
      display: inline-flex; align-items: center; gap: 6px;
      height: var(--ec-btn-h); padding: 0 var(--ec-btn-pad);
      border-radius: var(--ec-btn-radius);
      background: var(--surface); color: var(--text);
      border: 1px solid var(--border); font: inherit; font-size: 13px;
      cursor: pointer; user-select: none;
      transition: background var(--ec-dur-fast) var(--ec-ease),
                  border-color var(--ec-dur-fast) var(--ec-ease);
    }
    .ec-btn:hover { background: var(--surface-2); }
    .ec-btn.primary { background: var(--accent); color: white; border-color: var(--accent); }
    .ec-btn.primary:hover { filter: brightness(0.95); }
    .ec-btn[data-on="true"] { background: var(--accent-soft); color: var(--accent); border-color: var(--accent); }
    .ec-btn:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
    .ec-btn .ic { width: 14px; height: 14px; flex: none; }

    .ic { width: 14px; height: 14px; vertical-align: -2px; stroke-width: 2; }

    .ec-spacer { flex: 1; }

    .ec-popover {
      position: absolute; z-index: 100;
      min-width: 180px; padding: 4px;
      background: var(--surface); border: 1px solid var(--border);
      border-radius: 8px; box-shadow: var(--ec-shadow-pop);
      font-size: 13px; color: var(--text);
      display: none;
    }
    .ec-popover[data-open="true"] { display: block; }
    .ec-popover .item {
      display: flex; align-items: center; gap: 8px;
      width: 100%; height: 28px; padding: 0 10px;
      background: transparent; border: 0; border-radius: 4px;
      color: inherit; font: inherit; cursor: pointer; text-align: left;
    }
    .ec-popover .item:hover { background: var(--accent-soft); color: var(--accent); }
    .ec-popover .sep { height: 1px; background: var(--border); margin: 4px 0; }

    .type-badge {
      display: inline-block; min-width: 30px; height: 16px; line-height: 16px;
      padding: 0 4px; text-align: center;
      font-size: 10px; font-weight: 700; color: white;
      border-radius: 3px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    }
    .type-badge.api { background: var(--ec-type-api); }
    .type-badge.htm { background: var(--ec-type-htm); }
    .type-badge.js  { background: var(--ec-type-js); color: #1e293b; }
    .type-badge.css { background: var(--ec-type-css); }
    .type-badge.img { background: var(--ec-type-img); }
    .type-badge.fnt { background: var(--ec-type-fnt); }
    .type-badge.vid { background: var(--ec-type-vid); }
    .type-badge.aud { background: var(--ec-type-aud); }
    .type-badge.oth { background: var(--ec-type-oth); }
```

- [ ] **Step 3: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`
打开 `http://127.0.0.1:8888/app`，打开 DevTools Console，输入：

```js
getComputedStyle(document.documentElement).getPropertyValue('--ec-type-api')
```

Expected: 输出 `" #6366f1"`（带空格）。验证 token 已生效。

`Ctrl+C` 关掉服务。

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): introduce CSS tokens for type palette, spacing, button specs

Adds --ec-type-* (8-color palette), --ec-sp-* (spacing scale),
--ec-btn-* (button geometry), --ec-dur-/--ec-ease (motion).
Lays in .ec-btn / .ec-popover / .type-badge base classes for upcoming tasks."
```

---

## Task 8: Mini Store + Persistence Helper（前端状态层骨架）

**Why:** 后续每个前端 feature 都要读写状态、写 localStorage、批量 render。集中走一个 reducer + dispatch + scheduleRender 比散在各处的事件回调可控得多。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 在 `<script>` 头部插入 store 区段**

在 `crates/easy-charles-proxy/src/web/app.html` 找到 `const APP_BASE = "{{APP_BASE}}";` 那一行。在它**之后**插入：

```javascript
    // ===== mini store ============================================
    // Single source of truth. Reducers receive (state, action) and
    // return a new state. dispatch() is synchronous; rendering is
    // batched via requestAnimationFrame. localStorage writes are
    // 200ms debounced and only run when the action's `persist` set
    // includes the affected slice.

    const reducers = {};
    const persistKeys = {}; // sliceName -> localStorage key
    const renderListeners = new Set();

    let _state = null;
    let _renderScheduled = false;
    const _persistTimers = {};

    function getState() { return _state; }

    function defineReducer(actionType, fn, opts = {}) {
      reducers[actionType] = fn;
      if (opts.persist) {
        for (const slice of opts.persist) {
          persistKeys[slice] ??= `ec.${slice}`;
        }
      }
    }

    function dispatch(action) {
      const fn = reducers[action.type];
      if (!fn) {
        console.warn('[ec] unknown action', action.type);
        return;
      }
      const next = fn(_state, action) ?? _state;
      const persistSlices = Object.keys(persistKeys).filter(
        slice => _state?.[slice] !== next?.[slice]
      );
      _state = next;
      scheduleRender();
      for (const slice of persistSlices) {
        scheduleSliceWrite(slice);
      }
    }

    function scheduleRender() {
      if (_renderScheduled) return;
      _renderScheduled = true;
      requestAnimationFrame(() => {
        _renderScheduled = false;
        for (const fn of renderListeners) fn(_state);
      });
    }

    function onRender(fn) { renderListeners.add(fn); return () => renderListeners.delete(fn); }

    function scheduleSliceWrite(slice) {
      clearTimeout(_persistTimers[slice]);
      _persistTimers[slice] = setTimeout(() => {
        const key = persistKeys[slice];
        const value = _state[slice];
        try {
          // Set 不能直接 JSON.stringify，统一序列化
          const serial = value instanceof Set ? [...value]
                       : value;
          localStorage.setItem(key, JSON.stringify(serial));
        } catch (e) {
          console.warn(`[ec] persist ${slice} failed`, e);
        }
      }, 200);
    }

    function hydrateSlice(slice, defaultValue, isSet = false) {
      try {
        const raw = localStorage.getItem(`ec.${slice}`);
        if (raw == null) return defaultValue;
        const parsed = JSON.parse(raw);
        return isSet ? new Set(parsed) : parsed;
      } catch {
        return defaultValue;
      }
    }

    // ---------- initial state ----------
    _state = {
      // 数据
      sessions: [],
      devices: [],
      status: null,
      selectedSessionId: null,
      selectedSession: null,

      // 视图
      search: '',
      segment: 'all',
      typeFilter: hydrateSlice('typeFilter', new Set(), true),
      advFilter: hydrateSlice('advFilter', {}),
      activePreset: null,
      activeDetailTab: 'overview',
      jsonViewMode: 'tree',
      paused: false,
      follow: hydrateSlice('follow', true),

      // 偏好
      starred: hydrateSlice('starred', new Set(), true),
      muteRules: hydrateSlice('muteRules', []),
      hideMuted: hydrateSlice('hideMuted', true),
      presets: hydrateSlice('presets', []),
      offChips: hydrateSlice('offChips', new Set(), true),
    };

    // ===== end mini store ========================================
```

- [ ] **Step 2: 在脚本中注册第一个 reducer 作为示范**

在 mini store 区段**之后**追加（在 `const STORAGE_KEYS` 那一行**之前**）：

```javascript
    // ===== generic action reducers ===============================
    defineReducer('view/setSearch', (s, a) => ({ ...s, search: a.value }));
    defineReducer('view/setSegment', (s, a) => ({ ...s, segment: a.value }));
    defineReducer('pref/setFollow', (s, a) => ({ ...s, follow: !!a.value }), { persist: ['follow'] });
    defineReducer('pref/setHideMuted', (s, a) => ({ ...s, hideMuted: !!a.value }), { persist: ['hideMuted'] });
    defineReducer('pref/toggleStar', (s, a) => {
      const next = new Set(s.starred);
      if (next.has(a.id)) next.delete(a.id); else next.add(a.id);
      return { ...s, starred: next };
    }, { persist: ['starred'] });
    // ===== end generic reducers ==================================
```

- [ ] **Step 3: 浏览器手测 dispatch + 持久化**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `http://127.0.0.1:8888/app`，DevTools Console：

```js
getState().starred                       // 应是 Set(0)
dispatch({ type: 'pref/toggleStar', id: 'demo-1' })
getState().starred                       // 应是 Set(1) {'demo-1'}
// 等 300ms（debounce 200ms + 缓冲）
localStorage.getItem('ec.starred')       // 应返回 '["demo-1"]'

dispatch({ type: 'pref/toggleStar', id: 'demo-1' })
getState().starred                       // 应是 Set(0)
```

刷新页面，再次 `getState().starred` —— 应空（被持久化的空数组覆盖）。

`Ctrl+C` 停服务。

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): add mini store, debounced persistence, render batching

Single source of truth via dispatch + reducers. Render batched via rAF.
localStorage writes are 200ms debounced and only fire when the affected
slice actually changed. Hydrated slices: starred, muteRules, hideMuted,
typeFilter, advFilter, presets, follow, offChips."
```

---

## Task 9: 表格新增"类型"和"大小"列 + 自适应宽度

**Why:** spec P-Misc 要求；后端字段已就位，前端要消费它们。同时把列宽切到 `grid-template-columns` 的"按可见列动态计算"模式，避免现有 `@media` 静态隐藏的方案与新列冲突。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 写一个纯 JS 单测（在 console 里跑）**

新增的 `classifyType` 函数是纯函数，可以单测。先写好测试，验证它对各种 mime 都返回正确分类。

在 `app.html` 的 `<script>` 内、`escapeHtml` 函数之后追加：

```javascript
    // ===== type classifier =======================================
    function classifyType(summary) {
      const ct = summary.response_content_type ?? '';
      if (ct.startsWith('image/')) return { code: 'IMG', cls: 'img' };
      if (ct.startsWith('video/')) return { code: 'VID', cls: 'vid' };
      if (ct.startsWith('audio/')) return { code: 'AUD', cls: 'aud' };
      if (ct.startsWith('font/') || ct.startsWith('application/font')) return { code: 'FNT', cls: 'fnt' };
      if (ct === 'application/json' || ct.endsWith('+json')) return { code: 'API', cls: 'api' };
      if (ct === 'application/x-www-form-urlencoded') return { code: 'API', cls: 'api' };
      if (ct === 'text/html') return { code: 'HTM', cls: 'htm' };
      if (ct === 'text/css') return { code: 'CSS', cls: 'css' };
      if (ct === 'application/javascript' || ct === 'text/javascript') return { code: 'JS', cls: 'js' };
      const p = (summary.path ?? '').toLowerCase();
      if (/\.(png|jpe?g|webp|svg|gif|ico|avif)(\?|$)/.test(p)) return { code: 'IMG', cls: 'img' };
      if (/\.(js|mjs)(\?|$)/.test(p)) return { code: 'JS', cls: 'js' };
      if (/\.css(\?|$)/.test(p)) return { code: 'CSS', cls: 'css' };
      if (/\.(woff2?|ttf|otf|eot)(\?|$)/.test(p)) return { code: 'FNT', cls: 'fnt' };
      return { code: 'OTH', cls: 'oth' };
    }

    function fmtBytes(bytes) {
      if (typeof bytes !== 'number' || bytes < 0) return '-';
      if (bytes < 1024) return `${bytes} B`;
      if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
      if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
      return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
    }
    // ===== end classifier ========================================
```

- [ ] **Step 2: Console 验证 classifier**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`
打开 `/app`，Console：

```js
classifyType({ response_content_type: 'application/json' })            // {code:'API',cls:'api'}
classifyType({ response_content_type: 'application/vnd.api+json' })    // {code:'API',cls:'api'}
classifyType({ response_content_type: 'image/png' })                   // {code:'IMG',cls:'img'}
classifyType({ response_content_type: null, path: '/a/b.css?v=1' })    // {code:'CSS',cls:'css'}
classifyType({ response_content_type: null, path: '/x.woff2' })        // {code:'FNT',cls:'fnt'}
classifyType({ response_content_type: null, path: '/' })                // {code:'OTH',cls:'oth'}

fmtBytes(0)        // '0 B'
fmtBytes(900)      // '900 B'
fmtBytes(1500)     // '1.5 KB'
fmtBytes(2_500_000) // '2.4 MB'
```

全部返回正确才继续。

- [ ] **Step 3: 改 `applyFilterAndRender` 表格行模板**

在 `app.html` 找到 `els.tableBody.innerHTML = filtered.map(s => { ... }).join("");`（约 653-668 行的位置）。把整个 map 回调替换为：

```javascript
      els.tableBody.innerHTML = filtered.map(s => {
        const ip = ipFromAddr(s.client_addr);
        const { primary } = deviceLabel(ip);
        const sb = statusBucket(s);
        const mb = methodBucket(s.method);
        const status = s.error ? "ERR" : (s.status_code ?? "—");
        const t = classifyType(s);
        const size = fmtBytes(s.response_body_size);
        const isStarred = state.starred?.has(s.id);
        return `
          <div class="table-row" data-id="${escapeHtml(s.id)}" aria-selected="${s.id === state.selectedId}">
            <div class="col-star">${isStarred ? '<svg class="ic"><use href="#ic-star-fill"/></svg>' : ''}</div>
            <div class="col-time">${escapeHtml(fmtTime(s.started_at))}</div>
            <div class="col-method" data-m="${mb}">${escapeHtml(s.method)}</div>
            <div class="col-type"><span class="type-badge ${t.cls}">${t.code}</span></div>
            <div class="col-host"><b>${escapeHtml(s.host)}</b><span class="path"> ${escapeHtml(s.path)}</span></div>
            <div class="col-size">${escapeHtml(size)}</div>
            <div class="col-device">${escapeHtml(primary || ip)}</div>
            <div class="col-status" data-c="${sb}">${escapeHtml(String(status))}</div>
            <div class="col-dur">${escapeHtml(fmtDur(s.duration_ms))}</div>
          </div>`;
      }).join("");
```

> 这里多 ref 了 `state.starred`。state 上 task 8 已经初始化了 `starred: Set`。注意当前老的 `state` 对象（不是 mini store 的 `_state`）还没 starred —— 我们需要把老 state 也补上 `starred: new Set()` 占位（task 19 才真正填充）。

在老 state 对象初始化处（`const state = { sessions: [], ... }`，约 293-305 行），在 `lastSessionsAt: null,` 之后追加一行：

```javascript
      starred: new Set(),  // populated by task 19; placeholder so col-star always renders
```

- [ ] **Step 4: 改 `<div class="table-head">` 加新列**

找到 `<div class="table-head">`（约 268-275 行），整段替换为：

```html
        <div class="table-head">
          <div class="col-star"></div>
          <div class="col-time">时间</div>
          <div class="col-method">方法</div>
          <div class="col-type">类型</div>
          <div class="col-host">Host / Path</div>
          <div class="col-size">大小</div>
          <div class="col-device">设备</div>
          <div class="col-status">状态</div>
          <div class="col-dur">耗时</div>
        </div>
```

- [ ] **Step 5: 改 grid 列宽 + 自适应**

找到现有的 `.table-row, .table-head { grid-template-columns: 64px 44px 1fr 110px 50px 56px; ... }`（约 134 行）和后续 `@media` 块（约 234-241 行），整体替换为：

```css
    .table-row, .table-head {
      display: grid;
      grid-template-columns: 20px 64px 50px 40px 1fr 64px 110px 50px 56px;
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
    .col-star { color: var(--accent); }
    .col-star .ic { width: 12px; height: 12px; }
    .col-method { font-weight: 600; }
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
    .col-device, .col-time, .col-dur, .col-size { color: var(--muted); }

    @media (max-width: 1280px) {
      .table-row, .table-head { grid-template-columns: 20px 64px 50px 40px 1fr 64px 50px 56px; }
      .col-device { display: none; }
    }
    @media (max-width: 1080px) {
      .table-row, .table-head { grid-template-columns: 20px 64px 50px 40px 1fr 64px 50px; }
      .col-dur { display: none; }
    }
    @media (max-width: 900px) {
      .table-row, .table-head { grid-template-columns: 20px 64px 50px 1fr 50px; }
      .col-type, .col-size { display: none; }
    }
```

- [ ] **Step 6: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，先确保有抓到几条不同 mime 的请求（可以用 `curl --proxy http://127.0.0.1:8888 https://www.baidu.com` 触发；也可以用浏览器配代理访问任意 https 站点）。

验证：

- 表格出现 9 列：star/时间/方法/类型/Host·Path/大小/设备/状态/耗时
- 类型列有彩色 badge：JSON 蓝紫、IMG 绿、CSS 青、HTM 红、JS 黄
- 大小列显示如 `1.2 KB`、`345 B`
- 调整窗口宽度到 ~1100px → "设备"列消失；到 ~1000px → "耗时"消失；到 ~800px → "类型/大小"消失
- 没有抛 console error

`Ctrl+C` 停服务。

- [ ] **Step 7: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): add type and size columns to sessions table

Type column shows a colored badge (API/HTM/JS/CSS/IMG/FNT/VID/AUD/OTH)
classified from response_content_type with path-suffix fallback.
Size column shows human-readable bytes from response_body_size.
A leading star column is reserved for task 19 (starred sessions).
Grid is responsive: 9 cols >=1280, drops device/dur/type+size at 1280/1080/900."
```

---

## Task 10: 行 hover 浮层（host / path / cell + 行末按钮）

**Why:** spec 的核心交互——"鼠标到哪儿，菜单就在哪儿"。纯 CSS `:hover ~ sibling` 实现，无 JS。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 改 `col-host` 子结构（在 `applyFilterAndRender` 行模板里）**

找到 task 9 修改过的 `<div class="col-host">...</div>` 那一行，替换为：

```html
            <div class="col-host">
              <b class="host-text">${escapeHtml(s.host)}</b><!--
           --><span class="path-text"> ${escapeHtml(s.path)}</span>
              <div class="cell-hover for-host">
                <button data-act="filter-host">只看此 host</button>
                <button data-act="mute-host">屏蔽此 host</button>
              </div>
              <div class="cell-hover for-path">
                <button data-act="filter-path">只看此 path</button>
                <button data-act="mute-path">屏蔽此 path</button>
              </div>
            </div>
```

> HTML 注释 `<!-- -->` 是为了在 host 和 path 之间消除一个 inline 空白节点导致的位置偏移，同时保留视觉上的空格分隔（路径前面手动加了空格）。

- [ ] **Step 2: 给 method/type/status/size/device/dur 单元也加 hover 浮层**

把 task 9 修改过的 method / type / size / device / status / dur 这几个 cell 替换为：

```html
            <div class="col-method" data-m="${mb}">${escapeHtml(s.method)}
              <div class="cell-hover for-method"><button data-act="filter-method">只看 ${escapeHtml(s.method)}</button></div>
            </div>
            <div class="col-type"><span class="type-badge ${t.cls}">${t.code}</span>
              <div class="cell-hover for-type"><button data-act="filter-type">只看此类型</button></div>
            </div>
            <div class="col-size">${escapeHtml(size)}</div>
            <div class="col-device">${escapeHtml(primary || ip)}
              <div class="cell-hover for-device"><button data-act="filter-device">只看此设备</button></div>
            </div>
            <div class="col-status" data-c="${sb}">${escapeHtml(String(status))}
              <div class="cell-hover for-status"><button data-act="filter-status">只看 ${escapeHtml(String(status))}</button></div>
            </div>
            <div class="col-dur">${escapeHtml(fmtDur(s.duration_ms))}</div>
```

- [ ] **Step 3: 在行末追加 `row-hover-actions` 容器**

把行尾 `</div>` 之前追加：

```html
            <div class="row-hover-actions">
              <button class="ec-btn" data-act="copy-url" title="复制 URL"><svg class="ic"><use href="#ic-link"/></svg></button>
              <button class="ec-btn" data-act="copy-curl" title="复制 cURL"><svg class="ic"><use href="#ic-terminal"/></svg></button>
              <button class="ec-btn" data-act="row-more" title="更多"><svg class="ic"><use href="#ic-chevron-down"/></svg></button>
            </div>
```

> 完整 task 9+10 的 row 模板比较长。为了避免歧义，下面给出**完整替换块**——把 `applyFilterAndRender` 里 `els.tableBody.innerHTML = filtered.map(s => { ... }).join("");` 这一段整体替换为：

```javascript
      els.tableBody.innerHTML = filtered.map(s => {
        const ip = ipFromAddr(s.client_addr);
        const { primary } = deviceLabel(ip);
        const sb = statusBucket(s);
        const mb = methodBucket(s.method);
        const status = s.error ? "ERR" : (s.status_code ?? "—");
        const t = classifyType(s);
        const size = fmtBytes(s.response_body_size);
        const isStarred = state.starred?.has(s.id);
        return `
          <div class="table-row" data-id="${escapeHtml(s.id)}" data-host="${escapeHtml(s.host)}" data-path="${escapeHtml(s.path)}" data-method="${escapeHtml(s.method)}" data-mime="${escapeHtml(s.response_content_type ?? '')}" data-status="${escapeHtml(String(status))}" data-device="${escapeHtml(ip)}" aria-selected="${s.id === state.selectedId}">
            <div class="col-star">${isStarred ? '<svg class="ic"><use href="#ic-star-fill"/></svg>' : ''}</div>
            <div class="col-time">${escapeHtml(fmtTime(s.started_at))}</div>
            <div class="col-method" data-m="${mb}">${escapeHtml(s.method)}
              <div class="cell-hover for-method"><button data-act="filter-method">只看 ${escapeHtml(s.method)}</button></div>
            </div>
            <div class="col-type"><span class="type-badge ${t.cls}">${t.code}</span>
              <div class="cell-hover for-type"><button data-act="filter-type">只看此类型</button></div>
            </div>
            <div class="col-host">
              <b class="host-text">${escapeHtml(s.host)}</b><!--
           --><span class="path-text"> ${escapeHtml(s.path)}</span>
              <div class="cell-hover for-host">
                <button data-act="filter-host">只看此 host</button>
                <button data-act="mute-host">屏蔽此 host</button>
              </div>
              <div class="cell-hover for-path">
                <button data-act="filter-path">只看此 path</button>
                <button data-act="mute-path">屏蔽此 path</button>
              </div>
            </div>
            <div class="col-size">${escapeHtml(size)}</div>
            <div class="col-device">${escapeHtml(primary || ip)}
              <div class="cell-hover for-device"><button data-act="filter-device">只看此设备</button></div>
            </div>
            <div class="col-status" data-c="${sb}">${escapeHtml(String(status))}
              <div class="cell-hover for-status"><button data-act="filter-status">只看 ${escapeHtml(String(status))}</button></div>
            </div>
            <div class="col-dur">${escapeHtml(fmtDur(s.duration_ms))}</div>
            <div class="row-hover-actions">
              <button class="ec-btn" data-act="copy-url" title="复制 URL"><svg class="ic"><use href="#ic-link"/></svg></button>
              <button class="ec-btn" data-act="copy-curl" title="复制 cURL"><svg class="ic"><use href="#ic-terminal"/></svg></button>
              <button class="ec-btn" data-act="row-more" title="更多"><svg class="ic"><use href="#ic-chevron-down"/></svg></button>
            </div>
          </div>`;
      }).join("");
```

- [ ] **Step 4: 加 hover 浮层 CSS**

在 `<style>` 末尾追加：

```css
    /* ====== ec-inspect hover overlays (added by task 10) ====== */
    .table-row { position: relative; }
    .table-row > .col-method,
    .table-row > .col-type,
    .table-row > .col-host,
    .table-row > .col-device,
    .table-row > .col-status { position: relative; }

    .cell-hover {
      display: none;
      position: absolute; top: 100%; left: 0;
      z-index: 4;
      padding: 2px;
      background: var(--surface);
      border: 1px solid var(--border); border-radius: 6px;
      box-shadow: var(--ec-shadow-pop);
      white-space: nowrap;
      gap: 4px;
    }
    .cell-hover button {
      height: 22px; padding: 0 8px;
      background: transparent; border: 0; border-radius: 4px;
      color: var(--text); font-size: 11px; cursor: pointer;
    }
    .cell-hover button:hover { background: var(--accent-soft); color: var(--accent); }

    /* host 和 path 在同一 cell 里，靠子元素 :hover 触发各自浮层 */
    .col-method:hover > .cell-hover.for-method { display: flex; }
    .col-type:hover > .cell-hover.for-type     { display: flex; }
    .col-device:hover > .cell-hover.for-device { display: flex; }
    .col-status:hover > .cell-hover.for-status { display: flex; }
    .host-text:hover ~ .cell-hover.for-host    { display: flex; }
    .path-text:hover ~ .cell-hover.for-path    { display: flex; left: 60px; }
    /* 浮层自身也保持 hover 时显示，避免鼠标进入浮层就消失 */
    .cell-hover:hover { display: flex; }

    .row-hover-actions {
      display: none;
      position: absolute; top: 50%; right: 16px;
      transform: translateY(-50%);
      gap: 4px; z-index: 3;
      padding: 2px 4px;
      background: var(--surface);
      border: 1px solid var(--border); border-radius: 6px;
      box-shadow: var(--ec-shadow-pop);
    }
    .row-hover-actions .ec-btn {
      height: 22px; padding: 0 6px; background: transparent; border: 0;
    }
    .row-hover-actions .ec-btn:hover { background: var(--accent-soft); color: var(--accent); }
    .table-row:hover .row-hover-actions { display: flex; }
    /* ====== end task 10 ====== */
```

- [ ] **Step 5: 在 `applyFilterAndRender` 末尾改用事件委托 + 注册 reducer**

找到 `for (const row of els.tableBody.querySelectorAll(".table-row")) { row.addEventListener("click", () => selectSession(row.dataset.id)); }`，整段替换为：

```javascript
      // 单击行选中（避开浮层 / 行末按钮的 click）
      els.tableBody.onclick = (e) => {
        const actBtn = e.target.closest('[data-act]');
        const row = e.target.closest('.table-row');
        if (!row) return;
        if (actBtn) {
          handleRowAction(actBtn.dataset.act, row);
          e.stopPropagation();
          return;
        }
        selectSession(row.dataset.id);
      };
```

在脚本里同位置（紧接其下）追加 handler：

```javascript
    function handleRowAction(act, row) {
      const id = row.dataset.id;
      const host = row.dataset.host;
      const path = row.dataset.path;
      const method = row.dataset.method;
      const mime = row.dataset.mime;
      const status = row.dataset.status;
      const device = row.dataset.device;
      const session = state.sessions.find(s => s.id === id);

      switch (act) {
        case 'filter-host':   els.search.value = `host:${host}`;     state.search = els.search.value; applyFilterAndRender(); break;
        case 'filter-path':   els.search.value = `path:${path}`;     state.search = els.search.value; applyFilterAndRender(); break;
        case 'filter-method': els.search.value = `method:${method}`; state.search = els.search.value; applyFilterAndRender(); break;
        case 'filter-status': els.search.value = `status:${status}`; state.search = els.search.value; applyFilterAndRender(); break;
        case 'filter-type':   /* 由 task 16 接管：dispatch typeFilter/add */ showToast('类型过滤将在本轮稍后接入'); break;
        case 'filter-device': showToast(`设备过滤已切到 ${device}（占位，实际由 chip 控制）`); break;
        case 'mute-host':     showToast(`屏蔽 ${host}（实现在 task 18）`); break;
        case 'mute-path':     showToast(`屏蔽 ${path}（实现在 task 18）`); break;
        case 'copy-url':
          if (session) { navigator.clipboard.writeText(`${session.scheme}://${session.host}:${session.port}${session.path}`); showToast('已复制 URL'); }
          break;
        case 'copy-curl':
          if (session) loadDetailThen(id, (full) => { navigator.clipboard.writeText(sessionToCurl(full)); showToast('已复制 cURL'); });
          break;
        case 'row-more':      showToast('更多菜单将在 task 11 接入'); break;
        default: console.warn('unhandled row action', act);
      }
    }

    // 加载完整 session 后回调（避免重复 fetch）
    async function loadDetailThen(id, fn) {
      try {
        const r = await fetch(`/__easy_charles_api/sessions/${encodeURIComponent(id)}`, { cache: 'no-store' });
        if (!r.ok) { showToast('加载失败'); return; }
        fn(await r.json());
      } catch (e) { showToast(`加载失败: ${e.message}`); }
    }
```

- [ ] **Step 6: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，触发几条请求。验证：

- 鼠标移到 host 文本上 → host 下方出现 `[只看此 host] [屏蔽此 host]`
- 移到 path 上 → path 下方出现 `[只看此 path] [屏蔽此 path]`
- 移到方法/类型/状态/设备 cell 上 → 对应单元下方出现"只看…"按钮
- 点击 `只看此 host` → 搜索框被填为 `host:xxx`，列表过滤生效
- 行末（hover 整行时）出现 3 个胶囊按钮：复制 URL / 复制 cURL / 更多
- 点 `复制 URL` → toast `已复制 URL`，剪贴板里有完整 URL
- 点 `复制 cURL` → toast `已复制 cURL`，剪贴板里有 cURL 命令
- 整个过程没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 7: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): add hover overlays on host/path/cells and row-end action chips

Pure CSS implementation using :hover and ~ sibling selectors. Buttons live
inside the cell and target specific actions (filter / mute). Row-end chips
show on row hover and expose copy-URL / copy-cURL / more.
Mute and 'more' actions toast a placeholder for now; tasks 11/18 wire them up."
```

---

## Task 11: 上下文菜单（cell-aware）

**Why:** Hover 浮层覆盖了高频场景，右键完整菜单覆盖低频但完整的场景（"复制 host 名"、"在新窗口打开"、"收藏"等）。一个 popover 实例 + cell 类名分发即可。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 在 `<body>` 内（`<div class="toast">` 之后）追加 popover 容器**

找到 `<div class="toast" id="toast"></div>`，在它**之后**追加：

```html
  <div class="ec-popover" id="ctx-menu" role="menu"></div>
  <div class="ec-popover" id="row-more-menu" role="menu"></div>
```

- [ ] **Step 2: 加事件监听 + 菜单生成**

在脚本中、紧接 task 10 的 `loadDetailThen` 之后追加：

```javascript
    // ===== context menu (task 11) ================================
    const CTX = document.getElementById('ctx-menu');
    const ROW_MORE = document.getElementById('row-more-menu');

    function buildCtxItems(cellKind, ctx) {
      const top = [];
      if (cellKind === 'host') {
        top.push({ icon: 'ic-clipboard', label: '复制 host', act: 'ctx-copy-host' });
        top.push({ icon: 'ic-eye',       label: '只看此 host', act: 'ctx-filter-host' });
        top.push({ icon: 'ic-ban',       label: '屏蔽此 host', act: 'ctx-mute-host' });
      } else if (cellKind === 'path') {
        top.push({ icon: 'ic-clipboard', label: '复制 path', act: 'ctx-copy-path' });
        top.push({ icon: 'ic-eye',       label: '只看此 path', act: 'ctx-filter-path' });
        top.push({ icon: 'ic-ban',       label: '屏蔽此 path', act: 'ctx-mute-path' });
      } else if (cellKind === 'method') {
        top.push({ icon: 'ic-eye', label: `只看 ${ctx.method}`, act: 'ctx-filter-method' });
      } else if (cellKind === 'status') {
        top.push({ icon: 'ic-eye', label: `只看状态 ${ctx.status}`, act: 'ctx-filter-status' });
      } else if (cellKind === 'type') {
        top.push({ icon: 'ic-eye', label: '只看此类型', act: 'ctx-filter-type' });
      } else if (cellKind === 'device') {
        top.push({ icon: 'ic-eye',     label: '只看此设备', act: 'ctx-filter-device' });
        top.push({ icon: 'ic-eye-off', label: '隐藏此设备', act: 'ctx-hide-device' });
      }
      const bottom = [
        { icon: 'ic-clipboard',     label: '复制 URL',     act: 'copy-url' },
        { icon: 'ic-terminal',      label: '复制 cURL',    act: 'copy-curl' },
        { icon: 'ic-clipboard',     label: '复制响应',     act: 'ctx-copy-resp' },
        { icon: 'ic-star',          label: '收藏此请求',   act: 'ctx-toggle-star' },
        { icon: 'ic-external-link', label: '在新窗口打开', act: 'ctx-open-new' },
      ];
      return [top, bottom].filter(g => g.length);
    }

    function showCtxAt(menuEl, items, x, y) {
      menuEl.innerHTML = items.map((group, gi) =>
        (gi > 0 ? '<div class="sep"></div>' : '') +
        group.map(it => `
          <button class="item" data-act="${it.act}">
            <svg class="ic"><use href="#${it.icon}"/></svg>
            <span>${escapeHtml(it.label)}</span>
          </button>
        `).join('')
      ).join('');
      menuEl.style.left = `${x}px`;
      menuEl.style.top = `${y}px`;
      menuEl.dataset.open = 'true';
      // 防止超出右下边界
      const rect = menuEl.getBoundingClientRect();
      if (rect.right > window.innerWidth)  menuEl.style.left = `${window.innerWidth - rect.width - 8}px`;
      if (rect.bottom > window.innerHeight) menuEl.style.top = `${window.innerHeight - rect.height - 8}px`;
    }
    function hideCtx() { CTX.dataset.open = 'false'; ROW_MORE.dataset.open = 'false'; }

    document.addEventListener('contextmenu', (e) => {
      const row = e.target.closest('.table-row');
      if (!row) { hideCtx(); return; }
      e.preventDefault();
      const cell = e.target.closest('[class*="col-"]');
      const cellKind = cell?.classList.contains('col-host')
                         ? (e.target.closest('.path-text') ? 'path' : 'host')
                       : cell?.classList.contains('col-method') ? 'method'
                       : cell?.classList.contains('col-type')   ? 'type'
                       : cell?.classList.contains('col-status') ? 'status'
                       : cell?.classList.contains('col-device') ? 'device'
                       : 'row';
      const ctx = {
        id: row.dataset.id,
        host: row.dataset.host,
        path: row.dataset.path,
        method: row.dataset.method,
        status: row.dataset.status,
        device: row.dataset.device,
      };
      CTX._ctx = { cellKind, ...ctx };
      const groups = buildCtxItems(cellKind, ctx);
      showCtxAt(CTX, groups, e.clientX, e.clientY);
    });

    document.addEventListener('click', (e) => {
      if (e.target.closest('.ec-popover')) {
        const btn = e.target.closest('[data-act]');
        if (!btn) return;
        handleCtxAction(btn.dataset.act);
        hideCtx();
      } else {
        hideCtx();
      }
    });
    document.addEventListener('keydown', (e) => { if (e.key === 'Escape') hideCtx(); });

    function handleCtxAction(act) {
      const ctx = CTX._ctx ?? {};
      const session = state.sessions.find(s => s.id === ctx.id);
      switch (act) {
        case 'ctx-copy-host': navigator.clipboard.writeText(ctx.host); showToast(`已复制 host`); break;
        case 'ctx-copy-path': navigator.clipboard.writeText(ctx.path); showToast(`已复制 path`); break;
        case 'ctx-filter-host':   els.search.value = `host:${ctx.host}`;     state.search = els.search.value; applyFilterAndRender(); break;
        case 'ctx-filter-path':   els.search.value = `path:${ctx.path}`;     state.search = els.search.value; applyFilterAndRender(); break;
        case 'ctx-filter-method': els.search.value = `method:${ctx.method}`; state.search = els.search.value; applyFilterAndRender(); break;
        case 'ctx-filter-status': els.search.value = `status:${ctx.status}`; state.search = els.search.value; applyFilterAndRender(); break;
        case 'ctx-filter-type':   showToast('类型过滤将在 task 16 接入'); break;
        case 'ctx-filter-device': showToast(`设备过滤已切到 ${ctx.device}（占位）`); break;
        case 'ctx-hide-device':   showToast(`隐藏设备 ${ctx.device}（占位）`); break;
        case 'ctx-mute-host':     showToast(`屏蔽 host ${ctx.host}（实现在 task 18）`); break;
        case 'ctx-mute-path':     showToast(`屏蔽 path ${ctx.path}（实现在 task 18）`); break;
        case 'copy-url':
          if (session) { navigator.clipboard.writeText(`${session.scheme}://${session.host}:${session.port}${session.path}`); showToast('已复制 URL'); }
          break;
        case 'copy-curl':
          if (session) loadDetailThen(session.id, (full) => { navigator.clipboard.writeText(sessionToCurl(full)); showToast('已复制 cURL'); });
          break;
        case 'ctx-copy-resp':
          if (session) loadDetailThen(session.id, (full) => {
            const text = full.response_body_preview?.text ?? '';
            navigator.clipboard.writeText(text); showToast(`已复制响应 (${text.length} 字符)`);
          });
          break;
        case 'ctx-toggle-star':
          dispatch({ type: 'pref/toggleStar', id: ctx.id });
          state.starred = getState().starred; // 临时桥接 mini store 与老 state
          applyFilterAndRender();
          showToast(state.starred.has(ctx.id) ? '已收藏' : '已取消收藏');
          break;
        case 'ctx-open-new':
          if (session && session.method === 'GET') {
            window.open(`${session.scheme}://${session.host}:${session.port}${session.path}`, '_blank');
          } else { showToast('仅 GET 请求支持新窗口打开'); }
          break;
        default: console.warn('unhandled ctx action', act);
      }
    }
    // ===== end context menu ======================================
```

- [ ] **Step 3: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，触发请求。验证：

- 右键 host 文字 → 菜单顶部出现 `复制 host / 只看此 host / 屏蔽此 host`，下面是通用区
- 右键 path 文字 → 菜单顶部出现 `复制 path / 只看此 path / 屏蔽此 path`
- 右键 method/status/type/device → 菜单顶部对应"只看…"
- 右键空白行其他位置 → 仅显示通用区
- 点击 `复制 host` → 剪贴板里就是 host 字符串 + toast
- 点击 `收藏此请求` → 表格行首出现 ⭐ + toast
- 再次右键同行 → 收藏选项点击后变"已取消收藏"
- ESC 或外部 click 关闭菜单
- 触屏长按等同右键（Mac 触控板双指点击触发）
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): cell-aware context menu with star/copy/filter/mute

Right-clicking the host/path/method/status/type/device cell prepends
cell-specific actions (e.g. '只看此 host', '复制 path'). Bottom group is
always row-level (Copy URL/cURL/Response, Star, Open in new window).
ESC and outside click dismiss. Mute actions still placeholder until task 18."
```

---

## Task 12: 详情 Header 操作栏 + "更多 ▾" Popover

**Why:** 把 cURL/URL/屏蔽/收藏 4 个常用动作提到详情面板首屏；其它复制变体（HTTPie / fetch / -k）和导出 / 新窗口打开都收进 `更多 ▾`。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 改 `renderDetail` 的 header 模板**

找到 `function renderDetail(session) { ... els.detailPane.innerHTML = `<div class="detail-header">...</div><div class="tabs"...></div><div class="tab-body" id="tab-body"></div>`; ... }`（约 699-735 行）。把 detail-header 的 innerHTML 部分整体替换为新结构：

```javascript
    function renderDetail(session) {
      const ip = ipFromAddr(session.client_addr);
      const { primary } = deviceLabel(ip);
      const sb = statusBucket(session);
      const isStarred = state.starred?.has(session.id);
      const statusBadge = session.error
        ? `<span class="badge err">ERR</span>`
        : (session.status_code != null
            ? `<span class="badge ${sb === "2" ? "ok" : sb === "3" ? "info" : sb === "4" ? "warn" : sb === "5" ? "err" : "muted"}">${session.status_code}</span>`
            : `<span class="badge muted">pending</span>`);
      const respSize = fmtBytes(session.response_body_preview?.size);

      els.detailPane.innerHTML = `
        <div class="detail-header">
          <h2>${escapeHtml(session.method)} ${escapeHtml(session.host)}:${session.port}</h2>
          <div class="path">${escapeHtml(session.path)}</div>
          <div class="meta">
            ${statusBadge}
            <span>${escapeHtml(fmtDur(session.duration_ms))}</span>
            <span>·</span><span>${escapeHtml(respSize)}</span>
            <span>·</span><span>${escapeHtml(primary || ip || "-")}</span>
          </div>
          <div class="ec-detail-actions">
            <button class="ec-btn primary" data-detail-act="copy-curl">
              <svg class="ic"><use href="#ic-terminal"/></svg> 复制 cURL
            </button>
            <button class="ec-btn" data-detail-act="copy-url">
              <svg class="ic"><use href="#ic-link"/></svg> 复制 URL
            </button>
            <button class="ec-btn" data-detail-act="mute" title="屏蔽该 host 的全部请求">
              <svg class="ic"><use href="#ic-ban"/></svg> 屏蔽
            </button>
            <button class="ec-btn" data-detail-act="star" data-on="${isStarred}">
              <svg class="ic"><use href="#${isStarred ? 'ic-star-fill' : 'ic-star'}"/></svg> ${isStarred ? '已收藏' : '收藏'}
            </button>
            <span class="ec-spacer"></span>
            <button class="ec-btn" data-detail-act="more">
              更多 <svg class="ic"><use href="#ic-chevron-down"/></svg>
            </button>
            <span class="ec-meta-time">${escapeHtml(fmtTime(session.started_at))}</span>
          </div>
        </div>
        <div class="tabs" id="tabs">
          <button data-tab="overview" aria-selected="${state.activeTab === 'overview'}" type="button">概览</button>
          <button data-tab="headers"  aria-selected="${state.activeTab === 'headers'}"  type="button">Headers</button>
          <button data-tab="reqbody"  aria-selected="${state.activeTab === 'reqbody'}"  type="button">请求 Body</button>
          <button data-tab="respbody" aria-selected="${state.activeTab === 'respbody'}" type="button">响应 Body</button>
          ${shouldShowPreviewTab(session) ? `<button data-tab="preview" aria-selected="${state.activeTab === 'preview'}" type="button">预览</button>` : ''}
          <button data-tab="timing"   aria-selected="${state.activeTab === 'timing'}"   type="button">耗时</button>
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
      els.detailPane.querySelector('.ec-detail-actions').addEventListener('click', (e) => {
        const btn = e.target.closest('[data-detail-act]');
        if (!btn) return;
        handleDetailAction(btn.dataset.detailAct, session, btn);
      });
      renderTabBody(session);
    }

    function shouldShowPreviewTab(session) {
      const ct = session.response_content_type
        ?? (session.response_headers || []).find(h => h.name.toLowerCase() === 'content-type')?.value?.split(';')[0]?.trim()?.toLowerCase()
        ?? '';
      return ct.startsWith('image/') || ct.startsWith('video/') || ct.startsWith('audio/')
          || ct.startsWith('font/') || ct.startsWith('application/font') || ct === 'application/pdf';
    }

    function handleDetailAction(act, session, btn) {
      switch (act) {
        case 'copy-url':
          navigator.clipboard.writeText(`${session.scheme}://${session.host}:${session.port}${session.path}`);
          flashCopied(btn, '已复制 URL'); break;
        case 'copy-curl':
          navigator.clipboard.writeText(sessionToCurl(session));
          flashCopied(btn, '已复制 cURL'); break;
        case 'mute':
          showToast(`屏蔽 ${session.host}（实现在 task 18）`); break;
        case 'star':
          dispatch({ type: 'pref/toggleStar', id: session.id });
          state.starred = getState().starred;
          renderDetail(session);
          applyFilterAndRender();
          showToast(state.starred.has(session.id) ? '已收藏' : '已取消收藏');
          break;
        case 'more':
          showMoreMenu(btn, session); break;
        default: console.warn('unhandled detail action', act);
      }
    }

    function flashCopied(btn, msg) {
      const original = btn.innerHTML;
      btn.innerHTML = '<svg class="ic"><use href="#ic-clipboard"/></svg> 已复制 ✓';
      setTimeout(() => { btn.innerHTML = original; }, 800);
      showToast(msg);
    }

    function showMoreMenu(btn, session) {
      const items = [[
        { icon: 'ic-clipboard',     label: '复制响应',        act: 'more-copy-resp' },
        { icon: 'ic-terminal',      label: '复制为 cURL（含 -k）', act: 'more-copy-curl-k' },
        { icon: 'ic-terminal',      label: '复制为 HTTPie',    act: 'more-copy-httpie' },
        { icon: 'ic-code',          label: '复制为 fetch (JS)', act: 'more-copy-fetch' },
        { icon: 'ic-external-link', label: '在新窗口打开',     act: 'more-open-new' },
      ], [
        { icon: 'ic-download',      label: '导出为 JSON',      act: 'more-export-json' },
        { icon: 'ic-download',      label: '导出为 HAR',       act: 'more-export-har' },
      ]];
      const rect = btn.getBoundingClientRect();
      ROW_MORE._session = session;
      showCtxAt(ROW_MORE, items, rect.left, rect.bottom + 4);
      ROW_MORE.onclick = (e) => {
        const it = e.target.closest('[data-act]');
        if (!it) return;
        handleMoreAction(it.dataset.act, ROW_MORE._session);
        hideCtx();
      };
    }

    function handleMoreAction(act, s) {
      const url = `${s.scheme}://${s.host}:${s.port}${s.path}`;
      switch (act) {
        case 'more-copy-resp':
          navigator.clipboard.writeText(s.response_body_preview?.text ?? '');
          showToast(`已复制响应 (${s.response_body_preview?.text?.length ?? 0} 字符)`); break;
        case 'more-copy-curl-k':
          navigator.clipboard.writeText(sessionToCurl(s).replace('curl ', 'curl -k '));
          showToast('已复制 cURL（含 -k）'); break;
        case 'more-copy-httpie':
          navigator.clipboard.writeText(sessionToHttpie(s));
          showToast('已复制 HTTPie'); break;
        case 'more-copy-fetch':
          navigator.clipboard.writeText(sessionToFetch(s));
          showToast('已复制 fetch (JS)'); break;
        case 'more-open-new':
          if (s.method === 'GET') window.open(url, '_blank');
          else showToast('仅 GET 请求支持新窗口打开'); break;
        case 'more-export-json':
          window.open('/__easy_charles_api/export?format=json', '_blank'); break;
        case 'more-export-har':
          window.open('/__easy_charles_api/export?format=har', '_blank'); break;
      }
    }

    function sessionToHttpie(s) {
      const url = `${s.scheme}://${s.host}:${s.port}${s.path}`;
      const parts = ['http', s.method, `'${url}'`];
      for (const h of (s.request_headers || [])) parts.push(`'${h.name}:${h.value}'`);
      const body = s.request_body_preview;
      if (body && !body.is_binary && body.text && body.text !== '(empty)') {
        parts.push(`<<< '${body.text.replaceAll("'", "'\\''")}'`);
      }
      return parts.join(' ');
    }

    function sessionToFetch(s) {
      const url = `${s.scheme}://${s.host}:${s.port}${s.path}`;
      const headers = Object.fromEntries((s.request_headers || []).map(h => [h.name, h.value]));
      const body = s.request_body_preview;
      const init = { method: s.method, headers };
      if (body && !body.is_binary && body.text && body.text !== '(empty)') {
        init.body = body.text;
      }
      return `fetch(${JSON.stringify(url)}, ${JSON.stringify(init, null, 2)})`;
    }
```

- [ ] **Step 2: 同步重写 `renderTabBody` 处理新 tab 名**

找到 `function renderTabBody(session) { ... }`（约 738-775 行），整体替换为：

```javascript
    function renderTabBody(session) {
      const body = els.detailPane.querySelector("#tab-body");
      switch (state.activeTab) {
        case 'overview':
          body.innerHTML = `
            <div class="kv">
              <div>Session ID</div><div><code>${escapeHtml(session.id)}</code></div>
              <div>Started At</div><div>${escapeHtml(session.started_at)}</div>
              <div>Client</div><div>${escapeHtml(session.client_addr)}</div>
              <div>Duration</div><div>${escapeHtml(fmtDur(session.duration_ms))}</div>
              <div>Response Size</div><div>${escapeHtml(fmtBytes(session.response_body_preview?.size))}</div>
              <div>Content-Type</div><div>${escapeHtml(session.response_content_type ?? '-')}</div>
              <div>Error</div><div>${escapeHtml(session.error ?? "-")}</div>
            </div>
          `;
          break;
        case 'headers':
          body.innerHTML = renderHeadersBlock('请求 Headers', session.request_headers)
                         + renderHeadersBlock('响应 Headers', session.response_headers);
          break;
        case 'reqbody':
          body.innerHTML = renderBodyBlock(session.request_body_preview);
          break;
        case 'respbody':
          body.innerHTML = renderBodyBlock(session.response_body_preview);
          break;
        case 'preview':
          body.innerHTML = '<div class="muted">预览将在 task 14 接入</div>';
          break;
        case 'timing':
          body.innerHTML = `
            <div class="kv"><div>Duration</div><div>${escapeHtml(fmtDur(session.duration_ms))}</div></div>
            <p style="margin-top:14px;font-size:12px;color:var(--muted);">更详细的 DNS / Connect / TLS / TTFB 分解将在 v2 提供。</p>
          `;
          break;
      }
    }

    function renderHeadersBlock(title, headers) {
      return `
        <div class="block-title" style="font-size:11px;text-transform:uppercase;letter-spacing:.05em;color:var(--muted);margin:8px 0 6px;">${escapeHtml(title)}</div>
        <div class="headers-list">${(headers || []).map(h => `<div><span class="name">${escapeHtml(h.name)}</span>: <span class="value">${escapeHtml(h.value)}</span></div>`).join('') || `<div style="color:var(--muted);">(empty)</div>`}</div>
      `;
    }

    function renderBodyBlock(preview) {
      return `
        <div class="body-meta">${escapeHtml(bodySummary(preview))}</div>
        <pre class="code">${escapeHtml(formatBody(preview))}</pre>
      `;
    }
```

- [ ] **Step 3: 把 state.activeTab 默认值更新到新 tab 名**

找到 `state` 对象初始化处，把 `activeTab: "overview"` 不变（"overview" 仍兼容）。但要把 `activeTab` 在 `applyFilterAndRender` / 切换 session 时的兜底处理保护好——找到所有引用 `"request"` `"response"` 的地方搜索一下：

Run: `rg '"request"|"response"' crates/easy-charles-proxy/src/web/app.html`
Expected: 没有任何遗留（task 12 step 1 + step 2 已经全部替换）。

- [ ] **Step 4: 加 `.ec-detail-actions` CSS**

在 `<style>` 末尾追加：

```css
    /* ====== detail header actions (task 12) ====== */
    .ec-detail-actions {
      display: flex; align-items: center; gap: var(--ec-sp-2);
      margin-top: var(--ec-sp-3); flex-wrap: wrap;
    }
    .ec-meta-time { font-size: 11px; color: var(--muted); }
    /* ====== end task 12 ====== */
```

- [ ] **Step 5: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，选中一条请求。验证：

- 详情 header 下方出现操作栏：`[复制 cURL]` (主色) + `[复制 URL]` + `[屏蔽]` + `[收藏]` + `[更多 ▾]` + 时间
- 点 `复制 cURL` → 按钮短暂变 `已复制 ✓`，800ms 复原；toast 提示
- 点 `收藏` → 按钮变 `已收藏`（实心星图标），表格行首出现 ⭐
- 点 `更多 ▾` → 弹出 popover：`复制响应 / 复制为 cURL（含 -k） / HTTPie / fetch (JS) / 在新窗口打开 / 导出 JSON / 导出 HAR`
- tab 名变成：`概览 / Headers / 请求 Body / 响应 Body / 预览 / 耗时`
- 选中一条响应是 image/* 的 session → 才出现"预览" tab；JSON / HTML 没有
- 切到 Headers tab 显示分组的请求/响应 headers
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 6: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): promote cURL/URL/mute/star to detail header, add 'more ▾'

Detail header now exposes 4 main actions + a 'more ▾' popover for HTTPie /
fetch / cURL-k / open-in-new-tab / export. Tabs split into 概览/Headers/
请求 Body/响应 Body/预览/耗时 (preview only when mime is image/video/font/etc).
Mute still placeholder until task 18."
```

---

## Task 13: JSON 树视图 + 全展开收 + 体内搜索 + 复制 path

**Why:** spec 核心 P4。当前 body 用 `JSON.stringify(_, null, 2)` 后塞进 `<pre>`，看大 JSON 时无法折叠、无法定位。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 实现 `buildJsonNodes` + 单测（console 跑）**

在 `<script>` 内、`fmtBytes` 函数之后追加：

```javascript
    // ===== json tree (task 13) ===================================
    /** Walk a parsed JSON value into a flat array of nodes. */
    function buildJsonNodes(value, opts = { defaultExpandDepth: 2 }) {
      const nodes = [];
      function walk(node, key, depth, parentPath) {
        const path = computeJsonPath(parentPath, key);
        if (Array.isArray(node)) {
          const n = { type: 'array', key, depth, path, childrenCount: node.length, collapsed: depth >= opts.defaultExpandDepth };
          nodes.push(n);
          if (!n.collapsed || true /* always walk; rendering controls visibility */) {
            for (let i = 0; i < node.length; i++) walk(node[i], i, depth + 1, path);
          }
          nodes.push({ type: 'array-end', depth, path });
        } else if (node !== null && typeof node === 'object') {
          const keys = Object.keys(node);
          const n = { type: 'object', key, depth, path, childrenCount: keys.length, collapsed: depth >= opts.defaultExpandDepth };
          nodes.push(n);
          for (const k of keys) walk(node[k], k, depth + 1, path);
          nodes.push({ type: 'object-end', depth, path });
        } else {
          const t = node === null ? 'null'
                  : typeof node === 'boolean' ? 'bool'
                  : typeof node === 'number' ? 'number'
                  : 'string';
          nodes.push({ type: t, key, depth, path, value: node });
        }
      }
      walk(value, null, 0, '');
      return nodes;
    }

    function computeJsonPath(parent, key) {
      if (key == null) return '';
      if (typeof key === 'number') return `${parent}[${key}]`;
      // bare-key 兼容：合法 JS identifier 直接 .key，否则用 ["key"]
      if (/^[A-Za-z_$][A-Za-z0-9_$]*$/.test(key)) return `${parent}.${key}`;
      return `${parent}[${JSON.stringify(key)}]`;
    }

    /** Compute which nodes are visible given current `collapsed` flags. */
    function visibleJsonNodes(nodes) {
      const out = [];
      let collapsedDepth = -1;
      for (const n of nodes) {
        if (collapsedDepth >= 0) {
          if ((n.type === 'object-end' || n.type === 'array-end') && n.depth === collapsedDepth) {
            collapsedDepth = -1;
          }
          continue;
        }
        out.push(n);
        if ((n.type === 'object' || n.type === 'array') && n.collapsed) {
          collapsedDepth = n.depth;
        }
      }
      return out;
    }
    // ===== end json tree =========================================
```

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`，console：

```js
const ns = buildJsonNodes({ a: 1, b: [10, 20, { c: 'd' }] });
ns.length                 // 应为 ~9（object/key1/array/3 children/object/.../...)
visibleJsonNodes(ns).filter(n => n.type === 'object' || n.type === 'array').map(n => n.path)
// 应包含 ''、'.b'，'.b[2]' 因为 depth>=2 collapsed 不可见
computeJsonPath('.data', 'users') // '.data.users'
computeJsonPath('.data.users', 0) // '.data.users[0]'
computeJsonPath('', 'with space')  // '["with space"]'
```

OK 才继续。

- [ ] **Step 2: 实现 `renderJsonTree` 与渲染函数**

继续在 `<script>` 内追加：

```javascript
    function renderJsonTree(rawText, container) {
      let parsed;
      try { parsed = JSON.parse(rawText); } catch (e) {
        container.innerHTML = `<pre class="code">${escapeHtml(rawText)}</pre><div class="muted">非 JSON：解析失败（${escapeHtml(e.message)}）</div>`;
        return;
      }
      const nodes = buildJsonNodes(parsed, { defaultExpandDepth: 2 });
      const tree = { nodes, mode: 'tree', search: '' };
      container.dataset.jsonTreeMode = 'tree';
      container.innerHTML = `
        <div class="ec-json-toolbar">
          <div class="seg">
            <button data-jact="view-tree" aria-pressed="true">树形</button>
            <button data-jact="view-raw" aria-pressed="false">原始</button>
          </div>
          <button class="ec-btn" data-jact="expand"><svg class="ic"><use href="#ic-expand"/></svg> 全展开</button>
          <button class="ec-btn" data-jact="collapse"><svg class="ic"><use href="#ic-collapse"/></svg> 全收起</button>
          <button class="ec-btn" data-jact="copy-all"><svg class="ic"><use href="#ic-clipboard"/></svg> 复制全部 JSON</button>
          <input class="ec-json-search" placeholder="在体内搜索...">
          <span class="ec-json-search-count muted" hidden>0 / 0</span>
        </div>
        ${nodes.length > 200 ? `<div class="ec-json-banner muted">数据量较大（${nodes.filter(n => n.type !== 'object-end' && n.type !== 'array-end').length} 节点），已默认折叠超出 2 层。点击"全展开"查看全部。</div>` : ''}
        <div class="ec-json-tree" id="ec-json-tree"></div>
        <pre class="code" id="ec-json-raw" style="display:none">${escapeHtml(JSON.stringify(parsed, null, 2))}</pre>
      `;
      const treeEl = container.querySelector('#ec-json-tree');
      const rawEl = container.querySelector('#ec-json-raw');
      const search = container.querySelector('.ec-json-search');
      const countEl = container.querySelector('.ec-json-search-count');

      function paint() {
        const visible = visibleJsonNodes(tree.nodes);
        const matches = tree.search
          ? visible.filter(n => nodeMatches(n, tree.search))
          : [];
        const matchPaths = new Set(matches.map(m => m.path));
        treeEl.innerHTML = visible.map(n => renderJsonNodeRow(n, matchPaths.has(n.path))).join('');
        if (tree.search) { countEl.hidden = false; countEl.textContent = `${matches.length} 命中`; }
        else { countEl.hidden = true; }
      }
      paint();

      container.querySelector('.ec-json-toolbar').addEventListener('click', (e) => {
        const btn = e.target.closest('[data-jact]');
        if (!btn) return;
        const j = btn.dataset.jact;
        if (j === 'expand')   { tree.nodes.forEach(n => { if (n.type === 'object' || n.type === 'array') n.collapsed = false; }); paint(); }
        if (j === 'collapse') { tree.nodes.forEach(n => { if ((n.type === 'object' || n.type === 'array') && n.depth > 0) n.collapsed = true; }); paint(); }
        if (j === 'copy-all') { navigator.clipboard.writeText(JSON.stringify(parsed, null, 2)); showToast('已复制完整 JSON'); }
        if (j === 'view-tree') { treeEl.style.display=''; rawEl.style.display='none'; container.querySelector('[data-jact="view-tree"]').setAttribute('aria-pressed','true'); container.querySelector('[data-jact="view-raw"]').setAttribute('aria-pressed','false'); }
        if (j === 'view-raw')  { treeEl.style.display='none'; rawEl.style.display=''; container.querySelector('[data-jact="view-tree"]').setAttribute('aria-pressed','false'); container.querySelector('[data-jact="view-raw"]').setAttribute('aria-pressed','true'); }
      });

      search.addEventListener('input', (e) => {
        tree.search = e.target.value.trim().toLowerCase();
        // 命中节点的所有祖先 path 强制展开
        if (tree.search) {
          for (const n of tree.nodes) if (nodeMatches(n, tree.search)) {
            for (const a of tree.nodes) if ((a.type === 'object' || a.type === 'array') && n.path.startsWith(a.path) && n.path !== a.path) a.collapsed = false;
          }
        }
        paint();
      });

      treeEl.addEventListener('click', (e) => {
        const toggle = e.target.closest('[data-toggle-path]');
        if (toggle) {
          const p = toggle.dataset.togglePath;
          for (const n of tree.nodes) if ((n.type === 'object' || n.type === 'array') && n.path === p) n.collapsed = !n.collapsed;
          paint();
          return;
        }
        const copy = e.target.closest('[data-copy-path]');
        if (copy) {
          const p = copy.dataset.copyPath;
          const node = tree.nodes.find(n => n.path === p);
          if (node) {
            const text = node.type === 'string' ? node.value
                       : node.type === 'object' || node.type === 'array' ? '(complex)'
                       : String(node.value);
            navigator.clipboard.writeText(text);
            showToast(`已复制 ${p || '(根)'}`);
          }
        }
      });
    }

    function nodeMatches(n, q) {
      if (n.type === 'object-end' || n.type === 'array-end') return false;
      if (String(n.key ?? '').toLowerCase().includes(q)) return true;
      if (n.value !== undefined && String(n.value).toLowerCase().includes(q)) return true;
      return false;
    }

    function renderJsonNodeRow(n, matched) {
      const indent = '  '.repeat(n.depth);
      const cls = matched ? 'match' : '';
      if (n.type === 'object' || n.type === 'array') {
        const tri = n.collapsed ? 'ic-chevron-right' : 'ic-chevron-down';
        const open = n.type === 'object' ? '{' : '[';
        const summary = n.type === 'object'
          ? `<span class="muted">{${n.childrenCount} keys}</span>`
          : `<span class="muted">[${n.childrenCount} items]</span>`;
        const keyPart = n.key != null ? `<span class="json-key">"${escapeHtml(String(n.key))}"</span>: ` : '';
        return `<div class="json-row ${cls}"><span class="indent">${indent}</span><button class="json-toggle" data-toggle-path="${escapeHtml(n.path)}"><svg class="ic"><use href="#${tri}"/></svg></button>${keyPart}${n.collapsed ? summary : open}<button class="json-copy" data-copy-path="${escapeHtml(n.path)}" title="复制路径">·</button></div>`;
      }
      if (n.type === 'object-end') return `<div class="json-row"><span class="indent">${indent}</span>}</div>`;
      if (n.type === 'array-end')  return `<div class="json-row"><span class="indent">${indent}</span>]</div>`;
      // primitive
      const valHtml = n.type === 'string' ? `<span class="json-string">"${escapeHtml(n.value)}"</span>`
                    : n.type === 'number' ? `<span class="json-number">${escapeHtml(String(n.value))}</span>`
                    : n.type === 'bool'   ? `<span class="json-bool">${escapeHtml(String(n.value))}</span>`
                    :                       `<span class="json-null">null</span>`;
      const keyPart = n.key != null ? `<span class="json-key">"${escapeHtml(String(n.key))}"</span>: ` : '';
      return `<div class="json-row ${cls}"><span class="indent">${indent}</span>${keyPart}${valHtml}<button class="json-copy" data-copy-path="${escapeHtml(n.path)}" title="复制值">·</button></div>`;
    }
```

- [ ] **Step 3: 在 `renderBodyBlock` 里调用树视图**

把 task 12 写过的 `renderBodyBlock` 函数替换为：

```javascript
    function renderBodyBlock(preview) {
      if (!preview || !preview.text) {
        return `<div class="body-meta">${escapeHtml(bodySummary(preview))}</div><pre class="code">(empty)</pre>`;
      }
      const isJsonish = !preview.is_binary && /^[\s]*[\{\[]/.test(preview.text);
      if (isJsonish) {
        return `
          <div class="body-meta">${escapeHtml(bodySummary(preview))}</div>
          <div class="ec-json-host" id="ec-json-host"></div>
          <script>void 0;</` + `script>
        `;
        // host 节点会在 renderTabBody 之后被 mountJsonTreeIfNeeded 填充
      }
      return `
        <div class="body-meta">${escapeHtml(bodySummary(preview))}</div>
        <pre class="code">${escapeHtml(formatBody(preview))}</pre>
      `;
    }
```

> `<script>void 0;</` + `script>` 是 HTML 字符串里嵌入 `</script>` 的安全 trick，避免提前终结外层 script。

然后在 `renderTabBody` 末尾（switch 之后）追加：

```javascript
      mountJsonTreeIfNeeded(session);
```

并在 `<script>` 内追加：

```javascript
    function mountJsonTreeIfNeeded(session) {
      const host = els.detailPane.querySelector('#ec-json-host');
      if (!host) return;
      const preview = state.activeTab === 'reqbody' ? session.request_body_preview : session.response_body_preview;
      if (preview?.text) renderJsonTree(preview.text, host);
    }
```

- [ ] **Step 4: JSON 树 CSS**

在 `<style>` 末尾追加：

```css
    /* ====== json tree (task 13) ====== */
    .ec-json-toolbar {
      display: flex; align-items: center; gap: var(--ec-sp-2);
      padding: var(--ec-sp-2) 0; flex-wrap: wrap;
    }
    .ec-json-toolbar .ec-json-search {
      flex: 1; min-width: 120px; height: 26px; padding: 0 8px;
      border: 1px solid var(--border); border-radius: 6px;
      background: var(--surface); color: var(--text); font: inherit; font-size: 12px;
    }
    .ec-json-banner {
      padding: 6px 10px; margin-bottom: 8px;
      background: var(--accent-soft); color: var(--accent);
      border-left: 3px solid var(--accent); border-radius: 4px; font-size: 11px;
    }
    .ec-json-tree {
      font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
      font-size: 12px; line-height: 1.7;
      background: var(--code-bg); color: var(--code-fg);
      border: 1px solid var(--border); border-radius: 8px;
      padding: 8px 10px; overflow-x: auto;
    }
    .json-row { display: flex; align-items: baseline; }
    .json-row.match { background: rgba(255,235,59,0.15); border-radius: 3px; }
    .json-row .indent { white-space: pre; }
    .json-toggle { background: transparent; border: 0; color: var(--muted); cursor: pointer; padding: 0 4px; }
    .json-toggle .ic { width: 10px; height: 10px; }
    .json-key    { color: var(--accent); }
    .json-string { color: var(--ok); }
    .json-number { color: #a855f7; }
    .json-bool, .json-null { color: var(--muted); }
    .json-copy {
      background: transparent; border: 0; color: var(--muted); cursor: pointer;
      opacity: 0; margin-left: 6px; padding: 0 4px;
    }
    .json-row:hover .json-copy { opacity: 1; }
    /* ====== end json tree ====== */
```

- [ ] **Step 5: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，找一条响应是 JSON 的请求（任意 API 响应）。验证：

- 切到"响应 Body" tab → 看到工具条 `[树形 / 原始] [全展开] [全收起] [复制全部] [搜索框]` + 树
- 默认展开 2 层；更深的节点折叠
- 点 ▸ 三角 → 该节点展开；点 ▾ → 折叠
- 点 `全展开` → 全部节点展开；`全收起` → 仅根级展开
- 点 `复制全部 JSON` → 剪贴板有 pretty-printed 全文
- 在搜索框输入一个 key 名称 → 命中节点高亮黄色 + 自动展开祖先
- hover 任意行 → 末尾出现 `·` 微按钮 → 点击复制该值（toast 显示 jq path）
- 切到"原始" → 显示纯 pre + `JSON.stringify(_, null, 2)`
- 切到一条响应是 HTML 的请求 → 不进入树视图，仍是 `<pre>`
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 6: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): JSON tree view with collapse/expand/search/jq-path copy

Auto-detects JSON bodies, builds a flat node list, default-collapses
nodes deeper than 2. Toolbar provides 树形/原始 toggle, expand/collapse
all, copy-all, and in-body search that highlights matches and
auto-expands ancestors. Per-row '·' button copies the jq-style path."
```

---

## Task 14: 媒体预览 Tab（image / video / audio / font / pdf）

**Why:** spec P5。响应是图片 / 字体 / 视频时直接内联看，避免下载到本地再打开。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 实现 `renderPreviewTabContent`**

在 `<script>` 内、紧接 `mountJsonTreeIfNeeded` 之后追加：

```javascript
    // ===== media preview (task 14) ===============================
    function renderPreviewTabContent(session) {
      const ct = session.response_content_type ?? '';
      const url = `/__easy_charles_api/sessions/${encodeURIComponent(session.id)}/body?dir=resp&inline=1`;
      const trunc = session.response_body_preview?.truncated;
      const truncBanner = trunc
        ? `<div class="ec-json-banner">已截断 ${session.response_body_preview.text?.length ?? '?'} / ${session.response_body_preview.size} 字节，预览可能不完整。<a href="${url.replace('inline=1', 'inline=0')}">下载完整 body</a></div>`
        : '';
      const dl = `<a class="ec-btn" href="${url.replace('inline=1', 'inline=0')}" download="${session.id}-resp.bin"><svg class="ic"><use href="#ic-download"/></svg> 下载</a>`;
      const newWin = `<a class="ec-btn" href="${url}" target="_blank"><svg class="ic"><use href="#ic-external-link"/></svg> 在新窗口打开</a>`;

      if (ct.startsWith('image/')) {
        return `${truncBanner}
          <div class="ec-preview img">
            <img id="ec-preview-img" src="${url}" alt="response">
            <div class="ec-preview-meta muted">
              <span id="ec-preview-dim">加载中...</span> · ${escapeHtml(fmtBytes(session.response_body_preview?.size))} · ${escapeHtml(ct)}
            </div>
            <div class="ec-preview-actions">${dl}${newWin}</div>
          </div>
          <script>document.getElementById('ec-preview-img')?.addEventListener('load', (e) => { document.getElementById('ec-preview-dim').textContent = e.target.naturalWidth + '×' + e.target.naturalHeight; });</` + `script>
        `;
      }
      if (ct.startsWith('video/')) {
        return `${truncBanner}<video controls preload="metadata" src="${url}" style="max-width:100%"></video><div class="ec-preview-actions">${dl}${newWin}</div>`;
      }
      if (ct.startsWith('audio/')) {
        return `${truncBanner}<audio controls src="${url}"></audio><div class="ec-preview-actions">${dl}${newWin}</div>`;
      }
      if (ct.startsWith('font/') || ct.startsWith('application/font')) {
        const family = `ec-fp-${session.id}`;
        const fmt = ct.includes('woff2') ? 'woff2' : ct.includes('woff') ? 'woff' : ct.includes('ttf') ? 'truetype' : 'opentype';
        return `${truncBanner}
          <style>@font-face { font-family: '${family}'; src: url('${url}') format('${fmt}'); }</style>
          <div class="ec-font-sample" style="font-family:'${family}', sans-serif; font-size: 24px; line-height: 1.6;">
            The quick brown fox jumps over the lazy dog<br>
            中文示例文本：你好，世界 0123456789
          </div>
          <div class="ec-preview-meta muted">${escapeHtml(ct)} · ${escapeHtml(fmtBytes(session.response_body_preview?.size))}</div>
          <div class="ec-preview-actions">${dl}${newWin}</div>
        `;
      }
      if (ct === 'application/pdf') {
        return `${truncBanner}<embed src="${url}" type="application/pdf" style="width:100%; height:600px"><div class="ec-preview-actions">${dl}${newWin}</div>`;
      }
      return `<div class="muted">该响应类型暂不支持预览（${escapeHtml(ct)}）</div>`;
    }
    // ===== end media preview =====================================
```

- [ ] **Step 2: 在 `renderTabBody` 的 `case 'preview':` 里调用**

把 task 12 写过的 `case 'preview':` 分支替换为：

```javascript
        case 'preview':
          body.innerHTML = renderPreviewTabContent(session);
          break;
```

- [ ] **Step 3: 加预览相关 CSS**

在 `<style>` 末尾追加：

```css
    /* ====== media preview (task 14) ====== */
    .ec-preview { display: flex; flex-direction: column; gap: var(--ec-sp-3); align-items: center; padding: var(--ec-sp-3) 0; }
    .ec-preview.img img { max-width: 100%; max-height: 70vh; border: 1px solid var(--border); border-radius: 6px; box-shadow: var(--ec-shadow-pop); background: repeating-conic-gradient(#e5e7eb 0 25%, transparent 0 50%) 0 / 16px 16px; }
    .ec-preview-meta { font-size: 11px; }
    .ec-preview-actions { display: flex; gap: var(--ec-sp-2); }
    .ec-font-sample { padding: 16px; border: 1px solid var(--border); border-radius: 6px; background: var(--surface); }
    /* ====== end task 14 ====== */
```

- [ ] **Step 4: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，让设备访问任意页面（一定会有图片资源）。

验证：

- 选中一条响应是 image/png 或 image/jpeg 的请求 → 详情多出"预览" tab
- 切到"预览" → 看到图片，下方有 `${宽}×${高} · ${size} · image/png`
- 点 `下载` → 浏览器下载对话框出现，文件名 `<id>-resp.bin`
- 点 `在新窗口打开` → 新 tab 打开，显示原图
- 选中一条 video / audio / font 资源 → 各自的内联预览能播放 / 渲染
- 选中一条 JSON / HTML 响应 → 没有"预览" tab
- DevTools Network 面板能看到 `GET /__easy_charles_api/sessions/<id>/body?dir=resp&inline=1`，响应头里 `X-Content-Type-Options: nosniff` 存在
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): inline preview tab for images / video / audio / fonts / pdf

Tab appears only when response Content-Type matches a previewable mime.
Uses the new /sessions/<id>/body?inline=1 endpoint so browsers render
the bytes natively. Truncated bodies show a banner + 'download full body'
link. Image preview reports natural width × height once loaded."
```

---

## Task 15: 字段语法搜索 (`host:`、`status:`、`mime:`、`device:`、`method:`)

**Why:** spec P2。直接在搜索框写 `status:5xx mime:json` 这样的表达式，前端 lex / parse 后下沉到 `/sessions?...`。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 实现 `parseSearch` + 单测**

在 `<script>` 内、`fmtBytes` 之后追加（注意要加在 task 9 的 `classifyType` 之前或之后都行）：

```javascript
    // ===== search lexer (task 15) ================================
    const MIME_ALIAS = {
      json: ['application/json'],
      html: ['text/html'],
      css:  ['text/css'],
      js:   ['application/javascript', 'text/javascript'],
      img:  ['image/'],
      image: ['image/'],
      video: ['video/'],
      audio: ['audio/'],
      font: ['font/', 'application/font-'],
      xml:  ['application/xml', 'text/xml'],
      form: ['application/x-www-form-urlencoded', 'multipart/form-data'],
    };

    function parseSearch(input) {
      const tokens = (input || '').split(/\s+/).filter(Boolean);
      const out = { host: [], path: [], method: [], status: [], status_class: [], mime: [], device: [], hasOr: false };
      for (const tok of tokens) {
        if (tok.toUpperCase() === 'OR') { out.hasOr = true; continue; }
        const m = tok.match(/^([a-z]+):(.+)$/i);
        if (m) {
          const key = m[1].toLowerCase();
          const val = m[2];
          if (key === 'status' && /^[2-5]xx$/i.test(val)) out.status_class.push(val[0]);
          else if (key === 'status') out.status.push(val);
          else if (key === 'host')   out.host.push(val);
          else if (key === 'path')   out.path.push(val);
          else if (key === 'method') out.method.push(val);
          else if (key === 'device') out.device.push(val);
          else if (key === 'mime')   out.mime.push(val);
          else                       out.host.push(tok); // 未知前缀回退到 host 子串
        } else {
          out.host.push(tok); // 裸串走 host 子串
        }
      }
      return out;
    }

    function buildQueryFromSearch(parsed) {
      const params = [];
      if (parsed.host.length)   params.push(`host=${encodeURIComponent(parsed.host[0])}`); // 仅取首个（后端 host 不支持 OR）
      if (parsed.path.length)   params.push(`path=${encodeURIComponent(parsed.path[0])}`);
      if (parsed.method.length) params.push(`method=${encodeURIComponent(parsed.method[0])}`);
      if (parsed.status.length) params.push(`status=${encodeURIComponent(parsed.status[0])}`);
      if (parsed.status_class.length) params.push(`status_class=${encodeURIComponent(parsed.status_class[0])}`);
      for (const d of parsed.device) params.push(`device=${encodeURIComponent(d)}`);
      // mime 别名展开
      const mimes = [];
      for (const m of parsed.mime) {
        if (MIME_ALIAS[m.toLowerCase()]) mimes.push(...MIME_ALIAS[m.toLowerCase()]);
        else mimes.push(m);
      }
      for (const m of mimes) params.push(`mime=${encodeURIComponent(m)}`);
      return params.join('&');
    }
    // ===== end search lexer ======================================
```

Run server, console：

```js
parseSearch('host:api status:5xx mime:json')
// { host: ['api'], path: [], method: [], status: [], status_class: ['5'], mime: ['json'], device: [], hasOr: false }
buildQueryFromSearch(parseSearch('host:api status:5xx mime:json'))
// "host=api&status_class=5&mime=application%2Fjson"
buildQueryFromSearch(parseSearch('mime:img status:404'))
// "status=404&mime=image%2F"
buildQueryFromSearch(parseSearch('payment'))
// "host=payment"
parseSearch('a OR b').hasOr // true
```

- [ ] **Step 2: 替换 `buildSessionsQuery` + `applyFilterAndRender` 调用方**

找到现有 `buildSessionsQuery`（约 858 行）：

```javascript
    function buildSessionsQuery() {
      const ips = state.devices.filter(d => !state.offChips.has(d.ip)).map(d => d.ip);
      if (ips.length === 0 || ips.length === state.devices.length) return "";
      return ips.map(ip => `device=${encodeURIComponent(ip)}`).join("&");
    }
```

替换为：

```javascript
    function buildSessionsQuery() {
      const parts = [];
      const ips = state.devices.filter(d => !state.offChips.has(d.ip)).map(d => d.ip);
      if (ips.length && ips.length !== state.devices.length) {
        for (const ip of ips) parts.push(`device=${encodeURIComponent(ip)}`);
      }
      const parsed = parseSearch(state.search);
      const fromSearch = buildQueryFromSearch(parsed);
      if (fromSearch) parts.push(fromSearch);
      if (parsed.hasOr) {
        // 后端只支持 AND，OR 退化为 AND（先告警，避免静默错过用户预期）
        if (!parseSearch._warnedOr) { showToast('OR 暂未支持，已退化为 AND'); parseSearch._warnedOr = true; }
      }
      return parts.join('&');
    }
```

- [ ] **Step 3: 调整搜索 input 的 placeholder**

把 `<input id="search" type="search" placeholder="搜索 host / path / method / status">` 替换为：

```html
      <input id="search" type="search" placeholder="搜索：host:api  status:5xx  mime:json  device:192.168.31.55  method:POST">
```

- [ ] **Step 4: 让 search 输入触发 sessions 重拉**

找到 `els.search.addEventListener("input", (e) => { state.search = e.target.value; applyFilterAndRender(); });`，替换为：

```javascript
    els.search.addEventListener("input", (e) => {
      state.search = e.target.value;
      // 字段语法走后端 query；纯子串仍由本地 filter 兜底
      fetchSessions();
    });
```

- [ ] **Step 5: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，触发一些 GET / POST 请求 + 一些图片请求。

验证：

- 输入 `mime:json` → 列表立刻只显示 JSON 响应；DevTools Network 看到 `?mime=application%2Fjson` query
- 输入 `mime:img` → 只显示 image/* 响应
- 输入 `status:5xx` → 只显示 5xx
- 输入 `method:POST` → 只显示 POST
- 输入 `device:192.168.x.x` → 只显示该设备的请求
- 输入 `payment`（无前缀） → 走 host 子串，等价于 `host:payment`
- 输入 `mime:json status:200` → AND 组合
- 输入 `a OR b` → toast `OR 暂未支持，已退化为 AND`
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 6: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): field-prefix search syntax (host:/path:/status:/mime:/device:/method:)

Lexes the search box into typed tokens, expands mime aliases
(json/img/css/...) and pushes them to the /sessions query.
Bare tokens fall back to host substring (preserves old behavior).
'OR' detected but not yet supported by backend; toasts a warning."
```

---

## Task 16: 类型 chip 多选（toolbar 第二行）

**Why:** Spec 要求"一键过滤 JSON / 图片"，比每次手敲 `mime:json` 快得多。chip 状态持久化到 localStorage。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 加 toolbar 第二行 DOM**

找到现有 toolbar `<div class="toolbar">...</div>` 块（约 257-264 行），把它替换为：

```html
    <div class="toolbar">
      <input id="search" type="search" placeholder="搜索：host:api  status:5xx  mime:json  device:192.168.31.55  method:POST">
      <button class="clear-btn" id="clear-btn" type="button" title="清空所有 session"><svg class="ic"><use href="#ic-trash"/></svg> 清理</button>
      <div class="seg">
        <button id="seg-all" aria-pressed="true" type="button">全部 (0)</button>
        <button id="seg-err" aria-pressed="false" type="button">错误 (0)</button>
      </div>
      <button class="ec-btn" id="adv-filter-btn" type="button"><svg class="ic"><use href="#ic-filter"/></svg> 过滤</button>
      <button class="ec-btn" id="mute-rules-btn" type="button"><svg class="ic"><use href="#ic-ban"/></svg> 屏蔽规则 <span id="mute-count" class="muted"></span></button>
      <button class="ec-btn" id="follow-btn" type="button" data-on="true"><svg class="ic"><use href="#ic-arrow-down"/></svg> 跟随最新</button>
    </div>
    <div class="toolbar-row2" id="type-chips">
      <button class="type-chip" data-type="" data-on="true">全部</button>
      <button class="type-chip" data-type="api">API</button>
      <button class="type-chip" data-type="html">HTML</button>
      <button class="type-chip" data-type="js">JS</button>
      <button class="type-chip" data-type="css">CSS</button>
      <button class="type-chip" data-type="img">图片</button>
      <button class="type-chip" data-type="font">字体</button>
      <button class="type-chip" data-type="media">媒体</button>
      <button class="type-chip" data-type="other">其他</button>
    </div>
```

- [ ] **Step 2: 调整 grid 行数**

找到 `.app { display: grid; grid-template-rows: 44px 36px 1fr; height: 100vh; }`（约 55 行），把它替换为：

```css
    .app { display: grid; grid-template-rows: 44px 36px 30px 1fr; height: 100vh; }
```

- [ ] **Step 3: 加 chip CSS**

在 `<style>` 末尾追加：

```css
    /* ====== type chips (task 16) ====== */
    .toolbar-row2 {
      display: flex; align-items: center; gap: 6px;
      padding: 0 14px;
      background: var(--surface); border-bottom: 1px solid var(--border);
      overflow-x: auto;
    }
    .type-chip {
      flex: none; height: 22px; padding: 0 10px;
      background: var(--surface-2); color: var(--muted);
      border: 1px solid var(--border); border-radius: 11px;
      font-size: 11px; cursor: pointer;
      transition: all var(--ec-dur-fast) var(--ec-ease);
    }
    .type-chip:hover { color: var(--text); }
    .type-chip[data-on="true"] { background: var(--accent-soft); color: var(--accent); border-color: var(--accent); }
    /* ====== end task 16 ====== */
```

- [ ] **Step 4: 注册 reducer + 接事件**

在 `<script>` 内的 `defineReducer` 群追加：

```javascript
    defineReducer('view/toggleType', (s, a) => {
      const next = new Set(s.typeFilter);
      if (a.value === '') next.clear();
      else if (next.has(a.value)) next.delete(a.value);
      else next.add(a.value);
      return { ...s, typeFilter: next };
    }, { persist: ['typeFilter'] });
```

在脚本末尾的 `// ---------- init ----------` **之前**追加：

```javascript
    // ===== type chips wiring (task 16) ===========================
    const chipsRoot = document.getElementById('type-chips');
    chipsRoot.addEventListener('click', (e) => {
      const chip = e.target.closest('.type-chip');
      if (!chip) return;
      dispatch({ type: 'view/toggleType', value: chip.dataset.type });
      paintTypeChips();
      fetchSessions();
    });

    function paintTypeChips() {
      const set = getState().typeFilter;
      for (const chip of chipsRoot.querySelectorAll('.type-chip')) {
        const isAll = chip.dataset.type === '';
        const on = isAll ? set.size === 0 : set.has(chip.dataset.type);
        chip.dataset.on = String(on);
      }
    }
    // ===== end type chips =========================================
```

- [ ] **Step 5: 把 typeFilter 加入 sessions query**

在 `buildSessionsQuery` 函数（task 15 改过的版本）的开头追加：

```javascript
      const types = [...(getState().typeFilter ?? new Set())];
      const TYPE_TO_MIMES = {
        api:   ['application/json', 'application/x-www-form-urlencoded'],
        html:  ['text/html'],
        js:    ['application/javascript', 'text/javascript'],
        css:   ['text/css'],
        img:   ['image/'],
        font:  ['font/', 'application/font-'],
        media: ['video/', 'audio/'],
        other: [],  // "其他"是"以上都不是"，难以下推到后端单 query；前端兜底过滤
      };
      const typeMimeParts = [];
      let needsClientSideOtherFilter = false;
      for (const t of types) {
        if (t === 'other') needsClientSideOtherFilter = true;
        else for (const m of (TYPE_TO_MIMES[t] || [])) typeMimeParts.push(`mime=${encodeURIComponent(m)}`);
      }
      const parts = [...typeMimeParts];
```

> 注意：原来 `buildSessionsQuery` 第一行是 `const parts = [];`，现在改成 `const parts = [...typeMimeParts];`，并把后续逻辑保持不变。

`other` 类型的本地兜底过滤：在 `applyFilterAndRender` 函数 `const filtered = state.sessions.filter(s => { ... })` 的回调内部，最末加一段：

```javascript
        // task 16: "其他"类型本地兜底
        const types = state.typeFilter ?? getState().typeFilter ?? new Set();
        if (types.has('other')) {
          const ct = s.response_content_type ?? '';
          const isKnown = ct.startsWith('image/') || ct.startsWith('video/') || ct.startsWith('audio/')
                        || ct.startsWith('font/') || ct.startsWith('application/font')
                        || ct === 'application/json' || ct.endsWith('+json')
                        || ct === 'application/x-www-form-urlencoded'
                        || ct === 'text/html' || ct === 'text/css'
                        || ct === 'application/javascript' || ct === 'text/javascript';
          // 多选时 "other" 与其它类型 OR；如果命中其它类型已经被后端 mime= 过滤通过，这里就放行
          if (types.size === 1 && isKnown) return false; // 仅选了 other，过滤掉已知类型
        }
```

最后在初始化处调用一次 `paintTypeChips()`：在 `// ---------- init ----------` 区段（约 904 行）追加：

```javascript
    paintTypeChips();
```

- [ ] **Step 6: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，触发不同类型请求。

验证：

- toolbar 第二行有 9 个 chip：全部 / API / HTML / JS / CSS / 图片 / 字体 / 媒体 / 其他
- 默认"全部"高亮（accent-soft）
- 点 `图片` → 列表只剩图片；DevTools Network 看到 `?mime=image%2F`
- 点 `API` 同时也亮 → OR 组合，两类都显示
- 再点 `图片` → 取消选中，只剩 API
- 点 `全部` → 清空所有选择
- 刷新页面 → 之前的选择被恢复（localStorage 持久化）
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 7: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): type chips toolbar (API/HTML/JS/CSS/IMG/FNT/媒体/其他)

Toolbar gets a second row with 9 chips. Multi-select OR semantics; chips
expand to mime= query parameters and OR-combine with the existing search
box. '其他' is the negation of all known types and resolves client-side.
State persists to localStorage via the mini store."
```

---

## Task 17: 高级过滤抽屉（耗时 / 大小 / 时间窗口 / 状态码区间 / 方法）

**Why:** 类型 chip 之外的高级过滤（"慢请求"、"大包"、"最近 5 分钟"）通过抽屉收纳，不污染 toolbar。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 加抽屉 DOM 与 CSS**

在 `<body>` 末尾（`<div class="ec-popover" id="row-more-menu" ...>` 之后）追加：

```html
  <aside class="ec-drawer" id="adv-filter-drawer">
    <div class="ec-drawer-head">
      <strong>高级过滤</strong>
      <button class="ec-btn" data-act="reset" type="button">重置</button>
      <button class="ec-btn" data-act="close" type="button"><svg class="ic"><use href="#ic-x"/></svg></button>
    </div>
    <div class="ec-drawer-body">
      <label>耗时 ≥ <input id="adv-min-dur" type="number" min="0" step="50" placeholder="ms"></label>
      <label>响应大小 ≥ <input id="adv-min-size" type="number" min="0" step="1" placeholder="KB"></label>
      <label>状态码区间
        <span><label><input type="checkbox" data-class="2"> 2xx</label>
              <label><input type="checkbox" data-class="3"> 3xx</label>
              <label><input type="checkbox" data-class="4"> 4xx</label>
              <label><input type="checkbox" data-class="5"> 5xx</label></span>
      </label>
      <label>方法
        <span><label><input type="checkbox" data-method="GET"> GET</label>
              <label><input type="checkbox" data-method="POST"> POST</label>
              <label><input type="checkbox" data-method="PUT"> PUT</label>
              <label><input type="checkbox" data-method="DELETE"> DELETE</label></span>
      </label>
      <label>时间窗口
        <select id="adv-window">
          <option value="">不限</option>
          <option value="1">最近 1 分钟</option>
          <option value="5">最近 5 分钟</option>
          <option value="30">最近 30 分钟</option>
        </select>
      </label>
    </div>
  </aside>
```

在 `<style>` 末尾追加：

```css
    /* ====== drawer (task 17) ====== */
    .ec-drawer {
      position: fixed; top: 0; right: 0; bottom: 0; width: 380px;
      background: var(--surface); border-left: 1px solid var(--border);
      box-shadow: -4px 0 16px rgba(0,0,0,0.06);
      transform: translateX(100%);
      transition: transform var(--ec-dur-base) var(--ec-ease);
      z-index: 200; display: flex; flex-direction: column;
    }
    .ec-drawer[data-open="true"] { transform: translateX(0); }
    .ec-drawer-head { display: flex; align-items: center; gap: var(--ec-sp-2); padding: var(--ec-sp-3) var(--ec-sp-4); border-bottom: 1px solid var(--border); }
    .ec-drawer-head strong { flex: 1; font-size: 14px; }
    .ec-drawer-body { padding: var(--ec-sp-4); overflow-y: auto; display: flex; flex-direction: column; gap: var(--ec-sp-3); font-size: 13px; }
    .ec-drawer-body label { display: flex; flex-direction: column; gap: 4px; color: var(--muted); }
    .ec-drawer-body input[type="number"], .ec-drawer-body select {
      height: 28px; padding: 0 8px; border: 1px solid var(--border); border-radius: 6px;
      background: var(--surface); color: var(--text); font: inherit;
    }
    .ec-drawer-body span { display: flex; gap: 12px; flex-wrap: wrap; color: var(--text); }
    /* ====== end task 17 ====== */
```

- [ ] **Step 2: 接事件 + reducer**

`defineReducer` 群追加：

```javascript
    defineReducer('view/setAdvFilter', (s, a) => ({ ...s, advFilter: a.value }), { persist: ['advFilter'] });
```

在脚本接近 init 处追加：

```javascript
    // ===== adv filter drawer (task 17) ===========================
    const advDrawer = document.getElementById('adv-filter-drawer');
    document.getElementById('adv-filter-btn').addEventListener('click', () => {
      advDrawer.dataset.open = advDrawer.dataset.open === 'true' ? 'false' : 'true';
      if (advDrawer.dataset.open === 'true') hydrateAdvForm();
    });
    advDrawer.querySelector('[data-act="close"]').addEventListener('click', () => advDrawer.dataset.open = 'false');
    advDrawer.querySelector('[data-act="reset"]').addEventListener('click', () => {
      dispatch({ type: 'view/setAdvFilter', value: {} });
      hydrateAdvForm();
      fetchSessions();
    });
    document.getElementById('adv-min-dur').addEventListener('input', commitAdv);
    document.getElementById('adv-min-size').addEventListener('input', commitAdv);
    document.getElementById('adv-window').addEventListener('change', commitAdv);
    advDrawer.querySelectorAll('input[type="checkbox"]').forEach(cb => cb.addEventListener('change', commitAdv));

    function hydrateAdvForm() {
      const f = getState().advFilter ?? {};
      document.getElementById('adv-min-dur').value = f.minDurationMs ?? '';
      document.getElementById('adv-min-size').value = f.minSizeKb ?? '';
      document.getElementById('adv-window').value = f.windowMinutes ?? '';
      advDrawer.querySelectorAll('input[data-class]').forEach(cb => { cb.checked = (f.statusClasses ?? []).includes(cb.dataset.class); });
      advDrawer.querySelectorAll('input[data-method]').forEach(cb => { cb.checked = (f.methods ?? []).includes(cb.dataset.method); });
    }

    function commitAdv() {
      const f = {
        minDurationMs: numOrNull(document.getElementById('adv-min-dur').value),
        minSizeKb: numOrNull(document.getElementById('adv-min-size').value),
        windowMinutes: numOrNull(document.getElementById('adv-window').value),
        statusClasses: [...advDrawer.querySelectorAll('input[data-class]:checked')].map(cb => cb.dataset.class),
        methods: [...advDrawer.querySelectorAll('input[data-method]:checked')].map(cb => cb.dataset.method),
      };
      dispatch({ type: 'view/setAdvFilter', value: f });
      fetchSessions();
    }

    function numOrNull(v) { const n = Number(v); return Number.isFinite(n) && n > 0 ? n : null; }
    // ===== end adv filter ========================================
```

- [ ] **Step 3: 把 advFilter 加入 sessions query**

在 `buildSessionsQuery`（task 16 改过的版本）末尾、`return parts.join('&');` **之前**追加：

```javascript
      const f = getState().advFilter ?? {};
      if (f.minDurationMs)  parts.push(`min_duration_ms=${f.minDurationMs}`);
      if (f.minSizeKb)      parts.push(`min_size=${f.minSizeKb * 1024}`);
      if (f.windowMinutes) {
        const since = new Date(Date.now() - f.windowMinutes * 60000).toISOString();
        parts.push(`since=${encodeURIComponent(since)}`);
      }
      if (f.statusClasses?.length === 1) {
        parts.push(`status_class=${f.statusClasses[0]}`);
      } else if (f.statusClasses?.length > 1) {
        // 后端 status_class 单值；多选时只能拉全部 + 前端过滤（见 applyFilterAndRender）
      }
      if (f.methods?.length === 1) parts.push(`method=${encodeURIComponent(f.methods[0])}`);
      // 多选 method / status_class：后端不支持，留给 applyFilterAndRender 兜底
```

在 `applyFilterAndRender` 的 filter 回调里追加（与 task 16 的 other 检查并列）：

```javascript
        const adv = state.advFilter ?? getState().advFilter ?? {};
        if (adv.statusClasses?.length > 1) {
          const code = s.status_code;
          const cls = code != null ? String(Math.floor(code / 100)) : null;
          if (!adv.statusClasses.includes(cls)) return false;
        }
        if (adv.methods?.length > 1) {
          if (!adv.methods.includes(s.method)) return false;
        }
```

- [ ] **Step 4: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`。

验证：

- 点 toolbar `[过滤]` → 右侧抽屉滑入
- 输入 `耗时 ≥ 500` → 列表只剩慢请求；DevTools 看到 `min_duration_ms=500`
- 输入 `响应大小 ≥ 100`（KB）→ 看到 `min_size=102400`
- 选 `时间窗口 = 最近 5 分钟` → 看到 `since=...`
- 勾 `4xx` 和 `5xx` → 后端只下推 4xx，前端再筛 5xx；列表正确
- 单勾 `POST` → 看到 `method=POST`
- 点 `重置` → 表单清空，列表恢复
- 点 `[×]` → 抽屉关闭
- 刷新页面 → 抽屉里的数值还在
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): advanced filter drawer (duration / size / window / status / method)

A right-side slide-in drawer toggled by toolbar '过滤'. Single-value
predicates are pushed to the /sessions query (min_duration_ms, min_size,
since, status_class, method); multi-value status_class / method fall back
to client-side filtering since the backend takes single values."
```

---

## Task 18: 屏蔽规则数据 + 抽屉 UI（host / path / host_path）

**Why:** spec P3 核心。前面 task 10/11/12 都把"屏蔽"按钮 toast 占位，本 task 把它们接上数据层 + 抽屉 UI。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 加 reducer + helper**

`defineReducer` 群追加：

```javascript
    defineReducer('mute/add', (s, a) => {
      const dup = s.muteRules.some(r => r.kind === a.kind && r.pattern === a.pattern);
      if (dup) return s;
      const rule = { id: crypto.randomUUID(), kind: a.kind, pattern: a.pattern, enabled: true, note: a.note ?? '', createdAt: Date.now() };
      return { ...s, muteRules: [rule, ...s.muteRules] };
    }, { persist: ['muteRules'] });
    defineReducer('mute/remove', (s, a) => ({ ...s, muteRules: s.muteRules.filter(r => r.id !== a.id) }), { persist: ['muteRules'] });
    defineReducer('mute/toggle', (s, a) => ({ ...s, muteRules: s.muteRules.map(r => r.id === a.id ? { ...r, enabled: !r.enabled } : r) }), { persist: ['muteRules'] });
    defineReducer('mute/setNote', (s, a) => ({ ...s, muteRules: s.muteRules.map(r => r.id === a.id ? { ...r, note: a.note } : r) }), { persist: ['muteRules'] });
    defineReducer('mute/replaceAll', (s, a) => ({ ...s, muteRules: a.rules }), { persist: ['muteRules'] });
```

在 `<script>` 内追加 helper：

```javascript
    function isMuted(summary, rules) {
      for (const r of rules) {
        if (!r.enabled) continue;
        if (r.kind === 'host' && summary.host === r.pattern) return true;
        if (r.kind === 'path' && summary.path === r.pattern) return true;
        if (r.kind === 'host_path') {
          const [h, p] = r.pattern.split('\u0001');
          if (summary.host === h && summary.path === p) return true;
        }
      }
      return false;
    }
```

- [ ] **Step 2: 在 `applyFilterAndRender` 加屏蔽过滤**

在 `applyFilterAndRender` 的 `const filtered = state.sessions.filter(s => { ... })` 回调最开头追加：

```javascript
        const rules = state.muteRules ?? getState().muteRules ?? [];
        const muted = isMuted(s, rules);
        if (muted && (state.hideMuted ?? getState().hideMuted)) return false;
```

并把行模板里 `class="table-row"` 改为带 `is-muted` 标记：

```javascript
            <div class="table-row${(rules.length && !state.hideMuted && isMuted(s, rules)) ? ' is-muted' : ''}" ...>
```

> 注：上一行需要在 map 回调内多算一次 `muted` 变量，再传入模板。完整的处理可以放到 map 顶部：

```javascript
        const rules = state.muteRules ?? getState().muteRules ?? [];
        const filtered = state.sessions.filter(s => {
          // ...原有过滤逻辑...
        }).map(s => ({ s, muted: isMuted(s, rules) }));
        // 然后渲染时引用 ({s, muted}) => ...
```

为了不让 task 太大，这里给出**完整覆盖型**重写——把 `applyFilterAndRender` 函数整体替换为（合并 task 9/10/16/17/18 的所有逻辑）：

```javascript
    function applyFilterAndRender() {
      const onIPs = new Set(state.devices.filter(d => !state.offChips.has(d.ip)).map(d => d.ip));
      const q = state.search.trim().toLowerCase();
      const seg = state.segment;
      const rules = getState().muteRules ?? [];
      const hideMuted = getState().hideMuted ?? true;
      const types = getState().typeFilter ?? new Set();
      const adv = getState().advFilter ?? {};

      const filtered = state.sessions.filter(s => {
        const ip = ipFromAddr(s.client_addr);
        if (state.devices.length && onIPs.size && !onIPs.has(ip)) return false;
        if (q) {
          const hay = `${s.method} ${s.host} ${s.path} ${s.status_code ?? ""} ${s.error ?? ""}`.toLowerCase();
          // 字段语法已下推到后端；这里只在裸串无前缀时再做一次本地子串保险
          const hasPrefix = /^[a-z]+:/i.test(state.search.trim());
          if (!hasPrefix && !hay.includes(q)) return false;
        }
        if (seg === "err") {
          const isErr = !!s.error || (typeof s.status_code === "number" && s.status_code >= 400);
          if (!isErr) return false;
        }
        // task 16 'other'
        if (types.has('other')) {
          const ct = s.response_content_type ?? '';
          const isKnown = ct.startsWith('image/') || ct.startsWith('video/') || ct.startsWith('audio/')
                        || ct.startsWith('font/') || ct.startsWith('application/font')
                        || ct === 'application/json' || ct.endsWith('+json')
                        || ct === 'application/x-www-form-urlencoded'
                        || ct === 'text/html' || ct === 'text/css'
                        || ct === 'application/javascript' || ct === 'text/javascript';
          if (types.size === 1 && isKnown) return false;
        }
        // task 17 multi-status / multi-method
        if (adv.statusClasses?.length > 1) {
          const cls = s.status_code != null ? String(Math.floor(s.status_code / 100)) : null;
          if (!adv.statusClasses.includes(cls)) return false;
        }
        if (adv.methods?.length > 1) {
          if (!adv.methods.includes(s.method)) return false;
        }
        // task 18 mute
        if (hideMuted && isMuted(s, rules)) return false;
        return true;
      });

      const totalAll = state.sessions.length;
      const totalErr = state.sessions.filter(s => !!s.error || (typeof s.status_code === "number" && s.status_code >= 400)).length;
      const mutedCount = state.sessions.filter(s => isMuted(s, rules)).length;
      els.segAll.textContent = `全部 (${totalAll})`;
      els.segErr.textContent = `错误 (${totalErr})`;
      els.pollStatus.dataset.muted = mutedCount;

      els.tableBody.innerHTML = filtered.map(s => {
        const ip = ipFromAddr(s.client_addr);
        const { primary } = deviceLabel(ip);
        const sb = statusBucket(s);
        const mb = methodBucket(s.method);
        const status = s.error ? "ERR" : (s.status_code ?? "—");
        const t = classifyType(s);
        const size = fmtBytes(s.response_body_size);
        const isStarred = state.starred?.has(s.id);
        const muted = !hideMuted && isMuted(s, rules);
        return `
          <div class="table-row${muted ? ' is-muted' : ''}" data-id="${escapeHtml(s.id)}" data-host="${escapeHtml(s.host)}" data-path="${escapeHtml(s.path)}" data-method="${escapeHtml(s.method)}" data-mime="${escapeHtml(s.response_content_type ?? '')}" data-status="${escapeHtml(String(status))}" data-device="${escapeHtml(ip)}" aria-selected="${s.id === state.selectedId}">
            <div class="col-star">${isStarred ? '<svg class="ic"><use href="#ic-star-fill"/></svg>' : ''}</div>
            <div class="col-time">${escapeHtml(fmtTime(s.started_at))}</div>
            <div class="col-method" data-m="${mb}">${escapeHtml(s.method)}
              <div class="cell-hover for-method"><button data-act="filter-method">只看 ${escapeHtml(s.method)}</button></div>
            </div>
            <div class="col-type"><span class="type-badge ${t.cls}">${t.code}</span>
              <div class="cell-hover for-type"><button data-act="filter-type">只看此类型</button></div>
            </div>
            <div class="col-host">
              <b class="host-text">${escapeHtml(s.host)}</b><!--
           --><span class="path-text"> ${escapeHtml(s.path)}</span>
              <div class="cell-hover for-host">
                <button data-act="filter-host">只看此 host</button>
                <button data-act="mute-host">屏蔽此 host</button>
              </div>
              <div class="cell-hover for-path">
                <button data-act="filter-path">只看此 path</button>
                <button data-act="mute-path">屏蔽此 path</button>
              </div>
            </div>
            <div class="col-size">${escapeHtml(size)}</div>
            <div class="col-device">${escapeHtml(primary || ip)}
              <div class="cell-hover for-device"><button data-act="filter-device">只看此设备</button></div>
            </div>
            <div class="col-status" data-c="${sb}">${escapeHtml(String(status))}
              <div class="cell-hover for-status"><button data-act="filter-status">只看 ${escapeHtml(String(status))}</button></div>
            </div>
            <div class="col-dur">${escapeHtml(fmtDur(s.duration_ms))}</div>
            <div class="row-hover-actions">
              <button class="ec-btn" data-act="copy-url" title="复制 URL"><svg class="ic"><use href="#ic-link"/></svg></button>
              <button class="ec-btn" data-act="copy-curl" title="复制 cURL"><svg class="ic"><use href="#ic-terminal"/></svg></button>
              <button class="ec-btn" data-act="row-more" title="更多"><svg class="ic"><use href="#ic-chevron-down"/></svg></button>
            </div>
          </div>`;
      }).join("");

      els.tableBody.onclick = (e) => {
        const actBtn = e.target.closest('[data-act]');
        const row = e.target.closest('.table-row');
        if (!row) return;
        if (actBtn) { handleRowAction(actBtn.dataset.act, row); e.stopPropagation(); return; }
        selectSession(row.dataset.id);
      };
    }
```

- [ ] **Step 3: 把 row / ctx / detail 三处 mute 接通**

更新 `handleRowAction`：

```javascript
        case 'mute-host': addMuteAndToast({ kind: 'host', pattern: row.dataset.host }, `屏蔽 host ${row.dataset.host}`); break;
        case 'mute-path': addMuteAndToast({ kind: 'path', pattern: row.dataset.path }, `屏蔽 path ${row.dataset.path}`); break;
```

更新 `handleCtxAction`：

```javascript
        case 'ctx-mute-host': addMuteAndToast({ kind: 'host', pattern: ctx.host }, `屏蔽 host ${ctx.host}`); break;
        case 'ctx-mute-path': addMuteAndToast({ kind: 'path', pattern: ctx.path }, `屏蔽 path ${ctx.path}`); break;
```

更新 `handleDetailAction`：

```javascript
        case 'mute':
          addMuteAndToast({ kind: 'host', pattern: session.host }, `屏蔽 ${session.host}`); break;
```

然后在脚本里加 helper：

```javascript
    function addMuteAndToast(rule, msg) {
      dispatch({ type: 'mute/add', kind: rule.kind, pattern: rule.pattern });
      state.muteRules = getState().muteRules;
      applyFilterAndRender();
      updateMuteCount();
      showToastWithUndo(msg, () => {
        // undo: 找最近一条同 kind+pattern 的规则删掉
        const rules = getState().muteRules;
        const target = rules.find(r => r.kind === rule.kind && r.pattern === rule.pattern);
        if (target) { dispatch({ type: 'mute/remove', id: target.id }); applyFilterAndRender(); updateMuteCount(); }
      });
    }

    function showToastWithUndo(msg, onUndo) {
      const t = els.toast;
      t.innerHTML = `${escapeHtml(msg)} <button class="ec-toast-undo">撤销</button>`;
      t.classList.add('show');
      clearTimeout(showToast._t);
      const dismiss = () => t.classList.remove('show');
      showToast._t = setTimeout(dismiss, 3500);
      t.querySelector('.ec-toast-undo').onclick = () => { onUndo(); dismiss(); };
    }

    function updateMuteCount() {
      const n = (getState().muteRules ?? []).filter(r => r.enabled).length;
      const span = document.getElementById('mute-count');
      if (span) span.textContent = n ? `· ${n}` : '';
    }
```

- [ ] **Step 4: 实现屏蔽规则抽屉**

在 `<body>` 末尾追加：

```html
  <aside class="ec-drawer" id="mute-drawer">
    <div class="ec-drawer-head">
      <strong>屏蔽规则</strong>
      <label class="muted" style="font-size:11px"><input type="checkbox" id="mute-hide-toggle"> 隐藏被屏蔽</label>
      <button class="ec-btn" data-act="export" type="button"><svg class="ic"><use href="#ic-download"/></svg> 导出</button>
      <label class="ec-btn" style="cursor:pointer"><svg class="ic"><use href="#ic-clipboard"/></svg> 导入<input id="mute-import" type="file" accept="application/json" hidden></label>
      <button class="ec-btn" data-act="close" type="button"><svg class="ic"><use href="#ic-x"/></svg></button>
    </div>
    <div class="ec-drawer-body" id="mute-list"></div>
  </aside>
```

加事件 + 渲染：

```javascript
    // ===== mute drawer (task 18) =================================
    const muteDrawer = document.getElementById('mute-drawer');
    document.getElementById('mute-rules-btn').addEventListener('click', () => {
      muteDrawer.dataset.open = muteDrawer.dataset.open === 'true' ? 'false' : 'true';
      if (muteDrawer.dataset.open === 'true') paintMuteList();
    });
    muteDrawer.querySelector('[data-act="close"]').addEventListener('click', () => muteDrawer.dataset.open = 'false');
    muteDrawer.querySelector('[data-act="export"]').addEventListener('click', () => {
      const blob = new Blob([JSON.stringify(getState().muteRules, null, 2)], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a'); a.href = url; a.download = 'easy-charles-mute-rules.json'; a.click();
      URL.revokeObjectURL(url);
    });
    document.getElementById('mute-import').addEventListener('change', async (e) => {
      const file = e.target.files?.[0]; if (!file) return;
      try {
        const text = await file.text();
        const rules = JSON.parse(text);
        if (!Array.isArray(rules)) throw new Error('not an array');
        dispatch({ type: 'mute/replaceAll', rules });
        paintMuteList(); applyFilterAndRender(); updateMuteCount();
        showToast(`已导入 ${rules.length} 条规则`);
      } catch (err) { showToast(`导入失败: ${err.message}`); }
      e.target.value = '';
    });
    document.getElementById('mute-hide-toggle').addEventListener('change', (e) => {
      dispatch({ type: 'pref/setHideMuted', value: e.target.checked });
      applyFilterAndRender();
    });

    function paintMuteList() {
      const rules = getState().muteRules ?? [];
      const hideMuted = getState().hideMuted ?? true;
      document.getElementById('mute-hide-toggle').checked = hideMuted;
      const list = document.getElementById('mute-list');
      if (!rules.length) {
        list.innerHTML = `<div class="muted" style="text-align:center;padding:40px 0">暂无屏蔽规则。<br>右键任意行 → 屏蔽此 host / path 即可创建。</div>`;
        return;
      }
      list.innerHTML = rules.map(r => `
        <div class="ec-mute-row" data-id="${r.id}">
          <input type="checkbox" data-act="toggle" ${r.enabled ? 'checked' : ''}>
          <span class="kind">${escapeHtml(r.kind)}</span>
          <code class="pattern" title="${escapeHtml(r.pattern)}">${escapeHtml(r.pattern.length > 40 ? r.pattern.slice(0, 40) + '…' : r.pattern)}</code>
          <input type="text" class="note" placeholder="备注" value="${escapeHtml(r.note ?? '')}" data-act="note">
          <button class="ec-btn" data-act="remove" title="删除"><svg class="ic"><use href="#ic-x"/></svg></button>
        </div>
      `).join('');
    }
    document.getElementById('mute-list').addEventListener('change', (e) => {
      const row = e.target.closest('.ec-mute-row'); if (!row) return;
      const id = row.dataset.id;
      if (e.target.dataset.act === 'toggle') { dispatch({ type: 'mute/toggle', id }); applyFilterAndRender(); updateMuteCount(); }
      if (e.target.dataset.act === 'note')   { dispatch({ type: 'mute/setNote', id, note: e.target.value }); }
    });
    document.getElementById('mute-list').addEventListener('click', (e) => {
      const btn = e.target.closest('[data-act="remove"]'); if (!btn) return;
      const row = btn.closest('.ec-mute-row');
      dispatch({ type: 'mute/remove', id: row.dataset.id });
      paintMuteList(); applyFilterAndRender(); updateMuteCount();
    });
    // ===== end mute drawer ========================================
```

加 CSS：

```css
    /* ====== mute (task 18) ====== */
    .table-row.is-muted { opacity: 0.45; text-decoration: line-through; }
    .ec-mute-row {
      display: grid; grid-template-columns: 22px 60px 1fr 100px 28px;
      align-items: center; gap: 8px; padding: 6px 0;
      border-bottom: 1px solid var(--border-soft);
    }
    .ec-mute-row .kind { font-size: 10px; color: var(--muted); text-transform: uppercase; }
    .ec-mute-row .pattern { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
    .ec-mute-row .note { height: 24px; padding: 0 6px; border: 1px solid var(--border); border-radius: 4px; background: var(--surface); color: var(--text); font: inherit; font-size: 11px; }
    .ec-toast-undo { background: transparent; border: 0; color: var(--accent); cursor: pointer; font: inherit; padding: 0 4px; }
    /* ====== end task 18 ====== */
```

最后在 init 末尾加：

```javascript
    updateMuteCount();
```

- [ ] **Step 5: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，触发请求。

验证：

- 行 hover → host 浮层 → 点 `屏蔽此 host` → toast `屏蔽 host xxx [撤销]`，3 秒内可点撤销，列表里该 host 全部消失
- 撤销后立刻恢复
- toolbar `[屏蔽规则 · N]` 计数正确
- 点 toolbar `[屏蔽规则]` → 抽屉打开，看到列表
- 取消勾选规则 → 该 host 又出现
- 编辑备注 → 离开焦点后 localStorage 已写入
- 点 `导出` → 下载 `easy-charles-mute-rules.json`
- 用刚才下载的文件 `导入` → toast 显示导入数量
- 勾掉 `隐藏被屏蔽` → 屏蔽请求以淡色 + 删除线显示
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 6: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): mute rules with hover/ctx/detail entry + drawer with import-export

Three rule kinds (host/path/host_path) stored in localStorage. Adding via
hover overlay / right-click menu / detail header all dispatch through a
single reducer and surface a toast with 3s undo. Drawer manages list,
notes, enable/disable, JSON import/export. Toolbar shows enabled count.
Hidden by default; can be toggled to show with strikethrough."
```

---

## Task 19: 收藏功能（清理时跳过）

**Why:** 之前已经把"toggle star" 通了，但还没让"清理"按钮跳过收藏。这一个 task 把清理逻辑改成"清非收藏 + 二级'全部清理'"。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`
- Modify: `crates/easy-charles-proxy/src/web/api.rs`（如果需要后端支持，根据当前情况选择）

> 现在 `DELETE /__easy_charles_api/sessions` 一刀切清空。要"保留收藏"必须在前端做：DELETE 之前先记下 starred id 的完整 session（fetch 一次 detail），删完后再 POST 回去？这违反 YAGNI。
>
> **简化做法**：收藏的 session 完全在前端 starred Set 里"软标记"。"普通清理"的语义改为：调 DELETE，但前端先把 starred 对应的 session 缓存到一个 `state.starredSessions: Map<id, Session>`，DELETE 之后从缓存重建一个虚拟的 sessions 列表（与轮询合并）。这样**不需要后端改动**。
>
> 只是这种方案有边界 case（轮询时服务端不会再返回这些 id；前端必须永远用缓存兜底）。可以接受。

- [ ] **Step 1: 加 reducer + 缓存逻辑**

`defineReducer` 群追加：

```javascript
    defineReducer('data/cacheStarred', (s, a) => {
      const next = new Map(s.starredSessions ?? new Map());
      next.set(a.session.id, a.session);
      return { ...s, starredSessions: next };
    });
    defineReducer('data/dropStarredCache', (s, a) => {
      const next = new Map(s.starredSessions ?? new Map());
      next.delete(a.id);
      return { ...s, starredSessions: next };
    });
```

initial state 里加 `starredSessions: new Map()`。

每次 `loadDetail(id)` 成功后，如果 starred 含 id 就 cache：

```javascript
        if (state.starred?.has(id)) {
          dispatch({ type: 'data/cacheStarred', session });
        }
```

- [ ] **Step 2: 把"清理"改成"清非收藏"**

替换 `els.clearBtn.addEventListener("click", ...)`：

```javascript
    els.clearBtn.addEventListener("click", async (e) => {
      // 右键 / Alt+click 走全清；正常 click 走"保留收藏"
      const dropAll = e.altKey;
      try {
        const r = await fetch("/__easy_charles_api/sessions", { method: "DELETE" });
        if (!r.ok) { showToast(`清理失败 (${r.status})`); return; }
        const data = await r.json();

        if (dropAll) {
          state.sessions = [];
          dispatch({ type: 'data/dropStarredCache', id: '*' }); // 占位；mini store 反正不会执行（id !== 任何 key）
          showToast(`已清空 ${data.cleared ?? 0} 条`);
        } else {
          // 保留收藏：用前端缓存重建虚拟 sessions
          const starredCache = getState().starredSessions ?? new Map();
          const kept = [...starredCache.values()].map(s => s.summary ?? s); // 兼容存 summary 或 full
          state.sessions = kept;
          showToast(`已清空 ${(data.cleared ?? 0) - kept.length} 条（保留 ${kept.length} 条收藏）`);
        }
        state.selectedId = null;
        applyFilterAndRender();
        renderDetailEmpty("");
      } catch (e) {
        showToast(`清理失败: ${e.message}`);
      }
    });
```

> 注意：`dispatch({ type: 'data/dropStarredCache', id: '*' })` 实际不会真清空（reducer 里 `.delete('*')` 在 Map 里是无效操作）。这是占位行，避免引入"清空整个 Map"的额外 reducer。如果 dropAll 路径需要真正清缓存，改成另一个 reducer。

为了保持简洁，删除 dropAll 时不动 cache（用户依然收藏着，只是表格是空的；下次访问触发缓存或重新加载）。代码写得太复杂时 YAGNI。

- [ ] **Step 3: 把清理按钮改成带 ▾ 二级**

替换 toolbar 里的 `<button class="clear-btn" id="clear-btn" ...>`：

```html
      <span class="ec-clear-group">
        <button class="ec-btn" id="clear-btn" type="button" title="清空非收藏请求"><svg class="ic"><use href="#ic-trash"/></svg> 清理</button>
        <button class="ec-btn" id="clear-all-btn" type="button" title="清空全部（含收藏）"><svg class="ic"><use href="#ic-chevron-down"/></svg></button>
      </span>
```

加 CSS：

```css
    .ec-clear-group { display: inline-flex; }
    .ec-clear-group .ec-btn:first-child { border-top-right-radius: 0; border-bottom-right-radius: 0; border-right-width: 0; }
    .ec-clear-group .ec-btn:last-child  { border-top-left-radius: 0; border-bottom-left-radius: 0; padding: 0 6px; }
```

加事件：

```javascript
    document.getElementById('clear-all-btn').addEventListener('click', () => {
      if (!confirm('清空全部请求（含收藏）？此操作不可撤销。')) return;
      els.clearBtn.dispatchEvent(new MouseEvent('click', { altKey: true }));
    });
```

- [ ] **Step 4: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，触发几条请求 + 收藏 2-3 条。

验证：

- 表格里收藏的行有实心 ⭐ 图标
- 点 toolbar `清理` → toast `已清空 N 条（保留 M 条收藏）`，表格只剩收藏行
- 收藏的行可以再次查看详情（详情来自前端缓存）
- 取消收藏 + 清理 → 行真正消失
- 点 `清理 ▾` → confirm 对话框，确认后清光（含收藏）
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 5: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): preserve starred sessions through 清理; add 全部清理 secondary

Default clear keeps starred rows by reconstructing them from a per-detail
fetch cache after the backend DELETE. The split-button '▾' confirms and
performs a full wipe (including starred). Starred toggling already lives
in the mini store from earlier tasks."
```

---

## Task 20: 跟随最新 + 上滑暂停 + "新增 N 条"chip

**Why:** spec 要求；不让新请求把用户的浏览位置顶飞。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 加状态 + chip DOM**

在 `<div id="app">` 内的 `<aside class="detail-pane">` 之前（也可以放 `<div id="app">` 之后），追加：

```html
  <div class="ec-follow-chip" id="follow-chip" hidden>
    <svg class="ic"><use href="#ic-arrow-down"/></svg>
    <span id="follow-chip-count">0</span> 条新请求 · 点击跳转
  </div>
```

加 CSS：

```css
    .ec-follow-chip {
      position: fixed; left: 50%; bottom: 16px; transform: translateX(-50%);
      z-index: 50;
      display: inline-flex; align-items: center; gap: 6px;
      padding: 6px 12px; border-radius: 999px;
      background: var(--accent); color: white; font-size: 12px;
      box-shadow: var(--ec-shadow-pop); cursor: pointer;
    }
    .ec-follow-chip[hidden] { display: none; }
```

- [ ] **Step 2: 接 follow toggle + scroll 检测**

在脚本接近 init 处追加：

```javascript
    // ===== follow latest (task 20) ===============================
    let userScrolledAway = false;
    let pendingNew = 0;
    const followBtn = document.getElementById('follow-btn');
    const followChip = document.getElementById('follow-chip');
    const followChipCount = document.getElementById('follow-chip-count');

    followBtn.dataset.on = String(getState().follow);
    followBtn.addEventListener('click', () => {
      const next = !(getState().follow);
      dispatch({ type: 'pref/setFollow', value: next });
      followBtn.dataset.on = String(next);
      if (next) { userScrolledAway = false; pendingNew = 0; followChip.hidden = true; scrollToBottom(); }
    });

    els.tablePane.addEventListener('scroll', () => {
      const atBottom = els.tablePane.scrollTop + els.tablePane.clientHeight >= els.tablePane.scrollHeight - 4;
      if (!atBottom && getState().follow) userScrolledAway = true;
    });

    followChip.addEventListener('click', () => {
      pendingNew = 0;
      followChip.hidden = true;
      userScrolledAway = false;
      scrollToBottom();
    });

    function scrollToBottom() {
      els.tablePane.scrollTop = els.tablePane.scrollHeight;
    }

    // 在 fetchSessions 末尾（轮询完成后）调用
    const _origRender = applyFilterAndRender;
    applyFilterAndRender = function() {
      const prevCount = els.tableBody.children.length;
      _origRender.apply(this, arguments);
      const nextCount = els.tableBody.children.length;
      const delta = nextCount - prevCount;
      if (delta > 0) {
        if (getState().follow && !userScrolledAway) {
          requestAnimationFrame(scrollToBottom);
        } else {
          pendingNew += delta;
          followChipCount.textContent = pendingNew;
          followChip.hidden = false;
        }
      }
    };
    // ===== end follow ============================================
```

- [ ] **Step 3: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，让设备持续触发请求（如循环 `curl https://...`）。

验证：

- toolbar `跟随最新` 按钮默认高亮 (`data-on="true"`)
- 表格自动滚到底部，新请求不断刷出
- 用鼠标滚轮往上滑 → "跟随最新"逻辑暂停（按钮仍亮但 userScrolledAway=true）
- 屏幕底部出现 chip：`(N) 条新请求 · 点击跳转`，N 实时增长
- 点 chip → 立刻跳到底部，chip 消失，恢复跟随
- 点 `跟随最新` 按钮 → 切到 `data-on="false"`，新请求不再自动滚
- 没有 console error

`Ctrl+C` 停服务。

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): follow-latest toggle with scroll-away pause and 'new N' chip

When user scrolls away, follow auto-pauses and a centered chip surfaces
the count of incoming sessions; clicking it jumps back to the bottom and
resumes follow. Toolbar button mirrors and persists the pref."
```

---

## Task 21: 表格虚拟滚动（> 200 行启用）

**Why:** 抓包跑久了 1k 行 DOM 渲染会卡。`MemorySessionStore` 默认 max 1000，所以最坏情况是 1k；虚拟滚动只渲染 viewport ± 20 行。

**Files:**

- Modify: `crates/easy-charles-proxy/src/web/app.html`

- [ ] **Step 1: 引入虚拟滚动状态 + helper**

在脚本里、`applyFilterAndRender` 之**前**插入：

```javascript
    // ===== virtual scroll (task 21) ==============================
    const ROW_H = 28;
    const BUFFER = 20;
    let _vsState = { startIdx: 0, endIdx: 0, totalRows: 0 };

    function paintVirtualRows(rows) {
      const pane = els.tablePane;
      const viewportH = pane.clientHeight;
      const scrollTop = pane.scrollTop;
      const startIdx = Math.max(0, Math.floor(scrollTop / ROW_H) - BUFFER);
      const endIdx = Math.min(rows.length, Math.ceil((scrollTop + viewportH) / ROW_H) + BUFFER);
      _vsState = { startIdx, endIdx, totalRows: rows.length };

      els.tableBody.style.paddingTop = `${startIdx * ROW_H}px`;
      els.tableBody.style.paddingBottom = `${(rows.length - endIdx) * ROW_H}px`;
      return rows.slice(startIdx, endIdx);
    }
    // ===== end virtual scroll =====================================
```

- [ ] **Step 2: 让 `applyFilterAndRender` 在 > 200 行时用虚拟渲染**

在 task 18 的最终 `applyFilterAndRender` 函数里，找到 `els.tableBody.innerHTML = filtered.map(...).join("");`，把它替换为：

```javascript
      const visibleRows = filtered.length > 200 ? paintVirtualRows(filtered) : (els.tableBody.style.paddingTop = '', els.tableBody.style.paddingBottom = '', filtered);
      els.tableBody.innerHTML = visibleRows.map(s => {
        // ...原有的 row 模板字符串...
      }).join("");
```

把 `state` 上加缓存 `state._lastFiltered = filtered`，并让 scroll 事件触发重渲染：

```javascript
    let _scrollRaf = 0;
    els.tablePane.addEventListener('scroll', () => {
      if (state._lastFiltered?.length > 200) {
        if (_scrollRaf) return;
        _scrollRaf = requestAnimationFrame(() => {
          _scrollRaf = 0;
          repaintVirtualOnly();
        });
      }
    });

    function repaintVirtualOnly() {
      const filtered = state._lastFiltered;
      if (!filtered) return;
      const visibleRows = paintVirtualRows(filtered);
      // 这里复用 applyFilterAndRender 的行模板比较啰嗦；为了 DRY，把行模板抽成一个函数 rowHtml(s)
      els.tableBody.innerHTML = visibleRows.map(rowHtml).join("");
    }
```

> 这里需要把 `applyFilterAndRender` 里那段长长的 row template 抽到一个独立函数 `rowHtml(s)`，并在两处共用。

把行模板抽出来：

```javascript
    function rowHtml(s) {
      const ip = ipFromAddr(s.client_addr);
      const { primary } = deviceLabel(ip);
      const sb = statusBucket(s);
      const mb = methodBucket(s.method);
      const status = s.error ? "ERR" : (s.status_code ?? "—");
      const t = classifyType(s);
      const size = fmtBytes(s.response_body_size);
      const isStarred = state.starred?.has(s.id);
      const rules = getState().muteRules ?? [];
      const hideMuted = getState().hideMuted ?? true;
      const muted = !hideMuted && isMuted(s, rules);
      return `
          <div class="table-row${muted ? ' is-muted' : ''}" data-id="${escapeHtml(s.id)}" data-host="${escapeHtml(s.host)}" data-path="${escapeHtml(s.path)}" data-method="${escapeHtml(s.method)}" data-mime="${escapeHtml(s.response_content_type ?? '')}" data-status="${escapeHtml(String(status))}" data-device="${escapeHtml(ip)}" aria-selected="${s.id === state.selectedId}">
            <div class="col-star">${isStarred ? '<svg class="ic"><use href="#ic-star-fill"/></svg>' : ''}</div>
            <div class="col-time">${escapeHtml(fmtTime(s.started_at))}</div>
            <div class="col-method" data-m="${mb}">${escapeHtml(s.method)}<div class="cell-hover for-method"><button data-act="filter-method">只看 ${escapeHtml(s.method)}</button></div></div>
            <div class="col-type"><span class="type-badge ${t.cls}">${t.code}</span><div class="cell-hover for-type"><button data-act="filter-type">只看此类型</button></div></div>
            <div class="col-host"><b class="host-text">${escapeHtml(s.host)}</b><!-- --><span class="path-text"> ${escapeHtml(s.path)}</span><div class="cell-hover for-host"><button data-act="filter-host">只看此 host</button><button data-act="mute-host">屏蔽此 host</button></div><div class="cell-hover for-path"><button data-act="filter-path">只看此 path</button><button data-act="mute-path">屏蔽此 path</button></div></div>
            <div class="col-size">${escapeHtml(size)}</div>
            <div class="col-device">${escapeHtml(primary || ip)}<div class="cell-hover for-device"><button data-act="filter-device">只看此设备</button></div></div>
            <div class="col-status" data-c="${sb}">${escapeHtml(String(status))}<div class="cell-hover for-status"><button data-act="filter-status">只看 ${escapeHtml(String(status))}</button></div></div>
            <div class="col-dur">${escapeHtml(fmtDur(s.duration_ms))}</div>
            <div class="row-hover-actions">
              <button class="ec-btn" data-act="copy-url" title="复制 URL"><svg class="ic"><use href="#ic-link"/></svg></button>
              <button class="ec-btn" data-act="copy-curl" title="复制 cURL"><svg class="ic"><use href="#ic-terminal"/></svg></button>
              <button class="ec-btn" data-act="row-more" title="更多"><svg class="ic"><use href="#ic-chevron-down"/></svg></button>
            </div>
          </div>`;
    }
```

并在 `applyFilterAndRender` 里：

```javascript
      state._lastFiltered = filtered;
      const visibleRows = filtered.length > 200 ? paintVirtualRows(filtered) : (els.tableBody.style.paddingTop = '', els.tableBody.style.paddingBottom = '', filtered);
      els.tableBody.innerHTML = visibleRows.map(rowHtml).join("");
```

- [ ] **Step 3: 浏览器手测**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `/app`，触发 ≥ 250 条请求（脚本：`for i in {1..300}; do curl --proxy http://127.0.0.1:8888 -s -o /dev/null https://www.baidu.com; done`）。

验证：

- 表格能正常滚动；DOM 里 `.table-row` 数量始终是 ≤ 50（viewport + buffer），不是 300+
- 滚动到中部 → DOM 元素位置正确（用 DevTools Inspector 看 `.table-body` 上下 padding 在变）
- 选中行能保持 selected 高亮
- hover 浮层 / 右键菜单仍正常
- 切换设备 chip / 类型 chip → 列表过滤后行数 ≤ 200 时，回到非虚拟模式（padding 清零）
- 没有 console error，没有滚动卡顿

`Ctrl+C` 停服务。

- [ ] **Step 4: Commit**

```bash
git add crates/easy-charles-proxy/src/web/app.html
git commit -m "feat(webui): virtual-scroll the sessions table when filtered.length > 200

Renders only viewport ± 20 rows; fixed 28px row height; padding-top/bottom
spacers preserve scroll height. Falls back to full render below threshold
so hover overlays and right-click menus stay snappy in the common case.
Row HTML factored into a shared rowHtml(s) for use by full and virtual paths."
```

---

## Task 22: 集成回归 + clippy + 验收清单 walkthrough

**Why:** 本轮所有 task 完成后，做一次端到端回归，确保各模块叠加无破坏，并对照 spec §8 验收清单逐条勾选。

**Files:** 不修改代码，仅核查与可能的小修。

- [ ] **Step 1: 跑全量测试**

Run: `cargo test --workspace`
Expected: 全部 PASS。

Run: `cargo clippy --all-targets -- -D warnings`
Expected: 0 warning 0 error。如果有，按 clippy 提示修。

Run: `cargo fmt --all -- --check`
Expected: 0 diff。如果有，跑 `cargo fmt --all` 然后单独 commit `chore: cargo fmt`。

- [ ] **Step 2: 跑 release build 烟测**

Run: `cargo build --release --workspace`
Expected: 编译通过，无 warning。

- [ ] **Step 3: 启动服务 + 浏览器对照 spec §8 验收清单**

Run: `cargo run --release --bin easy-charles -- --no-open --listen 127.0.0.1:8888`

打开 `http://127.0.0.1:8888/app`，按 spec 中 §8 全部勾项逐条验证：

P1 交互感（6 项）/ P2 快速过滤（4 项）/ P3 屏蔽（4 项）/ P4 JSON（5 项）/ P5 预览（3 项）/ P6 cURL（3 项）/ P7 右键（6 项）/ P8 按钮可懂（4 项）/ 附加（5 项）= 共 40 项。

每项在浏览器实操确认 → 在心里勾掉。任何不通过的项目，回到对应 task 修；如果是 spec 描述与实现差异，更新 spec 注释而不要改实现。

- [ ] **Step 4: 性能感知**

DevTools Performance tab 录制 5 秒 profile：

- 触发 100 条新请求
- 打开 JSON 树视图查看大 JSON
- 拖拉表格滚动

确认：

- 主线程没有 > 50ms 的 long task（除了 JSON parse 的不可避免的 spike）
- 内存占用 < 100MB（DevTools Memory tab）

- [ ] **Step 5: 检查 console + Network 无错误**

DevTools Console 全过程零 error / 零 warning（zh-CN 字符乱码、img 加载失败等）。

DevTools Network：

- `/sessions` query 包含正确字段
- `/sessions/<id>/body?inline=1` 响应头有 `X-Content-Type-Options: nosniff`
- `/sessions/<id>/body?inline=0` 响应头有 `Content-Disposition: attachment`

- [ ] **Step 6: 文档同步**

更新 `README.md` "Current Status" 段，把这一轮新支持的能力补进去：

在 `Embedded web UI at /app with...` 行末追加：

```markdown
- 类型 / 大小列、JSON 树视图、媒体预览（图片/视频/字体/PDF）、屏蔽规则、字段语法搜索、虚拟滚动等"看包"体验改进。
```

`Ctrl+C` 停服务。

- [ ] **Step 7: 最终 commit + push**

```bash
git add README.md
git commit -m "docs: note the new inspect-experience capabilities in README

Type/size columns, JSON tree, media preview, mute rules, field-prefix
search, virtual scroll—all available at /app."
```

```bash
git log --oneline -25  # 复盘提交历史
```

如果 push 到 remote：

```bash
git push origin HEAD
```

---

## 自检（writing-plans skill 要求）

1. **Spec coverage**：spec §4 的 4.1–4.10 全部对应到 task：
   - 4.1 表格升级 → Task 9（列）+ Task 10（hover）+ Task 21（虚拟滚动）
   - 4.2 智能过滤 → Task 15（搜索语法）+ Task 16（类型 chip）+ Task 17（高级抽屉）
   - 4.3 屏蔽规则 → Task 18
   - 4.4 详情面板 → Task 12（header）+ Task 13（JSON 树）
   - 4.5 媒体预览 → Task 4（后端）+ Task 14（前端）
   - 4.6 cURL → Task 12（"复制 cURL" 在多处入口）
   - 4.7 自动滚动 → Task 20
   - 4.8 反馈 → Task 18 toast undo + Task 12 flashCopied + 各处 toast
   - 4.9 性能 → Task 21 + Task 8 mini store + 各处 fetch cancel
   - 4.10 收藏 → Task 19
   预设过滤（D6 决策为不做）已删，无对应 task。

2. **Placeholder 扫描**：所有 step 都有具体代码或具体命令，无 "TBD"、"实现细节略"、"自行处理"。

3. **类型/方法一致性**：
   - `SessionSummary.response_content_type` / `response_body_size` 在 Task 1 定义，Task 2 / 3 / 4 / 9 都按此名引用
   - `parseSearch` / `buildQueryFromSearch` / `MIME_ALIAS` / `classifyType` / `fmtBytes` / `isMuted` / `rowHtml` 命名一致
   - `defineReducer` / `dispatch` / `getState` API 在 Task 8 定义后被一致使用
   - localStorage key 全部 `ec.<slice>` 前缀，由 mini store 自动管理

4. **依赖顺序**：
   - 后端 (1-5) 完全独立，可单独合并
   - Frontend infra (6-8) 给后续 feature 提供基础
   - Feature task (9-21) 之间有些前后依赖（task 18 mute 需要先有 task 10 的 hover overlay；task 16/17 需要 task 15 的搜索 query 路径），按编号顺序执行最安全

---

## Execution Handoff

**Plan complete and saved to `docs/superpowers/plans/2026-04-30-webui-inspect-experience.md`. Two execution options:**

1. **Subagent-Driven (recommended)** —— 每个 task 派一个 fresh subagent 完成，task 之间我做 review；fast iteration，污染最小。
2. **Inline Execution** —— 在当前会话里按 task 顺序连续执行，每 3-4 个 task 设一个 checkpoint review。

**Which approach?**

- 选 1：我用 superpowers:subagent-driven-development skill 启动第一个 subagent 跑 Task 1。
- 选 2：我用 superpowers:executing-plans skill 在本会话连贯执行，每 ~3 个 task 给你一个 checkpoint 截图 + diff。
