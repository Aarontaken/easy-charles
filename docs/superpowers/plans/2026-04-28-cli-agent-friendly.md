# Easy-Charles CLI: Agent-Friendly P0 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 easy-charles CLI 能被自动化 agent 完整驱动："启动 → 等就绪 → 状态/健康检查 → 列设备/清会话 → 跑业务 → 拉 JSON 结果"全程不再依赖 grep banner 或直连 HTTP。

**Architecture:**
- 把 `main.rs` 拆成 `cli/`、`client/`、`output/`、`exit/` 四个模块；行为不变，但每个模块有单元测试。
- 引入 `ExitCode` 分级（`1` 用法错 / `2` daemon 不可达 / `3` daemon 报错 / `4` 资源不存在），从 `main` 的 `Result<()>` 集中转换。
- 给所有读类命令加 `--json` 开关；新增 `status`、`check`、`devices list`、`sessions clear` 四个子命令，全部走已有 Web API（不动 `easy-charles-proxy`）。
- `start` 增加 `--ready-file PATH`：在 `run_with_ready` 钩子里写一行 JSON（含 `listen`、`proxy_addresses`、`cert_url`、`web_ui_url`、`pid`），agent 用 "等待这个文件出现" 替代解析 stdout。

**Tech Stack:** Rust 2021、`clap` 4、`hyper` 1、`tokio` 1、`serde_json` 1。运行时不引入新依赖；仅 `[dev-dependencies]` 加 `tempfile`。

---

## File Structure

**Create**

- `crates/easy-charles-cli/src/cli.rs` — `Cli` / `Command` / `SessionsCommand` / `CertCommand` / `DevicesCommand` 等 clap 类型。
- `crates/easy-charles-cli/src/client.rs` — `fetch_text` / `fetch_json` / `delete_text` / `url_encode` / `ClientError`（区分"连不上 daemon" / 4xx / 5xx / 404）。
- `crates/easy-charles-cli/src/output.rs` — `OutputMode`（`Human` / `Json`），以及 `render_sessions`、`render_session_detail`、`render_devices`、`render_status` 的双形态渲染。
- `crates/easy-charles-cli/src/exit.rs` — `ExitCode` 枚举与 `CliError`：把 `ClientError` / `anyhow::Error` 映射成 `ExitCode`。
- `crates/easy-charles-cli/src/ready_file.rs` — `ReadyInfo` 与 `write_ready` 原子写。
- `crates/easy-charles-cli/tests/common/mod.rs` — e2e 共享：起一个真 `ProxyRuntime` 在 `127.0.0.1:0` 上。
- `crates/easy-charles-cli/tests/sessions_clear_e2e.rs` — DELETE /sessions e2e。
- `crates/easy-charles-cli/tests/check_e2e.rs` — /check e2e。
- `crates/easy-charles-cli/tests/ready_file_e2e.rs` — `start --ready-file` e2e。

**Modify**

- `crates/easy-charles-cli/src/main.rs` — 缩到只剩 `mod` 声明 + `#[tokio::main] main` + 顶层错误转 exit code。
- `crates/easy-charles-cli/Cargo.toml` — 不加运行依赖；`[dev-dependencies]` 增加 `tempfile = "3"`、`thiserror`（如未传递）。
- `README.md` — 新增 "For agents" 一节。
- `docs/architecture.md` — 在 CLI 章节追加新命令说明。

**Note**

- 不动 `easy-charles-proxy` / `easy-charles-core`；`status`、`devices`、`clear`、`check` 都是已有 API。
- 不引入 `[lib]`；`main.rs` 用 `mod cli;` 等，让每个文件可放 `#[cfg(test)] mod tests`。`cargo test --bin easy-charles` 即可跑 unit；`cargo test --tests` 跑 integration。

---

## Task 1: 重构 main.rs 拆模块（refactor only，行为不变）

**Files:**

- Create: `crates/easy-charles-cli/src/cli.rs`
- Create: `crates/easy-charles-cli/src/client.rs`
- Create: `crates/easy-charles-cli/src/output.rs`
- Create: `crates/easy-charles-cli/src/exit.rs`
- Modify: `crates/easy-charles-cli/src/main.rs`

- [ ] **Step 1: 创建 `cli.rs`，把现有 clap 类型整体搬过去**

```rust
use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "easy-charles")]
#[command(about = "A small Android-first debugging proxy")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    Start {
        #[arg(long, default_value = "0.0.0.0:8888")]
        listen: String,
        #[arg(long, value_name = "HOST:PORT")]
        upstream_proxy: Option<String>,
        #[arg(long = "allow-client", value_name = "SPEC")]
        allow_client: Vec<String>,
        #[arg(long = "no-open", default_value_t = false)]
        no_open: bool,
    },
    Cert {
        #[command(subcommand)]
        command: CertCommand,
    },
    Sessions {
        #[command(subcommand)]
        command: SessionsCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum CertCommand {
    Export {
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum SessionsCommand {
    List {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long)]
        host: Option<String>,
        #[arg(long)]
        method: Option<String>,
        #[arg(long)]
        status: Option<u16>,
        #[arg(long)]
        path: Option<String>,
    },
    Show {
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
    },
    Export {
        #[arg(long, value_enum, default_value = "json")]
        format: ExportFormat,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
    },
}

#[derive(Clone, Debug, ValueEnum)]
pub enum ExportFormat {
    Json,
    Har,
}

impl ExportFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Har => "har",
        }
    }
}
```

- [ ] **Step 2: 创建 `client.rs`，把 `fetch_text` / `fetch_json` / `url_encode` 搬过去**

```rust
use anyhow::{Context, Result};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{Request, Uri};
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::TokioExecutor;

pub async fn fetch_json<T: serde::de::DeserializeOwned>(server: &str, path: &str) -> Result<T> {
    let body = fetch_text(server, path).await?;
    Ok(serde_json::from_str(&body)?)
}

pub async fn fetch_text(server: &str, path: &str) -> Result<String> {
    let client: Client<HttpConnector, http_body_util::Empty<Bytes>> =
        Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = format!("http://{server}{path}")
        .parse()
        .with_context(|| format!("invalid server address {server}"))?;

    let response = client
        .request(Request::get(uri).body(http_body_util::Empty::new())?)
        .await
        .map_err(|error| anyhow::anyhow!("failed to contact running easy-charles daemon: {error}"))?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();

    if !status.is_success() {
        return Err(anyhow::anyhow!(
            "daemon returned {}: {}",
            status,
            String::from_utf8_lossy(&body)
        ));
    }

    Ok(String::from_utf8(body.to_vec())?)
}

pub fn url_encode(value: &str) -> String {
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

- [ ] **Step 3: 创建 `output.rs`，把 `render_sessions_table` 搬过去**

```rust
use comfy_table::{presets::UTF8_FULL, ContentArrangement, Table};
use easy_charles_core::model::SessionSummary;

pub fn print_sessions_table(sessions: &[SessionSummary]) {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::DynamicFullWidth)
        .set_header(vec![
            "ID", "Method", "Host", "Path", "Status", "Duration", "Error",
        ]);

    for session in sessions {
        table.add_row(vec![
            session.id.clone(),
            session.method.clone(),
            format!("{}:{}", session.host, session.port),
            session.path.clone(),
            session
                .status_code
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            session
                .duration_ms
                .map(|value| format!("{value}ms"))
                .unwrap_or_else(|| "-".to_string()),
            session.error.clone().unwrap_or_else(|| "-".to_string()),
        ]);
    }

    println!("{table}");
}
```

- [ ] **Step 4: 创建 `exit.rs` 占位（仅 `ExitCode::Generic`，行为不变）**

```rust
pub enum ExitCode {
    Ok,
    Generic,
}

impl ExitCode {
    pub fn into_raw(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Generic => 1,
        }
    }
}
```

> 返回 `u8` 是为了与 Task 2 完整版的 `ExitCode` 保持兼容（`std::process::ExitCode::from(u8)` 直接吃 `u8`）。

- [ ] **Step 5: 改写 `main.rs`，仅做 module 装配 + 现有命令调用搬过去**

```rust
mod cli;
mod client;
mod exit;
mod output;

use std::fs;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use easy_charles_core::config::{ClientMatcher, ProxyConfig, UpstreamProxyConfig};
use easy_charles_core::model::{Session, SessionSummary};
use easy_charles_core::storage::MemorySessionStore;
use easy_charles_proxy::ProxyRuntime;
use rustls::crypto::ring;

use crate::cli::{CertCommand, Cli, Command, ExportFormat, SessionsCommand};
use clap::Parser;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if ring::default_provider().install_default().is_err() {
        eprintln!("error: failed to install rustls crypto provider");
        return std::process::ExitCode::from(exit::ExitCode::Generic.into_raw());
    }

    let cli = Cli::parse();
    let command = cli.command.unwrap_or(Command::Start {
        listen: "0.0.0.0:8888".to_string(),
        upstream_proxy: None,
        allow_client: Vec::new(),
        no_open: false,
        // 注意：Task 8 给 Start 加了 `ready_file` 字段，到那一步要把这里同步补成 `ready_file: None`。
    });

    let result = match command {
        Command::Start {
            listen,
            upstream_proxy,
            allow_client,
            no_open,
        } => start_command(listen, upstream_proxy, allow_client, no_open).await,
        Command::Cert { command } => cert_command(command),
        Command::Sessions { command } => sessions_command(command).await,
    };

    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            std::process::ExitCode::from(exit::ExitCode::Generic.into_raw())
        }
    }
}

// 下面的 start_command / cert_command / sessions_command：
// 直接从旧 main.rs 整体搬过来，函数体保持不变；只把
//   - `fetch_text` / `fetch_json` / `url_encode` 的 use 路径改成 `crate::client::*`
//   - `render_sessions_table` 的调用改成 `crate::output::print_sessions_table`
// 即可。其它 import（anyhow / hyper / Session / SessionSummary / ProxyRuntime / ...）
// 在本文件顶部已经声明，不需要重复 import。
```

- [ ] **Step 6: 编译并跑现有测试验证 refactor 不影响行为**

Run:

```bash
cargo build --bin easy-charles
cargo test --workspace
```

Expected: 全部通过；CLI 的 `--help`、`start`、`sessions list/show/export`、`cert export` 行为不变。

- [ ] **Step 7: 手工 smoke 一次（确认拆模块没断 wiring）**

Run（终端 A）:

```bash
./target/debug/easy-charles start --no-open --listen 127.0.0.1:18888
```

Run（终端 B）:

```bash
curl -s --noproxy '*' http://127.0.0.1:18888/check
./target/debug/easy-charles sessions list --server 127.0.0.1:18888
```

Expected: `/check` 返回 JSON `{"status":"ok",...}`；`sessions list` 输出空表格。

- [ ] **Step 8: 提交**

```bash
git add crates/easy-charles-cli/src
git commit -m "refactor(cli): split main.rs into cli/client/output/exit modules"
```

---

## Task 2: 引入 ExitCode 分级与 CliError

**Files:**

- Modify: `crates/easy-charles-cli/src/exit.rs`
- Modify: `crates/easy-charles-cli/src/client.rs`
- Modify: `crates/easy-charles-cli/src/main.rs`
- Modify: `crates/easy-charles-cli/Cargo.toml`（如需显式加 `thiserror`）

- [ ] **Step 1: 在 `client.rs` 写失败的单元测试**

在 `client.rs` 末尾添加：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fetch_text_unreachable_returns_unreachable_variant() {
        let err = fetch_text("127.0.0.1:1", "/check").await.unwrap_err();
        assert!(matches!(err, ClientError::Unreachable { .. }), "got {err:?}");
    }

    #[test]
    fn url_encode_keeps_unreserved_chars() {
        assert_eq!(url_encode("api.example.com"), "api.example.com");
        assert_eq!(url_encode("hello world"), "hello%20world");
    }
}
```

- [ ] **Step 2: 跑测试验证它先红**

Run:

```bash
cargo test --bin easy-charles client::tests
```

Expected: FAIL —— `ClientError` 还没定义。

- [ ] **Step 3: 在 `client.rs` 顶部新增 `ClientError`，并改写 `fetch_text` / `fetch_json` 直接返回 `ClientError`**

`client.rs` 完整替换为：

```rust
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{Method, Request, Uri};
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::TokioExecutor;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("could not reach easy-charles daemon at {server}: {source}")]
    Unreachable {
        server: String,
        #[source]
        source: anyhow::Error,
    },
    #[error("daemon returned {status}: {body}")]
    HttpStatus { status: u16, body: String },
    #[error("resource not found: {path}")]
    NotFound { path: String },
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub async fn fetch_json<T: serde::de::DeserializeOwned>(
    server: &str,
    path: &str,
) -> Result<T, ClientError> {
    let body = fetch_text(server, path).await?;
    serde_json::from_str(&body).map_err(|e| ClientError::Other(e.into()))
}

pub async fn fetch_text(server: &str, path: &str) -> Result<String, ClientError> {
    let client: Client<HttpConnector, http_body_util::Empty<Bytes>> =
        Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = build_uri(server, path)?;

    let response = client
        .request(
            Request::get(uri)
                .body(http_body_util::Empty::new())
                .map_err(|e| ClientError::Other(e.into()))?,
        )
        .await
        .map_err(|e| ClientError::Unreachable {
            server: server.to_string(),
            source: anyhow::anyhow!(e),
        })?;
    handle_response(response, path).await
}

pub async fn delete_text(server: &str, path: &str) -> Result<String, ClientError> {
    let client: Client<HttpConnector, http_body_util::Empty<Bytes>> =
        Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = build_uri(server, path)?;
    let req = Request::builder()
        .method(Method::DELETE)
        .uri(uri)
        .body(http_body_util::Empty::new())
        .map_err(|e| ClientError::Other(e.into()))?;
    let response = client.request(req).await.map_err(|e| ClientError::Unreachable {
        server: server.to_string(),
        source: anyhow::anyhow!(e),
    })?;
    handle_response(response, path).await
}

fn build_uri(server: &str, path: &str) -> Result<Uri, ClientError> {
    format!("http://{server}{path}")
        .parse::<Uri>()
        .map_err(|e| ClientError::Other(anyhow::anyhow!("invalid server address {server}: {e}")))
}

async fn handle_response<B>(
    response: hyper::Response<B>,
    path: &str,
) -> Result<String, ClientError>
where
    B: hyper::body::Body<Data = Bytes> + Send + 'static,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .map_err(|e| ClientError::Other(anyhow::anyhow!(e.to_string())))?
        .to_bytes();
    let body_str = String::from_utf8_lossy(&body).to_string();

    if status.as_u16() == 404 {
        return Err(ClientError::NotFound { path: path.to_string() });
    }
    if !status.is_success() {
        return Err(ClientError::HttpStatus {
            status: status.as_u16(),
            body: body_str,
        });
    }
    Ok(body_str)
}

pub fn url_encode(value: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fetch_text_unreachable_returns_unreachable_variant() {
        let err = fetch_text("127.0.0.1:1", "/check").await.unwrap_err();
        assert!(matches!(err, ClientError::Unreachable { .. }), "got {err:?}");
    }

    #[test]
    fn url_encode_keeps_unreserved_chars() {
        assert_eq!(url_encode("api.example.com"), "api.example.com");
        assert_eq!(url_encode("hello world"), "hello%20world");
    }
}
```

> **依赖说明：** `thiserror` 通过 `easy-charles-core` 间接传递可用。如果 `cargo build` 报"unresolved import `thiserror`"，把 `thiserror = "1"` 显式加到 `crates/easy-charles-cli/Cargo.toml` 的 `[dependencies]`。

- [ ] **Step 4: 跑测试验证它绿**

Run:

```bash
cargo test --bin easy-charles client::tests
```

Expected: 2 个 PASS。

- [ ] **Step 5: 写 `exit.rs` 的失败测试**

把 `exit.rs` 替换为：

```rust
use crate::client::ClientError;

#[derive(Debug, Clone, Copy)]
pub enum ExitCode {
    Ok = 0,
    Usage = 1,
    Unreachable = 2,
    DaemonError = 3,
    NotFound = 4,
}

impl ExitCode {
    pub fn into_raw(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CliError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl CliError {
    pub fn exit_code(&self) -> ExitCode {
        match self {
            CliError::Client(ClientError::Unreachable { .. }) => ExitCode::Unreachable,
            CliError::Client(ClientError::NotFound { .. }) => ExitCode::NotFound,
            CliError::Client(ClientError::HttpStatus { .. }) => ExitCode::DaemonError,
            CliError::Client(ClientError::Other(_)) | CliError::Other(_) => ExitCode::Usage,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreachable_maps_to_2() {
        let err: CliError = ClientError::Unreachable {
            server: "127.0.0.1:1".into(),
            source: anyhow::anyhow!("nope"),
        }
        .into();
        assert_eq!(err.exit_code().into_raw(), 2);
    }

    #[test]
    fn http_500_maps_to_3() {
        let err: CliError = ClientError::HttpStatus {
            status: 500,
            body: "boom".into(),
        }
        .into();
        assert_eq!(err.exit_code().into_raw(), 3);
    }

    #[test]
    fn not_found_maps_to_4() {
        let err: CliError = ClientError::NotFound {
            path: "/__easy_charles_api/sessions/abc".into(),
        }
        .into();
        assert_eq!(err.exit_code().into_raw(), 4);
    }
}
```

- [ ] **Step 6: 跑测试**

Run:

```bash
cargo test --bin easy-charles exit::tests
```

Expected: 3 个新测试全部 PASS。

- [ ] **Step 7: `main.rs` 把 `sessions_command` 的返回类型改为 `Result<(), CliError>`，统一映射 exit code**

修改 `main.rs`：

```rust
let result: Result<(), exit::CliError> = match command {
    Command::Start {
        listen,
        upstream_proxy,
        allow_client,
        no_open,
    } => start_command(listen, upstream_proxy, allow_client, no_open)
        .await
        .map_err(Into::into),
    Command::Cert { command } => cert_command(command).map_err(Into::into),
    Command::Sessions { command } => sessions_command(command).await,
};

match result {
    Ok(()) => std::process::ExitCode::SUCCESS,
    Err(error) => {
        eprintln!("error: {error}");
        std::process::ExitCode::from(error.exit_code().into_raw())
    }
}
```

`sessions_command` 改签名：

```rust
async fn sessions_command(command: SessionsCommand) -> Result<(), exit::CliError> {
    use crate::client::{fetch_json, fetch_text, url_encode, ClientError};
    // ... 函数体保持不变，所有 ? 自然把 ClientError 传播出去；
    // serde_json::from_str 等失败用 .map_err(|e| ClientError::Other(e.into()))? 包一下。
    // 函数末尾 Ok(())。
}
```

- [ ] **Step 8: 编译 + 集成验证退出码**

Run:

```bash
cargo test --workspace
./target/debug/easy-charles sessions show --id no-such --server 127.0.0.1:1; echo "exit=$?"
```

Expected: 第二条命令打印一行 unreachable 错误，`exit=2`。

- [ ] **Step 9: 提交**

```bash
git add crates/easy-charles-cli
git commit -m "feat(cli): exit code classification (1=usage, 2=unreachable, 3=daemon, 4=not_found)"
```

---

## Task 3: 全局 `--json` 与 `output::OutputMode`

**Files:**

- Modify: `crates/easy-charles-cli/src/cli.rs`
- Modify: `crates/easy-charles-cli/src/output.rs`
- Modify: `crates/easy-charles-cli/src/main.rs`

- [ ] **Step 1: 在 `output.rs` 写失败测试**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use easy_charles_core::model::SessionSummary;

    fn fixture() -> Vec<SessionSummary> {
        vec![SessionSummary {
            id: "abc".into(),
            started_at: "2026-04-28T10:00:00Z".into(),
            method: "GET".into(),
            scheme: "https".into(),
            host: "api.example.com".into(),
            port: 443,
            path: "/v1/ping".into(),
            status_code: Some(200),
            duration_ms: Some(42),
            error: None,
        }]
    }

    #[test]
    fn json_mode_emits_array() {
        let out = render_sessions(&fixture(), OutputMode::Json);
        assert!(out.starts_with("["));
        assert!(out.contains("\"id\": \"abc\""));
    }

    #[test]
    fn human_mode_emits_table_header() {
        let out = render_sessions(&fixture(), OutputMode::Human);
        assert!(out.contains("Method"));
        assert!(out.contains("api.example.com:443"));
    }
}
```

> 实现这个 task 之前先核对一下 `easy_charles_core::model::SessionSummary` 的字段顺序与命名 —— plan 写于 2026-04-28，如果未来字段有变化，按真实定义微调 fixture。

- [ ] **Step 2: 跑测试验证它先红**

Run:

```bash
cargo test --bin easy-charles output::tests
```

Expected: FAIL —— 没有 `OutputMode` / `render_sessions`。

- [ ] **Step 3: 在 `output.rs` 增加 `OutputMode` 与 `render_*`**

`output.rs` 完整替换为：

```rust
use comfy_table::{presets::UTF8_FULL, ContentArrangement, Table};
use easy_charles_core::model::{Session, SessionSummary};

#[derive(Clone, Copy, Debug)]
pub enum OutputMode {
    Human,
    Json,
}

pub fn render_sessions(sessions: &[SessionSummary], mode: OutputMode) -> String {
    match mode {
        OutputMode::Json => serde_json::to_string_pretty(sessions)
            .unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}")),
        OutputMode::Human => render_sessions_table(sessions),
    }
}

pub fn render_session_detail(session: &Session, _mode: OutputMode) -> String {
    serde_json::to_string_pretty(session)
        .unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
}

fn render_sessions_table(sessions: &[SessionSummary]) -> String {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::DynamicFullWidth)
        .set_header(vec![
            "ID", "Method", "Host", "Path", "Status", "Duration", "Error",
        ]);
    for s in sessions {
        table.add_row(vec![
            s.id.clone(),
            s.method.clone(),
            format!("{}:{}", s.host, s.port),
            s.path.clone(),
            s.status_code.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
            s.duration_ms.map(|v| format!("{v}ms")).unwrap_or_else(|| "-".into()),
            s.error.clone().unwrap_or_else(|| "-".into()),
        ]);
    }
    table.to_string()
}

/// 旧名字保留为薄封装，便于现有 import 平滑迁移。
pub fn print_sessions_table(sessions: &[SessionSummary]) {
    println!("{}", render_sessions(sessions, OutputMode::Human));
}

#[cfg(test)]
mod tests {
    use super::*;
    use easy_charles_core::model::SessionSummary;

    fn fixture() -> Vec<SessionSummary> {
        vec![SessionSummary {
            id: "abc".into(),
            started_at: "2026-04-28T10:00:00Z".into(),
            method: "GET".into(),
            scheme: "https".into(),
            host: "api.example.com".into(),
            port: 443,
            path: "/v1/ping".into(),
            status_code: Some(200),
            duration_ms: Some(42),
            error: None,
        }]
    }

    #[test]
    fn json_mode_emits_array() {
        let out = render_sessions(&fixture(), OutputMode::Json);
        assert!(out.starts_with("["));
        assert!(out.contains("\"id\": \"abc\""));
    }

    #[test]
    fn human_mode_emits_table_header() {
        let out = render_sessions(&fixture(), OutputMode::Human);
        assert!(out.contains("Method"));
        assert!(out.contains("api.example.com:443"));
    }
}
```

- [ ] **Step 4: 跑测试**

Run:

```bash
cargo test --bin easy-charles output::tests
```

Expected: PASS。

- [ ] **Step 5: 在 `cli.rs` 给 `Sessions::List` 与 `Sessions::Show` 加 `--json`**

```rust
SessionsCommand::List {
    // ... 原字段
    #[arg(long, help = "Emit machine-readable JSON instead of a table")]
    json: bool,
},
SessionsCommand::Show {
    // ... 原字段
    #[arg(long)]
    json: bool,
},
```

- [ ] **Step 6: 在 `main.rs::sessions_command` 用 `OutputMode`**

```rust
SessionsCommand::List {
    server, host, method, status, path, json,
} => {
    let mode = if json { output::OutputMode::Json } else { output::OutputMode::Human };
    // ... 拼 url、fetch_json 拿 Vec<SessionSummary>
    println!("{}", output::render_sessions(&sessions, mode));
    Ok(())
}
SessionsCommand::Show { id, server, json } => {
    let mode = if json { output::OutputMode::Json } else { output::OutputMode::Human };
    let session: Session = fetch_json(&server, &format!("/__easy_charles_api/sessions/{id}")).await?;
    println!("{}", output::render_session_detail(&session, mode));
    Ok(())
}
```

- [ ] **Step 7: 手工验证两种形态**

Run（终端 A 起服务，终端 B）:

```bash
./target/debug/easy-charles sessions list --server 127.0.0.1:18888         # 表格
./target/debug/easy-charles sessions list --server 127.0.0.1:18888 --json  # JSON 数组
```

Expected: 第一条人类表格，第二条以 `[` 开头的合法 JSON（`| jq` 不报错）。

- [ ] **Step 8: 提交**

```bash
git add crates/easy-charles-cli
git commit -m "feat(cli): --json output for sessions list/show"
```

---

## Task 4: 新命令 `sessions clear`

**Files:**

- Modify: `crates/easy-charles-cli/src/cli.rs`
- Modify: `crates/easy-charles-cli/src/main.rs`
- Create: `crates/easy-charles-cli/tests/common/mod.rs`
- Create: `crates/easy-charles-cli/tests/sessions_clear_e2e.rs`
- Modify: `crates/easy-charles-cli/Cargo.toml`

> `client::delete_text` 已在 Task 2 一并实现。

- [ ] **Step 1: 在 `cli.rs::SessionsCommand` 新增 `Clear`**

```rust
Clear {
    #[arg(long, default_value = "127.0.0.1:8888")]
    server: String,
    #[arg(long)]
    json: bool,
},
```

- [ ] **Step 2: 在 `main.rs::sessions_command` 处理它**

```rust
SessionsCommand::Clear { server, json } => {
    let raw = client::delete_text(&server, "/__easy_charles_api/sessions").await?;
    let value: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| client::ClientError::Other(e.into()))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&value).unwrap_or(raw));
    } else {
        let n = value.get("cleared").and_then(|v| v.as_u64()).unwrap_or(0);
        println!("cleared {n} sessions");
    }
    Ok(())
}
```

- [ ] **Step 3: 给 CLI crate 加 `[dev-dependencies] tempfile`（后续 task 也用得上）**

修改 `crates/easy-charles-cli/Cargo.toml`，追加：

```toml
[dev-dependencies]
tempfile = "3"
```

- [ ] **Step 4: 创建 e2e 共享 `tests/common/mod.rs`**

```rust
use std::sync::{Arc, Once};

use easy_charles_core::config::ProxyConfig;
use easy_charles_core::storage::MemorySessionStore;
use easy_charles_proxy::ProxyRuntime;
use rustls::crypto::ring;

static CRYPTO: Once = Once::new();

pub fn install_crypto() {
    CRYPTO.call_once(|| {
        let _ = ring::default_provider().install_default();
    });
}

pub async fn start_runtime() -> std::net::SocketAddr {
    install_crypto();
    let config = ProxyConfig {
        listen_addr: "127.0.0.1:0".into(),
        ..ProxyConfig::default()
    };
    let store = Arc::new(MemorySessionStore::new(config.max_sessions));
    let runtime = ProxyRuntime::new(config, store).expect("runtime");
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _ = runtime
            .run_with_ready(move |addr| {
                let _ = tx.send(addr);
            })
            .await;
    });
    rx.await.expect("ready")
}
```

- [ ] **Step 5: 创建端到端测试 `tests/sessions_clear_e2e.rs`**

```rust
mod common;

#[tokio::test]
async fn sessions_clear_returns_cleared_count() {
    let addr = common::start_runtime().await;

    let client: hyper_util::client::legacy::Client<
        hyper_util::client::legacy::connect::HttpConnector,
        http_body_util::Empty<bytes::Bytes>,
    > = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build(hyper_util::client::legacy::connect::HttpConnector::new());
    let uri: hyper::Uri = format!("http://{addr}/__easy_charles_api/sessions").parse().unwrap();
    let req = hyper::Request::builder()
        .method(hyper::Method::DELETE)
        .uri(uri)
        .body(http_body_util::Empty::new())
        .unwrap();
    let resp = client.request(req).await.expect("request");
    assert!(resp.status().is_success());
    let body = http_body_util::BodyExt::collect(resp.into_body())
        .await
        .unwrap()
        .to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(v.get("cleared").and_then(|x| x.as_u64()).is_some());
}
```

- [ ] **Step 6: 跑端到端测试**

Run:

```bash
cargo test --test sessions_clear_e2e -- --nocapture
```

Expected: PASS。

- [ ] **Step 7: 手工验证 CLI 命令**

Run（终端 A 起服务，终端 B）:

```bash
./target/debug/easy-charles sessions clear --server 127.0.0.1:18888
./target/debug/easy-charles sessions clear --server 127.0.0.1:18888 --json
```

Expected: 第一条 `cleared 0 sessions`，第二条 `{"cleared": 0}`。

- [ ] **Step 8: 提交**

```bash
git add crates/easy-charles-cli
git commit -m "feat(cli): sessions clear command"
```

---

## Task 5: 新命令 `devices list`

**Files:**

- Modify: `crates/easy-charles-cli/src/cli.rs`
- Modify: `crates/easy-charles-cli/src/output.rs`
- Modify: `crates/easy-charles-cli/src/main.rs`

- [ ] **Step 1: 在 `cli.rs::Command` 新增 `Devices`**

```rust
Devices {
    #[command(subcommand)]
    command: DevicesCommand,
},
```

并在文件末尾：

```rust
#[derive(Debug, Subcommand)]
pub enum DevicesCommand {
    List {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long)]
        json: bool,
    },
}
```

- [ ] **Step 2: 在 `output.rs` 加 `render_devices` 与单元测试**

```rust
pub fn render_devices(payload: &serde_json::Value, mode: OutputMode) -> String {
    match mode {
        OutputMode::Json => serde_json::to_string_pretty(payload).unwrap_or_default(),
        OutputMode::Human => {
            let empty = vec![];
            let devices = payload
                .get("devices")
                .and_then(|v| v.as_array())
                .unwrap_or(&empty);
            if devices.is_empty() {
                return "no devices connected yet".to_string();
            }
            let mut table = Table::new();
            table
                .load_preset(UTF8_FULL)
                .set_content_arrangement(ContentArrangement::DynamicFullWidth)
                .set_header(vec![
                    "IP",
                    "First seen (unix)",
                    "Last seen (unix)",
                    "Requests",
                    "Cert?",
                ]);
            for d in devices {
                table.add_row(vec![
                    d.get("ip").and_then(|v| v.as_str()).unwrap_or("-").to_string(),
                    d.get("first_seen_unix").map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                    d.get("last_seen_unix").map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                    d.get("request_count").map(|v| v.to_string()).unwrap_or_else(|| "0".into()),
                    if d.get("cert_downloaded").and_then(|v| v.as_bool()).unwrap_or(false) {
                        "yes".into()
                    } else {
                        "no".into()
                    },
                ]);
            }
            table.to_string()
        }
    }
}
```

`output.rs::tests` 追加：

```rust
#[test]
fn devices_human_lists_ip_and_cert_state() {
    let payload = serde_json::json!({
        "devices": [{
            "ip": "192.168.31.42",
            "first_seen_unix": 1, "last_seen_unix": 2,
            "request_count": 7, "cert_downloaded": true,
        }]
    });
    let out = render_devices(&payload, OutputMode::Human);
    assert!(out.contains("192.168.31.42"));
    assert!(out.contains("yes"));
}

#[test]
fn devices_human_handles_empty() {
    let out = render_devices(&serde_json::json!({"devices": []}), OutputMode::Human);
    assert_eq!(out, "no devices connected yet");
}
```

- [ ] **Step 3: 跑测试**

Run:

```bash
cargo test --bin easy-charles output::tests
```

Expected: 旧 + 新共 4 个 PASS。

- [ ] **Step 4: 在 `main.rs` 接命令**

```rust
Command::Devices { command } => devices_command(command).await,
```

```rust
async fn devices_command(command: cli::DevicesCommand) -> Result<(), exit::CliError> {
    match command {
        cli::DevicesCommand::List { server, json } => {
            let body = client::fetch_text(&server, "/__easy_charles_api/devices").await?;
            let value: serde_json::Value = serde_json::from_str(&body)
                .map_err(|e| client::ClientError::Other(e.into()))?;
            let mode = if json { output::OutputMode::Json } else { output::OutputMode::Human };
            println!("{}", output::render_devices(&value, mode));
            Ok(())
        }
    }
}
```

- [ ] **Step 5: 手工验证**

Run（启动 daemon 后）:

```bash
./target/debug/easy-charles devices list --server 127.0.0.1:18888
./target/debug/easy-charles devices list --server 127.0.0.1:18888 --json
```

Expected: 表格或 JSON；空列表打 `no devices connected yet`。

- [ ] **Step 6: 提交**

```bash
git add crates/easy-charles-cli
git commit -m "feat(cli): devices list command"
```

---

## Task 6: 新命令 `status`

**Files:**

- Modify: `crates/easy-charles-cli/src/cli.rs`
- Modify: `crates/easy-charles-cli/src/output.rs`
- Modify: `crates/easy-charles-cli/src/main.rs`

- [ ] **Step 1: 在 `cli.rs::Command` 新增 `Status`**

```rust
Status {
    #[arg(long, default_value = "127.0.0.1:8888")]
    server: String,
    #[arg(long)]
    json: bool,
},
```

- [ ] **Step 2: 在 `output.rs` 加 `render_status` + 单元测试**

```rust
pub fn render_status(payload: &serde_json::Value, mode: OutputMode) -> String {
    match mode {
        OutputMode::Json => serde_json::to_string_pretty(payload).unwrap_or_default(),
        OutputMode::Human => {
            let empty_arr = vec![];
            let primary = payload.get("primary_address").and_then(|v| v.as_str()).unwrap_or("-");
            let cert = payload.get("cert_url").and_then(|v| v.as_str()).unwrap_or("-");
            let allow = payload
                .get("allowlist")
                .and_then(|v| v.as_array())
                .unwrap_or(&empty_arr)
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
                .join(", ");
            let loopback = payload
                .get("loopback_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            format!(
                "primary:    {primary}\ncert:       {cert}\nallowlist:  {}\nloopback:   {}",
                if allow.is_empty() { "(any)".to_string() } else { allow },
                if loopback { "yes" } else { "no" },
            )
        }
    }
}
```

`output.rs::tests` 追加：

```rust
#[test]
fn status_human_renders_primary_and_cert() {
    let p = serde_json::json!({
        "primary_address": "10.0.0.5:8888",
        "cert_url": "http://10.0.0.5:8888/cert",
        "allowlist": ["lan"],
        "loopback_only": false,
    });
    let s = render_status(&p, OutputMode::Human);
    assert!(s.contains("10.0.0.5:8888"));
    assert!(s.contains("/cert"));
    assert!(s.contains("lan"));
}
```

- [ ] **Step 3: 跑测试**

Run:

```bash
cargo test --bin easy-charles output::tests
```

Expected: 全部 PASS。

- [ ] **Step 4: 在 `main.rs` 接命令**

```rust
Command::Status { server, json } => status_command(server, json).await,
```

```rust
async fn status_command(server: String, json: bool) -> Result<(), exit::CliError> {
    let body = client::fetch_text(&server, "/__easy_charles_api/status").await?;
    let value: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| client::ClientError::Other(e.into()))?;
    let mode = if json { output::OutputMode::Json } else { output::OutputMode::Human };
    println!("{}", output::render_status(&value, mode));
    Ok(())
}
```

- [ ] **Step 5: 手工验证**

```bash
./target/debug/easy-charles status --server 127.0.0.1:18888
./target/debug/easy-charles status --server 127.0.0.1:18888 --json | jq .primary_address
```

Expected: 人类视图列出 primary/cert/allowlist；JSON 视图能被 `jq` 解析。

- [ ] **Step 6: 提交**

```bash
git add crates/easy-charles-cli
git commit -m "feat(cli): status command"
```

---

## Task 7: 新命令 `check`

**Files:**

- Modify: `crates/easy-charles-cli/src/cli.rs`
- Modify: `crates/easy-charles-cli/src/main.rs`
- Create: `crates/easy-charles-cli/tests/check_e2e.rs`

- [ ] **Step 1: 在 `cli.rs::Command` 新增 `Check`**

```rust
Check {
    #[arg(long, default_value = "127.0.0.1:8888")]
    server: String,
    #[arg(long)]
    json: bool,
},
```

- [ ] **Step 2: 在 `main.rs` 接命令**

```rust
Command::Check { server, json } => check_command(server, json).await,
```

```rust
async fn check_command(server: String, json: bool) -> Result<(), exit::CliError> {
    let body = client::fetch_text(&server, "/check").await?;
    if json {
        println!("{body}");
    } else {
        println!("ok ({server})");
    }
    Ok(())
}
```

> 行为说明：daemon 不可达 → `ClientError::Unreachable` → `ExitCode::Unreachable`(2)。这就是 agent 想要的"check 退码 0/2"。

- [ ] **Step 3: 写 e2e `tests/check_e2e.rs`**

```rust
mod common;

#[tokio::test]
async fn check_against_running_runtime_succeeds() {
    let addr = common::start_runtime().await;
    let client: hyper_util::client::legacy::Client<
        hyper_util::client::legacy::connect::HttpConnector,
        http_body_util::Empty<bytes::Bytes>,
    > = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build(hyper_util::client::legacy::connect::HttpConnector::new());
    let uri: hyper::Uri = format!("http://{addr}/check").parse().unwrap();
    let resp = client
        .request(hyper::Request::get(uri).body(http_body_util::Empty::new()).unwrap())
        .await
        .unwrap();
    assert!(resp.status().is_success());
}
```

- [ ] **Step 4: 跑全部 e2e**

Run:

```bash
cargo test --tests
```

Expected: 两个 e2e 都 PASS。

- [ ] **Step 5: 手工验证退码**

Run:

```bash
./target/debug/easy-charles check --server 127.0.0.1:18888; echo "exit=$?"
./target/debug/easy-charles check --server 127.0.0.1:1; echo "exit=$?"
```

Expected: 第一条 `ok (127.0.0.1:18888)` 且 `exit=0`；第二条打印 unreachable 错误且 `exit=2`。

- [ ] **Step 6: 提交**

```bash
git add crates/easy-charles-cli
git commit -m "feat(cli): check command with 0/2 exit code"
```

---

## Task 8: `start --ready-file PATH`

**Files:**

- Modify: `crates/easy-charles-cli/src/cli.rs`
- Create: `crates/easy-charles-cli/src/ready_file.rs`
- Modify: `crates/easy-charles-cli/src/main.rs`
- Create: `crates/easy-charles-cli/tests/ready_file_e2e.rs`

- [ ] **Step 1: 在 `cli.rs::Command::Start` 加字段**

```rust
#[arg(long = "ready-file", value_name = "PATH",
      help = "Write a one-line JSON readiness payload to PATH after the listener is bound")]
ready_file: Option<std::path::PathBuf>,
```

> **同时**修改 `main.rs` 中 `cli.command.unwrap_or(Command::Start { ... })` 的默认构造，追加 `ready_file: None,`。否则编译会报"missing field"。

- [ ] **Step 2: 创建 `src/ready_file.rs` 与单元测试**

```rust
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct ReadyInfo<'a> {
    pub listen: &'a str,
    pub primary_address: Option<&'a str>,
    pub proxy_addresses: &'a [String],
    pub web_ui_url: Option<String>,
    pub cert_url: Option<String>,
    pub setup_url: Option<String>,
    pub pid: u32,
}

/// 原子写：先写 `<path>.tmp` 再 rename；rename 在同卷下是原子的，
/// agent 用 "等待文件出现" 不会读到半截内容。
pub fn write_ready(path: &Path, info: &ReadyInfo<'_>) -> std::io::Result<()> {
    let tmp = with_extension(path, "tmp");
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut f = fs::File::create(&tmp)?;
    let json = serde_json::to_string(info)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    writeln!(f, "{json}")?;
    f.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn with_extension(path: &Path, ext: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(format!(".{ext}"));
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn writes_one_line_json() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("ready.json");
        let addrs = vec!["127.0.0.1:8888".to_string(), "10.0.0.5:8888".to_string()];
        let info = ReadyInfo {
            listen: "0.0.0.0:8888",
            primary_address: Some("10.0.0.5:8888"),
            proxy_addresses: &addrs,
            web_ui_url: Some("http://10.0.0.5:8888/app".into()),
            cert_url: Some("http://10.0.0.5:8888/cert".into()),
            setup_url: Some("http://10.0.0.5:8888/setup".into()),
            pid: std::process::id(),
        };
        write_ready(&path, &info).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.ends_with('\n'));
        let v: serde_json::Value = serde_json::from_str(content.trim()).unwrap();
        assert_eq!(v["listen"], "0.0.0.0:8888");
        assert_eq!(v["primary_address"], "10.0.0.5:8888");
        assert_eq!(v["proxy_addresses"][1], "10.0.0.5:8888");
    }

    #[test]
    fn rejects_unwritable_path() {
        let res = write_ready(
            std::path::Path::new("/no/such/dir/that/should/not/exist/ready.json"),
            &ReadyInfo {
                listen: "x", primary_address: None,
                proxy_addresses: &[], web_ui_url: None, cert_url: None, setup_url: None,
                pid: 0,
            },
        );
        assert!(res.is_err());
    }
}
```

`main.rs` 顶部 `mod ready_file;` 声明。

- [ ] **Step 3: 跑单元测试**

Run:

```bash
cargo test --bin easy-charles ready_file
```

Expected: 2 个 PASS。

- [ ] **Step 4: 在 `main.rs::start_command` 用 `ReadyInfo`**

`start_command` 增加 `ready_file: Option<PathBuf>` 形参，并在 `run_with_ready` 回调里写文件：

```rust
let primary_for_ready = suggested.first().cloned();
let proxy_addrs_for_ready = suggested.clone();
let listen_for_ready = listen.clone();
let ready_file_path = ready_file.clone();

runtime
    .run_with_ready(move |_local_addr| {
        if let Some(path) = ready_file_path.as_ref() {
            let primary = primary_for_ready.as_deref();
            let info = ready_file::ReadyInfo {
                listen: &listen_for_ready,
                primary_address: primary,
                proxy_addresses: &proxy_addrs_for_ready,
                web_ui_url: primary.map(|p| format!("http://{p}/app")),
                cert_url: primary.map(|p| format!("http://{p}/cert")),
                setup_url: primary.map(|p| format!("http://{p}/setup")),
                pid: std::process::id(),
            };
            if let Err(error) = ready_file::write_ready(path, &info) {
                eprintln!("warning: failed to write ready file {}: {error}", path.display());
            }
        }

        // ...原有 webbrowser::open 逻辑保持不动（仍在同一闭包中读 no_open / primary_for_browser）...
    })
    .await
```

> 这里保持 `start_command` 仍返回 `anyhow::Result<()>`（与 Task 2 决策一致）；`main.rs` 顶层会用 `.map_err(Into::into)` 把它转成 `CliError`，不需要在这里再转一次。

并在 `Command::Start` 解构里加 `ready_file`，连同其它字段一起传给 `start_command`：

```rust
Command::Start {
    listen,
    upstream_proxy,
    allow_client,
    no_open,
    ready_file,
} => start_command(listen, upstream_proxy, allow_client, no_open, ready_file)
    .await
    .map_err(Into::into),
```

- [ ] **Step 5: 写端到端测试 `tests/ready_file_e2e.rs`**

```rust
mod common;

use std::time::Duration;

#[tokio::test]
async fn start_writes_ready_file_with_listen_and_pid() {
    common::install_crypto();

    let dir = tempfile::tempdir().unwrap();
    let ready_path = dir.path().join("ready.json");

    let bin = env!("CARGO_BIN_EXE_easy-charles");
    let mut child = tokio::process::Command::new(bin)
        .args([
            "start",
            "--no-open",
            "--listen",
            "127.0.0.1:0",
            "--ready-file",
        ])
        .arg(&ready_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn");

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let content = loop {
        if ready_path.exists() {
            if let Ok(s) = std::fs::read_to_string(&ready_path) {
                if !s.trim().is_empty() {
                    break s;
                }
            }
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill().await;
            panic!("ready file never appeared");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    let v: serde_json::Value = serde_json::from_str(content.trim()).expect("json");
    assert!(v.get("pid").and_then(|p| p.as_u64()).is_some());
    assert_eq!(v["listen"], "127.0.0.1:0");

    let _ = child.kill().await;
    let _ = child.wait().await;
}
```

> 提示：`--listen 127.0.0.1:0` 让内核分配端口。`primary_address` 在这种场景下可能仍是 `127.0.0.1:0`（因为 `suggested_bind_addresses` 不查实际 `local_addr`），这是已知 corner case，不在本任务的修复范围内，断言只保留 `pid` + `listen`。

- [ ] **Step 6: 跑 e2e**

Run:

```bash
cargo test --test ready_file_e2e -- --nocapture
```

Expected: PASS。

- [ ] **Step 7: 手工验证 agent 流程**

Run:

```bash
RF=$(mktemp)
./target/debug/easy-charles start --no-open --listen 127.0.0.1:18889 --ready-file "$RF" &
PID=$!
for i in {1..50}; do [ -s "$RF" ] && break; sleep 0.05; done
cat "$RF"
./target/debug/easy-charles check --server 127.0.0.1:18889; echo "exit=$?"
kill $PID
```

Expected: `cat "$RF"` 一行 JSON，含 `listen` / `pid`；`check` 返回 `ok` 且 `exit=0`。

- [ ] **Step 8: 提交**

```bash
git add crates/easy-charles-cli
git commit -m "feat(cli): start --ready-file writes atomic JSON readiness signal"
```

---

## Task 9: README 与 docs 更新

**Files:**

- Modify: `README.md`
- Modify: `docs/architecture.md`

- [ ] **Step 1: README 加 "For agents" 一节**

在 `README.md` 末尾追加（保持现有风格）：

````markdown
## For agents / automation

`easy-charles` 现在能被脚本/AI agent 完整驱动，不再依赖解析 stdout。

### 启动并等待就绪

```bash
RF=$(mktemp)
easy-charles start --no-open --listen 127.0.0.1:8888 --ready-file "$RF" &
DAEMON_PID=$!
while [ ! -s "$RF" ]; do sleep 0.05; done
jq . "$RF"
# {
#   "listen": "127.0.0.1:8888",
#   "primary_address": "127.0.0.1:8888",
#   "proxy_addresses": ["127.0.0.1:8888"],
#   "web_ui_url": "http://127.0.0.1:8888/app",
#   "cert_url": "http://127.0.0.1:8888/cert",
#   "setup_url": "http://127.0.0.1:8888/setup",
#   "pid": 12345
# }
```

`--ready-file` 是原子写（先写 `*.tmp` 再 rename），`[ -s "$RF" ]` 一旦为真即可继续。

### 机器可读输出

所有读类命令支持 `--json`：

```bash
easy-charles status   --json
easy-charles check    --json
easy-charles devices  list --json
easy-charles sessions list --host api.example.com --status 500 --json | jq '.[].id'
easy-charles sessions show --id <ID> --json
easy-charles sessions clear --json     # {"cleared": 17}
```

### 退出码

| code | 含义 |
|-----:|------|
| 0 | 成功 |
| 1 | 用法 / 配置错（参数错、证书提供失败等） |
| 2 | daemon 不可达（连不上 `--server`） |
| 3 | daemon 返回 5xx 或非 4xx 的错误 |
| 4 | 资源不存在（404，例如 `sessions show --id` 找不到） |

`easy-charles check --server <host:port>` 是健康探针的快捷方式：返回 0 即可继续，返回 2 表示需要先 `start`。
````

- [ ] **Step 2: `docs/architecture.md` 在 CLI 章节末尾追加新命令清单**

在 `docs/architecture.md` 找到描述 CLI 子命令的段落（搜索 `sessions list`），在该列表后追加：

```markdown
- `status [--json]`     —— 等价于 `GET /__easy_charles_api/status`。
- `check [--json]`      —— 等价于 `GET /check`，专门给 agent 当健康探针。
- `devices list [--json]` —— 等价于 `GET /__easy_charles_api/devices`。
- `sessions clear [--json]` —— 等价于 `DELETE /__easy_charles_api/sessions`。
- `start --ready-file PATH` —— bind 成功后原子写一行 JSON，agent 用文件出现来判断 ready。

退出码：`1` 用法错；`2` daemon 不可达；`3` daemon 返回错误；`4` 资源不存在（404）。
```

- [ ] **Step 3: 提交**

```bash
git add README.md docs/architecture.md
git commit -m "docs: cli agent-friendly commands, --json, exit codes, --ready-file"
```

---

## Task 10: 全量回归

**Files:** (no file changes)

- [ ] **Step 1: 跑全套测试**

Run:

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --all-targets -- -D warnings
```

Expected: 全部通过，`clippy` 无 warning。

- [ ] **Step 2: 端到端 agent 流程冒烟**

Run:

```bash
RF=$(mktemp)
./target/release/easy-charles start --no-open --listen 127.0.0.1:18890 --ready-file "$RF" &
PID=$!
trap "kill $PID 2>/dev/null" EXIT
while [ ! -s "$RF" ]; do sleep 0.05; done

./target/release/easy-charles check    --server 127.0.0.1:18890; echo "check exit=$?"
./target/release/easy-charles status   --server 127.0.0.1:18890 --json | jq -e '.primary_address' >/dev/null && echo "status ok"
./target/release/easy-charles devices  list --server 127.0.0.1:18890 --json | jq -e '.devices' >/dev/null && echo "devices ok"
./target/release/easy-charles sessions list --server 127.0.0.1:18890 --json | jq -e '. | type=="array"' >/dev/null && echo "sessions list ok"
./target/release/easy-charles sessions clear --server 127.0.0.1:18890 --json | jq -e '.cleared' >/dev/null && echo "sessions clear ok"
./target/release/easy-charles sessions show --server 127.0.0.1:18890 --id no-such; echo "show exit=$?"
./target/release/easy-charles check --server 127.0.0.1:1; echo "check unreachable exit=$?"
```

Expected:

- 所有 `... ok` 行都打印
- `check exit=0`
- `show exit=4`
- `check unreachable exit=2`

- [ ] **Step 3: 提交（如有 lint/clippy 修复）**

```bash
git add -A
git commit -m "chore: clippy fixes after agent-friendly CLI"
```

---

## Out of Scope (留给 P1/P2)

以下需求**不在本计划内**，等本计划落地之后再开新计划：

- `start --detach --pid-file PATH`（fork 后台 + PID 文件 + `easy-charles stop`）
- `sessions watch [--ndjson]`（SSE/NDJSON 流，端到端测试时实时看抓包）
- `sessions show --body request|response --output PATH`（直接落 raw bytes）
- `sessions list --limit N --since <id|ts>`（增量拉取）
- `--server auto` 探测、`EASY_CHARLES_SERVER` env 后备
- `start --json-events`（每行一个事件流，比 `--ready-file` 更细粒度）
- `sessions replay --id`（请求重放）
- `start --upstream-proxy socks5://...`
