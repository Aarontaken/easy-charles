//! Process-internal event bus for pushing real-time updates to WebUI
//! SSE subscribers. Pure proxy-crate concern: core / CLI never see it.

use easy_charles_core::model::SessionSummary;
use easy_charles_core::model::WsMessage;
use easy_charles_core::throttle::ThrottleConfig;
use serde::Serialize;
use tokio::sync::broadcast;

use crate::clients::ClientRecord;

/// Events broadcast from the proxy runtime to any number of UI
/// subscribers. Variants are kept small and `Clone` so a subscriber
/// can fan them straight out to a network socket without locking the
/// runtime back.
///
/// `Serialize` is derived because the SSE handler in `web/events.rs`
/// (Task 6) encodes each event as JSON before pushing it to the wire.
// `SessionSummary` is ~272 bytes (mostly Strings) which makes
// `SessionCreated` much larger than the other variants. Boxing it would
// add an allocation per published event; the volume here is one per
// captured request, so the wasted padding in the broadcast buffer is
// negligible compared to the indirection cost. Keep variants inline.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Serialize)]
// `tag = "type"` and the `Serialize` derive are kept primarily as a
// safety net for `Debug` use and any future code path that wants to
// serialize a `ProxyEvent` whole. The actual SSE wire format is built
// by `encode_proxy_event` in `web/events.rs`, which only serializes
// each variant's inner payload — so changing this serde shape will
// NOT change what the WebUI sees over the wire.
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum ProxyEvent {
    /// A new request arrived and was inserted into the store as pending
    /// (status_code / duration_ms are None until the round-trip finishes).
    SessionCreated(SessionSummary),
    /// An existing session was updated in-place (status_code, duration_ms,
    /// error, and response fields filled in after the upstream replied).
    SessionUpdated(SessionSummary),
    /// The store was cleared (DELETE /sessions). Subscribers should
    /// drop their local list.
    SessionsCleared,
    /// A device's onboarding state changed (new request, cert trusted,
    /// etc.). The full record is included so subscribers can patch
    /// without a follow-up snapshot fetch.
    DeviceUpdated(ClientRecord),
    ThrottleUpdated(ThrottleConfig),

    /// A new WebSocket frame was captured on an active connection.
    WsMessageReceived {
        session_id: String,
        message: WsMessage,
    },
    /// A WebSocket connection has closed; no more messages will arrive
    /// for this session.
    WsConnectionClosed {
        session_id: String,
    },
}

/// Multi-producer, multi-consumer broadcast bus. Lossy by design:
/// slow subscribers see `RecvError::Lagged` and reconnect via SSE
/// retry, which is exactly what we want for real-time UI updates.
#[derive(Clone)]
pub struct EventBus {
    sender: broadcast::Sender<ProxyEvent>,
}

impl EventBus {
    /// Build a new bus. `capacity` is the size of the underlying
    /// broadcast ring buffer; subscribers that fall more than
    /// `capacity` events behind see
    /// [`broadcast::error::RecvError::Lagged`] on their next
    /// `recv()` and must reconnect (the SSE client retries on close).
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity);
        Self { sender }
    }

    /// Subscribe to future events. Per `tokio::sync::broadcast`
    /// semantics, the returned receiver only sees events published
    /// **after** this call — anything sent before is missed. Task 6's
    /// SSE handler relies on this by subscribing first and then
    /// emitting an initial snapshot frame, so it never drops events
    /// that arrive during the snapshot build.
    pub fn subscribe(&self) -> broadcast::Receiver<ProxyEvent> {
        self.sender.subscribe()
    }

    /// Send an event to every current subscriber. Returns the number
    /// of subscribers that received it (0 is fine — events with no
    /// listeners are simply dropped).
    pub fn publish(&self, event: ProxyEvent) -> usize {
        self.sender.send(event).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use easy_charles_core::model::SessionSummary;

    fn mk_summary(id: &str) -> SessionSummary {
        SessionSummary {
            id: id.to_string(),
            started_at: "2026-05-02T00:00:00Z".into(),
            method: "GET".into(),
            scheme: "http".into(),
            host: "h".into(),
            port: 80,
            path: "/".into(),
            status_code: Some(200),
            duration_ms: Some(1),
            error: None,
            client_addr: "127.0.0.1:1".into(),
            response_content_type: None,
            response_body_size: Some(0),
            mock_rule_id: None,
            mock_rule_name: None,
        }
    }

    #[tokio::test]
    async fn two_subscribers_receive_the_same_session_created_event() {
        let bus = EventBus::new(16);
        let mut a = bus.subscribe();
        let mut b = bus.subscribe();

        bus.publish(ProxyEvent::SessionCreated(mk_summary("abc")));

        let ea = a.recv().await.expect("a got event");
        let eb = b.recv().await.expect("b got event");
        match (ea, eb) {
            (ProxyEvent::SessionCreated(sa), ProxyEvent::SessionCreated(sb)) => {
                assert_eq!(sa.id, "abc");
                assert_eq!(sb.id, "abc");
            }
            other => panic!("wrong event variants: {other:?}"),
        }
    }

    #[tokio::test]
    async fn session_updated_event_is_received_by_subscriber() {
        let bus = EventBus::new(16);
        let mut rx = bus.subscribe();

        bus.publish(ProxyEvent::SessionUpdated(mk_summary("upd")));

        match rx.recv().await.expect("got event") {
            ProxyEvent::SessionUpdated(s) => assert_eq!(s.id, "upd"),
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[tokio::test]
    async fn publish_with_no_subscribers_does_not_panic() {
        let bus = EventBus::new(4);
        assert_eq!(bus.publish(ProxyEvent::SessionsCleared), 0);
    }
}
