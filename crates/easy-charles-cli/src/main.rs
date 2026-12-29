mod cli;
mod client;
mod exit;
mod output;

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use clap::Parser;
use easy_charles_core::config::{ClientMatcher, ProxyConfig, UpstreamProxyConfig};
use easy_charles_core::mock::{MockConfig, MockRule};
use easy_charles_core::model::{Session, SessionSummary};
use easy_charles_core::storage::MemorySessionStore;
use easy_charles_core::throttle::ThrottleConfig;
use easy_charles_proxy::addr::{
    detected_lan_endpoints, phone_proxy_addresses, pick_primary_address,
};
use easy_charles_proxy::ProxyRuntime;
use http_body_util::BodyExt;
use hyper::Method;
use rustls::crypto::ring;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

use crate::cli::{
    BodyDirection, CertCommand, Cli, Command, ExportFormat, MockCommand, OutputArgs, RunArgs,
    ServerArgs, SessionFilterArgs, SessionsCommand, ThrottleCommand, ThrottlePreset, WsCommand,
    WsExportFormat,
};
use crate::client::{fetch_json, fetch_text, request_json, url_encode};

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
                    filter,
                    output,
                } => sessions_list(server, filter, output).await,
                Command::Show { id, server, output } => sessions_show(id, server, output).await,
                Command::Body {
                    id,
                    dir,
                    out,
                    server,
                } => session_body(id, dir, out, server).await,
                Command::Clear {
                    keep,
                    server,
                    output,
                } => sessions_clear(server, keep, output).await,
                Command::Dev { server, output } => devices_list(server, output).await,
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
                Command::Status { server, output } => status_command(server, output).await,
                Command::Check { server, output } => check_command(server, output).await,
                Command::Watch {
                    event,
                    filter,
                    no_reconnect,
                    jsonl,
                    server,
                } => watch_command(server, event, filter, no_reconnect, jsonl).await,
                Command::Mock { command } => mock_command(command).await,
                Command::Throttle { command } => throttle_command(command).await,
                Command::Ws { command } => ws_command(command).await,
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

    let result = start_command(run_args)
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

async fn start_command(args: RunArgs) -> Result<()> {
    let RunArgs {
        listen,
        upstream_proxy,
        allow_client,
        no_open,
        max_sessions,
        max_body_bytes,
        max_media_body_bytes,
        max_media_cache_bytes,
        mock_file,
        ready_file,
        data_dir,
    } = args;
    let data_dir = resolve_data_dir(data_dir);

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

    let data_dir_display = data_dir.clone();
    let config = ProxyConfig {
        listen_addr: listen.clone(),
        max_body_bytes,
        max_media_body_bytes,
        max_media_cache_bytes,
        max_sessions,
        data_dir,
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
    println!("data dir: {}", data_dir_display.display());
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

/// Resolve the persistent data directory, migrating a legacy
/// working-directory-local `./.easy-charles` when no explicit location was
/// requested. Before the directory was made working-directory independent,
/// every checkout could own its own CA; seeding the stable directory on the
/// first start after upgrading keeps the phone's installed CA working.
fn resolve_data_dir(explicit: Option<PathBuf>) -> PathBuf {
    let env_data_dir = easy_charles_core::config::data_dir_from_env();
    let was_explicit = explicit.is_some() || env_data_dir.is_some();
    let data_dir = explicit
        .or(env_data_dir)
        .or_else(easy_charles_core::config::platform_data_dir)
        .unwrap_or_else(|| PathBuf::from(easy_charles_core::config::LEGACY_DATA_DIR));
    if !was_explicit {
        let legacy = PathBuf::from(easy_charles_core::config::LEGACY_DATA_DIR);
        match migrate_legacy_data_dir(&legacy, &data_dir) {
            Ok(true) => println!(
                "migrated legacy data from {} to {} (CA and mock rules; the old directory was left in place)",
                legacy.display(),
                data_dir.display()
            ),
            Ok(false) => {}
            Err(error) => eprintln!(
                "warning: failed to migrate legacy data from {} to {}: {error:#}",
                legacy.display(),
                data_dir.display()
            ),
        }
    }
    data_dir
}

/// Copy the legacy working-directory data directory (`.easy-charles`) into the
/// stable per-user data directory on the first default-path start after
/// upgrading. Returns `true` when something was copied.
fn migrate_legacy_data_dir(legacy: &Path, target: &Path) -> Result<bool> {
    if legacy == target || !legacy.is_dir() {
        return Ok(false);
    }

    const CA_FILES: [&str; 2] = ["easy-charles-ca.pem", "easy-charles-ca-key.pem"];
    const MOCK_FILE: &str = "mock-rules.json";
    let mut migrated = false;

    let legacy_has_ca = CA_FILES.iter().all(|name| legacy.join(name).is_file());
    let target_has_ca = CA_FILES.iter().all(|name| target.join(name).is_file());
    if legacy_has_ca && !target_has_ca {
        fs::create_dir_all(target)
            .with_context(|| format!("failed to create data dir {}", target.display()))?;
        for name in CA_FILES {
            fs::copy(legacy.join(name), target.join(name)).with_context(|| {
                format!(
                    "failed to copy {} to {}",
                    legacy.join(name).display(),
                    target.display()
                )
            })?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                target.join("easy-charles-ca-key.pem"),
                fs::Permissions::from_mode(0o600),
            )?;
        }
        migrated = true;
    }

    let legacy_mocks = legacy.join(MOCK_FILE);
    let target_mocks = target.join(MOCK_FILE);
    if legacy_mocks.is_file() && !target_mocks.exists() {
        fs::create_dir_all(target)
            .with_context(|| format!("failed to create data dir {}", target.display()))?;
        fs::copy(&legacy_mocks, &target_mocks).with_context(|| {
            format!(
                "failed to copy {} to {}",
                legacy_mocks.display(),
                target_mocks.display()
            )
        })?;
        migrated = true;
    }

    Ok(migrated)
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
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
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
    if bytes.is_multiple_of(GIB) && bytes >= GIB {
        format!("{}g", bytes / GIB)
    } else if bytes.is_multiple_of(MIB) && bytes >= MIB {
        format!("{}m", bytes / MIB)
    } else if bytes.is_multiple_of(KIB) && bytes >= KIB {
        format!("{}k", bytes / KIB)
    } else {
        format!("{bytes}b")
    }
}

fn cert_export(out: PathBuf) -> Result<()> {
    let config = ProxyConfig {
        data_dir: resolve_data_dir(None),
        ..ProxyConfig::default()
    };
    let store = Arc::new(MemorySessionStore::new(config.max_sessions));
    let runtime = ProxyRuntime::new(config, store)?;
    if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(&out, runtime.cert_pem())?;
    println!("certificate exported to {}", out.display());
    Ok(())
}

async fn sessions_list(
    server: ServerArgs,
    filter: SessionFilterArgs,
    output: OutputArgs,
) -> Result<(), exit::CliError> {
    let url = sessions_url(&filter);
    let sessions: Vec<SessionSummary> = fetch_json(&server.server, &url).await?;
    let mode = if output.json {
        output::OutputMode::Json
    } else {
        output::OutputMode::Human
    };
    println!("{}", output::render_sessions(&sessions, mode)?);
    Ok(())
}

fn sessions_url(filter: &SessionFilterArgs) -> String {
    let mut params: Vec<(&str, String)> = Vec::new();
    if let Some(host) = &filter.host {
        params.push(("host", host.clone()));
    }
    if let Some(method) = &filter.method {
        params.push(("method", method.clone()));
    }
    if let Some(status) = filter.status {
        params.push(("status", status.to_string()));
    }
    if let Some(status_class) = filter.status_class {
        params.push(("status_class", status_class.to_string()));
    }
    if let Some(path) = &filter.path {
        params.push(("path", path.clone()));
    }
    for device in &filter.device {
        params.push(("device", device.clone()));
    }
    for mime in &filter.mime {
        params.push(("mime", mime.clone()));
    }
    if let Some(duration) = filter.min_duration_ms {
        params.push(("min_duration_ms", duration.to_string()));
    }
    if let Some(size) = filter.min_size {
        params.push(("min_size", size.to_string()));
    }
    if let Some(since) = &filter.since {
        params.push(("since", since.clone()));
    }
    if let Some(until) = &filter.until {
        params.push(("until", until.clone()));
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
    url
}

async fn sessions_show(
    id: String,
    server: ServerArgs,
    output: OutputArgs,
) -> Result<(), exit::CliError> {
    let path = format!("/__easy_charles_api/sessions/{id}");
    let session: Session = fetch_json(&server.server, &path).await?;
    let mode = if output.json {
        output::OutputMode::Json
    } else {
        output::OutputMode::Human
    };
    println!("{}", output::render_session_detail(&session, mode)?);
    Ok(())
}

async fn session_body(
    id: String,
    dir: BodyDirection,
    out: PathBuf,
    server: ServerArgs,
) -> Result<(), exit::CliError> {
    let path = format!(
        "/__easy_charles_api/sessions/{id}/body?dir={}",
        dir.as_str()
    );
    let response = client::request_stream(&server.server, Method::GET, &path, None, None).await?;
    if out.as_os_str() == "-" {
        let mut stdout = std::io::stdout();
        write_response_body(response.into_body(), &mut stdout).await?;
        return Ok(());
    }

    let parent = out
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| client::ClientError::Other(error.into()))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| client::ClientError::Other(error.into()))?;
    write_response_body(response.into_body(), temporary.as_file_mut()).await?;
    temporary
        .as_file_mut()
        .sync_all()
        .map_err(|error| client::ClientError::Other(error.into()))?;
    temporary
        .persist(&out)
        .map_err(|error| client::ClientError::Other(error.error.into()))?;
    println!("saved {} body to {}", dir.as_str(), out.display());
    Ok(())
}

async fn write_response_body<W: std::io::Write>(
    mut body: hyper::body::Incoming,
    writer: &mut W,
) -> Result<(), exit::CliError> {
    while let Some(frame) = body.frame().await {
        let frame =
            frame.map_err(|error| client::ClientError::Other(anyhow!(error.to_string())))?;
        if let Ok(data) = frame.into_data() {
            writer.write_all(&data)?;
        }
    }
    writer.flush()?;
    Ok(())
}

#[derive(serde::Serialize)]
struct ClearSessionsBody {
    keep_ids: Vec<String>,
}

async fn sessions_clear(
    server: ServerArgs,
    keep: Vec<String>,
    output: OutputArgs,
) -> Result<(), exit::CliError> {
    let keep_was_requested = !keep.is_empty();
    let value: serde_json::Value = request_json(
        &server.server,
        Method::DELETE,
        "/__easy_charles_api/sessions",
        Some(&ClearSessionsBody { keep_ids: keep }),
    )
    .await?;
    if output.json {
        print_json(&value)?;
    } else {
        let cleared = value.get("cleared").and_then(|v| v.as_u64()).unwrap_or(0);
        if keep_was_requested {
            let kept = value.get("kept").and_then(|v| v.as_u64()).unwrap_or(0);
            println!("cleared {cleared} sessions; kept {kept}");
        } else {
            println!("cleared {cleared} sessions");
        }
    }
    Ok(())
}

async fn sessions_export(
    format: ExportFormat,
    out: PathBuf,
    server: ServerArgs,
) -> Result<(), exit::CliError> {
    let body = fetch_text(
        &server.server,
        &format!("/__easy_charles_api/export?format={}", format.as_str()),
    )
    .await?;
    if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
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
            filter,
            output,
        } => sessions_list(server, filter, output).await,
        SessionsCommand::Show { id, server, output } => sessions_show(id, server, output).await,
        SessionsCommand::Clear {
            keep,
            server,
            output,
        } => sessions_clear(server, keep, output).await,
        SessionsCommand::Export {
            format,
            out,
            server,
        } => sessions_export(format, out, server).await,
    }
}

async fn devices_list(server: ServerArgs, output: OutputArgs) -> Result<(), exit::CliError> {
    let body = client::fetch_text(&server.server, "/__easy_charles_api/devices").await?;
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| client::ClientError::Other(e.into()))?;
    let mode = if output.json {
        output::OutputMode::Json
    } else {
        output::OutputMode::Human
    };
    println!("{}", output::render_devices(&value, mode)?);
    Ok(())
}

async fn legacy_devices_command(command: cli::DevicesCommand) -> Result<(), exit::CliError> {
    match command {
        cli::DevicesCommand::List { server, output } => devices_list(server, output).await,
    }
}

async fn check_command(server: ServerArgs, output: OutputArgs) -> Result<(), exit::CliError> {
    let body = client::fetch_text(&server.server, "/check").await?;
    if output.json {
        println!("{body}");
    } else {
        println!("ok ({})", server.server);
    }
    Ok(())
}

async fn status_command(server: ServerArgs, output: OutputArgs) -> Result<(), exit::CliError> {
    let body = client::fetch_text(&server.server, "/__easy_charles_api/status").await?;
    let value: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| client::ClientError::Other(e.into()))?;
    let mode = if output.json {
        output::OutputMode::Json
    } else {
        output::OutputMode::Human
    };
    println!("{}", output::render_status(&value, mode)?);
    Ok(())
}

#[derive(Debug, serde::Deserialize, serde::Serialize)]
struct MockListPayload {
    rules: Vec<MockRule>,
    active_count: usize,
}

async fn mock_command(command: MockCommand) -> Result<(), exit::CliError> {
    match command {
        MockCommand::Ls { server, output } => {
            let payload = fetch_mock_rules(&server.server).await?;
            render_mock_list(&payload, output.json)?;
        }
        MockCommand::Show { id, server, output } => {
            let payload = fetch_mock_rules(&server.server).await?;
            let rule = payload
                .rules
                .into_iter()
                .find(|rule| rule.id == id)
                .ok_or_else(|| client::ClientError::NotFound {
                    path: format!("/__easy_charles_api/mocks/{id}"),
                })?;
            render_mock_rule(&rule, output.json)?;
        }
        MockCommand::Create {
            file,
            server,
            output,
        } => {
            let rule: MockRule = read_json_file(&file)?;
            let created: MockRule = request_json(
                &server.server,
                Method::POST,
                "/__easy_charles_api/mocks",
                Some(&rule),
            )
            .await?;
            render_mock_rule(&created, output.json)?;
        }
        MockCommand::Update {
            id,
            file,
            server,
            output,
        } => {
            let rule: MockRule = read_json_file(&file)?;
            let updated: MockRule = request_json(
                &server.server,
                Method::PUT,
                &format!("/__easy_charles_api/mocks/{}", url_encode(&id)),
                Some(&rule),
            )
            .await?;
            render_mock_rule(&updated, output.json)?;
        }
        MockCommand::Delete { id, server, output } => {
            let value: serde_json::Value = request_json::<(), _>(
                &server.server,
                Method::DELETE,
                &format!("/__easy_charles_api/mocks/{}", url_encode(&id)),
                None,
            )
            .await?;
            if output.json {
                print_json(&value)?;
            } else {
                println!("deleted mock rule {id}");
            }
        }
        MockCommand::Enable { id, server, output } => {
            set_mock_enabled(&server.server, &id, true, output.json).await?;
        }
        MockCommand::Disable { id, server, output } => {
            set_mock_enabled(&server.server, &id, false, output.json).await?;
        }
        MockCommand::Reorder {
            ids,
            server,
            output,
        } => {
            let value: serde_json::Value = request_json(
                &server.server,
                Method::POST,
                "/__easy_charles_api/mocks/reorder",
                Some(&serde_json::json!({ "ids": ids })),
            )
            .await?;
            if output.json {
                print_json(&value)?;
            } else {
                println!("reordered mock rules");
            }
        }
        MockCommand::Export { out, server } => {
            let payload = fetch_mock_rules(&server.server).await?;
            write_json_file(
                &out,
                &MockConfig {
                    rules: payload.rules,
                },
            )?;
            println!("exported mock rules to {}", out.display());
        }
        MockCommand::Apply {
            file,
            server,
            output,
        } => {
            let config: MockConfig = read_json_file(&file)?;
            config
                .validate()
                .map_err(|error| client::ClientError::Other(anyhow!(error)))?;
            let payload: MockListPayload = request_json(
                &server.server,
                Method::PUT,
                "/__easy_charles_api/mocks",
                Some(&config),
            )
            .await?;
            render_mock_list(&payload, output.json)?;
        }
    }
    Ok(())
}

async fn fetch_mock_rules(server: &str) -> Result<MockListPayload, exit::CliError> {
    Ok(fetch_json(server, "/__easy_charles_api/mocks").await?)
}

async fn set_mock_enabled(
    server: &str,
    id: &str,
    enabled: bool,
    json: bool,
) -> Result<(), exit::CliError> {
    let payload = fetch_mock_rules(server).await?;
    let mut rule = payload
        .rules
        .into_iter()
        .find(|rule| rule.id == id)
        .ok_or_else(|| client::ClientError::NotFound {
            path: format!("/__easy_charles_api/mocks/{id}"),
        })?;
    rule.enabled = enabled;
    let updated: MockRule = request_json(
        server,
        Method::PUT,
        &format!("/__easy_charles_api/mocks/{}", url_encode(id)),
        Some(&rule),
    )
    .await?;
    render_mock_rule(&updated, json)
}

fn render_mock_list(payload: &MockListPayload, json: bool) -> Result<(), exit::CliError> {
    if json {
        print_json(payload)?;
    } else if payload.rules.is_empty() {
        println!("no mock rules configured");
    } else {
        for (index, rule) in payload.rules.iter().enumerate() {
            println!(
                "{:>3}. {}  {}  {}",
                index + 1,
                if rule.enabled { "on " } else { "off" },
                rule.id,
                rule.name
            );
        }
        println!(
            "{} enabled / {} total",
            payload.active_count,
            payload.rules.len()
        );
    }
    Ok(())
}

fn render_mock_rule(rule: &MockRule, json: bool) -> Result<(), exit::CliError> {
    if json {
        print_json(rule)?;
    } else {
        println!("{} ({})", rule.name, rule.id);
        println!("  enabled: {}", rule.enabled);
        println!("  match:   {}", serde_json::to_string(&rule.request)?);
        println!("  status:  {}", rule.response.status);
    }
    Ok(())
}

async fn throttle_command(command: ThrottleCommand) -> Result<(), exit::CliError> {
    match command {
        ThrottleCommand::Show { server, output } => {
            let config = fetch_throttle(&server.server).await?;
            render_throttle(&config, output.json)?;
        }
        ThrottleCommand::Off { server, output } => {
            update_throttle(&server.server, ThrottleConfig::off(), output.json).await?;
        }
        ThrottleCommand::Preset {
            preset,
            server,
            output,
        } => {
            let name = match preset {
                ThrottlePreset::TwoG => "2G (EDGE)",
                ThrottlePreset::ThreeG => "3G (HSPA)",
                ThrottlePreset::FourG => "4G (LTE)",
                ThrottlePreset::SlowWifi => "Slow WiFi",
            };
            let config = ThrottleConfig::preset(name).expect("known CLI preset");
            update_throttle(&server.server, config, output.json).await?;
        }
        ThrottleCommand::Set {
            download,
            upload,
            latency_ms,
            server,
            output,
        } => {
            if download.is_none() && upload.is_none() && latency_ms.is_none() {
                return Err(client::ClientError::Other(anyhow!(
                    "throttle set requires --download, --upload, or --latency-ms"
                ))
                .into());
            }
            let mut config = fetch_throttle(&server.server).await?;
            if let Some(download) = download {
                config.download_bps = (download > 0).then_some(download as u64);
            }
            if let Some(upload) = upload {
                config.upload_bps = (upload > 0).then_some(upload as u64);
            }
            if let Some(latency_ms) = latency_ms {
                config.latency_ms = (latency_ms > 0).then_some(latency_ms);
            }
            config.enabled = true;
            config.preset_name = "Custom".to_string();
            update_throttle(&server.server, config, output.json).await?;
        }
    }
    Ok(())
}

async fn fetch_throttle(server: &str) -> Result<ThrottleConfig, exit::CliError> {
    Ok(fetch_json(server, "/__easy_charles_api/throttle").await?)
}

async fn update_throttle(
    server: &str,
    config: ThrottleConfig,
    json: bool,
) -> Result<(), exit::CliError> {
    let _: serde_json::Value = request_json(
        server,
        Method::PUT,
        "/__easy_charles_api/throttle",
        Some(&config),
    )
    .await?;
    render_throttle(&config, json)
}

fn render_throttle(config: &ThrottleConfig, json: bool) -> Result<(), exit::CliError> {
    if json {
        print_json(config)?;
    } else if !config.enabled {
        println!("throttle: off");
    } else {
        println!("throttle: {}", config.preset_name);
        println!(
            "  download: {}",
            config
                .download_bps
                .map(|value| format_byte_size(value as usize))
                .unwrap_or_else(|| "unlimited".to_string())
        );
        println!(
            "  upload:   {}",
            config
                .upload_bps
                .map(|value| format_byte_size(value as usize))
                .unwrap_or_else(|| "unlimited".to_string())
        );
        println!(
            "  latency:  {}",
            config
                .latency_ms
                .map(|value| format!("{value}ms"))
                .unwrap_or_else(|| "none".to_string())
        );
    }
    Ok(())
}

async fn ws_command(command: WsCommand) -> Result<(), exit::CliError> {
    match command {
        WsCommand::Ls { server, output } => {
            let sessions: Vec<SessionSummary> =
                fetch_json(&server.server, "/__easy_charles_api/sessions").await?;
            let sessions: Vec<_> = sessions
                .into_iter()
                .filter(|session| matches!(session.scheme.as_str(), "ws" | "wss"))
                .collect();
            let mode = if output.json {
                output::OutputMode::Json
            } else {
                output::OutputMode::Human
            };
            println!("{}", output::render_sessions(&sessions, mode)?);
        }
        WsCommand::Show { id, server, output } => {
            let session = fetch_ws_session(&server.server, &id).await?;
            render_ws_session(&session, output.json)?;
        }
        WsCommand::Watch {
            id,
            no_reconnect,
            jsonl,
            server,
        } => {
            watch_events(
                server,
                vec!["ws-message".to_string(), "ws-connection-closed".to_string()],
                SessionFilterArgs::default(),
                no_reconnect,
                jsonl,
                id,
            )
            .await?;
        }
        WsCommand::Export {
            id,
            out,
            format,
            server,
        } => {
            let session = fetch_ws_session(&server.server, &id).await?;
            let messages = session.ws_messages.unwrap_or_default();
            if let Some(parent) = out.parent().filter(|parent| !parent.as_os_str().is_empty()) {
                fs::create_dir_all(parent)
                    .map_err(|error| client::ClientError::Other(error.into()))?;
            }
            let body = match format {
                WsExportFormat::Json => serde_json::to_string_pretty(&messages)?,
                WsExportFormat::Jsonl => messages
                    .iter()
                    .map(serde_json::to_string)
                    .collect::<std::result::Result<Vec<_>, _>>()?
                    .join("\n"),
            };
            fs::write(&out, body).map_err(|error| client::ClientError::Other(error.into()))?;
            println!("exported WebSocket messages to {}", out.display());
        }
    }
    Ok(())
}

async fn fetch_ws_session(server: &str, id: &str) -> Result<Session, exit::CliError> {
    let path = format!("/__easy_charles_api/sessions/{id}");
    let session: Session = fetch_json(server, &path).await?;
    if session.ws_messages.is_none() && !matches!(session.scheme.as_str(), "ws" | "wss") {
        return Err(client::ClientError::NotFound {
            path: format!("websocket session {id}"),
        }
        .into());
    }
    Ok(session)
}

fn render_ws_session(session: &Session, json: bool) -> Result<(), exit::CliError> {
    if json {
        print_json(session)?;
        return Ok(());
    }
    println!(
        "{} {}://{}:{}{}",
        session.id, session.scheme, session.host, session.port, session.path
    );
    let messages = session.ws_messages.as_deref().unwrap_or_default();
    println!("{} messages", messages.len());
    for message in messages {
        println!(
            "  #{:<5} {} {:?} {:?} {} bytes  {}",
            message.id,
            message.timestamp,
            message.direction,
            message.opcode,
            message.payload_size,
            message.payload_preview.summary
        );
    }
    Ok(())
}

async fn watch_command(
    server: ServerArgs,
    events: Vec<String>,
    filter: SessionFilterArgs,
    no_reconnect: bool,
    jsonl: bool,
) -> Result<(), exit::CliError> {
    watch_events(server, events, filter, no_reconnect, jsonl, None).await
}

async fn watch_events(
    server: ServerArgs,
    events: Vec<String>,
    filter: SessionFilterArgs,
    no_reconnect: bool,
    jsonl: bool,
    ws_session_id: Option<String>,
) -> Result<(), exit::CliError> {
    loop {
        let response = match client::request_stream(
            &server.server,
            Method::GET,
            "/__easy_charles_api/events",
            None,
            None,
        )
        .await
        {
            Ok(response) => response,
            Err(client::ClientError::Unreachable { .. }) if !no_reconnect => {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        let mut body = response.into_body();
        let mut buffer = Vec::<u8>::new();
        let mut stream_error = None;
        let mut lagged = false;
        loop {
            let frame = tokio::select! {
                _ = tokio::signal::ctrl_c() => return Ok(()),
                frame = body.frame() => frame,
            };
            let Some(frame) = frame else { break };
            match frame {
                Ok(frame) => {
                    if let Ok(data) = frame.into_data() {
                        buffer.extend_from_slice(&data);
                        while let Some(end) = find_sse_boundary(&buffer) {
                            let block = buffer.drain(..end + 2).collect::<Vec<_>>();
                            if let Some(event) = parse_sse_event(&block[..end]) {
                                if should_emit_event(
                                    &event,
                                    &events,
                                    &filter,
                                    ws_session_id.as_deref(),
                                ) {
                                    print_sse_event(&event, jsonl)?;
                                }
                                if event.name == "lagged" {
                                    lagged = true;
                                    break;
                                }
                            }
                        }
                        if lagged {
                            break;
                        }
                    }
                }
                Err(error) => {
                    stream_error = Some(error.to_string());
                    break;
                }
            }
        }
        if no_reconnect {
            if let Some(error) = stream_error {
                return Err(client::ClientError::Other(anyhow!(error)).into());
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[derive(Debug)]
struct SseEvent {
    name: String,
    data: String,
}

fn find_sse_boundary(buffer: &[u8]) -> Option<usize> {
    buffer.windows(2).position(|window| window == b"\n\n")
}

fn parse_sse_event(block: &[u8]) -> Option<SseEvent> {
    let text = String::from_utf8_lossy(block);
    let mut name = "message".to_string();
    let mut data = Vec::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("event:") {
            name = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push(value.trim_start().to_string());
        }
    }
    if data.is_empty() {
        None
    } else {
        Some(SseEvent {
            name,
            data: data.join("\n"),
        })
    }
}

fn should_emit_event(
    event: &SseEvent,
    names: &[String],
    filter: &SessionFilterArgs,
    ws_session_id: Option<&str>,
) -> bool {
    if event.name == "lagged" {
        return true;
    }
    if !names.is_empty() && !names.iter().any(|name| name == &event.name) {
        return false;
    }
    let parsed = serde_json::from_str::<serde_json::Value>(&event.data).ok();
    if let Some(id) = ws_session_id {
        if parsed
            .as_ref()
            .and_then(|value| value.get("session_id"))
            .and_then(|value| value.as_str())
            != Some(id)
        {
            return false;
        }
    }
    if filter_is_empty(filter) {
        return true;
    }
    if matches!(event.name.as_str(), "session-created" | "session-updated") {
        return serde_json::from_str::<SessionSummary>(&event.data)
            .map(|summary| summary_matches(&summary, filter))
            .unwrap_or(false);
    }
    event.name != "snapshot"
}

fn filter_is_empty(filter: &SessionFilterArgs) -> bool {
    filter.host.is_none()
        && filter.method.is_none()
        && filter.status.is_none()
        && filter.status_class.is_none()
        && filter.path.is_none()
        && filter.device.is_empty()
        && filter.mime.is_empty()
        && filter.min_duration_ms.is_none()
        && filter.min_size.is_none()
        && filter.since.is_none()
        && filter.until.is_none()
}

fn summary_matches(summary: &SessionSummary, filter: &SessionFilterArgs) -> bool {
    if filter
        .host
        .as_ref()
        .is_some_and(|host| !summary.host.to_lowercase().contains(&host.to_lowercase()))
    {
        return false;
    }
    if filter
        .method
        .as_ref()
        .is_some_and(|method| !summary.method.eq_ignore_ascii_case(method))
    {
        return false;
    }
    if filter
        .status
        .is_some_and(|status| summary.status_code != Some(status))
    {
        return false;
    }
    if filter
        .status_class
        .is_some_and(|class| summary.status_code.map(|code| code / 100) != Some(class as u16))
    {
        return false;
    }
    if filter
        .path
        .as_ref()
        .is_some_and(|path| !summary.path.to_lowercase().contains(&path.to_lowercase()))
    {
        return false;
    }
    let client_ip = summary
        .client_addr
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or(summary.client_addr.as_str());
    if !filter.device.is_empty() && !filter.device.iter().any(|device| device == client_ip) {
        return false;
    }
    if !filter.mime.is_empty()
        && !summary.response_content_type.as_ref().is_some_and(|mime| {
            filter
                .mime
                .iter()
                .any(|prefix| mime.starts_with(prefix.as_str()))
        })
    {
        return false;
    }
    if filter
        .min_duration_ms
        .is_some_and(|minimum| summary.duration_ms.unwrap_or(0) < minimum)
    {
        return false;
    }
    if filter
        .min_size
        .is_some_and(|minimum| summary.response_body_size.unwrap_or(0) < minimum as u64)
    {
        return false;
    }
    if filter.since.is_some() || filter.until.is_some() {
        let Ok(started_at) = OffsetDateTime::parse(&summary.started_at, &Rfc3339) else {
            return false;
        };
        if filter.since.as_ref().is_some_and(|since| {
            OffsetDateTime::parse(since, &Rfc3339)
                .map(|since| started_at < since)
                .unwrap_or(true)
        }) {
            return false;
        }
        if filter.until.as_ref().is_some_and(|until| {
            OffsetDateTime::parse(until, &Rfc3339)
                .map(|until| started_at > until)
                .unwrap_or(true)
        }) {
            return false;
        }
    }
    true
}

fn print_sse_event(event: &SseEvent, jsonl: bool) -> Result<(), exit::CliError> {
    if jsonl {
        let data = serde_json::from_str::<serde_json::Value>(&event.data)
            .unwrap_or_else(|_| serde_json::Value::String(event.data.clone()));
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "event": event.name,
                "data": data,
            }))?
        );
    } else {
        println!("{}\t{}", event.name, event.data);
    }
    std::io::stdout().flush()?;
    Ok(())
}

fn read_json_file<T: serde::de::DeserializeOwned>(
    path: &std::path::Path,
) -> Result<T, exit::CliError> {
    let body =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    Ok(serde_json::from_str(&body)
        .with_context(|| format!("invalid JSON in {}", path.display()))?)
}

fn write_json_file<T: serde::Serialize + ?Sized>(
    path: &std::path::Path,
    value: &T,
) -> Result<(), exit::CliError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}

fn print_json<T: serde::Serialize + ?Sized>(value: &T) -> Result<(), exit::CliError> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use easy_charles_core::model::SessionSummary;

    use super::{
        format_byte_size, parse_byte_size, parse_sse_event, sessions_url, summary_matches,
    };
    use crate::cli::SessionFilterArgs;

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

    #[test]
    fn advanced_session_filters_are_encoded_for_the_api() {
        let filter = SessionFilterArgs {
            host: Some("api example".into()),
            status_class: Some(5),
            device: vec!["10.0.0.1".into(), "10.0.0.2".into()],
            mime: vec!["application/json".into()],
            min_duration_ms: Some(500),
            min_size: Some(1024),
            since: Some("2026-07-27T10:00:00+08:00".into()),
            ..SessionFilterArgs::default()
        };
        let url = sessions_url(&filter);
        assert!(url.contains("host=api%20example"), "{url}");
        assert!(url.contains("status_class=5"), "{url}");
        assert!(url.contains("device=10.0.0.1&device=10.0.0.2"), "{url}");
        assert!(url.contains("mime=application%2Fjson"), "{url}");
        assert!(url.contains("min_duration_ms=500"), "{url}");
        assert!(url.contains("min_size=1024"), "{url}");
    }

    #[test]
    fn sse_parser_ignores_comments_and_collects_data_lines() {
        let event = parse_sse_event(b": heartbeat\nevent: sample\ndata: {\"a\":1}\ndata: tail")
            .expect("event");
        assert_eq!(event.name, "sample");
        assert_eq!(event.data, "{\"a\":1}\ntail");
        assert!(parse_sse_event(b": heartbeat").is_none());
    }

    #[test]
    fn watch_filter_matches_session_summaries() {
        let summary = SessionSummary {
            id: "id".into(),
            started_at: "2026-07-27T10:30:00+08:00".into(),
            method: "GET".into(),
            scheme: "https".into(),
            host: "api.example.com".into(),
            port: 443,
            path: "/v1/users".into(),
            status_code: Some(503),
            duration_ms: Some(800),
            error: None,
            client_addr: "10.0.0.1:1234".into(),
            response_content_type: Some("application/json".into()),
            response_body_size: Some(4096),
            mock_rule_id: None,
            mock_rule_name: None,
        };
        let filter = SessionFilterArgs {
            host: Some("example".into()),
            status_class: Some(5),
            device: vec!["10.0.0.1".into()],
            mime: vec!["application/".into()],
            min_duration_ms: Some(500),
            min_size: Some(1024),
            ..SessionFilterArgs::default()
        };
        assert!(summary_matches(&summary, &filter));
    }

    #[test]
    fn lagged_event_bypasses_filters_so_watch_can_recover() {
        let event = super::SseEvent {
            name: "lagged".into(),
            data: r#"{"reason":"overrun"}"#.into(),
        };
        assert!(super::should_emit_event(
            &event,
            &["ws-message".into()],
            &SessionFilterArgs::default(),
            Some("session-id"),
        ));
    }

    #[test]
    fn legacy_data_dir_migrates_ca_and_mock_rules_once() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join(".easy-charles");
        let target = temp.path().join("stable");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("easy-charles-ca.pem"), "legacy-ca").unwrap();
        std::fs::write(legacy.join("easy-charles-ca-key.pem"), "legacy-key").unwrap();
        std::fs::write(legacy.join("mock-rules.json"), "legacy-rules").unwrap();

        assert!(super::migrate_legacy_data_dir(&legacy, &target).unwrap());
        assert_eq!(
            std::fs::read_to_string(target.join("easy-charles-ca.pem")).unwrap(),
            "legacy-ca"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("easy-charles-ca-key.pem")).unwrap(),
            "legacy-key"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("mock-rules.json")).unwrap(),
            "legacy-rules"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(target.join("easy-charles-ca-key.pem"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // A later start must not overwrite the stable directory's CA with the
        // old one, nor copy the mock file again.
        std::fs::write(target.join("easy-charles-ca.pem"), "current-ca").unwrap();
        assert!(!super::migrate_legacy_data_dir(&legacy, &target).unwrap());
        assert_eq!(
            std::fs::read_to_string(target.join("easy-charles-ca.pem")).unwrap(),
            "current-ca"
        );
    }

    #[test]
    fn legacy_data_dir_missing_is_a_noop() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join(".easy-charles");
        let target = temp.path().join("stable");
        assert!(!super::migrate_legacy_data_dir(&legacy, &target).unwrap());
        assert!(!target.exists());
    }
}
