mod cli;
mod client;
mod exit;
mod output;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use clap::Parser;
use easy_charles_core::config::{ClientMatcher, ProxyConfig, UpstreamProxyConfig};
use easy_charles_core::model::{Session, SessionSummary};
use easy_charles_core::storage::MemorySessionStore;
use easy_charles_proxy::addr::{
    detected_lan_endpoints, phone_proxy_addresses, pick_primary_address,
};
use easy_charles_proxy::ProxyRuntime;
use rustls::crypto::ring;

use crate::cli::{CertCommand, Cli, Command, ExportFormat, SessionsCommand};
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
            let _ = error.print();
            let code = match error.kind() {
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => 0,
                _ => exit::ExitCode::Usage.into_raw(),
            };
            return std::process::ExitCode::from(code);
        }
    };
    let run_args = match cli.command {
        None => cli.run,
        Some(Command::Run { run }) => run,
        Some(other) => {
            let result: Result<(), exit::CliError> = match other {
                Command::Ls {
                    server,
                    host,
                    method,
                    status,
                    path,
                    json,
                } => sessions_list(server, host, method, status, path, json).await,
                Command::Show { id, server, json } => sessions_show(id, server, json).await,
                Command::Clear { server, json } => sessions_clear(server, json).await,
                Command::Dev { server, json } => devices_list(server, json).await,
                Command::Cert { out, command } => {
                    let Some(path) = CertCommand::resolve_out(out, command) else {
                        return std::process::ExitCode::from(exit::ExitCode::Usage.into_raw());
                    };
                    cert_export(path).map_err(Into::into)
                }
                Command::Export {
                    format,
                    out,
                    server,
                } => sessions_export(format, out, server).await,
                Command::Status { server, json } => status_command(server, json).await,
                Command::Check { server, json } => check_command(server, json).await,
                Command::Sessions { command } => legacy_sessions_command(command).await,
                Command::Devices { command } => legacy_devices_command(command).await,
                Command::Run { .. } => unreachable!(),
            };
            return match result {
                Ok(()) => std::process::ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: {error:#}");
                    std::process::ExitCode::from(error.exit_code().into_raw())
                }
            };
        }
    };

    let result = start_command(
        run_args.listen,
        run_args.upstream_proxy,
        run_args.allow_client,
        run_args.no_open,
        run_args.max_sessions,
        run_args.max_body_bytes,
        run_args.max_media_body_bytes,
        run_args.max_media_cache_bytes,
        run_args.mock_file,
        run_args.ready_file,
    )
    .await
    .map_err(Into::<exit::CliError>::into);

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
    max_sessions: usize,
    max_body_bytes: usize,
    max_media_body_bytes: usize,
    max_media_cache_bytes: usize,
    mock_file: Option<PathBuf>,
    ready_file: Option<PathBuf>,
) -> Result<()> {
    let upstream_proxy = upstream_proxy
        .map(|raw| UpstreamProxyConfig::parse(&raw).map_err(|error| anyhow!(error)))
        .transpose()?;

    let client_allowlist = allow_client
        .iter()
        .map(|raw| ClientMatcher::parse(raw).map_err(|error| anyhow!(error)))
        .collect::<Result<Vec<_>>>()?;

    let auto_lan =
        client_allowlist.is_empty() && !easy_charles_core::config::is_listen_loopback_only(&listen);
    let client_allowlist = if auto_lan {
        vec![ClientMatcher::Lan]
    } else {
        client_allowlist
    };

    let mocks = match mock_file.as_ref() {
        Some(path) => {
            let json = fs::read_to_string(path)
                .with_context(|| format!("failed to read mock file {}", path.display()))?;
            easy_charles_core::mock::MockConfig::from_json_str(&json)
                .map_err(|error| anyhow!(error))
                .with_context(|| format!("failed to load mock file {}", path.display()))?
        }
        None => easy_charles_core::mock::MockConfig::default(),
    };
    let enabled_mock_count = mocks.rules.iter().filter(|rule| rule.enabled).count();

    let config = ProxyConfig {
        listen_addr: listen.clone(),
        max_body_bytes,
        max_media_body_bytes,
        max_media_cache_bytes,
        max_sessions,
        upstream_proxy: upstream_proxy.clone(),
        client_allowlist: client_allowlist.clone(),
        mocks,
        ..ProxyConfig::default()
    };
    let configured_max_sessions = config.max_sessions;
    let configured_max_body_bytes = config.max_body_bytes;
    let configured_max_media_body_bytes = config.max_media_body_bytes;
    let configured_max_media_cache_bytes = config.max_media_cache_bytes;
    let store = Arc::new(MemorySessionStore::new(config.max_sessions));
    let runtime = ProxyRuntime::new(config, store)?;
    let suggested = runtime.suggested_bind_addresses();
    let phone_addrs = phone_proxy_addresses(&listen);
    let primary = pick_primary_address(&suggested);
    let loopback_only = runtime.is_loopback_only();
    let lan_hint = if loopback_only {
        detected_lan_endpoints(parse_listen_port(&listen))
    } else {
        Vec::new()
    };

    println!("ec · phone capture on {listen}");
    if let Some(upstream) = &upstream_proxy {
        println!("upstream proxy: {}", upstream.addr());
    }
    if let Some(path) = &mock_file {
        println!(
            "mock rules: {} enabled from {}",
            enabled_mock_count,
            path.display()
        );
    }
    println!(
        "capture memory: max sessions {}, body preview {}",
        configured_max_sessions,
        format_byte_size(configured_max_body_bytes)
    );
    println!(
        "media preview cache: {} per response, {} total",
        format_byte_size(configured_max_media_body_bytes),
        format_byte_size(configured_max_media_cache_bytes)
    );

    if loopback_only {
        println!();
        println!(
            "web UI (this Mac only) → http://127.0.0.1:{}/app",
            parse_listen_port(&listen)
        );
        if !lan_hint.is_empty() {
            println!();
            println!(
                "tip: phones cannot reach loopback. Restart with --listen 0.0.0.0:{} then use:",
                parse_listen_port(&listen)
            );
            for addr in &lan_hint {
                println!("  {addr}");
            }
        }
    } else {
        match phone_addrs.as_slice() {
            [] => {
                println!();
                println!("warning: no LAN address detected — check Wi-Fi/Ethernet");
            }
            [single] => {
                println!();
                println!("phone Wi-Fi proxy → {single}");
                if let Some(p) = &primary {
                    println!("web UI (QR + traffic) → http://{p}/app");
                }
            }
            many => {
                println!();
                println!("phone Wi-Fi proxy (pick one on your LAN):");
                for addr in many {
                    println!("  {addr}");
                }
                if let Some(p) = &primary {
                    println!("web UI (QR + traffic) → http://{p}/app");
                }
            }
        }
    }

    let primary_for_browser = if loopback_only {
        suggested.first().cloned()
    } else {
        primary.clone()
    };
    let primary_for_ready = primary_for_browser.clone();
    let listen_for_ready = listen.clone();
    runtime
        .run_with_ready(move |_local_addr| {
            if let Some(path) = ready_file.as_ref() {
                if let Err(e) =
                    write_ready_file(path, primary_for_ready.as_deref(), &listen_for_ready)
                {
                    eprintln!("error: failed to write ready file {}: {e}", path.display());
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
                Ok(_) => println!("opening {url} (--no-open to skip)"),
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

fn parse_listen_port(listen: &str) -> u16 {
    if let Some(rest) = listen.strip_prefix('[') {
        return rest
            .rsplit_once("]:")
            .and_then(|(_, port)| port.parse().ok())
            .unwrap_or(8888);
    }
    listen
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse().ok())
        .unwrap_or(8888)
}

pub(crate) fn parse_byte_size(raw: &str) -> Result<usize, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("value must not be empty".to_string());
    }
    let (digits, multiplier) = match trimmed.as_bytes().last().copied() {
        Some(b'k' | b'K') => (&trimmed[..trimmed.len() - 1], 1024usize),
        Some(b'm' | b'M') => (&trimmed[..trimmed.len() - 1], 1024usize * 1024),
        Some(b'g' | b'G') => (&trimmed[..trimmed.len() - 1], 1024usize * 1024 * 1024),
        _ => (trimmed, 1usize),
    };
    let value = digits
        .trim()
        .parse::<usize>()
        .map_err(|_| format!("'{raw}' is not a byte size"))?;
    value
        .checked_mul(multiplier)
        .ok_or_else(|| format!("'{raw}' is too large"))
}

fn format_byte_size(bytes: usize) -> String {
    const GIB: usize = 1024 * 1024 * 1024;
    const MIB: usize = 1024 * 1024;
    const KIB: usize = 1024;
    if bytes % GIB == 0 && bytes >= GIB {
        format!("{}g", bytes / GIB)
    } else if bytes % MIB == 0 && bytes >= MIB {
        format!("{}m", bytes / MIB)
    } else if bytes % KIB == 0 && bytes >= KIB {
        format!("{}k", bytes / KIB)
    } else {
        format!("{bytes}b")
    }
}

fn cert_export(out: PathBuf) -> Result<()> {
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

async fn sessions_list(
    server: String,
    host: Option<String>,
    method: Option<String>,
    status: Option<u16>,
    path: Option<String>,
    json: bool,
) -> Result<(), exit::CliError> {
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

async fn sessions_show(id: String, server: String, json: bool) -> Result<(), exit::CliError> {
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

async fn sessions_clear(server: String, json: bool) -> Result<(), exit::CliError> {
    let raw = client::delete_text(&server, "/__easy_charles_api/sessions").await?;
    let value: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| client::ClientError::Other(e.into()))?;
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

async fn sessions_export(
    format: ExportFormat,
    out: PathBuf,
    server: String,
) -> Result<(), exit::CliError> {
    let body = fetch_text(
        &server,
        &format!("/__easy_charles_api/export?format={}", format.as_str()),
    )
    .await?;
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| client::ClientError::Other(e.into()))?;
    }
    fs::write(&out, body).map_err(|e| client::ClientError::Other(e.into()))?;
    println!("exported sessions to {}", out.display());
    Ok(())
}

async fn legacy_sessions_command(command: SessionsCommand) -> Result<(), exit::CliError> {
    match command {
        SessionsCommand::List {
            server,
            host,
            method,
            status,
            path,
            json,
        } => sessions_list(server, host, method, status, path, json).await,
        SessionsCommand::Show { id, server, json } => sessions_show(id, server, json).await,
        SessionsCommand::Clear { server, json } => sessions_clear(server, json).await,
        SessionsCommand::Export {
            format,
            out,
            server,
        } => sessions_export(format, out, server).await,
    }
}

async fn devices_list(server: String, json: bool) -> Result<(), exit::CliError> {
    let body = client::fetch_text(&server, "/__easy_charles_api/devices").await?;
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| client::ClientError::Other(e.into()))?;
    let mode = if json {
        output::OutputMode::Json
    } else {
        output::OutputMode::Human
    };
    println!("{}", output::render_devices(&value, mode)?);
    Ok(())
}

async fn legacy_devices_command(command: cli::DevicesCommand) -> Result<(), exit::CliError> {
    match command {
        cli::DevicesCommand::List { server, json } => devices_list(server, json).await,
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
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| client::ClientError::Other(e.into()))?;
    let mode = if json {
        output::OutputMode::Json
    } else {
        output::OutputMode::Human
    };
    println!("{}", output::render_status(&value, mode)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{format_byte_size, parse_byte_size};

    #[test]
    fn parses_byte_size_suffixes() {
        assert_eq!(parse_byte_size("512").unwrap(), 512);
        assert_eq!(parse_byte_size("256k").unwrap(), 256 * 1024);
        assert_eq!(parse_byte_size("2M").unwrap(), 2 * 1024 * 1024);
        assert_eq!(parse_byte_size("1g").unwrap(), 1024 * 1024 * 1024);
        assert!(parse_byte_size("").is_err());
        assert!(parse_byte_size("abc").is_err());
    }

    #[test]
    fn formats_byte_size_compactly() {
        assert_eq!(format_byte_size(512), "512b");
        assert_eq!(format_byte_size(256 * 1024), "256k");
        assert_eq!(format_byte_size(2 * 1024 * 1024), "2m");
    }
}
