//! Server-Sent Events stream that pushes session/device updates to the
//! WebUI in real time. One client = one persistent HTTP/1.1 response
//! whose body is a long-lived `text/event-stream`.
//!
//! Wire format (RFC eventsource-style):
//!
//! ```text
//! event: snapshot
//! data: {"sessions":[...],"devices":[...]}
//!
//! event: session-created
//! data: {"id":"...", ... }
//!
//! : heartbeat               <- comment line, keeps connection open
//! ```
//!
//! Slow subscribers that fall behind the broadcast capacity get a
//! single `event: lagged` frame and the stream continues — the
//! browser's `EventSource` will recover state on the next snapshot
//! after re-connect; here we just make sure the per-frame error
//! doesn't kill the response.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use easy_charles_core::storage::SessionStore;
use http::header::{CACHE_CONTROL, CONTENT_TYPE};
use http::{Response, StatusCode};
use hyper::body::Frame;
use serde_json::json;
use tokio_stream::wrappers::{BroadcastStream, IntervalStream};
use tokio_stream::StreamExt;

use crate::clients::ClientRecord;
use crate::events::ProxyEvent;
use crate::runtime::ProxyRuntime;
use crate::util::bracket_ipv6_for_wire;
use crate::ProxyBody;

const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);

pub(super) fn handle<S>(runtime: &Arc<ProxyRuntime<S>>) -> Response<ProxyBody>
where
    S: SessionStore + 'static,
{
    // Subscribe BEFORE building the snapshot so events that fire while
    // we're serializing are queued in the broadcast buffer and arrive
    // after the snapshot frame — never lost. See `EventBus::subscribe`.
    let receiver = runtime.event_subscriber();
    let snapshot_payload = build_snapshot(runtime);
    let snapshot_bytes = encode_event("snapshot", &snapshot_payload);

    let event_stream =
        BroadcastStream::new(receiver).map(|item| -> std::io::Result<Frame<Bytes>> {
            match item {
                Ok(event) => Ok(Frame::data(encode_proxy_event(&event))),
                Err(_lagged) => Ok(Frame::data(encode_event(
                    "lagged",
                    &json!({
                        "reason": "broadcast capacity overrun; client should refresh"
                    })
                    .to_string(),
                ))),
            }
        });

    let heartbeat_stream = IntervalStream::new({
        let mut interval = tokio::time::interval(HEARTBEAT_INTERVAL);
        // If the stream falls behind (slow client, blocked task), slip the
        // next tick rather than rapid-firing to catch up — a keepalive
        // doesn't need bursts.
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        interval
    })
    // Skip the immediate first tick of `tokio::time::interval` so the
    // snapshot frame stays first on the wire.
    .skip(1)
    .map(|_| -> std::io::Result<Frame<Bytes>> {
        Ok(Frame::data(Bytes::from_static(b": heartbeat\n\n")))
    });

    let snapshot_stream =
        tokio_stream::iter([Ok::<_, std::io::Error>(Frame::data(snapshot_bytes))]);

    let body_stream = snapshot_stream.chain(event_stream.merge(heartbeat_stream));
    let body = crate::proxy_body::stream(body_stream);

    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header("X-Accel-Buffering", "no")
        .body(body)
        .unwrap_or_else(|err| super::error_response(err.into()))
}

fn build_snapshot<S>(runtime: &Arc<ProxyRuntime<S>>) -> String
where
    S: SessionStore + 'static,
{
    let sessions = runtime.list_sessions();
    let devices: Vec<_> = runtime
        .current_devices()
        .iter()
        .map(device_record_to_wire_json)
        .collect();
    serde_json::to_string(&json!({
        "sessions": sessions,
        "devices": devices,
    }))
    .unwrap_or_else(|_| "{\"sessions\":[],\"devices\":[]}".to_string())
}

fn encode_proxy_event(event: &ProxyEvent) -> Bytes {
    let (name, payload) = match event {
        ProxyEvent::SessionCreated(summary) => (
            "session-created",
            serde_json::to_string(summary).unwrap_or_else(|_| "{}".into()),
        ),
        ProxyEvent::SessionUpdated(summary) => (
            "session-updated",
            serde_json::to_string(summary).unwrap_or_else(|_| "{}".into()),
        ),
        ProxyEvent::SessionsCleared => ("sessions-cleared", "{}".to_string()),
        ProxyEvent::ThrottleUpdated(config) => (
            "throttle-updated",
            serde_json::to_string(config).unwrap_or_else(|_| "{}".into()),
        ),
        ProxyEvent::DeviceUpdated(record) => (
            "device-updated",
            serde_json::to_string(&device_record_to_wire_json(record))
                .unwrap_or_else(|_| "{}".into()),
        ),

        ProxyEvent::WsMessageReceived {
            session_id,
            message,
        } => {
            let payload = serde_json::to_string(&serde_json::json!({
                "session_id": session_id,
                "message": message,
            }))
            .unwrap_or_else(|_| "{}".into());
            ("ws-message", payload)
        },
        ProxyEvent::WsConnectionClosed { session_id } => {
            let payload = serde_json::to_string(&serde_json::json!({
                "session_id": session_id,
            }))
            .unwrap_or_else(|_| "{}".into());
            ("ws-connection-closed", payload)
        }
    };
    encode_event(name, &payload)
}

/// Build the on-the-wire JSON shape for a `ClientRecord`, applying the
/// same IPv6 bracketing as `web/api::devices` so SSE consumers and
/// REST consumers see identical device identity strings. Centralizing
/// the shape here avoids drift between the two transports.
fn device_record_to_wire_json(record: &ClientRecord) -> serde_json::Value {
    json!({
        "ip": bracket_ipv6_for_wire(&record.ip),
        "first_seen_unix": record.first_seen_unix,
        "last_seen_unix": record.last_seen_unix,
        "request_count": record.request_count,
        "cert_downloaded": record.cert_downloaded,
    })
}

/// SSE-encode a single named event. The payload may contain newlines —
/// SSE supports multi-line `data:` but our JSON never has bare LFs in
/// the fields we emit, so a single `data:` line is fine.
fn encode_event(name: &str, payload: &str) -> Bytes {
    let mut out = String::with_capacity(payload.len() + name.len() + 16);
    out.push_str("event: ");
    out.push_str(name);
    out.push('\n');
    out.push_str("data: ");
    out.push_str(payload);
    out.push_str("\n\n");
    Bytes::from(out)
}
