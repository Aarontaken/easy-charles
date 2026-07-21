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

mod websocket;
pub mod addr;
mod cert;
mod clients;
mod connect;
mod fdlimit;
mod forward;
mod media;
mod mocks;
mod qr;
mod runtime;
mod throttle;
mod time;
mod upstream;
mod util;
mod web;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;

pub use runtime::ProxyRuntime;

/// Body type used by every response the proxy emits.
///
/// Boxed so the same type can carry both fixed-size HTTP responses
/// (`/cert`, JSON list, HTML pages) and the streaming SSE body served
/// from `/__easy_charles_api/events`. Error type is `io::Error` because
/// streaming sources (broadcast → bytes) can fail at write time;
/// fixed bodies are infallible and use `proxy_body::fixed`.
pub type ProxyBody = BoxBody<Bytes, std::io::Error>;

pub mod events;
pub mod proxy_body {
    //! Helpers for building [`crate::ProxyBody`] values from either a
    //! fixed byte buffer or an async stream of frames.

    use std::convert::Infallible;
    use std::io;

    use bytes::Bytes;
    use http_body_util::{BodyExt, Full, StreamBody};
    use hyper::body::Frame;
    use tokio_stream::Stream;

    use crate::ProxyBody;

    /// Build a fixed-size [`ProxyBody`] from already-collected bytes.
    pub fn fixed(bytes: impl Into<Bytes>) -> ProxyBody {
        Full::new(bytes.into())
            .map_err(|never: Infallible| match never {})
            .boxed()
    }

    /// Empty 0-byte body. Equivalent to `fixed(Bytes::new())`.
    pub fn empty() -> ProxyBody {
        fixed(Bytes::new())
    }

    /// Wrap an async byte-frame stream into a [`ProxyBody`].
    ///
    /// The stream's error type must already be `io::Error`; SSE handlers map
    /// their `BroadcastStreamRecvError` to `io::Error::other` upstream.
    ///
    /// `S` must be `Send + Sync` because [`ProxyBody`] is
    /// `BoxBody<Bytes, io::Error>` (which is `Send + Sync`), and
    /// [`BodyExt::boxed`] requires the wrapped body to match that bound.
    /// Tokio's `BroadcastStream` and `IntervalStream` are both `Send + Sync`,
    /// so the SSE handler in `events` can pass them in directly.
    pub fn stream<S>(stream: S) -> ProxyBody
    where
        S: Stream<Item = io::Result<Frame<Bytes>>> + Send + Sync + 'static,
    {
        StreamBody::new(stream).boxed()
    }
}
