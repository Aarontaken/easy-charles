# easy-charles

[English](README.md) | 简体中文

一款受 Charles 启发、面向 Android 调试场景的 HTTP 抓包代理，基于精简的 Rust 核心重新实现。

## 安装

### Homebrew（推荐，支持 macOS 和 Linux）

```bash
brew install Aarontaken/tap/easy-charles
```

后续升级：

```bash
brew upgrade easy-charles
```

### Shell 安装脚本

发布版安装脚本会自动识别 macOS/Linux 和当前 CPU 架构，并将 `ec` 安装到 Cargo 的 bin 目录：

```bash
curl --proto '=https' --tlsv1.2 -LsSf \
  https://github.com/Aarontaken/easy-charles/releases/latest/download/easy-charles-cli-installer.sh | sh
```

你也可以从 [最新 GitHub Release](https://github.com/Aarontaken/easy-charles/releases/latest)
直接下载对应平台的压缩包和 SHA-256 校验文件。

### 从源码安装

需要提前安装 Rust 工具链：

```bash
cargo install --git https://github.com/Aarontaken/easy-charles.git easy-charles-cli --locked
```

## 60 秒完成 Android 接入

```bash
ec
```

仅此一条命令。代理会监听 `0.0.0.0:8888`，自动限制为局域网客户端（避免 Mac
本机应用的流量淹没抓包列表），并在默认浏览器中打开 WebUI。WebUI 的快速接入面板会显示：

- 手机 Wi-Fi 代理设置中需要填写的准确 `host:port`。
- 用于下载 easy-charles CA 证书的二维码。
- 已连接设备的实时列表：证书已安装显示绿色，未安装显示琥珀色。

常用参数：

- `--no-open`：启动后不自动打开浏览器。
- `--allow-client <SPEC>`（可重复传入）：覆盖默认的局域网白名单。例如
  `--allow-client 192.168.31.42` 表示只抓取这一台手机。
- `--upstream-proxy HOST:PORT`：将所有抓到的流量转发到已有代理，例如 ClashX、Surge
  或 mihomo。当已有 TUN 模式工具会再次拦截 easy-charles 自身流量时，需要使用此参数。
- `--max-sessions N`：限制内存中保留的抓包会话数量，默认 `5000`。
- `--max-body-bytes SIZE`：限制每个方向保存在内存中的 body 预览大小，支持 `k`、`m`、
  `g` 后缀，默认 `1m`。上传和下载仍会正常流式转发。
- `--max-media-body-bytes SIZE`：限制单个完整图片、音频、视频、PDF 或字体文件的磁盘
  缓存大小，默认 `64m`，用于保证 WebUI 中的媒体预览可靠可用。
- `--max-media-cache-bytes SIZE`：限制媒体预览磁盘缓存总量，默认 `512m`；超限时优先
  淘汰最早的完整缓存。
- `--mock-file PATH`：高级用法，可导入或初始化 Mock 规则。通常直接在 WebUI 中创建和
  管理规则即可，详见 [Mock 响应规则](docs/mock-rules.md)。
- `--ready-file PATH`：守护进程完成端口绑定后，以原子方式写入一份 JSON 文件，便于
  自动化程序轮询并读取实际生效的 `primary_address`、`listen`、`cert_url` 和 `pid`。
- `--data-dir PATH`：CA 证书、持久化 Mock 规则和媒体预览缓存的存放目录。默认固定在
  用户目录（macOS 为 `~/Library/Application Support/easy-charles`，Linux 为
  `$XDG_DATA_HOME/easy-charles` 或 `~/.local/share/easy-charles`），也可用环境变量
  `EASY_CHARLES_DATA_DIR` 覆盖。CA 不再随启动目录变化：升级后首次启动时，如果当前
  目录存在旧的 `./.easy-charles`（CA 和 `mock-rules.json`），会自动复制到新目录，
  旧目录保留不动。

## 项目目标

- 聚焦于能够解决 80% 调试问题的 20% 核心能力。
- 启动快、抓包快、搜索快。
- 从第一天起让核心能力可以被 GUI 和 CLI 共同复用。
- 针对 Android 设备优化接入体验。

## 产品方向

本项目并不打算完整复刻 Charles。

第一个版本重点关注：

- HTTP/HTTPS 代理抓包
- 可安装的本地 CA 证书
- 支持筛选和搜索的请求列表
- 请求/响应详情查看器
- 断点、重放和请求构造
- 导出抓包会话

不属于 v1 范围：

- 完整的重写规则引擎
- 限速和带宽模拟
- 深度 WebSocket 工具
- Map Local 和反向代理等复杂能力
- 重型内嵌浏览器工具

## Android 优先的接入方式

理想的最快接入流程：

1. 在电脑上用一条命令启动代理。
2. GUI/CLI 显示简短接入码或二维码。
3. Android 用户在同一局域网中打开轻量接入页面。
4. 页面引导用户：
   - 设置 Wi-Fi 代理地址和端口
   - 安装 CA 证书
   - 高级用户可选择使用 ADB 快捷操作
5. 代理通过实时测试请求验证配置是否成功。

这种方式无需强制依赖桌面客户端，也能保持简单易用。

## 工作区结构

- `crates/easy-charles-core`：共享领域模型、会话存储 trait 和导出器
- `crates/easy-charles-proxy`：代理运行时、MITM 流程和内嵌 WebUI
  - `runtime.rs`：连接接收循环和请求分类
  - `connect.rs`：CONNECT 处理和 TLS 中间人代理
  - `forward.rs`：上游转发和会话抓取
  - `web/`：本地 HTTP 服务（`/setup`、`/app`、`/cert`、`/check` 和 JSON API）
  - `util.rs` / `addr.rs` / `time.rs`：具有完整单元测试的纯辅助函数
- `crates/easy-charles-cli`：本地运行和自动化使用的 CLI 入口
- `docs/architecture.md`：MVP 范围和技术设计

## 为什么使用 Rust

核心链路是一个长期运行的网络服务，Rust 很适合这一场景：

- 延迟低、内存占用可控
- 能够可靠地处理大量并发连接
- 守护进程、CLI 和未来桌面外壳可以共享清晰的核心实现
- 后续更容易作为库开放插件或脚本能力

## 建议里程碑

1. 实现单进程代理守护程序和会话抓取。
2. 提供 CLI，以及用于启动、安装证书和查看请求的轻量 WebUI。
3. 实现调用同一核心的简单桌面外壳。
4. 提供 Android 接入辅助页面和二维码流程。

## 当前状态

目前已经支持：

- 零配置 CLI 入口：直接执行 `ec`，会在 `0.0.0.0:8888` 启动手机抓包、自动应用局域网
  白名单并打开 WebUI。使用 `--no-open` 可以禁止自动打开浏览器。
- 简短命令：`ec ls`、`ec show --id …`、`ec body --id …`、`ec clear`、`ec dev`、
  `ec watch`、`ec mock`、`ec throttle`、`ec ws`、`ec cert --out ca.pem` 和
  `ec export --out capture.har`。
- `start --upstream-proxy HOST:PORT` 可以通过 CONNECT 隧道将全部抓包流量转发给上游
  HTTP 代理。适合电脑已经使用 ClashX、Surge 或 V2Ray，但仍希望进行 MITM 抓包的场景。
- `start --allow-client <SPEC>`（可重复传入）可以限制允许 MITM 和转发的客户端 IP。
  `<SPEC>` 支持单个 IP、CIDR、`lan`（RFC1918）和 `loopback`。当监听非 loopback 地址且
  未传入此参数时，easy-charles 默认使用 `lan`，避免 Mac 本机应用产生的噪声流量污染列表。
  本地 WebUI 和 API 始终保持可访问。
- `ec ls` 支持完整服务端筛选：host、method、精确状态码或状态码段、path、设备、MIME、
  最小时长、最小响应大小和起止时间。
- `ec body` 可以将指定会话的请求或响应原始 body 下载到文件或标准输出；`ec clear --keep`
  可以在清理时保留指定会话。
- `ec mock` 支持规则查询、创建、修改、启停、删除、排序、导入和导出；批量导入经过完整
  校验后原子替换持久化规则。
- `ec throttle` 支持读取配置、关闭限速、选择 2G/3G/4G/Slow WiFi 预设及设置自定义带宽和延迟。
- `ec watch --jsonl` 可以订阅实时 SSE 事件；`ec ws` 支持列出、查看、实时监听和导出
  WebSocket 消息。
- HTTP/1.1 代理，以及使用自动生成根 CA 的 HTTPS MITM。
- WebUI Mock 工作台：可以从零创建规则，也可以基于已抓取的请求直接创建；支持编辑
  JSON/文本响应、启用和停用、调整顺序、复制及删除。修改会自动持久化并立即生效，未命中
  规则的请求仍会正常访问上游。
- 使用 FIFO 淘汰策略的内存会话存储。
- `/app` 内嵌 WebUI，包含快速接入面板：实时代理地址、扫码安装证书的二维码和已连接客户端
  列表。会话和设备状态通过 `/__easy_charles_api/events` 的 SSE 订阅实时更新，抓到的请求通常
  会在一个连接 RTT 内出现（局域网中小于 100ms）。Android 接入页面位于 `/setup`，证书下载
  位于 `/cert`，健康检查位于 `/check`。
- `/app` 请求查看体验：类型和大小列、支持复制 jq 路径的 JSON 树、图片/视频/音频/字体/PDF
  内联预览、支持导入导出的屏蔽规则、字段前缀搜索
  （`host:`/`path:`/`status:`/`mime:`/`device:`/`method:`）、高级筛选抽屉、收藏会话、
  自动跟随最新请求和“新增 N 条”提示；筛选结果超过 200 条时使用虚拟滚动表格。
- JSON API：
  - `/__easy_charles_api/sessions`：支持 CLI 暴露的全部高级筛选参数，以及选择性清理。
  - `/__easy_charles_api/sessions/<id>`
  - `/__easy_charles_api/sessions/<id>/body?dir=req|resp`：下载原始 body。
  - `/__easy_charles_api/export?format=json|har`
  - `/__easy_charles_api/mocks`：Mock 规则 CRUD、排序和原子批量替换。
  - `/__easy_charles_api/throttle`：查询和更新限速配置。
  - `/__easy_charles_api/status`：代理地址、证书 URL、白名单和已连接客户端的 JSON 快照。
  - `/__easy_charles_api/events`：`text/event-stream`（SSE）。连接建立后，服务端首先发送一帧
    `event: snapshot`，其中包含完整的会话和设备状态；之后在状态变化时推送
    `event: session-created`、`event: session-updated`、`event: sessions-cleared`、
    `event: device-updated`、`event: throttle-updated` 和 WebSocket 消息事件。
    WebUI 直接消费该接口，自动化程序也可以使用 `curl -N` 订阅。每 30 秒发送一次心跳注释。
  - `/__easy_charles_api/qr?text=<url>&scale=<1-20>`：为任意文本生成 SVG 二维码，WebUI
    使用它渲染证书下载二维码。
- 单元测试覆盖纯辅助函数（`util`、`addr`、`time`、查询解析、存储和导出器）以及上游
  CONNECT 连接器，其中包含针对模拟代理的端到端隧道测试。

尚未实现的能力（记录在 `docs/architecture.md`）：

- 请求重放
- 转发前断点
- 磁盘持久化（`SessionStore` trait 已经存在，但目前只有内存实现）
- cURL 导出和收藏
- 重写规则

## 面向 Agent 和自动化

CLI 支持自动化 Agent 端到端驱动，不需要解析面向用户的文本输出。所有与运行中守护进程
通信的命令都支持 `--json` 机器可读输出，使用分级退出码，并且不会出现交互式提示。

### 启动守护进程并等待就绪

```bash
ec start --no-open --listen 127.0.0.1:8888 \
    --ready-file /tmp/easy-charles.ready &
while [ ! -f /tmp/easy-charles.ready ]; do sleep 0.1; done
cat /tmp/easy-charles.ready
# {
#   "cert_url":       "http://127.0.0.1:8888/cert",
#   "listen":         "127.0.0.1:8888",
#   "pid":            12345,
#   "primary_address":"127.0.0.1:8888"
# }
```

ready 文件通过“临时文件 + 重命名 + fsync”方式原子写入，因此自动化程序可以轮询文件是否
存在，并信任读取到的完整内容。如果写入失败，例如路径错误或权限不足，守护进程会以退出码
3 退出，而不是让自动化程序无限等待。

### 探测、查看、列出和清理（全部支持 `--json`）

```bash
ec check                            # 可访问时退出码为 0，否则为 2
ec status   --json                  # 主要地址、证书 URL、白名单和 loopback 状态
ec dev      --json                  # 已连接的手机和 Mac 应用
ec ls       --json                  # 抓到的 HTTP 会话，支持筛选
ec show --id <id> --json            # 完整请求和响应详情
ec body --id <id> --dir resp --out response.bin
ec clear --keep <id>                # 清理但保留指定会话
ec watch --jsonl                    # 持续输出实时事件
ec mock ls --json                   # 管理持久化 Mock 规则
ec throttle preset 3g --json        # 设置网络限速
ec ws watch --id <id> --jsonl       # 持续输出 WebSocket 消息
```

所有读取命令都支持 `--server HOST:PORT`，默认值为 `127.0.0.1:8888`，因此也可以连接到
使用非默认地址运行的守护进程。

### 退出码

| 退出码 | 含义 |
|-------:|------|
| 0 | 成功 |
| 1 | 参数或用法错误，与 `clap` 默认行为一致 |
| 2 | 无法连接指定 `--server` 上的守护进程 |
| 3 | 守护进程返回错误或响应格式异常 |
| 4 | 资源不存在，例如 `sessions show --id <missing>` |

自动化程序应当根据退出码分支，而不是解析 stderr。

## 开发

```bash
cargo build
cargo test
cargo clippy --all-targets
```

直接运行最新源码，而不替换全局安装的 `ec`：

```bash
cargo run --release -p easy-charles-cli
```

推送与当前版本匹配的 tag 后，cargo-dist 会自动生成发布产物和 Homebrew Formula。维护者配置
和发布步骤见 [docs/releasing.md](docs/releasing.md)。
