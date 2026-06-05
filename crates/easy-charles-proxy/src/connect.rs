//! CONNECT tunnel handling for HTTPS interception.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Result};
use bytes::Bytes;
use easy_charles_core::storage::SessionStore;
use http::{Request, Response, StatusCode};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::upgrade;
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::time;

use crate::forward::forward_request;
use crate::runtime::ProxyRuntime;
use crate::web;
use crate::ProxyBody;

/// Browsers open speculative CONNECT tunnels they may never use; without
/// a cap on `acceptor.accept(..)` those tasks block forever holding the
/// upgraded TCP socket, leaking one FD per stale tunnel until we hit
/// EMFILE.
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum idle gap between requests on a kept-alive HTTPS tunnel (and the
/// time we wait for the very first request after the TLS handshake). When
/// it elapses hyper closes the connection, releasing the FD.
const TUNNEL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) async fn handle_connect<S>(
    request: Request<Incoming>,
    client_addr: SocketAddr,
    runtime: Arc<ProxyRuntime<S>>,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let authority = request
        .uri()
        .authority()
        .map(|value| value.as_str().to_string())
        .ok_or_else(|| anyhow!("CONNECT request missing authority"))?;
    let host = crate::util::parse_connect_host(&authority)?;

    if !runtime.is_forward_allowed(client_addr.ip()) {
        if runtime.note_denied_client(client_addr.ip()) {
            eprintln!(
                "rejected client {} (CONNECT {}) — not in --allow-client list",
                client_addr.ip(),
                authority
            );
        }
        return Ok(Response::builder().status(StatusCode::FORBIDDEN).body(
            crate::proxy_body::fixed(Bytes::from_static(
                b"easy-charles: this client IP is not in --allow-client",
            )),
        )?);
    }

    if let Some(outcome) = runtime.record_request_from(client_addr.ip()) {
        if outcome.is_new {
            eprintln!(
                "client connected: {} (CONNECT {authority})",
                outcome.record.ip
            );
        }
    }

    // Per RFC 7231 we have to accept the CONNECT before the client will
    // start the TLS handshake. The actual interception happens in a
    // background task once the connection is upgraded.
    tokio::spawn(async move {
        if let Err(error) =
            intercept_tls(request, client_addr, runtime, authority.clone(), host).await
        {
            eprintln!("tls intercept failed for {authority}: {error:#}");
        }
    });

    Ok(Response::builder()
        .status(StatusCode::OK)
        .body(crate::proxy_body::empty())?)
}

async fn intercept_tls<S>(
    request: Request<Incoming>,
    client_addr: SocketAddr,
    runtime: Arc<ProxyRuntime<S>>,
    authority: String,
    host: String,
) -> Result<()>
where
    S: SessionStore + 'static,
{
    let upgraded = upgrade::on(request).await?;
    let acceptor = runtime.cert_authority.build_acceptor(&host)?;
    let tls_stream = match time::timeout(
        TLS_HANDSHAKE_TIMEOUT,
        acceptor.accept(TokioIo::new(upgraded)),
    )
    .await
    {
        Ok(Ok(stream)) => {
            if let Some(outcome) = runtime.record_cert_trusted_by(client_addr.ip()) {
                eprintln!(
                    "cert trusted by {} (TLS handshake to {host} succeeded)",
                    outcome.record.ip
                );
            }
            stream
        }
        Ok(Err(error)) => return Err(error.into()),
        Err(_) => {
            // Speculative / stalled tunnel — drop the upgraded socket so its FD
            // gets reclaimed instead of accumulating until we hit EMFILE.
            return Err(anyhow!(
                "tls handshake from client did not complete within {:?}",
                TLS_HANDSHAKE_TIMEOUT
            ));
        }
    };

    let service = service_fn(move |request| {
        let runtime = runtime.clone();
        let authority = authority.clone();
        async move {
            // Detect WebSocket upgrade inside the TLS tunnel.
            if let Some(upgrade) = request
                .headers()
                .get(http::header::UPGRADE)
                .and_then(|v| v.to_str().ok())
            {
                if upgrade.eq_ignore_ascii_case("websocket") {
                    return Ok::<_, Infallible>(
                        crate::websocket::handle_websocket_upgrade(
                            &runtime,
                            request,
                            client_addr,
                            "wss",
                            Some(authority),
                        )
                        .await
                        .unwrap_or_else(web::error_response),
                    );
                }
            }
            Ok::<_, Infallible>(
                forward_request(
                    &runtime,
                    request,
                    client_addr,
                    "https".to_string(),
                    Some(authority),
                )
                .await
                .unwrap_or_else(web::error_response),
            )
        }
    });

    http1::Builder::new()
        .preserve_header_case(true)
        // Preserve lower-case extension headers for clients that perform
        // case-sensitive lookups despite HTTP header names being case-insensitive.
        // `header_read_timeout` requires an installed timer, otherwise
        // hyper panics the worker on the first request.
        .timer(TokioTimer::new())
        .header_read_timeout(TUNNEL_IDLE_TIMEOUT)
        .serve_connection(TokioIo::new(tls_stream), service)
        .with_upgrades()
        .await?;

    Ok(())
}
