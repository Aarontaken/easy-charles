mod cli;
mod client;
mod exit;
mod output;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use clap::Parser;
use easy_charles_core::config::{ClientMatcher, ProxyConfig, UpstreamProxyConfig};
use easy_charles_core::model::{Session, SessionSummary};
use easy_charles_core::storage::MemorySessionStore;
use easy_charles_proxy::ProxyRuntime;
use rustls::crypto::ring;

use crate::cli::{CertCommand, Cli, Command, SessionsCommand};
use crate::client::{fetch_json, fetch_text, url_encode};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if ring::default_provider().install_default().is_err() {
        eprintln!("error: failed to install rustls crypto provider");
        return std::process::ExitCode::from(exit::ExitCode::Usage.into_raw());
    }

    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            // Let clap write its own pretty message (help / version / error) to stdout/stderr.
            let _ = error.print();
            let code = match error.kind() {
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => 0,
                _ => exit::ExitCode::Usage.into_raw(),
            };
            return std::process::ExitCode::from(code);
        }
    };
    let command = cli.command.unwrap_or(Command::Start {
        listen: "0.0.0.0:8888".to_string(),
        upstream_proxy: None,
        allow_client: Vec::new(),
        no_open: false,
        ready_file: None,
    });

    let result: Result<(), exit::CliError> = match command {
        Command::Start {
            listen,
            upstream_proxy,
            allow_client,
            no_open,
            ready_file,
        } => start_command(listen, upstream_proxy, allow_client, no_open, ready_file)
            .await
            .map_err(Into::into),
        Command::Cert { command } => cert_command(command).map_err(Into::into),
        Command::Sessions { command } => sessions_command(command).await,
        Command::Devices { command } => devices_command(command).await,
        Command::Status { server, json } => status_command(server, json).await,
        Command::Check { server, json } => check_command(server, json).await,
    };

    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            std::process::ExitCode::from(error.exit_code().into_raw())
        }
    }
}

async fn start_command(
    listen: String,
    upstream_proxy: Option<String>,
    allow_client: Vec<String>,
    no_open: bool,
    ready_file: Option<PathBuf>,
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
    let primary_for_ready = primary_for_browser.clone();
    let listen_for_ready = listen.clone();
    runtime
        .run_with_ready(move |_local_addr| {
            if let Some(path) = ready_file.as_ref() {
                if let Err(e) = write_ready_file(
                    path,
                    primary_for_ready.as_deref(),
                    &listen_for_ready,
                ) {
                    eprintln!(
                        "error: failed to write ready file {}: {e}",
                        path.display()
                    );
                    std::process::exit(exit::ExitCode::DaemonError.into_raw() as i32);
                }
            }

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

fn write_ready_file(
    path: &std::path::Path,
    primary: Option<&str>,
    listen: &str,
) -> std::io::Result<()> {
    use std::io::Write;

    let primary = primary.unwrap_or(listen);
    let payload = serde_json::json!({
        "primary_address": primary,
        "listen": listen,
        "cert_url": format!("http://{primary}/cert"),
        "pid": std::process::id(),
    });
    let body = serde_json::to_vec_pretty(&payload).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("tmp");
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(&body)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)?;
    Ok(())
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

async fn sessions_command(command: SessionsCommand) -> Result<(), exit::CliError> {
    match command {
        SessionsCommand::List {
            server,
            host,
            method,
            status,
            path,
            json,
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
            let mode = if json {
                output::OutputMode::Json
            } else {
                output::OutputMode::Human
            };
            println!("{}", output::render_sessions(&sessions, mode)?);
            Ok(())
        }
        SessionsCommand::Show { id, server, json } => {
            let path = format!("/__easy_charles_api/sessions/{id}");
            let session: Session = fetch_json(&server, &path).await?;
            let mode = if json {
                output::OutputMode::Json
            } else {
                output::OutputMode::Human
            };
            println!("{}", output::render_session_detail(&session, mode)?);
            Ok(())
        }
        SessionsCommand::Clear { server, json } => {
            let raw = client::delete_text(&server, "/__easy_charles_api/sessions").await?;
            let value: serde_json::Value = serde_json::from_str(&raw)
                .map_err(|e| client::ClientError::Other(e.into()))?;
            if json {
                let pretty = serde_json::to_string_pretty(&value)
                    .map_err(|e| client::ClientError::Other(e.into()))?;
                println!("{pretty}");
            } else {
                let n = value.get("cleared").and_then(|v| v.as_u64()).unwrap_or(0);
                println!("cleared {n} sessions");
            }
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
                fs::create_dir_all(parent)
                    .map_err(|e| client::ClientError::Other(e.into()))?;
            }
            fs::write(&out, body).map_err(|e| client::ClientError::Other(e.into()))?;
            println!("exported sessions to {}", out.display());
            Ok(())
        }
    }
}

async fn check_command(server: String, json: bool) -> Result<(), exit::CliError> {
    let body = client::fetch_text(&server, "/check").await?;
    if json {
        println!("{body}");
    } else {
        println!("ok ({server})");
    }
    Ok(())
}

async fn status_command(server: String, json: bool) -> Result<(), exit::CliError> {
    let body = client::fetch_text(&server, "/__easy_charles_api/status").await?;
    let value: serde_json::Value = serde_json::from_str(&body)
        .map_err(|e| client::ClientError::Other(e.into()))?;
    let mode = if json { output::OutputMode::Json } else { output::OutputMode::Human };
    println!("{}", output::render_status(&value, mode)?);
    Ok(())
}

async fn devices_command(command: cli::DevicesCommand) -> Result<(), exit::CliError> {
    match command {
        cli::DevicesCommand::List { server, json } => {
            let body = client::fetch_text(&server, "/__easy_charles_api/devices").await?;
            let value: serde_json::Value = serde_json::from_str(&body)
                .map_err(|e| client::ClientError::Other(e.into()))?;
            let mode = if json {
                output::OutputMode::Json
            } else {
                output::OutputMode::Human
            };
            println!("{}", output::render_devices(&value, mode)?);
            Ok(())
        }
    }
}
