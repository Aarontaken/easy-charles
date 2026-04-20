use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use clap::{Parser, Subcommand, ValueEnum};
use comfy_table::{presets::UTF8_FULL, ContentArrangement, Table};
use easy_charles_core::config::ProxyConfig;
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
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Start {
        #[arg(long, default_value = "0.0.0.0:8888")]
        listen: String,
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

    match cli.command {
        Command::Start { listen } => start_command(listen).await,
        Command::Cert { command } => cert_command(command),
        Command::Sessions { command } => sessions_command(command).await,
    }
}

async fn start_command(listen: String) -> Result<()> {
    let config = ProxyConfig {
        listen_addr: listen.clone(),
        ..ProxyConfig::default()
    };
    let store = Arc::new(MemorySessionStore::new(config.max_sessions));
    let runtime = ProxyRuntime::new(config, store)?;
    let suggested = runtime.suggested_bind_addresses();

    println!("easy-charles listening on {listen}");
    println!("suggested proxy addresses:");
    for addr in &suggested {
        println!("  - {addr}");
    }
    if let Some(primary) = suggested.first() {
        println!("web ui: http://{primary}/app");
        println!("setup page: http://{primary}/setup");
        println!("certificate: http://{primary}/cert");
        println!("health check: http://{primary}/check");
    }

    runtime.run().await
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
        SessionsCommand::List { server } => {
            let sessions: Vec<SessionSummary> =
                fetch_json(&server, "/__easy_charles_api/sessions").await?;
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
