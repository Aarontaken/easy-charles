# easy-charles WebUI 重设计 · 设计文档

> 日期：2026-04-26
> 状态：设计已确认，待写实施计划
> 负责模块：`crates/easy-charles-proxy/src/web/`（前端 HTML/CSS/JS） + `web/api.rs`（少量后端 endpoint）

---

## 1. 背景与目标

当前 WebUI（`/app`）有两个主要问题：

1. **快速接入面板布局崩坏** —— 侧栏 380px 宽，面板用 `grid-template-columns: 180px 1fr`，二维码占走 180px 后右侧文字栏只剩约 134px 可用宽度，导致标题、状态文案被严重挤压换行（已在用户截图中观察到）。
2. **整体信息架构不利于"看包"高频场景** —— 接入面板永久占据侧栏顶部，session 列表用稀疏卡片（每条 ~80px），翻几百条请求时密度太低；一坨 detail card 流没有 tab 收纳；中英文混排；手动 Refresh 按钮和 4s 自动轮询并存。

目标：把 WebUI 从"接入面板霸占侧栏 + 卡片列表 + 一坨详情"重做成"高效看包工作面"，并让多设备接入和过滤成为头等公民。

不在范围（YAGNI）：

- 实时 SSE / WebSocket 推送（保留现有 4s 轮询）
- 请求重放、断点、改写
- 时序 waterfall（详情面板留 `耗时` tab 占位即可）
- 别名跨机/跨浏览器同步
- 离线持久化（仍是内存 store）

---

## 2. 核心决策（已与用户确认）


| 维度          | 决策                                                                                          |
| ----------- | ------------------------------------------------------------------------------------------- |
| 主使用场景       | 接入低频、看包高频                                                                                   |
| 顶层布局        | 顶部设备 strip（横向）+ 主区上下/左右双分栏                                                                  |
| 零设备/接入新设备形态 | Hero 卡片接管主区；接入后自动塌陷为正常工作面                                                                   |
| 主区分栏        | 左侧紧凑表格（60%）+ 右侧详情（40%），可拖动分割条                                                               |
| 设备 chip 点击  | Toggle（默认全亮 = 全选；点击 chip 切换显示/过滤；全部点暗时自动反转回全选）                                              |
| 设备别名编辑      | 双击 chip 就地编辑；回车保存、Esc 取消、失焦保存；存 localStorage（按 IP 索引）                                       |
| 视觉风格        | 中性浅灰为主，顶 bar 提供 ☀/🌙 切换；一套主题变量驱动两种模式                                                        |
| 状态轮询        | 默认 4s 自动轮询，顶 bar `▶ 实时 / ⏸ 已暂停` toggle，旁边显示"已捕获 N · X 秒前更新"                                 |
| 清理          | toolbar 内"全部 / 错误"过滤左侧加一个 `清理` 按钮，直接清空（无确认、无 Undo），新增 `DELETE /__easy_charles_api/sessions` |


---

## 3. 信息架构

```
┌─────────────────────────────────────────────────────────────────────────┐
│  Top Bar (44px)                                                          │
│  [logo] easy-charles  [device chips ...]  [+ 接入新设备]  ☀/🌙  ▶/⏸ │
├─────────────────────────────────────────────────────────────────────────┤
│  Toolbar (36px)                                                          │
│  [search...]                          [清理]  [全部 (140) | 错误 (3)]   │
├──────────────────────────────────┬──────────────────────────────────────┤
│                                  │                                      │
│                                  │  Detail Panel                        │
│  Sessions Table (60%)            │  ─────────────────────────           │
│  Time | Method | Host/Path |     │  Header (常驻一行 summary)            │
│         Device | Status | Dur    │  ─────────────────────────           │
│  ...                             │  [概览][请求][响应][耗时]              │
│                                  │  ...                                 │
└──────────────────────────────────┴──────────────────────────────────────┘
                                   ↑ resizable splitter
```

**零设备态**：表格 + 详情整体被 Hero 卡片接管（QR 大图 + 接入三步 + 等待提示）。Hero 收回的触发时机 = `/devices` 返回首个 `cert_downloaded == true` 的设备（即真正"装好了证书并发出过 HTTPS 请求"）；只设了代理还没装证书时仍保持 Hero（用户还在装证书的步骤里）。点 `+ 接入新设备` 按钮可重新接管，按 Esc 或再次点击收回。

---

## 4. 顶部设备 Strip

**结构**：

```
[ logo + "easy-charles" ]  [chip][chip][chip]...→  [+ 接入新设备]  [☀/🌙] [▶/⏸  N · Xs]
        固定               中部水平滚动               固定               固定
```

设备多时 chip 区横向滚动（不换行），避免 top bar 高度跳动。

**chip 元素**：

```
┌───────────────────────────────────┐
│ ●  iPhone-小张 ·31.86  128       │
└───────────────────────────────────┘
   状态点  别名/IP   计数
```


| 字段    | 来源              | 显示规则                                                                                                                    |
| ----- | --------------- | ----------------------------------------------------------------------------------------------------------------------- |
| 状态点颜色 | 后端 device 数据    | 绿=证书已生效（`cert_downloaded == true`）/ 灰=已设代理但还没装证书（HTTP 已通、无 HTTPS 命中）/ 红=最近 30s 内出现 5xx 或网络/TLS error（4xx 不算红，4xx 是业务正常） |
| 别名    | 前端 localStorage | 用户设过 → 显示"别名 ·IP后两段"；没设过 → 显示完整 IP                                                                                      |
| 计数    | 后端 + 前端过滤       | 当前过滤窗口内的请求数                                                                                                             |


**交互**：

- 默认所有 chip 亮（=全选），全亮时表格不做设备过滤
- 单击 chip：toggle 亮/暗（暗 = 视觉上变灰、状态点保留），表格立即按"亮 chip 的并集"过滤
- **空过滤态防呆**：当只剩最后一个亮 chip 时，再次点击该 chip 不会变暗（点击被吸收），用户感知是"无法把所有设备都隐藏"——避免出现"亮 chip 集合为空 → 自动反转回全亮"的闪烁感
- 双击 chip：进入编辑态，chip 文字变 input（保留宽度），回车保存 / Esc 取消 / 失焦保存
- 别名仅存在浏览器（`localStorage.setItem('ec.alias.<ip>', name)`），换浏览器/匿名窗口失效

**新设备发现**：后端轮询返回新 IP 时，前端给 chip 加 `data-new` 属性 + 一次性 pulse 动画（500ms）。

---

## 5. 接入新设备 / 零设备 Hero

**触发**：

- 启动后还没设备 → Hero 默认占据主区
- 已有设备时点 `+ 接入新设备` → Hero 重新接管，再点一次或按 Esc 关闭（回到工作面）

**Hero 内容**（垂直居中，宽度限 480px）：

```
       ┌────────────┐
       │            │
       │    QR      │       扫码下载证书
       │   140px    │       ──────────────
       │            │       Wi-Fi 代理设为
       └────────────┘       192.168.31.86:8888
                            （加 copy 按钮）

       ① Wi-Fi 代理设为上面这个地址
       ② 用相机扫码下载并安装 CA 证书
       ③ 访问任意 HTTPS 站点，设备会出现在
          上方的设备栏，开始抓包

                                 ⏳ 等待手机连接…
```

文案统一中文（不再 `快速接入 / Quick Access` 双语并列）。底部"等待中"小提示让用户知道页面是活的。

---

## 6. Sessions 表格

**列定义**：


| 列           | 宽度    | 内容                                | 颜色规则                                                 |
| ----------- | ----- | --------------------------------- | ---------------------------------------------------- |
| 时间          | 64px  | `HH:mm:ss`（local）                 | muted                                                |
| 方法          | 44px  | GET / POST / PUT / DELETE / OTHER | GET 绿 / POST 橙 / PUT 蓝 / DELETE 红 / 其他 灰             |
| Host / Path | 弹性    | `<b>host</b> path?query`          | host 加粗主色 + path 等宽 muted；单行省略                       |
| 设备          | 110px | 别名（无别名 fallback IP 全段）            | muted                                                |
| 状态          | 50px  | HTTP code 或 `pending` 或 `error`   | 2xx 绿 / 3xx 蓝 / 4xx 橙 / 5xx 红 / pending 灰 / error 红字 |
| 耗时          | 56px  | `123ms` / `1.2s`                  | muted                                                |


**行高**：~28px。
**hover**：浅蓝（浅色主题）/ 浅 slate（深色主题）。
**active（选中）**：中蓝高亮整行 + 左侧 3px 主色边条。
**键盘**：↑/↓ 切换 active；Enter 不需要（active 即详情）。

**Toolbar**（表格上方）：

```
[ 🔍 搜索 host/path/method/status...  ]   [清理]  [全部 (140) | 错误 (3)]
```

- 搜索：沿用现有 `?host=&path=&method=&status=` 前端筛选（已实现）
- `清理`：secondary 灰按钮，`🗑 清理`，点击发 `DELETE /__easy_charles_api/sessions` → 服务端清空内存 store → 前端列表立即清空 + toast `已清空 N 条`；无二次确认、无 Undo
- `全部 / 错误`：分段控件；错误 = `status_code >= 400 || error != null`

**与设备 strip 的联动**：当设备 strip 取消选了某些 chip，表格按"亮 chip IP 集合"隐藏不匹配的行（不是显示后变灰）；toolbar 中"全部 (N)"的 N 跟随当前过滤后的总数。

---

## 7. Detail Panel

**Header（常驻一行 summary，无论切哪个 tab 都不变）**：

```
GET api.example.com:443
/v2/users/12345/profile
[200]  128 ms  ·  3.2 KB  ·  iPhone-小张
```

**Tabs**：


| Tab | 内容                                                                                                            | v1 状态 |
| --- | ------------------------------------------------------------------------------------------------------------- | ----- |
| 概览  | Session ID / Started At / Client / Duration / Error；新增 `复制为 cURL` 按钮（只复制方法 + URL + headers + body，不打理 binary） | 实现    |
| 请求  | Headers（折叠分组） + Body（JSON 自动 pretty + 行号；非 JSON 原样）                                                           | 实现    |
| 响应  | 同请求；binary 仍走 hex 预览                                                                                          | 实现    |
| 耗时  | 单个 `duration_ms` 数字 + 占位说明 "更详细的 DNS/Connect/TLS/TTFB 分解将在 v2 提供"                                             | 占位    |


**Body 区域**：跟随主题变量；不再用与整体不调和的纯黑底（当前 `pre { background: #1f2937 }`）。

- 浅色：背景 `#f1f5f9`、字 `#0f172a`
- 深色：背景 `#020617`、字 `#a5b4fc`，外加 1px 主题边框

---

## 8. 视觉系统

**主题变量**（写在 `:root` + `[data-theme="dark"]`）：

```css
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
}
```

**主题切换**：top bar 右侧一个 ☀ / 🌙 图标按钮，点击切换 `<html data-theme>` 属性 + 写 `localStorage.theme`；初始读取 `localStorage.theme || matchMedia('(prefers-color-scheme: dark)')`。

**字体**：保持现有 system stack；表格行内 host/path 用等宽（`ui-monospace`）以利对齐。

---

## 9. 状态轮询

**沿用现有 4s 轮询节奏**（不引入 SSE）。

**三条轮询的明确分工**：


| 端点                                 | 间隔  | 用途                             |
| ---------------------------------- | --- | ------------------------------ |
| `GET /__easy_charles_api/sessions` | 4s  | 主表格列表                          |
| `GET /__easy_charles_api/devices`  | 2s  | 设备 strip 状态点（绿/灰/红）+ 计数        |
| `GET /__easy_charles_api/status`   | 2s  | 代理地址 + qr_url（仅 Hero 展开时拉，平时停） |


**Top bar 右侧指示器**：

```
[▶ 实时]  已捕获 140 · 2s 前更新
```

切到暂停态时变：

```
[⏸ 已暂停]  已捕获 140 · 暂停于 12:01:34
```

- 实时态：每 4s 调 `/__easy_charles_api/sessions`，每 2s 调 `/__easy_charles_api/status`（保持现有节奏）
- 暂停态：完全不发 fetch；服务端仍在记录（这是关键 —— 暂停只影响前端拉取），恢复时立即拉一次，跳过的 session 会一次性补齐
- 暂停期间 UI 不冻结，仍可搜索、切设备、看详情

---

## 10. 后端 API 改动

**新增 / 修改**：


| 方法     | 路径                             | 说明                                                                               | 状态     |
| ------ | ------------------------------ | -------------------------------------------------------------------------------- | ------ |
| GET    | `/__easy_charles_api/devices`  | 返回所有"曾经接入"的设备（不只是当前在线）：IP / 首次接入时间 / 最近活跃时间 / 累计请求数 / 证书是否生效                     | **新增** |
| DELETE | `/__easy_charles_api/sessions` | 清空内存 session store；返回 `{ "cleared": N }`                                         | **新增** |
| GET    | `/__easy_charles_api/sessions` | 已有，扩展支持 `?device=<ip>&device=<ip>...` 多值过滤（可与 host/method/status/path 组合）        | **扩展** |
| GET    | `/__easy_charles_api/status`   | 已有，保留 `primary_address` / `qr_url` / `allowlist`；移除 `clients` 字段（被 `devices` 取代） | **缩减** |


**为什么前端就能算 device 列表，仍在服务端做？**

- `/devices` 返回稳定的"历史曾经接入"集合，前端不用从 sessions 列表里反推（避免 sessions 被清空后设备 chip 消失）
- 服务端已有 `ClientRegistry`（参考 `clients.rs`），扩展返回字段成本极小

**别名为何不放服务端？**

- 别名是用户偏好（不是抓包数据），前端 localStorage 即可
- 避免新增持久化层、避免多用户冲突
- 一台机器换浏览器后看到的就是 IP，与"临时别名"语义一致

---

## 11. 文件影响清单

**修改**：

- `crates/easy-charles-proxy/src/web/app.html` —— 全量重写 HTML / CSS / JS（最大改动）
- `crates/easy-charles-proxy/src/web/api.rs` —— 新增 `devices` / `clear_sessions`，扩展 `sessions` 多值 device 过滤，调整 `status` 返回字段
- `crates/easy-charles-proxy/src/web/mod.rs` —— 注册新路由 `DELETE /sessions` 和 `GET /devices`
- `crates/easy-charles-proxy/src/clients.rs` —— `ClientRegistry` 加一个 `snapshot_all() -> Vec<DeviceOverview>` 方法
- `crates/easy-charles-proxy/src/storage` —— 内存 store 加一个 `clear()` 方法（已有的 trait 可能需要扩展）

**新增**：无新文件（HTML/CSS/JS 仍内嵌于 `app.html`，与现有风格一致）。

**不动**：proxy 抓包内核（`runtime.rs` / `connect.rs` / `forward.rs`），`/setup` 老页面（保留作为兜底，不再是主要入口）。

---

## 12. 验收清单

- 启动 `easy-charles` → 浏览器打开 → 看到 Hero 占据主区，QR 清晰可扫，主区无残留侧栏
- 手机扫码 + 设代理 + 访问 HTTPS 站 → 设备 chip 出现在 top bar，状态点变绿，Hero 自动收起
- 双击 chip 输入"iPhone-小张" → 回车保存 → chip 显示新别名；刷新页面别名仍在
- 第二台手机接入 → 第二个 chip 出现 + pulse 动画
- 单击其中一个 chip → 表格立即只显示该设备的请求；表格"设备"列与剩余亮 chip 一致；toolbar `全部 (N)` 数字更新
- 把所有 chip 都点暗 → 自动恢复全亮全选
- 点击 `清理` → 列表瞬间清空，toast `已清空 140 条`，设备 chip 仍在（别名保留）
- 表格在窗口宽度 1280px / 1440px / 1920px 下都能正常显示六列、host/path 单行省略
- 切到深色 → 颜色变 slate / 蓝色高亮，下次刷新仍是深色
- 点 `⏸ 已暂停` → 4s 后表格不增加新行；点 `▶ 实时` → 立刻补齐期间产生的新 session

---

## 13. 风险与备注

- **localStorage 别名丢失**：若用户清缓存或换浏览器，别名会消失。可接受，但首次重新打开时设备 chip 显示纯 IP，需要用户重新双击编辑。
- **window 窄屏（< 1100px）**：表格六列太挤，需要 fallback —— 简单做法：< 1100px 隐藏"设备"列（设备 chip 仍在 top bar，过滤功能不受影响），< 900px 进一步隐藏"耗时"列。
- **storage 接口扩展**：`SessionStore` trait 现在没有 `clear()`，需要加一个；现有内存实现是 `Vec`，加一行 `self.entries.write().await.clear()` 即可；以后落盘实现要遵守同语义。
- **表格虚拟化**：当前 in-memory store 默认上限 ~1000 条（FIFO 驱逐），DOM 直接渲染可接受；若 v2 改持久化或上调上限，再引入虚拟列表（参考 react-window 思路，纯 JS 也能做）。

---

## 附录 · 用户访谈要点（用于追溯设计动机）

- 接入低频、看包高频 → 优先表格密度而非接入面板
- 多设备接入是未来常态 → 设备 chip 成为头等公民、过滤入口
- 默认全选 + chip toggle → 允许"看全部"也允许"只看一台"，无 modal、无菜单
- 临时别名 → 双击 chip、不持久到服务端
- 清理按钮 → 与 Charles 的 `Clear` 语义对齐，无二次确认（开发场景再抓即可）

