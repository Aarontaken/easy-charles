# easy-charles WebUI 看包体验改进 · 需求稿

> 日期：2026-04-30
> 状态：需求稿 v1，待与用户对齐决策点后转 design
> 上游：`docs/superpowers/specs/2026-04-26-webui-redesign-design.md`（已落地的"工作面"重构）
> 影响模块：`crates/easy-charles-proxy/src/web/`（前端） + `web/api.rs`（少量 API） + `easy-charles-core`（filter/store 扩展）

---

## 1. 背景与目标

上一轮 WebUI 重构（2026-04-26）解决了"工作面布局 + 多设备 chip + 主题"等结构性问题，目前已经能稳定看包。但在**真正高频的"看一条请求"场景**里，仍有以下体感问题（用户原话）：

1. 交互单调，交互感弱（一坨表格 + 一坨详情，没有响应、没有节奏）
2. 缺少快速过滤（如"只看 JSON / 只看接口请求 / 只看图片"等一键预设）
3. 噪音请求屏蔽缺失（业务里频繁的"网络可用性探测"无法一键忽略）
4. JSON body 没法一键复制、没有结构化的展开/收起、没有路径选择
5. 资源类响应（图片/字体/视频）没有内联预览，每次都要外部打开
6. `cURL` 入口太隐蔽（埋在"概览"tab 末尾的次按钮里）

目标：把 WebUI 从"能看包"升级到"看得爽"。让单条请求的查看、复制、过滤、屏蔽都在 ≤ 2 次点击内完成（**不依赖快捷键，不要求记忆**），全程靠 hover、右键、可懂的按钮；并把"交互反馈"做出来，让用户感觉到工具是活的、是懂他的。

不在范围（YAGNI 守住）：

- 请求重放 / 改写 / 断点（属于 v2 的"调试"维度，与"看包"分开）
- WebSocket 帧级别 inspector
- 时序 waterfall（详情 `耗时` tab 仍占位）
- 后端持久化（屏蔽规则、固定标签等仍走 localStorage）
- 跨设备/跨浏览器同步（同上）

---

## 2. 现状盘点


| 能力                             | 当前状态   | 备注                                      |
| ------------------------------ | ------ | --------------------------------------- |
| 表格列：时间/方法/Host·Path/设备/状态/耗时   | 已有     | 缺 mime/size/类型                          |
| 搜索（host/path/method/status 子串） | 已有     | 仅前端简单 `includes`                        |
| 分段过滤：全部 / 错误                   | 已有     | 维度过少                                    |
| 设备 chip toggle 过滤              | 已有     | OK                                      |
| 详情 tab：概览 / 请求 / 响应 / 耗时       | 已有     | body 仅 `JSON.stringify(_, null, 2)`，无折叠 |
| 复制为 cURL                       | 已有     | 埋在概览 tab 末尾，难发现                         |
| 主题切换 / 暂停轮询 / 清理               | 已有     | OK                                      |
| 复制 JSON / 复制响应体                | **缺失** |                                         |
| JSON 树形展开折叠                    | **缺失** |                                         |
| 在响应体内搜索                        | **缺失** |                                         |
| 图片/媒体内联预览                      | **缺失** | 完全无法预览                                  |
| 屏蔽规则（隐藏指定 host/path）           | **缺失** |                                         |
| 类型/Mime 快速过滤预设                 | **缺失** |                                         |
| 键盘导航                           | **缺失** | 鼠标-only                                 |
| 大列表虚拟滚动                        | **缺失** | DOM 直渲，>1k 条会卡                          |
| 自动滚动到最新                        | **缺失** | 新请求被推到底部看不到                             |
| 行内动效（new badge / hover 提示）     | 弱      | 仅 chip pulse                            |


---

## 3. 设计原则

1. **2 次点击触达任何能力**——任何高频动作都不应该藏在三层菜单或某个 tab 末尾。
2. **鼠标到哪儿，菜单就在哪儿**——hover 出现轻动作（filter / 屏蔽），右键出现完整上下文菜单；不依赖任何快捷键，不要求用户记忆。
3. **图标必须可懂**——按钮以"图标 + 中文短词"组合为主；只在空间紧张的列内单元用纯图标，且必须保证 hover tooltip 有完整中文释义；emoji 装饰一律删掉，统一走单色线性图标 / 文字按钮的视觉语汇。
4. **预设 > 配置**——预设过滤覆盖 80% 场景，剩下 20% 走自由表达式。
5. **状态可记忆**——主题、过滤、屏蔽规则、面板宽度、最近一次选中行，刷新后都还在。
6. **反馈要克制但要有**——选中、复制、过滤生效都给一个轻量 toast / 微动效，但不打扰。
7. **不动后端抓包内核**——本轮所有改动止于 `web/` + 少量 `core` filter 扩展。

---

## 4. 功能需求

### 4.1 表格升级（密度 + 信息量 + 节奏感）

#### 4.1.1 新增列与可视化

新增列（默认显示，窄屏自适应隐藏，详见 4.1.4）：


| 列   | 宽度   | 内容                                                                   | 视觉               |
| --- | ---- | -------------------------------------------------------------------- | ---------------- |
| 类型  | 36px | 一个图标 + 一个 badge 字母（`JS`/`IMG`/`API`/`HTML`/`CSS`/`FONT`/`VID`/`OTH`） | 颜色按类型映射          |
| 大小  | 64px | 响应体 size，自动单位（`1.2 KB` / `345 KB` / `1.1 MB`）                        | muted；> 1MB 加粗加色 |


类型识别策略（按优先级）：

1. 响应 `Content-Type` 主类型：`image/`* → IMG，`video/`* → VID，`audio/`* → AUD，`font/*` 或 `application/font-*` → FONT
2. 子类型：`application/json` / `application/x-www-form-urlencoded` / `application/xml` → API，`text/html` → HTML，`text/css` → CSS，`application/javascript` / `text/javascript` → JS
3. 路径后缀兜底：`.png/.jpg/.webp/.svg/.gif` → IMG，`.js/.mjs` → JS，`.css` → CSS，`.woff/.ttf/.otf` → FONT
4. 兜底 → OTH

> 这要求后端 `SessionSummary` 增加两个字段：`response_content_type: Option<String>`、`response_body_size: Option<u64>`。两个值都已在 `Session` 内部存在，只是没投影到 summary。

#### 4.1.2 行交互升级（核心改进 · hover + 右键 first）

设计前提：**用户既要"轻量过滤"也要"完整菜单"**。前者在 hover 时直接出小按钮；后者在右键时出完整菜单。鼠标移到哪个子单元，菜单/按钮的内容就跟着变。

##### A. Hover 子单元 → 轻动作浮层

鼠标 hover 在表格行上时：

- **整行底色**变浅蓝（已有）
- **悬停在 host 单元**：host 文字下方浮一行细长气泡，包含 2 个轻按钮：
  ```
   只看此 host    屏蔽此 host
  ```
- **悬停在 path 单元**：同样浮一行：
  ```
   只看此 path    屏蔽此 path
  ```
- **悬停在 method/状态/类型/大小/耗时单元**：浮一行：
  ```
   只看 GET 请求      （或 "只看 4xx" / "只看 image/*" 等，按当前列语义）
  ```
- **悬停在设备单元**：浮 `只看此设备`（与顶 bar chip 联动）
- **悬停在行末空白**：浮 3 个主操作按钮 `复制 URL` `复制 cURL` `更多…`

> 所有"只看"按钮都是把对应条件追加到当前过滤组合（不会清空已有过滤）；再次点击同条件可取消。"屏蔽"按钮等价于打开屏蔽规则抽屉并预填好 host/path。

视觉规范：

- 浮层是 **subtle pill-style**：浅灰底、1px 边框、≈22px 高、字号 11px、按钮间距 6px
- 用 CSS `:hover` + `position: absolute` 实现，无需 JS
- 移出立即消失，无延迟（避免误触）
- 不要 emoji，按钮里只放中文短词

##### B. 右键任意位置 → 完整上下文菜单

右键菜单的内容**根据右键命中的子单元**动态变化（按 8/2 原则保留高频项，其它折进 `更多…` 二级菜单）：


| 右键位置      | 菜单顶部（与该单元相关）                  | 菜单底部（行级别通用）                                                 |
| --------- | ----------------------------- | ----------------------------------------------------------- |
| host 单元   | 复制 host · 只看此 host · 屏蔽此 host | --- 复制 URL · 复制 cURL · 复制响应 · 收藏此请求 · 在新窗口打开                |
| path 单元   | 复制 path · 只看此 path · 屏蔽此 path | 同上                                                          |
| method 单元 | 只看此方法                         | 同上                                                          |
| status 单元 | 只看此状态码 · 只看 Nxx               | 同上                                                          |
| 类型单元      | 只看此类型                         | 同上                                                          |
| 设备单元      | 只看此设备 · 隐藏此设备                 | 同上                                                          |
| 行其他位置     | （无单元相关项）                      | 复制 URL · 复制 cURL · 复制响应 · 屏蔽此 host · 屏蔽此 path · 收藏 · 在新窗口打开 |


视觉规范：

- 菜单宽度 ≈ 200px，最多 8 行直接可见，超出走"更多…"二级菜单
- 每行格式：`图标 + 中文`（图标统一 14px 单色线条），不堆 emoji
- 危险项（屏蔽、删除）用 muted 文字色，不要红到刺眼
- ESC 或点击外部关闭

##### C. 其他保留交互


| 交互           | 行为                               |
| ------------ | -------------------------------- |
| 单击行          | 选中并加载详情（已有，保留）                   |
| 长按行（触屏）      | 等价右键菜单                           |
| 双击 host/path | 等价于该单元 hover 浮层的"只看…"主按钮（一个手势完成） |


#### 4.1.3 行视觉节奏

- 新增请求**滚入**动画：从顶部下落 100ms（仅在"自动滚动到最新"开启时）
- 进行中的请求（`status_code == null && error == null`）：行末状态列显示一个旋转的 dot；duration 列显示已经过的实时秒数
- 失败请求（`error != null`）：左侧 3px 红色边条 + 行底部一行小字给出错误概要（如 `connection reset by peer`）
- > 1MB 的响应：size 列加粗 + 橙色，提醒"这是大包"

#### 4.1.4 自适应宽度（覆盖现有 fallback）


| 视宽        | 显示列                            |
| --------- | ------------------------------ |
| ≥ 1280px  | 时间·方法·类型·Host/Path·大小·设备·状态·耗时 |
| 1100–1279 | 隐藏"设备"列                        |
| 900–1099  | 再隐藏"耗时"                        |
| < 900     | 再隐藏"大小"，类型列收为纯图标               |


### 4.2 智能过滤体系

#### 4.2.1 类型快速过滤（toolbar 上一行）

工具栏在搜索框右侧增加一组**多选** chip：

```
[全部] [API/JSON] [HTML] [JS] [CSS] [图片] [字体] [媒体] [其他]
 默认       ↑ 互斥          ↑ 之后这些都是多选
```

- 点击「全部」清空所有类型筛选
- 点击其他任意一个 → 进入"只看选中类型"模式（多选叠加，OR 关系）
- 状态持久化到 `localStorage.ec.typeFilter`
- 与现有"全部 / 错误"分段控件**正交**（一个管类型，一个管状态）

#### 4.2.2 高级过滤抽屉（toolbar 右侧 `[漏斗图标] 过滤` 按钮）

打开抽屉后可设置：

- 状态码区间：`2xx / 3xx / 4xx / 5xx / 网络错误` 多选
- 耗时阈值：`仅显示 > _ ms` 的请求（输入框）
- 大小阈值：`仅显示 > _ KB` 的请求
- 时间窗口：`最近 1 / 5 / 30 分钟` 或自定义起止
- 方法多选
- 设备多选（与顶 bar chip 联动；任何一处变更另一处实时反映）

抽屉底部按钮：`重置` / `保存为预设…`（保存到 localStorage，下次出现在 4.2.3）。

#### 4.2.3 自定义预设过滤

用户可以把当前 toolbar + 抽屉的过滤组合**保存为命名预设**，预设以 chip 形式排在类型 chip 右侧，例如：

```
[API/JSON] [图片] | [我的-接口慢请求]✕ [我的-登录态]✕
                  ↑                    ↑ 鼠标悬停出现 ✕ 删除
```

预设存 `localStorage.ec.presets`（数组）。同一时刻只能激活一个预设；点击预设 chip 会**应用预设包含的全部过滤条件**（覆盖当前过滤）。

#### 4.2.4 搜索框升级


| 能力   | 说明                                                                                                 |
| ---- | -------------------------------------------------------------------------------------------------- |
| 字段语法 | 支持 `host:api.example.com`、`status:5xx`、`method:POST`、`mime:json`、`device:192.168.31.86` 前缀；不带前缀按全文 |
| 多条件  | 空格分隔默认 AND，`OR` 关键字（大写）连接 OR                                                                       |
| 历史   | 记录最近 10 条搜索；按 ↑ 调出                                                                                 |
| 清除   | `Esc` 或 `×` 按钮清空                                                                                   |
| 高亮   | 命中的 host/path 子串在表格里加底色高亮                                                                          |


### 4.3 屏蔽规则（noise filter）

#### 4.3.1 入口

- 表格行右键 → `屏蔽此 host` / `屏蔽此 path` / `屏蔽匹配规则…`
- 详情面板 header 右上 → `屏蔽` 按钮（同义）
- toolbar 右侧 → `[禁止图标] 屏蔽规则 · 3` 计数按钮，点开规则管理抽屉

#### 4.3.2 规则结构

每条规则：

```jsonc
{
  "id": "uuid",
  "kind": "host" | "path" | "host_path" | "regex",
  "pattern": "metrics.example.com",  // 或 path 或 host+path 或 regex
  "enabled": true,
  "note": "心跳/网络探测",            // 可选备注
  "created_at": "2026-04-30T22:00:00Z"
}
```

存 `localStorage.ec.muteRules`。

#### 4.3.3 行为语义

- 被屏蔽的请求**不显示在表格里**（默认）
- toolbar 右上一个小开关：`☑ 隐藏被屏蔽的请求`，关闭后已屏蔽请求以**淡出 + 删除线**形式出现，点击仍可看详情
- 顶部状态条上多一个 muted 数字：`已捕获 1240（屏蔽 87）`
- 屏蔽规则**不影响后端抓包**，只影响展示——这点必须明示，避免用户误以为是断流

#### 4.3.4 规则抽屉


| 字段      | 控件                                                |
| ------- | ------------------------------------------------- |
| 规则列表    | 表格：启用 / 类型 / pattern / 备注 / 命中数（最近一次进入抽屉时统计） / 删除 |
| 新建      | 顶部按钮 → 表单：选 type → 填 pattern → 备注 → 启用            |
| 导入 / 导出 | JSON 文件互导（方便跨设备搬运）                                |


### 4.4 详情面板增强

#### 4.4.1 Header 强化

当前 header 只有标题、路径、几个 badge，信息量太少。重新组织为：

```
GET   api.example.com:443                                 [200] 128ms · 3.2KB
/v2/users/12345/profile?lang=zh                                  iPhone-小张
─────────────────────────────────────────────────────────────────────────────
[ 复制 cURL ]  [ 复制 URL ]  [ 屏蔽 ]  [ 收藏 ]      [ 更多 ▾ ]      22:01:34
```

按钮设计规范：

- 常驻 4 个**主操作**：复制 cURL · 复制 URL · 屏蔽 · 收藏
- 一个 `更多 ▾` 折叠次操作：复制响应 · 复制为 HTTPie · 复制为 fetch(JS) · 复制为 cURL（含 -k）· 在新窗口打开 · 导出为 JSON · 导出为 HAR
- 按钮统一 28px 高、13px 字号、`线性图标 + 中文短词` 组合（剪贴板图标 + "复制 cURL"），**不堆 emoji**
- "屏蔽"按钮悬停 600ms 后出现 tooltip：`屏蔽该 host 的全部请求`，避免误点
- "收藏"是 toggle：未收藏显示空心图标 + "收藏"，已收藏显示实心图标 + "已收藏"
- 收藏行为：被收藏的 session 在表格行首加一个实心收藏图标，且**不会被"清理"按钮清除**（清理仅清非收藏；点 toolbar 清理按钮的右侧三角箭头可弹出 `全部清理（含收藏）` 二级选项）
- 时间戳明确到秒，置于操作栏右端 muted 字色

#### 4.4.2 Tabs 重构


| Tab       | 内容                                                                                              | 备注                                 |
| --------- | ----------------------------------------------------------------------------------------------- | ---------------------------------- |
| 概览        | session ID / 协议版本 / TLS 版本 / 客户端 / 服务器 IP / 起止时间 / 请求总耗时 / 上下行字节                                | 比当前更结构化的 KV                        |
| Headers   | 请求 + 响应 headers，**分组折叠**（General / Request / Response / Cookies），每一行 hover 显示 `复制名` `复制值` `复制行` | 替代当前"请求 / 响应"两个 tab 中各自的 headers 块 |
| Body · 请求 | 见 4.4.3                                                                                         |                                    |
| Body · 响应 | 见 4.4.3                                                                                         |                                    |
| 预览        | 见 4.5                                                                                           | 仅当响应是图片/媒体/字体时出现                   |
| 耗时        | 占位（同上版）                                                                                         | v2                                 |


> 这里把当前的"请求/响应" 2 个 tab 拆成 4 个（Headers 单独 + 请求 body + 响应 body + 预览），密度和聚焦度都更好。

#### 4.4.3 Body 渲染规则

##### JSON 树视图（核心改进）

- 自动检测：`Content-Type` 含 `json` 或 body 文本能 `JSON.parse` 通过 → 进入树视图
- 可视化：
  - 每层缩进 2 空格 + 折叠/展开三角
  - key 蓝色，string 绿色，number 紫色，bool/null 灰色
  - 数组节点显示长度 `[3 items]`，对象节点显示键数 `{12 keys}`
  - 长字符串自动 `…` 截断，hover/点击展开
- 顶部工具条：
  ```
  [ 树形 / 原始 ]   [ 全展开 ]  [ 全收起 ]  [ 复制全部 JSON ]   [ 在体内搜索... ]
  ```
- "在体内搜索"：输入框 → 高亮所有命中节点 + `n / m` 计数 + ↑↓ 跳转
- 点击任意 key/value → 右下角浮一个小 chip：`已复制 .data.users[0].name`（路径用 jq-style）
- 大 JSON（> 200 节点）默认只展开 2 层，并提示 `数据量较大，已默认折叠 N 层`

##### 表单 / XML / HTML

- `application/x-www-form-urlencoded`：渲染成 KV 表
- `application/xml` `text/xml`：保留缩进 + 简单语法高亮 + 折叠（与 JSON 同套折叠）
- `text/html`：左侧高亮源码 / 右侧切换"渲染预览"（沙盒 iframe + `sandbox` 严格隔离）

##### 二进制

- 当前是 hex 块。改为：前 256 字节 hex preview + `Content-Type: ...` + `下载完整 body`按钮

##### 通用

- Body 工具条始终包含：`复制原始` `下载为文件` `字符编码切换（UTF-8 / GBK / Latin-1）`
- 编码切换仅前端 `TextDecoder` 重渲染，不重新拉取

### 4.5 资源 / 媒体预览

新增 `预览` tab，仅在响应类型命中时出现：


| 类型                              | 预览方式                                                                                                 |
| ------------------------------- | ---------------------------------------------------------------------------------------------------- |
| `image/*`（含 svg、webp、gif）       | 居中展示原图，下方一行：`{宽}×{高} · {size} · {mime}`，按钮：`下载` `复制为 data URL` `在新窗口打开`                              |
| `video/*`                       | `<video controls preload="metadata">`                                                                |
| `audio/*`                       | `<audio controls>`                                                                                   |
| `font/*` 或 `application/font-*` | 用该字体渲染一段示例文案：`The quick brown fox jumps over the lazy dog · 中文示例文本 · 0123456789`，并显示字体 family / 文件大小 |
| `application/pdf`               | `<embed>` 内联，或 fallback 提示"在新窗口打开"                                                                   |


数据来源：直接用 base64-data-url 内嵌（避免新增后端 endpoint）。后端 `Session` 里已存了 body 字节，需要 `web/api.rs` 增加 `GET /__easy_charles_api/sessions/<id>/body?dir=req|resp` 走 raw stream（避免 base64 撑大 JSON），前端 `<img src=...>` 直接指向这个 URL。

> 安全：raw body endpoint 必须 `Content-Type: application/octet-stream` + `Content-Disposition: attachment; filename=...`，避免被浏览器当作 HTML/JS 执行；预览 tab 单独再请求一次 + 限定 `<img>` / `<video>` / `<embed>` 标签。

### 4.6 cURL / 复制 / 导出

把"复制为 cURL"从隐蔽位置提到 3 个入口（**用鼠标都能找到，不依赖任何记忆**）：

1. 详情面板 header 操作栏的**首个**主按钮（4.4.1，显眼且常驻）
2. 表格行末 hover 浮层的胶囊按钮 `复制 cURL`（4.1.2）
3. 表格行右键菜单的"行级别通用区"第二项（4.1.2 表 B）

cURL 生成升级：

- 处理引号、换行、二进制 body（`--data-binary @/tmp/easy-charles-<id>.bin` 配合下载提示）
- 主按钮直接复制标准 cURL；其他变体（`-k 跳过证书`、HTTPie、fetch(JS)）收进 `更多 ▾` 菜单
- 复制完成后按钮短暂变成 `已复制 ✓`（200ms），并 toast `已复制 cURL（256 字符）`

新增详情 header `更多 ▾` 中的导出项：

- 单条当前请求 → JSON / HAR
- 当前过滤后的全部 → JSON / HAR（沿用现有 `/__easy_charles_api/export?format=...`）

### 4.7 自动滚动 / "跟随最新"

- toolbar 右上一个 toggle：`跟随最新`（默认开），按钮形态是带"向下箭头"线性图标 + 中文文字
- 开启时，新请求进来如果选中行不在视野内，列表自动滚到底
- 用户手动滚动时**自动暂停跟随**，并在表格右下角浮一个 chip：`新增 N 条 · 点击跳转`，点击后回到底部并恢复跟随

### 4.8 反馈与微交互


| 场景                    | 反馈                                                 |
| --------------------- | -------------------------------------------------- |
| 复制                    | toast：`已复制 cURL（256 字符）`；按钮短暂变 `已复制 ✓` 200ms       |
| 屏蔽                    | toast 带 undo：`已屏蔽 metrics.example.com 撤销`，3s 内可点撤销 |
| 清理                    | 同上 undo toast；前端 keep 一份 buffer 3 秒                |
| 选中                    | 行短暂高亮闪一下 + 详情面板淡入                                  |
| 长任务（图片解码 / 大 JSON 解析） | 详情面板顶部一条 progress 条，避免界面冻结感                        |
| 网络断开                  | top bar 状态指示器变红：`离线 · 重试中`，自动指数退避重连                |


### 4.9 性能与稳定

- 表格虚拟滚动：> 200 行启用，仅渲染视口 + 上下各 20 行的 buffer
- JSON 解析放 `requestIdleCallback`，避免阻塞主线程
- 详情面板切换 session 时，正在加载的 fetch 用 `AbortController` 取消
- 屏蔽规则 / 预设过滤等 localStorage 写入做 200ms debounce
- 全部状态变化集中走一个 `dispatch(action)` 风格的 reducer，便于后续做"撤销/重做"和单测（不引入框架，纯 JS 实现一个 mini store 即可）

---

## 5. 信息架构示意

按钮一律 `图标 + 中文短词` 组合，不堆 emoji。括号内的图标名是参考用的线性图标语汇，可换等价图标。

```
┌─────────────────────────────────────────────────────────────────────────────┐
│ Top Bar  44px                                                                │
│ [logo easy-charles] [设备 chips ...→]  [+ 接入设备]  [(月) 主题]  [(▶) 实时 · 140 · 2s 前]│
├─────────────────────────────────────────────────────────────────────────────┤
│ Toolbar  72px (两行)                                                         │
│ 行1: [(放大镜) 搜索  host:.. status:.. ↑]   [(漏斗)过滤] [(禁止)屏蔽规则·3]      │
│      [全部(140) | 错误(3)]   [(箭头下)跟随最新]   [(垃圾桶)清理 ▾]              │
│ 行2: [全部] [API] [HTML] [JS] [CSS] [图片] [字体] [媒体] [其他]                  │
│      |  [我的-慢请求 ✕]  [我的-登录态 ✕]                                         │
├──────────────────────────────────────┬──────────────────────────────────────┤
│ Sessions Table                       │ Detail                               │
│ T | 方法 | 类型 | Host/Path | 大小 | 设备 | 状态 | 耗时                         │
│                                      │ ─ Header (常驻：URL · badge · 操作栏)  │
│ 22:01:34 GET API api.example.com…    │ [复制 cURL] [复制 URL] [屏蔽] [收藏]   │
│ 22:01:34 POST API auth.example.com…  │                              [更多 ▾] │
│ ★22:01:35 GET IMG cdn.example.com/a │ ─ Tabs ─                              │
│      ↑ hover 行末浮：                │ [概览][Headers][请求Body][响应Body]   │
│      [复制URL][复制cURL][更多]      │  [预览][耗时]                          │
│      hover host 浮：                 │ ─ Body 视图 ─                         │
│      [只看此host][屏蔽此host]       │ [树形/原始] [全展开][全收起][复制]    │
│      hover path 浮：                 │ {                                     │
│      [只看此path][屏蔽此path]       │   ▾ "data": {                          │
│ ...                                  │     ▸ "users": [3 items]              │
│ (虚拟滚动)                           │   }                                   │
│                                      │ }                                     │
└──────────────────────────────────────┴──────────────────────────────────────┘
                                       ↑ 可拖动分割条
```

**右键菜单示意**（在 path 单元右键时）：

```
  ┌──────────────────────────────┐
  │ [复制]   复制 path             │
  │ [筛选]   只看此 path           │
  │ [禁止]   屏蔽此 path           │
  ├──────────────────────────────┤
  │ [复制]   复制 URL              │
  │ [复制]   复制 cURL             │
  │ [复制]   复制响应              │
  │ [收藏]   收藏此请求            │
  │ [外链]   在新窗口打开          │
  │          更多 ▸                │
  └──────────────────────────────┘
```

> 方括号是占位的图标位（最终用 lucide 单色线性图标，宽 14px），右侧才是中文短词；不出现 emoji。

---

## 6. 后端 API 影响


| 方法  | 路径                                       | 改动     | 说明                                                                                                                     |
| --- | ---------------------------------------- | ------ | ---------------------------------------------------------------------------------------------------------------------- |
| GET | `/__easy_charles_api/sessions`           | **扩展** | 新增 query：`mime=` 多值（前缀匹配，如 `mime=application/json`），`min_duration_ms=`，`min_size=`，`since=<rfc3339>`，`until=<rfc3339>` |
| GET | `/__easy_charles_api/sessions/<id>/body` | **新增** | query：`?dir=req                                                                                                        |
| GET | `/__easy_charles_api/sessions` 响应 schema | **扩展** | summary 新增 `response_content_type: Option<String>` 和 `response_body_size: Option<u64>`                                 |
| GET | `/__easy_charles_api/sessions/<id>`      | 不变     | 已经返回完整 headers + body preview                                                                                          |


> 屏蔽规则 / 预设 / 收藏 / 别名全部走前端 localStorage，本轮**不增加任何持久化层**。

`SessionFilter`（在 `easy-charles-core/src/model.rs`）需要新增：

```rust
pub struct SessionFilter {
    // ... 已有字段
    pub mime_prefixes: Vec<String>,         // OR 关系
    pub min_duration_ms: Option<u128>,
    pub min_response_size: Option<u64>,
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
}
```

---

## 7. 文件影响清单（粗粒度，留给 design 阶段细化）

**修改**

- `crates/easy-charles-proxy/src/web/app.html` —— 大幅重构（CSS + JS 都会显著扩张；预计行数翻倍）
- `crates/easy-charles-proxy/src/web/api.rs` —— 新增 `body` handler；扩展 `parse_session_filter`
- `crates/easy-charles-proxy/src/web/mod.rs` —— 注册新路由
- `crates/easy-charles-core/src/model.rs` —— `SessionSummary` + 2 字段；`SessionFilter` + 5 字段
- `crates/easy-charles-core/src/storage.rs` —— `MemorySessionStore::list_filtered` 实现新过滤维度

**新增**

- 无新文件。前端拆分如必要，可在 `app.html` 内拆 `<style>` / `<script>` 模块化区段，或采用 `include_str!` 拆 `app.css` / `app.js` 两个文件（保留无构建步），具体由 design 阶段决定。

**不动**

- 抓包内核（`runtime.rs` / `connect.rs` / `forward.rs`）
- CLI、`/setup`、`/cert` 路由
- 已有的设备 chip / hero / 主题逻辑（在原基础上叠加新功能）

---

## 8. 验收清单

按用户原始 6 个痛点 + 补充项分组：

**P1 · 交互感**

- 选中行有过渡动画；新增请求有滚入动画；进行中请求有 spinner；失败请求有红边条 + 错误概要
- 复制、屏蔽、清理操作均有 toast 反馈；屏蔽和清理 toast 支持 3 秒 undo
- hover 行末出现 `复制 URL` `复制 cURL` `更多` 三个胶囊按钮，移出消失
- hover 到 host / path 单元时出现 `只看此 host/path` `屏蔽此 host/path` 浮层
- hover 到 method / status / 类型 / 大小 / 设备 单元时出现"只看此…"浮层
- 浮层按钮纯文字，无 emoji，移出无延迟消失

**P2 · 快速过滤**

- toolbar 第二行有类型 chip：API/HTML/JS/CSS/图片/字体/媒体/其他，可多选
- 搜索框支持 `host:` `status:` `mime:` `device:` `method:` 字段语法 + AND/OR
- 高级过滤抽屉支持耗时/大小/时间窗口/方法/设备/状态码区间
- 过滤组合可保存为命名预设，预设以 chip 形式与类型 chip 并列

**P3 · 屏蔽噪音请求**

- hover 浮层、行右键菜单、详情 header、toolbar 四处入口都能快速屏蔽
- 规则支持 host / path / host+path / regex 四种
- 规则可启停、可备注、可统计命中数、可导出/导入 JSON
- 顶部状态条显示 `已捕获 N（屏蔽 M）`

**P4 · JSON 体验**

- JSON body 自动进入树视图，可全展开 / 全收起 / 在体内搜索 / 复制全部 / 复制单值（含 jq path）
- 长字符串自动截断，可点击展开
- 数组/对象节点显示长度
- 树视图与原始视图可切换
- 大 JSON（> 200 节点）默认浅展开并给出提示

**P5 · 资源预览**

- 响应是 image/* 时出现"预览"tab，内联显示图片 + 尺寸/大小/mime + 下载按钮
- 视频/音频/字体/PDF 也有相应内联预览
- 预览数据走新增的 `/sessions/<id>/body` raw endpoint，强制 `octet-stream` 头避免 XSS

**P6 · cURL 入口**

- 详情 header 操作栏**首屏首位置**可见 `复制 cURL` 按钮
- 行末 hover 胶囊按钮、行右键菜单也能复制
- `更多 ▾` 菜单支持 cURL / cURL+`-k` / HTTPie / fetch(JS) 四种格式

**P7 · 右键菜单 · 上下文化**

- 右键 host 单元 → 顶部出现"复制 host / 只看此 host / 屏蔽此 host"
- 右键 path 单元 → 顶部出现"复制 path / 只看此 path / 屏蔽此 path"
- 右键其他单元 → 出现该单元相关的"只看…"动作
- 行级别通用动作（复制 URL / 复制 cURL / 收藏 / 在新窗口打开）始终在菜单底部
- 菜单图标统一单色线条，不出现 emoji
- 触屏长按等价右键

**P8 · 按钮可懂性**

- 所有 toolbar / header 按钮采用 `线性图标 + 中文短词` 组合
- 表格列内、行末空间紧张处用纯图标但 hover ≥ 500ms 后必有中文 tooltip
- 全局无装饰性 emoji（包括 🗑 🚫 ⚙ ⭐ 📌 🔍 等），全部替换为统一线性图标集
- 危险动作（屏蔽 / 清理）不用刺眼红，文字色保持 muted

**附加**

- 表格新增"类型"和"大小"列；窄屏自适应隐藏
- 收藏行不会被普通"清理"清除；点 toolbar 清理按钮的 ▾ 可二次确认"全部清理（含收藏）"
- 自动滚动跟随 + 用户上滑暂停跟随 + 新增 chip 提示
- 大于 200 行时表格虚拟滚动；切 session 时取消未完成 fetch
- 主题 / 过滤 / 屏蔽规则 / 预设 / 跟随状态 / 选中行 / 面板宽度 全部记忆刷新仍在

---

## 9. 决策点（全部已确认 2026-04-30）


| 编号    | 决策点                  | 最终选择                            | 备注                                                                                |
| ----- | -------------------- | ------------------------------- | --------------------------------------------------------------------------------- |
| D1 ✅  | 屏蔽规则的颗粒度             | (b) host + path 起步，regex 留 v1.1 | 数据结构里 `kind` 字段为 regex 留位，v1 前端不开放                                                |
| D2 ✅  | 收藏功能是否必要             | (a) 做                           | localStorage `ec.starred` 存 session id 集合                                         |
| D3 ✅  | 表格是否新增"类型"和"大小"列     | (a) 都加                          | summary 增加 `response_content_type` / `response_body_size`                         |
| D4 ✅  | JSON 树视图默认行为         | (b) 默认展 2 层                     | > 200 节点给提示                                                                       |
| D5 ✅  | 字段语法搜索               | (a) 做                           | `host:` `status:` `mime:` `device:` `method:` 前缀，空格 AND，`OR` 大写连接                 |
| D6 ✅  | 预设过滤是否需要"导出/导入"      | (b) 不做                          | 屏蔽规则的导入导出已足够                                                                      |
| D7 ✅  | 详情面板是否拆 4 个 body tab | (a) 拆                           | 概览 / Headers / 请求 Body / 响应 Body / 预览 / 耗时                                        |
| D8 ✅  | 媒体预览端点形式             | (a) raw endpoint                | `GET /__easy_charles_api/sessions/<id>/body?dir=req|resp&inline=0|1`              |
| D9 ✅  | 本轮就上虚拟滚动             | (a) 引入                          | > 200 行启用，纯 JS 实现                                                                 |
| D10 ✅ | 图标语汇                 | (a) lucide-static 离线版           | SVG sprite 通过 `include_str!` 引入，`<svg class="ic"><use href="#ic-copy"/></svg>` 引用 |


> 全部决策已锁定。下一步以 `2026-04-30-webui-inspect-experience-design.md` 推进设计阶段。

---

## 10. 风险与备注

- **localStorage 容量上限**：屏蔽规则 + 预设 + 收藏 + 别名加在一起，估计 < 100 KB，远低于浏览器 5 MB 上限，安全。
- `**/sessions/<id>/body` 安全**：必须强制 `application/octet-stream` + `Content-Disposition: attachment`，且**只在与 webui 同源**下提供（已经满足，proxy 自身就是 webui 宿主）。预览 tab 在需要直接 `<img src=...>` 的场景下，可以加一个查询参数 `?inline=1` 改 `Content-Disposition: inline` 但 mime 仍按原 mime 而不是 octet-stream——这条属于设计阶段的细节决定，需要权衡。
- **虚拟滚动与"跟随最新"的交互**：用户上滑时虚拟滚动的 viewport 会变化，需要正确触发"暂停跟随"逻辑，不能因为虚拟滚动的 transform 抖动误判。
- **JSON 解析阻塞**：>10MB 的 JSON 在浏览器主线程 parse 会卡顿。本轮**不上 worker**，仅做 lazy 树渲染（节点按需展开按需渲染）。
- **hover 浮层与单击行的冲突**：用户可能想点击行选中详情，但鼠标先扫过 host 单元会触发 host 浮层。规避：浮层是非模态的（不拦截单击），点击 host 单元仍触发"选中行"；浮层按钮自身才会触发过滤/屏蔽动作。
- **右键菜单跨平台一致性**：必须用 `contextmenu` 事件 + `preventDefault()`，自绘菜单。Mac 触控板的"双指点击"也会触发同事件，无需额外处理。
- **后端 `body` raw endpoint 的内存影响**：会读完整 body（已在 Session 里），不增加内存压力，但若上限调高后，单次响应可能很大，需要支持分块流式输出。本轮先简单 `Vec<u8>` 直发，后续优化。

---

## 11. 与上一轮 spec 的关系

本需求稿是 `2026-04-26-webui-redesign-design.md` 的**纯增量**：

- 上轮做的：工作面布局 / 多设备 chip / 主题 / 暂停 / 清理 / Hero
- 本轮做的：列表交互（hover 浮层 + 上下文化右键菜单）、过滤、屏蔽、JSON 体验、媒体预览、cURL 提权、按钮可懂性、性能

两轮叠加后，WebUI 才真正具备"日常调试主力"的体验底座。