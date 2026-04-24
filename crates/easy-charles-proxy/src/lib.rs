//! Capture pipeline for the easy-charles HTTP/HTTPS debugging proxy.
//!
//! The crate is organised around a single [`ProxyRuntime`] type that owns
//! the upstream HTTP client, the generated CA, and the session store. The
//! runtime drives an accept loop that classifies every connection into one
//! of three lanes:
//!
//! - **local web surface** (`/setup`, `/app`, `/cert`, `/check`, JSON API)
//!   served from the [`web`] module.
//! - **CONNECT tunnels** that get terminated locally so we can MITM the
//!   inner TLS stream — see [`connect`].
//! - **plain HTTP requests** that get proxied straight through and recorded
//!   — see [`forward`].
//!
//! The remaining modules ([`util`], [`addr`], [`time`]) are pure helpers
//! that are unit tested in isolation.

mod addr;
mod cert;
mod clients;
mod connect;
mod fdlimit;
mod forward;
mod qr;
mod runtime;
mod time;
mod upstream;
mod util;
mod web;

use bytes::Bytes;
use http_body_util::Full;

pub use runtime::ProxyRuntime;

/// Body type used by every response the proxy emits.
pub type ProxyBody = Full<Bytes>;
