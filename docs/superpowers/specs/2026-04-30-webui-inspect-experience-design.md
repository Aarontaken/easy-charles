# easy-charles WebUI 看包体验改进 · 设计文档

> 日期：2026-04-30
> 状态：设计稿 v1，待 review 后写实施计划
> 上游 spec：`docs/superpowers/specs/2026-04-30-webui-inspect-experience.md`
> 影响模块：`crates/easy-charles-core/src/{model,storage}.rs`、`crates/easy-charles-proxy/src/web/{mod,api,app.html}.rs`

---

## 1. 设计目标与边界

把 spec 的"hover + 右键 first / 智能过滤 / 屏蔽规则 / JSON 树 / 媒体预览 / cURL 提权 / 按钮可懂"落到具体的 Rust 类型、HTTP 路由、前端模块、CSS 类名、lucide 图标。所有 spec 决策（D1–D10 全部按 v1 倾向）都在第 2 节给出对应实现选型。

边界：

- 抓包内核（`runtime.rs` / `connect.rs` / `forward.rs`）不动
- `/setup`、`/cert` 路由不动
- 不引入构建步骤，前端继续走 `include_str!` 嵌入；只把 `app.html` 内的 JS / CSS 适当模块化（`<script type="module">` 风格，但仍是单文件）
- 不引入前端框架；自己写一个 ~100 行的 mini store + render 函数

---

## 2. 决策点 → 实现选型

| 决策 | 实现 |
| --- | --- |
| D1 屏蔽规则颗粒度（host + path） | `MuteRule.kind: "host" \| "path" \| "host_path"`（全部前端 localStorage；`regex` 在 enum 里预留但 v1 不渲染表单选项） |
| D2 收藏 | localStorage `ec.starred` 存 `Set<sessionId>`；表格行首加图标列（仅在被收藏时占位）；清理按钮 reducer 跳过 starred |
| D3 表格类型 / 大小列 | 后端 `SessionSummary` 增 `response_content_type: Option<String>` 与 `response_body_size: Option<u64>`；前端表格列定义见 §6.1 |
| D4 JSON 默认展 2 层 | 树视图组件递归构建时对 `depth >= 2` 的节点设 `collapsed=true`；> 200 节点时在树顶 banner 提示 |
| D5 字段语法搜索 | 前端 lexer + 简单 AST，下沉为 `SessionFilter` query 参数发后端；语法见 §4.4 |
| D6 预设导出导入 | 不实现 |
| D7 详情拆 4 个 body tab | tabs 改为 `概览 / Headers / 请求 Body / 响应 Body / 预览 / 耗时`；`预览` tab 仅在响应 mime 命中媒体类型时挂载 |
| D8 媒体预览 raw endpoint | 新增 `GET /__easy_charles_api/sessions/<id>/body?dir=req\|resp&inline=0\|1`；详情见 §4.3 |
| D9 虚拟滚动 | 当 `filteredRows.length > 200` 切换到 windowed 渲染（仅渲染 viewport ± 20 行） |
| D10 lucide-static | 新增 `crates/easy-charles-proxy/src/web/icons.svg`，build 时 `include_str!`；HTML 内嵌 `<defs>` 后用 `<use href="#ic-...">` 引用；图标清单见 §8 |

---

## 3. 数据模型层（`easy-charles-core`）

### 3.1 `SessionSummary` 扩展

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

    // 新增 ↓
    /// Lower-cased top-level + sub-type only, e.g. `"application/json"`,
    /// `"image/png"`. Stripped of any `;charset=...` or `;boundary=...`.
    pub response_content_type: Option<String>,
    /// Response body size in bytes. None if response not yet captured
    /// (in-flight) or capture failed before any body was read.
    pub response_body_size: Option<u64>,
}
```

`Session::summary()` 内部从 `response_headers` 解析 `Content-Type` 取主类型 + 子类型，落到 `response_content_type`；`response_body_size` 直接取 `response_body_preview.size as u64`（注意 preview 可能 truncated，但 size 是原始大小，已经准确）。

### 3.2 `SessionFilter` 扩展

```rust
#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    pub host: Option<String>,
    pub method: Option<String>,
    pub status_code: Option<u16>,
    pub status_class: Option<u8>,         // 新增：2/3/4/5，匹配 status_code 首位
    pub path_contains: Option<String>,
    pub client_ips: Vec<String>,
    pub mime_prefixes: Vec<String>,        // 新增：OR，前缀匹配 response_content_type
    pub min_duration_ms: Option<u128>,     // 新增
    pub min_response_size: Option<u64>,    // 新增
    pub since: Option<String>,             // 新增：RFC3339 字符串（避免引入 chrono 依赖）
    pub until: Option<String>,             // 新增
}
```

`is_empty()` 与 `matches()` 同步扩展。新增字段全部在 `matches()` 里追加 AND 条件：

- `status_class`: `session.status_code.map(|s| (s / 100) as u8) == Some(class)`
- `mime_prefixes`: `session.response_content_type` 必须以列表中**任一**前缀开头（OR）
- `min_duration_ms`: `session.duration_ms.unwrap_or(0) >= min`
- `min_response_size`: `session.response_body_preview.size as u64 >= min`
- `since` / `until`: 字符串字典序比较即可（RFC3339 词法序 = 时间序）

### 3.3 `SessionStore` 不变

`MemorySessionStore::list_filtered` 已经全权委托给 `SessionFilter::matches`，无需改动。

---

## 4. HTTP API 层（`easy-charles-proxy/src/web`）

### 4.1 路由清单

| 方法 | 路径 | 状态 |
| --- | --- | --- |
| GET | `/__easy_charles_api/sessions` | **扩展 query** |
| GET | `/__easy_charles_api/sessions/<id>` | 不变 |
| GET | `/__easy_charles_api/sessions/<id>/body` | **新增** |
| DELETE | `/__easy_charles_api/sessions` | 不变 |
| GET | `/__easy_charles_api/devices` | 不变 |
| GET | `/__easy_charles_api/export` | 不变 |
| GET | `/__easy_charles_api/qr` | 不变 |
| GET | `/__easy_charles_api/status` | 不变 |

`web/mod.rs::is_local_path` 与 `handle_local_request` 的 match 分发表追加新路径前缀匹配：

```rust
} else if path.starts_with("/__easy_charles_api/sessions/")
    && path.ends_with("/body")
{
    return Ok(api::session_body(runtime, &path, &query));
}
```

### 4.2 `GET /sessions` 扩展 query

| query key | 多值 | 含义 |
| --- | --- | --- |
| `host` | 否 | （已有）host 子串 |
| `method` | 否 | （已有）方法精确匹配 |
| `status` | 否 | （已有）精确状态码 |
| `status_class` | 否 | **新**：`2`/`3`/`4`/`5`，匹配整段 |
| `path` | 否 | （已有）path 子串 |
| `device` | **是** | （已有）多 IP OR |
| `mime` | **是** | **新**：mime 前缀 OR；如 `mime=application/json&mime=image/` |
| `min_duration_ms` | 否 | **新**：u128 |
| `min_size` | 否 | **新**：u64 |
| `since` | 否 | **新**：RFC3339 字符串 |
| `until` | 否 | **新**：RFC3339 字符串 |

`parse_session_filter` 同步扩展，沿用现有 `query_param` / `query_param_all`。

### 4.3 `GET /sessions/<id>/body` 新增

请求格式：

```
GET /__easy_charles_api/sessions/<id>/body?dir=req|resp[&inline=0|1]
```

- `dir=req` 返回请求 body；`dir=resp` 返回响应 body
- `inline=1` 时 `Content-Disposition: inline`，且 `Content-Type` 取原始 mime（用于 `<img>` `<video>` `<embed>` 直引）
- `inline=0`（默认）时 `Content-Disposition: attachment; filename="<id>-<dir>.bin"`，`Content-Type: application/octet-stream`（强制下载、防 XSS）

响应：

- 200：raw 字节流
- 404：session 不存在 / 该方向无 body
- 400：`dir` 缺失或非法

实现：

```rust
pub(super) fn session_body<S>(
    runtime: &Arc<ProxyRuntime<S>>,
    path: &str,
    query: &str,
) -> Response<ProxyBody>
where
    S: SessionStore + 'static,
{
    let id = extract_id_from_body_path(path);  // 截 "/sessions/<id>/body"
    let dir = query_param(query, "dir").unwrap_or_default();
    let inline = query_param(query, "inline").as_deref() == Some("1");

    let Some(session) = runtime.get_session(&id) else {
        return super::plain(StatusCode::NOT_FOUND, "session not found");
    };
    let preview = match dir.as_str() {
        "req" => &session.request_body_preview,
        "resp" => &session.response_body_preview,
        _ => return super::plain(StatusCode::BAD_REQUEST, "dir must be req|resp"),
    };
    if preview.size == 0 {
        return super::plain(StatusCode::NOT_FOUND, "no body");
    }

    let bytes = decode_preview_bytes(preview);  // text 直转 bytes；is_binary 时已存 hex 需还原
    let (ct, disp) = if inline {
        let mime = effective_mime(&session, dir.as_str());
        (mime, format!("inline; filename=\"{id}-{dir}.bin\""))
    } else {
        (
            "application/octet-stream".to_string(),
            format!("attachment; filename=\"{id}-{dir}.bin\""),
        )
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, ct)
        .header(CONTENT_DISPOSITION, disp)
        // 始终额外加，避免被 sniff 当 HTML/JS 跑
        .header("X-Content-Type-Options", "nosniff")
        .body(Full::new(Bytes::from(bytes)))
        .unwrap_or_else(|err| super::error_response(err.into()))
}
```

> **关键安全点**：`inline=1` 时虽然给真实 mime（如 `image/png`），但**仍加 `X-Content-Type-Options: nosniff`**，并要求前端只在 `<img>` `<video>` `<audio>` `<embed>` 标签里使用，不能用作 `<a target="_blank">` 直链或 `<iframe src>`。

> **注意 preview vs 完整 body**：当前 `BodyPreview.text` 在 `truncated=true` 时只持有截断后的字节，`size` 是原始大小。若用户预览的是被截断的图片，会显示损坏图。v1 接受这个限制，预览 banner 显示 `已截断 N / M bytes`；v2 再考虑给 `Session` 加完整 body 字段。

### 4.4 字段语法搜索 → query 转换（前端职责）

前端的字段搜索完全在浏览器端 lex / parse，再展开成 query 参数发后端。语法：

```
expr := token (' ' token)* | token (' OR ' token)*
token := plain | field
field := key ':' value
key   := host | path | method | status | mime | device
plain := <非空白、非冒号字符串>
```

转换规则：

- `host:api`     → `?host=api`
- `path:/users`  → `?path=/users`
- `method:POST`  → `?method=POST`
- `status:401`   → `?status=401`
- `status:5xx`   → `?status_class=5`
- `mime:json`    → `?mime=application/json`（前端做缩写到完整前缀的映射，见下表）
- `device:192.168.31.55` → `?device=192.168.31.55`
- 裸字符串 → `?host=<值>`（默认按 host 子串，沿用现有行为）
- 多个空格分隔的 token → 全部追加到 query（后端 AND 已实现）
- `OR` 连接：v1 不下推到后端（后端只支持 AND）。前端 fallback 策略 = 拆成多次请求 → 客户端合并去重。简单起见 v1 仅在搜索框里**警告 "OR 暂未支持，已退化为 AND"**，等 v2 后端支持再放开

mime 缩写映射表（前端常量）：

```js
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
```

### 4.5 错误处理

所有新 endpoint 沿用现有 `super::plain(StatusCode::*, msg)` / `super::response(...)` 风格；`/sessions/<id>/body` 在 4xx 路径上不返 JSON，只返纯文本（与现有 `session_detail` 风格一致）。

---

## 5. 前端架构（`web/app.html`）

### 5.1 文件拆分

继续 `include_str!` 单文件嵌入。`app.html` 内部按"区段"组织，方便人和 grep 都好定位：

```
app.html
├── <head>
│   ├── <style id="ec-tokens">           /* CSS 变量 */
│   ├── <style id="ec-base">             /* base + layout */
│   ├── <style id="ec-components">       /* button / chip / menu / table / detail */
│   └── <style id="ec-overrides">        /* media queries / dark theme overrides */
├── <body>
│   ├── <svg id="ec-icons" hidden>       /* 单次嵌入的 lucide sprite，含所有 <symbol> */
│   ├── <div id="app">…骨架…</div>
│   └── <script type="module" id="ec-app">
│       ├── // ---- store -----------------------
│       ├── // ---- icons / utilities ----------
│       ├── // ---- api client ------------------
│       ├── // ---- search lexer ----------------
│       ├── // ---- mute rules ------------------
│       ├── // ---- json tree ------------------
│       ├── // ---- ctx menu --------------------
│       ├── // ---- table renderer (virtual) ---
│       ├── // ---- detail renderer -------------
│       └── // ---- bootstrap -------------------
```

每个区段头部都加一行注释 `// ===== <name> ====`，便于以后用 ripgrep 跳。

预计 `app.html` 从当前 ~900 行扩展到 ~2200 行；如果超 2500 行，下一轮拆 `app.css` / `app.js` 单独文件并 `include_str!`。

### 5.2 状态管理（Mini Store）

不引入框架。单文件 ~80 行的 reducer-style store：

```js
const initialState = {
  // 数据
  sessions: [],            // SessionSummary[]
  devices: [],             // DeviceOverview[]
  status: null,            // /status response
  selectedSessionId: null,
  selectedSession: null,   // 完整 detail，惰性加载

  // 视图
  search: '',              // 搜索框原始值
  parsedQuery: {},         // lex 后的字段
  segment: 'all',          // all | err
  typeFilter: new Set(),   // 'api' | 'html' | 'js' | ...
  advFilter: { ... },      // 高级抽屉
  activePreset: null,      // null | presetName

  paused: false,
  follow: true,
  activeDetailTab: 'overview',
  jsonViewMode: 'tree',    // tree | raw
  bodyEncoding: 'utf-8',   // utf-8 | gbk | latin1

  // 偏好（从 localStorage 水合）
  starred: new Set(),
  muteRules: [],
  presets: [],
  hideMuted: true,
  aliases: {},             // ip -> alias（已有）
  theme: 'light',          // light | dark
  splitterCols: '60% 6px 40%',
  offChips: new Set(),     // 已有
};
```

dispatcher：

```js
function dispatch(action) {
  state = reducers[action.type]?.(state, action) ?? state;
  scheduleRender();
  persistIfNeeded(action.type);
}
```

`scheduleRender` 用 `requestAnimationFrame` 做 batch；同一 frame 内多次 dispatch 只渲染一次。

`persistIfNeeded` 用 type 前缀判断（`pref/*` / `ui/*` / `data/*`）决定写不写 localStorage，并 200ms debounce。

### 5.3 渲染策略

- **区域级 dirty 检测**：state 顶层切片对应 5 个 render slot：`topbar` / `toolbar` / `table` / `detail` / `dialogs`，每次 render 比较切片引用是否变化决定是否重渲染该区块。
- **行级别**：表格行用 `data-id` 标识，diff 时用 keyed reuse；只新增 / 删除 / 修改差异行，不每次清空 `innerHTML`。
- **虚拟滚动**：见 §9.1。

### 5.4 数据获取

3 条 polling 沿用上一轮 spec 的节奏（4s sessions / 2s devices / 5s status when hero）。新增：

- 详情面板切换 session 时，已发出但未完成的 `GET /sessions/<id>` 用 `AbortController` 取消
- `GET /sessions/<id>/body?inline=1` 走浏览器原生 `<img src=...>` / `<video src=...>` 加载，不走 fetch
- 屏蔽规则 / 收藏 / 预设 / 别名 全部纯 localStorage，无 API

---

## 6. UI 组件设计

### 6.1 表格（Sessions Table）

#### 列定义

```js
const COLUMNS = [
  { id: 'star',   width: '20px', show: 'always',  align: 'center' },
  { id: 'time',   width: '64px', show: 'always',  label: '时间' },
  { id: 'method', width: '50px', show: 'always',  label: '方法' },
  { id: 'type',   width: '40px', show: '>=900',   label: '类型' },
  { id: 'host',   width: '1fr',  show: 'always',  label: 'Host / Path' },
  { id: 'size',   width: '64px', show: '>=900',   label: '大小' },
  { id: 'device', width: '110px',show: '>=1100',  label: '设备' },
  { id: 'status', width: '50px', show: 'always',  label: '状态' },
  { id: 'dur',    width: '56px', show: '>=1000',  label: '耗时' },
];
```

`grid-template-columns` 由当前 viewport 宽度动态计算，监听 `ResizeObserver(table-pane)` 决定哪些列加入栅格。

#### 类型 badge 计算

```js
function classifyType(summary) {
  const ct = summary.response_content_type ?? '';
  if (ct.startsWith('image/')) return { code: 'IMG', cls: 'img' };
  if (ct.startsWith('video/')) return { code: 'VID', cls: 'vid' };
  if (ct.startsWith('audio/')) return { code: 'AUD', cls: 'aud' };
  if (ct.startsWith('font/') || ct.startsWith('application/font')) return { code: 'FNT', cls: 'fnt' };
  if (ct === 'application/json' || ct === 'application/x-www-form-urlencoded' || ct.endsWith('+json')) return { code: 'API', cls: 'api' };
  if (ct === 'text/html') return { code: 'HTM', cls: 'htm' };
  if (ct === 'text/css') return { code: 'CSS', cls: 'css' };
  if (ct === 'application/javascript' || ct === 'text/javascript') return { code: 'JS', cls: 'js' };
  // path 后缀兜底
  const p = summary.path.toLowerCase();
  if (/\.(png|jpe?g|webp|svg|gif|ico|avif)(\?|$)/.test(p)) return { code: 'IMG', cls: 'img' };
  if (/\.(js|mjs)(\?|$)/.test(p)) return { code: 'JS', cls: 'js' };
  if (/\.css(\?|$)/.test(p)) return { code: 'CSS', cls: 'css' };
  if (/\.(woff2?|ttf|otf|eot)(\?|$)/.test(p)) return { code: 'FNT', cls: 'fnt' };
  return { code: 'OTH', cls: 'oth' };
}
```

badge 视觉：30px 宽 × 16px 高的圆角矩形，背景按类别走 8 色调色板（CSS 变量 `--ec-type-img` 等），文字 10px 等宽白色。

#### 行 hover 浮层（核心交互）

实现思路：**子单元用 `:hover` 触发，浮层是绝对定位的 `<div class="ec-cell-hover">`**，不需要 JS。

```html
<div class="row" data-id="...">
  <div class="cell c-time">22:01:34</div>
  <div class="cell c-method" data-m="GET">GET</div>
  <div class="cell c-type"><span class="type-badge img">IMG</span></div>
  <div class="cell c-host">
    <b class="host-text">api.example.com</b>
    <span class="path-text">/v2/users/12345</span>
    <!-- 两个浮层，按子单元定位 -->
    <div class="cell-hover for-host">
      <button data-act="filter-host">只看此 host</button>
      <button data-act="mute-host">屏蔽此 host</button>
    </div>
    <div class="cell-hover for-path">
      <button data-act="filter-path">只看此 path</button>
      <button data-act="mute-path">屏蔽此 path</button>
    </div>
  </div>
  <div class="cell c-size">3.2 KB</div>
  ...
  <div class="row-hover-actions">
    <button data-act="copy-url">复制 URL</button>
    <button data-act="copy-curl">复制 cURL</button>
    <button data-act="more">更多</button>
  </div>
</div>
```

CSS：

```css
.row { position: relative; }
.cell-hover {
  position: absolute;
  display: none;
  background: var(--ec-surface);
  border: 1px solid var(--ec-border);
  border-radius: 6px;
  padding: 2px;
  font-size: 11px;
  white-space: nowrap;
  z-index: 5;
  box-shadow: 0 2px 8px rgba(0,0,0,0.06);
}
.host-text:hover ~ .cell-hover.for-host { display: flex; gap: 4px; top: 100%; left: 0; }
.path-text:hover ~ .cell-hover.for-path { display: flex; gap: 4px; top: 100%; left: 60px; }
/* 浮层自身也要保持 hover 才显示 */
.cell-hover:hover { display: flex; gap: 4px; }
```

> **关键 trick**：`.host-text:hover ~ .cell-hover` 利用兄弟选择器，保证鼠标移到浮层上时也能继续显示（因为浮层悬挂在 `.host-text` 之后）。如果纯 CSS 间隙不可控，则降级到 JS：监听 `pointerenter` / `pointerleave` 加 `.is-shown` 类。

按钮 click 走事件委托：

```js
table.addEventListener('click', (e) => {
  const btn = e.target.closest('[data-act]');
  if (!btn) return;
  const row = btn.closest('.row');
  const id = row?.dataset.id;
  dispatch({ type: 'row-action', act: btn.dataset.act, id });
});
```

#### 进行中 / 失败行

```css
.row[data-status="pending"] .c-status::before { content: ''; ... animation: spin 1s linear infinite; }
.row[data-status="error"] { box-shadow: inset 3px 0 0 var(--ec-err); }
.row[data-status="error"] .row-error-line { display: block; padding-left: 110px; color: var(--ec-err); font-size: 11px; }
```

`pending` 行的 duration 单元每秒由 store reducer 重算（store 内有一个 `tickInProgress` 定时器）。

### 6.2 上下文菜单

单一 `<div id="ec-ctx-menu">` 实例，`document` 级别 `contextmenu` 监听：

```js
document.addEventListener('contextmenu', (e) => {
  const row = e.target.closest('.row');
  if (!row) return; // 不接管空白处的右键
  e.preventDefault();
  const cell = e.target.closest('.cell');
  const cellKind = cell?.classList.contains('c-host') ? 'host'
                 : cell?.classList.contains('c-method') ? 'method'
                 : ...;
  showCtxMenu({ x: e.clientX, y: e.clientY, sessionId: row.dataset.id, cellKind });
});

function showCtxMenu({ x, y, sessionId, cellKind }) {
  const items = buildMenuItems(sessionId, cellKind);
  const html = items.map(it => `
    <button class="ec-menu-item" data-act="${it.act}" data-arg="${it.arg ?? ''}">
      <svg class="ic"><use href="#${it.icon}"/></svg>
      <span>${it.label}</span>
      ${it.shortcut ? `<kbd>${it.shortcut}</kbd>` : ''}
    </button>
  `).join('');
  // ... 定位 + 显示
}
```

`buildMenuItems(sessionId, cellKind)` 按表 4.1.2-B 返回 items 数组。每个 item 形如 `{ icon: 'ic-copy', label: '复制 host', act: 'copy', arg: 'host' }`。

外部点击 / Esc / 滚动时关闭菜单。

### 6.3 详情 Header 操作栏

```html
<div class="ec-detail-actions">
  <button class="ec-btn primary" data-act="copy-curl">
    <svg class="ic"><use href="#ic-terminal"/></svg> 复制 cURL
  </button>
  <button class="ec-btn" data-act="copy-url">
    <svg class="ic"><use href="#ic-link"/></svg> 复制 URL
  </button>
  <button class="ec-btn" data-act="mute" title="屏蔽该 host 的全部请求">
    <svg class="ic"><use href="#ic-ban"/></svg> 屏蔽
  </button>
  <button class="ec-btn" data-act="star" data-on="false">
    <svg class="ic"><use href="#ic-star"/></svg> 收藏
  </button>
  <div class="ec-spacer"></div>
  <button class="ec-btn" data-act="more">
    更多 <svg class="ic"><use href="#ic-chevron-down"/></svg>
  </button>
  <span class="ec-meta-time">22:01:34</span>
</div>
```

`更多` 弹一个 popover（复用 ctx menu 组件，不同模板）：

| 项 | act | 图标 |
| --- | --- | --- |
| 复制响应 | `copy-resp` | ic-clipboard |
| 复制为 cURL（含 `-k`） | `copy-curl-k` | ic-terminal |
| 复制为 HTTPie | `copy-httpie` | ic-terminal |
| 复制为 fetch (JS) | `copy-fetch` | ic-code |
| 在新窗口打开 | `open-new` | ic-external-link |
| 导出为 JSON | `export-json` | ic-download |
| 导出为 HAR | `export-har` | ic-download |

### 6.4 JSON 树视图

```js
// 节点结构（递归）
type JsonNode = {
  key: string | number | null,  // 根为 null
  type: 'object' | 'array' | 'string' | 'number' | 'bool' | 'null',
  value: any,                   // primitive 直接放 / object array 不存，递归构建
  childrenCount?: number,       // object/array 才有
  collapsed: boolean,
  path: string,                  // jq 风格："" -> ".data" -> ".data.users[0]"
};
```

构建：单次 walk JSON 生成 flat list（参考 react-window 的"摊平"策略），然后 render 时只渲染 visible node（depth=0 始终 visible，depth>0 取决于父节点是否 collapsed）。

工具栏：

```html
<div class="ec-json-toolbar">
  <div class="ec-seg">
    <button aria-pressed="true" data-act="view-tree">树形</button>
    <button aria-pressed="false" data-act="view-raw">原始</button>
  </div>
  <button data-act="json-expand-all"><svg class="ic"><use href="#ic-expand"/></svg> 全展开</button>
  <button data-act="json-collapse-all"><svg class="ic"><use href="#ic-collapse"/></svg> 全收起</button>
  <button data-act="copy-json"><svg class="ic"><use href="#ic-clipboard"/></svg> 复制全部 JSON</button>
  <input class="ec-json-search" placeholder="在体内搜索...">
  <span class="ec-json-search-count" hidden>1 / 4</span>
</div>
```

体内搜索：实时 filter 节点 list，命中节点高亮 + 展开其全部祖先；count 显示 `current / total`，回车 / 上下箭头跳转命中。

复制单值：每个节点 hover 时右侧浮现一个 `复制` 微按钮（lucide `ic-copy`），点击复制 `JSON.stringify(value)`，toast `已复制 ${node.path}`。

> **决策 D4（默认展 2 层）实现**：构建时 `node.collapsed = node.depth >= 2`；> 200 个节点时（`flatList.length > 200`）在工具栏下方加一行 banner：`数据量较大，已默认折叠 ${n} 层。点击「全展开」查看全部。`

### 6.5 媒体预览 Tab

```js
function renderPreviewTab(session) {
  const ct = session.response_content_type ?? '';
  const url = `/__easy_charles_api/sessions/${encodeURIComponent(session.id)}/body?dir=resp&inline=1`;

  if (ct.startsWith('image/')) return renderImagePreview(url, session);
  if (ct.startsWith('video/')) return `<video controls preload="metadata" src="${url}"></video>`;
  if (ct.startsWith('audio/')) return `<audio controls src="${url}"></audio>`;
  if (ct.startsWith('font/') || ct.startsWith('application/font')) return renderFontPreview(url, ct);
  if (ct === 'application/pdf') return `<embed src="${url}" type="application/pdf">`;
  return '<p class="muted">该响应类型暂不支持预览</p>';
}

function renderFontPreview(url, ct) {
  const family = `ec-preview-${session.id}`;
  // 动态注入 @font-face，preview 区域用该 family 渲染
  const style = `@font-face { font-family: '${family}'; src: url('${url}') format('${guessFmt(ct)}'); }`;
  return `
    <style>${style}</style>
    <div class="ec-font-sample" style="font-family: '${family}', sans-serif">
      The quick brown fox jumps over the lazy dog<br>
      中文示例文本：你好，世界 0123456789
    </div>
  `;
}
```

图片 preview：`<img>` 加载完成后取 `naturalWidth/Height` 写入 meta 行；按钮 `下载` `复制为 Data URL` `在新窗口打开`。

### 6.6 屏蔽规则抽屉

抽屉是右侧滑入的 `<div class="ec-drawer">`，宽 380px。规则表格 + "新建" 按钮 + 导入导出。

数据结构：

```ts
type MuteRule = {
  id: string;            // crypto.randomUUID()
  kind: 'host' | 'path' | 'host_path' | 'regex';  // regex 为 v1.1 占位
  pattern: string;        // host_path 时 pattern = "host\u0001path"，分隔符避免冲突
  enabled: boolean;
  note?: string;
  createdAt: number;      // Date.now()
};
```

匹配实现：

```js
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

`hideMuted=true` 时表格 `filter` 阶段直接剔除；`false` 时仍显示但加 `.is-muted` class（CSS 上是浅色 + 删除线）。

顶部状态条：`已捕获 ${state.sessions.length}（屏蔽 ${mutedCount}）`。

导入导出：

- 导出：`Blob([JSON.stringify(rules, null, 2)], 'application/json')` + `URL.createObjectURL` + `<a download>`
- 导入：`<input type="file" accept="application/json">` → FileReader → `JSON.parse` → schema 验证 → 合并（同 pattern 跳过）

### 6.7 类型 chip 与预设

工具栏第二行：

```html
<div class="ec-type-chips" role="group">
  <button data-type="" aria-pressed="true">全部</button>
  <button data-type="api">API</button>
  <button data-type="html">HTML</button>
  <button data-type="js">JS</button>
  <button data-type="css">CSS</button>
  <button data-type="img">图片</button>
  <button data-type="font">字体</button>
  <button data-type="media">媒体</button>
  <button data-type="other">其他</button>
  <span class="ec-divider"></span>
  <!-- 预设 chips -->
  <button data-preset="my-slow">我的-慢请求 <svg class="ic ic-x"><use href="#ic-x"/></svg></button>
</div>
```

类型 → mime 前缀展开（与 §4.4 MIME_ALIAS 同源），多选 OR。点击 `全部` 清空类型集。

预设结构：

```ts
type Preset = {
  id: string;
  name: string;
  filter: {
    typeFilter: string[];
    advFilter: { ... };
    search: string;
  };
};
```

激活时 reducer 替换当前 `typeFilter` / `advFilter` / `search` 三块；再次点击同预设取消激活。

### 6.8 跟随最新 / 新增提示

实现：

```js
let userScrolledAway = false;
tablePane.addEventListener('scroll', () => {
  const atBottom = tablePane.scrollTop + tablePane.clientHeight >= tablePane.scrollHeight - 4;
  if (!atBottom && state.follow) {
    userScrolledAway = true;
    dispatch({ type: 'ui/follow', value: false });
    showFollowChip();  // "新增 N 条 · 点击跳转"
  }
});

// 当 store 检测到新 session 进入时
function onSessionsChanged(prev, next) {
  if (state.follow) tablePane.scrollTop = tablePane.scrollHeight;
  else updateFollowChipCount(next.length - prev.length);
}
```

---

## 7. 视觉系统

### 7.1 CSS Tokens（继承上轮 + 新增）

```css
:root {
  /* 已有 */
  --ec-bg: #f8fafc;
  --ec-surface: #ffffff;
  --ec-border: #e5e7eb;
  --ec-text: #0f172a;
  --ec-muted: #64748b;
  --ec-accent: #2563eb;
  --ec-ok: #16a34a;
  --ec-warn: #ea580c;
  --ec-err: #dc2626;
  --ec-info: #2563eb;

  /* 新增 · 类型 badge 调色板 */
  --ec-type-api:  #6366f1;
  --ec-type-htm:  #f43f5e;
  --ec-type-js:   #eab308;
  --ec-type-css:  #06b6d4;
  --ec-type-img:  #10b981;
  --ec-type-fnt:  #a855f7;
  --ec-type-vid:  #f97316;
  --ec-type-aud:  #f97316;
  --ec-type-oth:  #94a3b8;

  /* 新增 · 间距系统 */
  --ec-sp-1: 4px;
  --ec-sp-2: 8px;
  --ec-sp-3: 12px;
  --ec-sp-4: 16px;
  --ec-sp-5: 20px;

  /* 新增 · 动效 */
  --ec-dur-fast: 120ms;
  --ec-dur-base: 180ms;
  --ec-ease: cubic-bezier(0.2, 0.8, 0.2, 1);

  /* 新增 · 按钮规格 */
  --ec-btn-h: 28px;
  --ec-btn-radius: 6px;
  --ec-btn-pad: 10px;
}
```

dark theme 在 `[data-theme="dark"]` 里 override 所有需要变化的 token；类型调色板保持不变（饱和度调到 dark 上仍可读）。

### 7.2 按钮规格

```
.ec-btn        高 28px / 字号 13px / 圆角 6px / padding 0 10px / 图标 14px / 图标到文字间距 6px
.ec-btn.primary 背景 var(--ec-accent)，前景白
.ec-btn         背景 var(--ec-surface)，前景 var(--ec-text)，1px var(--ec-border)
.ec-btn.danger  前景 var(--ec-err)；只用在确认 dialog 里，绝不出现在常驻 toolbar
.ec-btn:hover   背景轻微变深；transition var(--ec-dur-fast) var(--ec-ease)
.ec-btn[data-on="true"]  背景 var(--ec-accent-soft)，前景 var(--ec-accent)
.ec-btn:focus-visible    2px solid var(--ec-accent) outline，offset 2px
```

### 7.3 浮层规格

```
.ec-cell-hover   背景 surface / 1px border / radius 6 / padding 2 / font 11
.ec-cell-hover button   高 22 / padding 0 8 / 无边框 / hover 背景 accent-soft
.ec-ctx-menu     背景 surface / 1px border / radius 8 / padding 4 / shadow 0 4 12 rgba(0,0,0,.08) / min-width 180
.ec-ctx-menu .item  高 28 / padding 0 10 / 图标 14 / 中文 13 / hover bg accent-soft
.ec-ctx-menu hr    margin 4 0 / border-top var(--ec-border)
```

---

## 8. lucide 图标清单

源：`lucide-static` 1.x（MIT），从 https://lucide.dev/icons 选用。打包脚本（一次性）：

```bash
# Build-time 准备 sprite（只在引入新图标时跑一次，结果 commit 进 repo）
node scripts/build-icons.mjs   # 产出 crates/easy-charles-proxy/src/web/icons.svg
```

`scripts/build-icons.mjs`（约 30 行 Node 脚本）：

1. 从 `node_modules/lucide-static/icons/` 读取下面清单的 SVG 文件
2. 提取每个 SVG 的 `<svg>` 内容，包成 `<symbol id="ic-xxx" viewBox="0 0 24 24">…</symbol>`
3. 拼接成单一 `<svg xmlns hidden style="position:absolute"><defs>…</defs></svg>` 写到 `icons.svg`

> 这份脚本只在维护期跑（每次新增图标），运行后 commit `icons.svg`；CI 只读 `icons.svg`，不需要 Node。也可以纯手动维护——20 多个图标完全可控。

图标语义映射：

| ID | lucide name | 用途 |
| --- | --- | --- |
| `ic-search` | `search` | 搜索框前缀 |
| `ic-filter` | `filter` | 高级过滤抽屉按钮 |
| `ic-ban` | `ban` | 屏蔽（按钮 / 菜单 / 抽屉） |
| `ic-trash` | `trash-2` | 清理 |
| `ic-clipboard` | `clipboard` | 复制（响应、JSON） |
| `ic-link` | `link` | 复制 URL |
| `ic-terminal` | `terminal` | 复制 cURL / HTTPie |
| `ic-code` | `code-2` | 复制 fetch(JS) |
| `ic-external-link` | `external-link` | 在新窗口打开 |
| `ic-download` | `download` | 导出 / 下载 body |
| `ic-star` | `star` | 收藏（空心） |
| `ic-star-fill` | `star`（带 `fill="currentColor"`） | 已收藏 |
| `ic-arrow-down` | `arrow-down-to-line` | 跟随最新 / 滚到底 |
| `ic-chevron-down` | `chevron-down` | "更多 ▾" |
| `ic-chevron-right` | `chevron-right` | 树视图未展开 |
| `ic-chevron-down-2` | `chevron-down` | 树视图已展开 |
| `ic-expand` | `unfold-vertical` | JSON 全展开 |
| `ic-collapse` | `fold-vertical` | JSON 全收起 |
| `ic-x` | `x` | 关闭 / 取消 / chip 删除 |
| `ic-eye` | `eye` | 只看此… |
| `ic-eye-off` | `eye-off` | 隐藏此… |
| `ic-pause` | `pause` | 暂停轮询 |
| `ic-play` | `play` | 恢复轮询 |
| `ic-sun` | `sun` | 浅色主题 |
| `ic-moon` | `moon` | 深色主题 |
| `ic-plus` | `plus` | 接入设备 |
| `ic-edit-3` | `edit-3` | 别名编辑 |
| `ic-spinner` | `loader-2` | 进行中（加 CSS 旋转） |

> 一律 `stroke="currentColor"` `fill="none"` `stroke-width="2"`，CSS 控制颜色和大小（`.ic { width: 14px; height: 14px; vertical-align: -2px; }`）。

---

## 9. 性能策略实现

### 9.1 虚拟滚动

```js
const ROW_HEIGHT = 28;   // px，固定行高
const BUFFER = 20;        // viewport 上下各多渲染的行数

function renderTable(rows) {
  if (rows.length <= 200) return renderAllRows(rows);

  const pane = els.tablePane;
  const viewportH = pane.clientHeight;
  const scrollTop = pane.scrollTop;

  const startIdx = Math.max(0, Math.floor(scrollTop / ROW_HEIGHT) - BUFFER);
  const endIdx = Math.min(rows.length, Math.ceil((scrollTop + viewportH) / ROW_HEIGHT) + BUFFER);

  const topPad = startIdx * ROW_HEIGHT;
  const bottomPad = (rows.length - endIdx) * ROW_HEIGHT;

  els.tableBody.style.paddingTop = `${topPad}px`;
  els.tableBody.style.paddingBottom = `${bottomPad}px`;
  els.tableBody.innerHTML = rows.slice(startIdx, endIdx).map(rowHtml).join('');
}

els.tablePane.addEventListener('scroll', throttle(() => renderTable(state.filteredRows), 16));
```

`throttle(fn, 16)` 即 ~60fps。

### 9.2 JSON 树 lazy 渲染

`buildFlatList` 一次 walk 全量；`visibleNodes` 由 reducer 根据每个节点的 `collapsed` 派生。render 时只渲染 visible，且 visible 列表 > 1000 时也走虚拟滚动（同上策略，行高 22px）。

### 9.3 fetch 取消

```js
let pendingDetailFetch = null;
async function loadDetail(id) {
  pendingDetailFetch?.abort();
  pendingDetailFetch = new AbortController();
  try {
    const r = await fetch(`/__easy_charles_api/sessions/${id}`, {
      signal: pendingDetailFetch.signal,
      cache: 'no-store',
    });
    // ...
  } catch (e) {
    if (e.name === 'AbortError') return;
    throw e;
  }
}
```

### 9.4 localStorage 写入 debounce

```js
const debouncedPersist = debounce((key, value) => {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch {}
}, 200);
```

`pref/*` action dispatch 后调用 `debouncedPersist(key, slice)`。

---

## 10. 文件影响清单（精确到函数）

### `crates/easy-charles-core/src/model.rs`

- `SessionSummary` 新增 2 字段（§3.1）
- `Session::summary()` 内增加 mime / size 提取
- `SessionFilter` 新增 5 字段 + 同步更新 `is_empty()` / `matches()`（§3.2）
- 新增 helper：`fn parse_content_type(headers: &[Header]) -> Option<String>`

### `crates/easy-charles-core/src/storage.rs`

- 不动；`MemorySessionStore` 已委托给 `SessionFilter::matches`
- 新增测试：`list_filtered_applies_mime_prefixes`、`list_filtered_applies_min_duration`、`list_filtered_applies_min_size`、`list_filtered_applies_since_until`

### `crates/easy-charles-proxy/src/web/mod.rs`

- `is_local_path` 增加 `path.starts_with("/__easy_charles_api/sessions/") && path.ends_with("/body")` 分支
- `handle_local_request` 增加 `(Method::GET, _) if … "/body"` 分发到 `api::session_body`

### `crates/easy-charles-proxy/src/web/api.rs`

- 新增 `pub(super) fn session_body(...)` 实现 §4.3
- 新增 helper `fn extract_id_from_body_path(path: &str) -> &str`
- 新增 helper `fn effective_mime(session: &Session, dir: &str) -> String`
- `parse_session_filter` 扩展 5 个新字段（§4.2）
- 新增测试：`session_body_returns_octet_stream_by_default`、`session_body_inline_keeps_mime_with_nosniff`、`session_body_404_when_no_body`、`session_body_400_on_invalid_dir`

### `crates/easy-charles-proxy/src/web/app.html`

全量重构主体 `<style>` + `<script>`，按 §5.1 分区段。骨架 HTML 增量：

- `<svg id="ec-icons" hidden>…</svg>`（来自 `include_str!("icons.svg")`，需要在 `app.rs::render` 里做 `{{ICONS_SVG}}` 占位替换）
- toolbar 第二行（类型 chip + 预设 chip）
- 详情 header 操作栏新结构
- 屏蔽抽屉、高级过滤抽屉两个隐藏 `<aside>`
- "更多" / 上下文菜单 popover 容器

### `crates/easy-charles-proxy/src/web/app.rs`

- 增加 `const ICONS_SVG: &str = include_str!("icons.svg");`
- `render` 函数追加 `.replace("{{ICONS_SVG}}", ICONS_SVG)`

### 新增文件

- `crates/easy-charles-proxy/src/web/icons.svg`（lucide sprite，~10KB）
- `scripts/build-icons.mjs`（开发期工具，不参与 cargo 构建）
- `scripts/README.md`（说明该脚本何时跑、依赖哪些 npm 包）

### 不动

- `runtime.rs` / `connect.rs` / `forward.rs` / `clients.rs` / `setup.html` / CLI

---

## 11. 验收（细化版，对照 spec §8）

> 全部以"在浏览器手动操作 + 跑 `cargo test` 自动断言"双重验证。

**后端（cargo test）**

- [ ] `summary_carries_response_content_type` 通过
- [ ] `summary_carries_response_body_size` 通过
- [ ] `list_filtered_applies_mime_prefixes` 通过
- [ ] `list_filtered_applies_min_duration` 通过
- [ ] `list_filtered_applies_min_size` 通过
- [ ] `list_filtered_applies_since_until` 通过
- [ ] `parses_session_filter_with_mime_and_thresholds` 通过
- [ ] `session_body_returns_octet_stream_by_default` 通过
- [ ] `session_body_inline_keeps_mime_with_nosniff` 通过
- [ ] `session_body_404_when_no_body` 通过
- [ ] `session_body_400_on_invalid_dir` 通过
- [ ] 全量 `cargo test` + `cargo clippy --all-targets` 无新增 warning

**前端手测**（按 spec §8 的 P1–P8 + 附加项逐条勾）

略，沿用 spec 的勾选清单原文。

---

## 12. 风险与备注

- **`BodyPreview.text` 在 `is_binary=true` 时是 hex string**：实现 `session_body` 时，需要先 `hex::decode` 还原原字节。需要在 `decode_preview_bytes` 里区分两种情况。是否引入 `hex` crate？建议**不引入**：手写 8 行的 hex 解码即可（lookup table 32 字节）。
- **`BodyPreview` 截断对预览的影响**：图片 / 视频被截断后预览破图。v1 做法：preview tab 顶部 banner `已截断 N / M bytes，预览可能不完整`；提供"下载完整 body"按钮（直接 `inline=0` 触发下载）。v2 考虑给 `Session` 加可选的 `Vec<u8>` 完整 body。
- **`icons.svg` 体积**：22 个图标 ≈ 10KB；放在 `app.html` 顶部 inline，每次 `/app` 请求多 10KB，可接受（上一轮 app.html 已经 ~30KB）。也可以拆 `/app/icons.svg` 单独 endpoint 让浏览器缓存，但增加路由复杂度，v1 先 inline。
- **CSS hover 浮层的兼容性**：`:hover ~ sibling` 在所有现代浏览器都支持；触屏长按等价右键由 `contextmenu` 事件处理（iOS Safari 在 long-press 后也派发 `contextmenu`，验证过）。
- **mime 解析的边界**：`Content-Type: application/json; charset=utf-8` 必须 strip 到 `application/json`；`multipart/form-data; boundary=...` 必须 strip 到 `multipart/form-data`。`parse_content_type` 在第一个 `;` 处截断 + trim + lowercase 即可。
- **预设过滤与设备过滤的优先级**：预设激活时**不覆盖**设备 chip 的 toggle 状态（设备 strip 是用户当下"我现在看哪台手机"的物理意图，预设是逻辑过滤的"配方"，二者正交叠加）。

---

## 13. 与上一轮 design 的关系

`2026-04-26-webui-redesign-design.md` 已经把工作面框架、device strip、Hero、主题搭好。本文档在那之上做"看包"维度的深耕，CSS tokens / 主题切换 / device strip / Hero 全部复用，不重新设计。
