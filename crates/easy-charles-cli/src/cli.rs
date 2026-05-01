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
        /// Atomically write a small JSON payload to this path once the proxy
        /// is bound and ready to serve traffic. Useful for agent automation:
        /// poll this file's existence to know when the daemon is ready.
        /// The file is written via a tmp+rename so partial reads are impossible.
        /// Schema: { "primary_address": "host:port", "listen": "host:port",
        ///           "cert_url": "http://host:port/cert", "pid": <u32> }
        #[arg(long, value_name = "PATH")]
        ready_file: Option<PathBuf>,
    },
    Cert {
        #[command(subcommand)]
        command: CertCommand,
    },
    Sessions {
        #[command(subcommand)]
        command: SessionsCommand,
    },
    Devices {
        #[command(subcommand)]
        command: DevicesCommand,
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
    Show {
        #[arg(long)]
        id: String,
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long, help = "Emit machine-readable JSON instead of a table")]
        json: bool,
    },
    Clear {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long, help = "Emit machine-readable JSON instead of a human message")]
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

#[derive(Debug, Subcommand)]
pub enum DevicesCommand {
    List {
        #[arg(long, default_value = "127.0.0.1:8888")]
        server: String,
        #[arg(long, help = "Emit machine-readable JSON instead of a table")]
        json: bool,
    },
}
