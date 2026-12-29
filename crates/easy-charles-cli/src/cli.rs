use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use easy_charles_core::config::DEFAULT_MAX_SESSIONS;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

use crate::parse_byte_size;

#[derive(Debug, Args, Clone)]
pub struct ServerArgs {
    #[arg(long, default_value = "127.0.0.1:8888")]
    pub server: String,
}

#[derive(Debug, Args, Clone, Copy)]
pub struct OutputArgs {
    #[arg(long, help = "Emit machine-readable JSON")]
    pub json: bool,
}

#[derive(Debug, Args, Clone, Default)]
pub struct SessionFilterArgs {
    #[arg(long, help = "Filter by host substring (case-insensitive)")]
    pub host: Option<String>,
    #[arg(long, help = "Filter by HTTP method, e.g. GET")]
    pub method: Option<String>,
    #[arg(long, help = "Filter by exact response status code")]
    pub status: Option<u16>,
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=5), help = "Filter by response status class, e.g. 5")]
    pub status_class: Option<u8>,
    #[arg(long, help = "Filter by request path substring")]
    pub path: Option<String>,
    #[arg(long, help = "Filter by client IP; repeatable")]
    pub device: Vec<String>,
    #[arg(long, help = "Filter by response MIME prefix; repeatable")]
    pub mime: Vec<String>,
    #[arg(long, help = "Minimum request duration in milliseconds")]
    pub min_duration_ms: Option<u128>,
    #[arg(long, value_parser = parse_byte_size, help = "Minimum response size, e.g. 10k")]
    pub min_size: Option<usize>,
    #[arg(long, value_parser = parse_rfc3339, help = "Only sessions at or after this RFC3339 timestamp")]
    pub since: Option<String>,
    #[arg(long, value_parser = parse_rfc3339, help = "Only sessions at or before this RFC3339 timestamp")]
    pub until: Option<String>,
}

fn parse_rfc3339(value: &str) -> Result<String, String> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map(|_| value.to_string())
        .map_err(|error| format!("invalid RFC3339 timestamp: {error}"))
}

/// Shared flags for starting the capture proxy.
#[derive(Debug, Args, Clone)]
pub struct RunArgs {
    #[arg(long, default_value = "0.0.0.0:8888")]
    pub listen: String,
    /// Forward outbound traffic through an upstream HTTP proxy.
    #[arg(long, value_name = "HOST:PORT")]
    pub upstream_proxy: Option<String>,
    /// Only accept proxied traffic from clients matching these rules.
    #[arg(long = "allow-client", value_name = "SPEC")]
    pub allow_client: Vec<String>,
    /// Do NOT open the WebUI in the default browser after startup.
    #[arg(long = "no-open", default_value_t = false)]
    pub no_open: bool,
    /// Maximum captured sessions kept in memory.
    #[arg(long = "max-sessions", default_value_t = DEFAULT_MAX_SESSIONS)]
    pub max_sessions: usize,
    /// Maximum request/response body preview bytes kept per direction.
    #[arg(long = "max-body-bytes", default_value = "1m", value_parser = parse_byte_size)]
    pub max_body_bytes: usize,
    /// Maximum complete media response cached per session for WebUI preview.
    #[arg(long = "max-media-body-bytes", default_value = "64m", value_parser = parse_byte_size)]
    pub max_media_body_bytes: usize,
    /// Maximum total disk space used by complete WebUI media previews.
    #[arg(long = "max-media-cache-bytes", default_value = "512m", value_parser = parse_byte_size)]
    pub max_media_cache_bytes: usize,
    /// Load static mock response rules from a JSON file.
    #[arg(long = "mock-file", value_name = "PATH")]
    pub mock_file: Option<PathBuf>,
    /// Atomically write a JSON readiness payload to PATH once bound.
    #[arg(long, value_name = "PATH")]
    pub ready_file: Option<PathBuf>,
    /// Directory for the CA, persisted mock rules and preview cache.
    /// Defaults to the per-user platform data directory (or $EASY_CHARLES_DATA_DIR).
    #[arg(long, value_name = "PATH")]
    pub data_dir: Option<PathBuf>,
}

#[derive(Debug, Parser)]
#[command(name = "ec", version, about = "Phone-first HTTP capture proxy")]
#[command(args_conflicts_with_subcommands = true)]
pub struct Cli {
    #[command(flatten)]
    pub run: RunArgs,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start proxy for phone capture (same as running `ec` with no args)
    #[command(visible_alias = "start")]
    Run {
        #[command(flatten)]
        run: RunArgs,
    },
    /// List captured HTTP sessions
    #[command(name = "ls", visible_aliases = ["list"])]
    Ls {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        filter: SessionFilterArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Show one captured session
    Show {
        #[arg(long)]
        id: String,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Download one captured request or response body
    Body {
        #[arg(long)]
        id: String,
        #[arg(long, value_enum)]
        dir: BodyDirection,
        #[arg(long, value_name = "PATH", help = "Output path, or '-' for stdout")]
        out: PathBuf,
        #[command(flatten)]
        server: ServerArgs,
    },
    /// Clear captured sessions
    Clear {
        #[arg(long, help = "Keep this session ID; repeatable")]
        keep: Vec<String>,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// List connected phones / devices
    #[command(name = "dev")]
    Dev {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Export the local CA certificate
    Cert {
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(subcommand)]
        command: Option<CertCommand>,
    },
    /// Export captured sessions to a file
    Export {
        #[arg(long, value_enum, default_value = "json")]
        format: ExportFormat,
        #[arg(long)]
        out: PathBuf,
        #[command(flatten)]
        server: ServerArgs,
    },
    /// Show daemon configuration and addresses
    Status {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Check whether the daemon is reachable
    Check {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Watch daemon events as they happen
    Watch {
        #[arg(long, help = "Only emit this event name; repeatable")]
        event: Vec<String>,
        #[command(flatten)]
        filter: SessionFilterArgs,
        #[arg(long, help = "Stop instead of reconnecting when the stream closes")]
        no_reconnect: bool,
        #[arg(long, help = "Emit one JSON object per line")]
        jsonl: bool,
        #[command(flatten)]
        server: ServerArgs,
    },
    /// Manage persisted mock response rules
    Mock {
        #[command(subcommand)]
        command: MockCommand,
    },
    /// Inspect or update bandwidth throttling
    Throttle {
        #[command(subcommand)]
        command: ThrottleCommand,
    },
    /// Inspect captured WebSocket connections and messages
    Ws {
        #[command(subcommand)]
        command: WsCommand,
    },
    /// Deprecated alias — use `ec ls`, `ec show`, `ec clear`, or `ec export`
    #[command(hide = true)]
    Sessions {
        #[command(subcommand)]
        command: SessionsCommand,
    },
    /// Deprecated alias — use `ec dev`
    #[command(hide = true)]
    Devices {
        #[command(subcommand)]
        command: DevicesCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum MockCommand {
    Ls {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Show {
        #[arg(long)]
        id: String,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Create {
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Update {
        #[arg(long)]
        id: String,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Delete {
        #[arg(long)]
        id: String,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Enable {
        #[arg(long)]
        id: String,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Disable {
        #[arg(long)]
        id: String,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Reorder {
        #[arg(required = true)]
        ids: Vec<String>,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Export {
        #[arg(long)]
        out: PathBuf,
        #[command(flatten)]
        server: ServerArgs,
    },
    Apply {
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
}

#[derive(Debug, Subcommand)]
pub enum ThrottleCommand {
    Show {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Off {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Preset {
        #[arg(value_enum)]
        preset: ThrottlePreset,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Set {
        #[arg(long, value_parser = parse_byte_size)]
        download: Option<usize>,
        #[arg(long, value_parser = parse_byte_size)]
        upload: Option<usize>,
        #[arg(long)]
        latency_ms: Option<u64>,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
}

#[derive(Debug, Subcommand)]
pub enum WsCommand {
    Ls {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Show {
        #[arg(long)]
        id: String,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Watch {
        #[arg(long)]
        id: Option<String>,
        #[arg(long, help = "Stop instead of reconnecting when the stream closes")]
        no_reconnect: bool,
        #[arg(long, help = "Emit one JSON object per line")]
        jsonl: bool,
        #[command(flatten)]
        server: ServerArgs,
    },
    Export {
        #[arg(long)]
        id: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long, value_enum, default_value = "json")]
        format: WsExportFormat,
        #[command(flatten)]
        server: ServerArgs,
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
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        filter: SessionFilterArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Show {
        #[arg(long)]
        id: String,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Clear {
        #[arg(long)]
        keep: Vec<String>,
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
    Export {
        #[arg(long, value_enum, default_value = "json")]
        format: ExportFormat,
        #[arg(long)]
        out: PathBuf,
        #[command(flatten)]
        server: ServerArgs,
    },
}

#[derive(Debug, Subcommand)]
pub enum DevicesCommand {
    List {
        #[command(flatten)]
        server: ServerArgs,
        #[command(flatten)]
        output: OutputArgs,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ExportFormat {
    Json,
    Har,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum BodyDirection {
    Req,
    Resp,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum WsExportFormat {
    Json,
    Jsonl,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum ThrottlePreset {
    #[value(name = "2g")]
    TwoG,
    #[value(name = "3g")]
    ThreeG,
    #[value(name = "4g")]
    FourG,
    #[value(name = "slow-wifi")]
    SlowWifi,
}

impl ExportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Har => "har",
        }
    }
}

impl BodyDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Req => "req",
            Self::Resp => "resp",
        }
    }
}

impl CertCommand {
    pub fn resolve_out(out: Option<PathBuf>, command: Option<CertCommand>) -> Option<PathBuf> {
        out.or_else(|| command.map(|CertCommand::Export { out }| out))
    }
}
