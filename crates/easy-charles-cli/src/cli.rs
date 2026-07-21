use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use easy_charles_core::config::DEFAULT_MAX_SESSIONS;

use crate::parse_byte_size;

/// Shared flags for starting the capture proxy.
#[derive(Debug, Args, Clone)]
pub struct RunArgs {
    #[arg(long, default_value = "0.0.0.0:8888")]
    pub listen: String,
    /// Forward outbound traffic through an upstream HTTP proxy
    /// (e.g. ClashX / Surge). Accepts host:port or http://host:port.
    #[arg(long, value_name = "HOST:PORT")]
    pub upstream_proxy: Option<String>,
    /// Only accept proxied traffic from clients matching these rules.
    /// Repeatable. Defaults to `lan` when listening on a LAN address.
    #[arg(long = "allow-client", value_name = "SPEC")]
    pub allow_client: Vec<String>,
    /// Do NOT open the WebUI in the default browser after startup.
    #[arg(long = "no-open", default_value_t = false)]
    pub no_open: bool,
    /// Maximum captured sessions kept in memory.
    #[arg(long = "max-sessions", default_value_t = DEFAULT_MAX_SESSIONS)]
    pub max_sessions: usize,
    /// Maximum request/response body preview bytes kept per direction.
    /// Accepts raw bytes or k/m/g suffixes, e.g. 256k, 1m.
    #[arg(
        long = "max-body-bytes",
        default_value = "1m",
        value_parser = parse_byte_size
    )]
    pub max_body_bytes: usize,
    /// Maximum complete media response cached per session for WebUI preview.
    #[arg(
        long = "max-media-body-bytes",
        default_value = "64m",
        value_parser = parse_byte_size
    )]
    pub max_media_body_bytes: usize,
    /// Maximum total disk space used by complete WebUI media previews.
    #[arg(
        long = "max-media-cache-bytes",
        default_value = "512m",
        value_parser = parse_byte_size
    )]
    pub max_media_cache_bytes: usize,
    /// Load static mock response rules from a JSON file. The first matching
    /// enabled rule wins; unmatched requests continue to the real upstream.
    #[arg(long = "mock-file", value_name = "PATH")]
    pub mock_file: Option<PathBuf>,
    /// Atomically write a JSON readiness payload to PATH once bound.
    #[arg(long, value_name = "PATH")]
    pub ready_file: Option<PathBuf>,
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
        #[arg(long, help = "Emit machine-readable JSON instead of a table")]
        json: bool,
    },
    /// Show one captured session
    Show {
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long, help = "Emit machine-readable JSON instead of a table")]
        json: bool,
    },
    /// Clear all captured sessions
    Clear {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long, help = "Emit machine-readable JSON instead of a human message")]
        json: bool,
    },
    /// List connected phones / devices
    #[command(name = "dev")]
    Dev {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long, help = "Emit machine-readable JSON instead of a table")]
        json: bool,
    },
    /// Export the local CA certificate (install on phone)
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
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
    },
    Status {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long, help = "Emit machine-readable JSON instead of a human summary")]
        json: bool,
    },
    Check {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(
            long,
            help = "Emit the raw JSON body from /check instead of a short ok message"
        )]
        json: bool,
    },
    /// Deprecated alias — use `ec ls` instead
    #[command(hide = true)]
    Sessions {
        #[command(subcommand)]
        command: SessionsCommand,
    },
    /// Deprecated alias — use `ec dev` instead
    #[command(hide = true)]
    Devices {
        #[command(subcommand)]
        command: DevicesCommand,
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
        #[arg(long)]
        json: bool,
    },
    Show {
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long)]
        json: bool,
    },
    Clear {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long)]
        json: bool,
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

#[derive(Debug, Subcommand)]
pub enum DevicesCommand {
    List {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long)]
        json: bool,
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

impl CertCommand {
    pub fn resolve_out(out: Option<PathBuf>, command: Option<CertCommand>) -> Option<PathBuf> {
        out.or(match command {
            Some(CertCommand::Export { out }) => Some(out),
            None => None,
        })
    }
}
