use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use clap::{Parser, Subcommand, ValueEnum};
use comfy_table::{presets::UTF8_FULL, ContentArrangement, Table};
use easy_charles_core::config::{ClientMatcher, ProxyConfig, UpstreamProxyConfig};
use easy_charles_core::model::{Session, SessionSummary};
use easy_charles_core::storage::MemorySessionStore;
use easy_charles_proxy::ProxyRuntime;
use http_body_util::BodyExt;
use hyper::Request;
use hyper::Uri;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rustls::crypto::ring;

#[derive(Debug, Parser)]
#[command(name = "easy-charles")]
#[command(about = "A small Android-first debugging proxy")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    Start {
        #[arg(long, default_value = "0.0.0.0:8888")]
        listen: String,
        /// Forward outbound traffic through an upstream HTTP proxy
        /// (e.g. ClashX / Surge). Accepts host:port or http://host:port.
        /// When set, we send every captured request through the upstream
        /// using HTTP CONNECT, so DNS + routing are delegated to it.
        #[arg(long, value_name = "HOST:PORT")]
        upstream_proxy: Option<String>,
        /// Only accept proxied (CONNECT/HTTP) traffic from clients whose
        /// IP matches at least one of these rules. Repeatable.
        ///
        /// Each rule is one of:
        ///   IP        e.g. 192.168.31.42 or ::1
        ///   CIDR      e.g. 192.168.31.0/24
        ///   lan       any RFC1918 LAN address (10/8, 172.16/12, 192.168/16)
        ///   loopback  127.0.0.1 / ::1
        ///
        /// The local web UI (/app, /cert, /__easy_charles_api) is always
        /// reachable regardless of this filter, so you can't lock yourself
        /// out. Typical Android-only setup:
        ///   --listen 0.0.0.0:8888 --allow-client lan
        #[arg(long = "allow-client", value_name = "SPEC")]
        allow_client: Vec<String>,
        /// Do NOT open the WebUI in the default browser after startup.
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
enum CertCommand {
    Export {
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
enum SessionsCommand {
    List {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long, help = "Filter by host substring (case-insensitive)")]
        host: Option<String>,
        #[arg(long, help = "Filter by HTTP method, e.g. GET")]
        method: Option<String>,
        #[arg(long, help = "Filter by exact response status code")]
        status: Option<u16>,
        #[arg(long, help = "Filter by request path substring")]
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
enum ExportFormat {
    Json,
    Har,
}

#[tokio::main]
async fn main() -> Result<()> {
    ring::default_provider()
        .install_default()
        .map_err(|_| anyhow!("failed to install rustls crypto provider"))?;

    let cli = Cli::parse();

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
}

async fn start_command(
    listen: String,
    upstream_proxy: Option<String>,
    allow_client: Vec<String>,
    no_open: bool,
) -> Result<()> {
    let upstream_proxy = upstream_proxy
        .map(|raw| UpstreamProxyConfig::parse(&raw).map_err(|error| anyhow!(error)))
        .transpose()?;

    let client_allowlist = allow_client
        .iter()
        .map(|raw| ClientMatcher::parse(raw).map_err(|error| anyhow!(error)))
        .collect::<Result<Vec<_>>>()?;

    // Friendly default: when the proxy listens on a LAN-reachable address but
    // the user didn't pass --allow-client, restrict it to RFC1918 LAN clients
    // automatically. The local web UI bypass still applies, so the operator
    // never locks themselves out, and Mac-side noise stops drowning the
    // session list.
    let auto_lan = client_allowlist.is_empty()
        && !easy_charles_core::config::is_listen_loopback_only(&listen);
    let client_allowlist = if auto_lan {
        vec![ClientMatcher::Lan]
    } else {
        client_allowlist
    };

    let config = ProxyConfig {
        listen_addr: listen.clone(),
        upstream_proxy: upstream_proxy.clone(),
        client_allowlist: client_allowlist.clone(),
        ..ProxyConfig::default()
    };
    let store = Arc::new(MemorySessionStore::new(config.max_sessions));
    let runtime = ProxyRuntime::new(config, store)?;
    let suggested = runtime.suggested_bind_addresses();
    let lan_hint = if runtime.is_loopback_only() {
        runtime.detected_lan_endpoints()
    } else {
        Vec::new()
    };
    let allowlist_summary = runtime.client_allowlist_summary();

    println!("easy-charles listening on {listen}");
    if let Some(upstream) = &upstream_proxy {
        println!(
            "forwarding outbound traffic through upstream proxy: {}",
            upstream.addr()
        );
    }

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

    match suggested.as_slice() {
        [] => {}
        [single] => println!("proxy address: {single}"),
        many => {
            println!("proxy addresses:");
            for addr in many {
                println!("  - {addr}");
            }
        }
    }

    if let Some(primary) = suggested.first() {
        println!("web ui:       http://{primary}/app");
        println!("setup page:   http://{primary}/setup");
        println!("certificate:  http://{primary}/cert");
        println!("health check: http://{primary}/check");
    }

    if !lan_hint.is_empty() {
        println!();
        println!(
            "tip: the proxy is bound to loopback only, so phones / other devices on \
             your LAN can't reach it. To expose it, restart with"
        );
        println!("     --listen 0.0.0.0:{}", listen_port(&listen));
        println!("then point those devices at one of:");
        for addr in &lan_hint {
            println!("  - {addr}");
        }
    }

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
}

fn listen_port(listen: &str) -> &str {
    listen.rsplit_once(':').map(|(_, p)| p).unwrap_or("8888")
}

fn cert_command(command: CertCommand) -> Result<()> {
    match command {
        CertCommand::Export { out } => {
            let config = ProxyConfig::default();
            let store = Arc::new(MemorySessionStore::new(config.max_sessions));
            let runtime = ProxyRuntime::new(config, store)?;
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&out, runtime.cert_pem())?;
            println!("certificate exported to {}", out.display());
            Ok(())
        }
    }
}

async fn sessions_command(command: SessionsCommand) -> Result<()> {
    match command {
        SessionsCommand::List {
            server,
            host,
            method,
            status,
            path,
        } => {
            let mut params: Vec<(&str, String)> = Vec::new();
            if let Some(host) = host {
                params.push(("host", host));
            }
            if let Some(method) = method {
                params.push(("method", method));
            }
            if let Some(status) = status {
                params.push(("status", status.to_string()));
            }
            if let Some(path) = path {
                params.push(("path", path));
            }

            let mut url = "/__easy_charles_api/sessions".to_string();
            if !params.is_empty() {
                url.push('?');
                url.push_str(
                    &params
                        .iter()
                        .map(|(key, value)| format!("{key}={}", url_encode(value)))
                        .collect::<Vec<_>>()
                        .join("&"),
                );
            }

            let sessions: Vec<SessionSummary> = fetch_json(&server, &url).await?;
            render_sessions_table(&sessions);
            Ok(())
        }
        SessionsCommand::Show { id, server } => {
            let path = format!("/__easy_charles_api/sessions/{id}");
            let session: Session = fetch_json(&server, &path).await?;
            println!("{}", serde_json::to_string_pretty(&session)?);
            Ok(())
        }
        SessionsCommand::Export {
            format,
            out,
            server,
        } => {
            let body = fetch_text(
                &server,
                &format!("/__easy_charles_api/export?format={}", format.as_str()),
            )
            .await?;
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&out, body)?;
            println!("exported sessions to {}", out.display());
            Ok(())
        }
    }
}

async fn fetch_json<T: serde::de::DeserializeOwned>(server: &str, path: &str) -> Result<T> {
    let body = fetch_text(server, path).await?;
    Ok(serde_json::from_str(&body)?)
}

async fn fetch_text(server: &str, path: &str) -> Result<String> {
    let client: Client<HttpConnector, http_body_util::Empty<Bytes>> =
        Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = format!("http://{server}{path}")
        .parse()
        .with_context(|| format!("invalid server address {server}"))?;

    let response = client
        .request(Request::get(uri).body(http_body_util::Empty::new())?)
        .await
        .map_err(|error| anyhow!("failed to contact running easy-charles daemon: {error}"))?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();

    if !status.is_success() {
        return Err(anyhow!(
            "daemon returned {}: {}",
            status,
            String::from_utf8_lossy(&body)
        ));
    }

    Ok(String::from_utf8(body.to_vec())?)
}

fn render_sessions_table(sessions: &[SessionSummary]) {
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

impl ExportFormat {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Har => "har",
        }
    }
}

/// Minimal `application/x-www-form-urlencoded` encoder for query values.
///
/// We avoid pulling in `percent-encoding` because the only thing we ever
/// pass in are user-provided filters (host, method, path...), which are
/// short ASCII strings.
fn url_encode(value: &str) -> String {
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
