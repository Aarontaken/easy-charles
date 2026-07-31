//! Top-level proxy runtime: owns config, certificates, the upstream HTTP
//! client, and the session store. Drives the accept loop.

use std::collections::HashSet;
use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use easy_charles_core::config::{is_client_allowed, ProxyConfig};
use easy_charles_core::model::{Session, SessionFilter, SessionSummary, WsMessage};
use easy_charles_core::storage::SessionStore;
use http::Method;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::Request;
use hyper::Response;
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use std::sync::RwLock;
use tokio::net::{TcpListener, TcpStream};
use tokio::signal;
// std::sync::RwLock used instead of tokio one to avoid
// silent write failures on lock contention (try_write).

use easy_charles_core::throttle::ThrottleConfig;

use crate::addr::{
    detected_lan_endpoints, host_local_ips, is_loopback_listen, suggested_access_addresses,
};
use crate::cert::CertAuthority;
use crate::clients::{ClientRecord, ClientRegistry, RecordOutcome};
use crate::connect::handle_connect;
use crate::fdlimit;
use crate::media::MediaBodyStore;
use crate::mocks::MockRuleStore;
use crate::upstream::MaybeProxyConnector;
use crate::web;
use crate::ProxyBody;

/// Capacity of the per-runtime [`EventBus`] broadcast channel. Sized to
/// buffer ~10s of bursty traffic for a slow subscriber (browser GC pause,
/// background tab throttling); overflow triggers a `Lagged` event that
/// the SSE handler converts to an `event: lagged` frame so the client
/// can refetch and resync.
const EVENT_BUS_CAPACITY: usize = 256;

/// Shared, cheaply-cloneable proxy runtime.
///
/// Holds the upstream HTTPS-capable HTTP client, generated CA, session store,
/// and config. All `forward_request` / `intercept_tls` / web handlers operate
/// against this struct.
///
/// **Event ordering invariant:** every `ProxyEvent` published from a
/// method on this struct fires *after* the corresponding store / client
/// registry mutation has returned. Subscribers may therefore assume
/// the new state is observable (via `list_sessions`, `current_devices`,
/// etc.) before they see the event. This invariant is upheld in
/// `record_session`, `broadcast_sessions_cleared`, and the three
/// `record_*_by` device wrappers — preserve it when adding new
/// publish sites.
pub struct ProxyRuntime<S>
where
    S: SessionStore + 'static,
{
    pub(crate) config: ProxyConfig,
    pub(crate) store: Arc<S>,
    pub(crate) cert_authority: Arc<CertAuthority>,
    pub(crate) client: Client<hyper_rustls::HttpsConnector<MaybeProxyConnector>, ProxyBody>,
    /// Tracks client IPs we've already warned about being filtered out, so
    /// we log "rejected client X" once per address instead of spamming
    /// stdout when a Mac app keeps retrying.
    pub(crate) reported_denials: Arc<Mutex<HashSet<IpAddr>>>,
    pub(crate) clients: Arc<ClientRegistry>,
    pub(crate) events: crate::events::EventBus,
    pub(crate) throttle: Arc<RwLock<ThrottleConfig>>,
    pub(crate) media_bodies: MediaBodyStore,
    pub(crate) mocks: Arc<MockRuleStore>,
}

impl<S> Clone for ProxyRuntime<S>
where
    S: SessionStore + 'static,
{
    fn clone(&self) -> Self {
        Self {
            config: self.config.clone(),
            store: self.store.clone(),
            cert_authority: self.cert_authority.clone(),
            client: self.client.clone(),
            reported_denials: self.reported_denials.clone(),
            clients: self.clients.clone(),
            events: self.events.clone(),
            throttle: self.throttle.clone(),
            media_bodies: self.media_bodies.clone(),
            mocks: self.mocks.clone(),
        }
    }
}

impl<S> ProxyRuntime<S>
where
    S: SessionStore + 'static,
{
    pub fn new(config: ProxyConfig, store: Arc<S>) -> Result<Self> {
        let mocks = Arc::new(
            MockRuleStore::load(&config.data_dir, config.mocks.clone())
                .context("failed to initialize mock rule store")?,
        );
        let connector = MaybeProxyConnector::new(config.upstream_proxy.clone());
        let client = Client::builder(TokioExecutor::new()).build(
            HttpsConnectorBuilder::new()
                .with_webpki_roots()
                .https_or_http()
                .enable_http1()
                .wrap_connector(connector),
        );

        let cert_authority = Arc::new(CertAuthority::load_or_create(&config.data_dir)?);
        let media_bodies = MediaBodyStore::new(
            &config.data_dir,
            config.max_media_body_bytes,
            config.max_media_cache_bytes,
            config.max_sessions,
        )?;

        Ok(Self {
            config,
            store,
            cert_authority,
            client,
            reported_denials: Arc::new(Mutex::new(HashSet::new())),
            clients: Arc::new(ClientRegistry::with_local_ips(host_local_ips())),
            events: crate::events::EventBus::new(EVENT_BUS_CAPACITY),
            throttle: Arc::new(RwLock::new(ThrottleConfig::default())),
            media_bodies,
            mocks,
        })
    }

    /// True when forwarding a request from this client should proceed.
    /// Local web requests (UI, cert, API) bypass this check by being
    /// dispatched before any caller asks the runtime.
    pub(crate) fn is_forward_allowed(&self, client: IpAddr) -> bool {
        is_client_allowed(&self.config.client_allowlist, client)
    }

    /// Logs the first time we reject `client`. Returns true on first sight.
    pub(crate) fn note_denied_client(&self, client: IpAddr) -> bool {
        let mut set = match self.reported_denials.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        set.insert(client)
    }

    /// Record a proxied request from `ip`. Returns the resulting
    /// onboarding record, or `None` if `ip` is loopback (we ignore
    /// the local WebUI's own traffic).
    pub(crate) fn record_request_from(&self, ip: IpAddr) -> Option<RecordOutcome> {
        let outcome = self.clients.record_request(ip)?;
        self.events
            .publish(crate::events::ProxyEvent::DeviceUpdated(
                outcome.record.clone(),
            ));
        Some(outcome)
    }

    pub(crate) fn record_cert_downloaded_by(&self, ip: IpAddr) -> Option<RecordOutcome> {
        let outcome = self.clients.record_cert_download(ip)?;
        self.events
            .publish(crate::events::ProxyEvent::DeviceUpdated(
                outcome.record.clone(),
            ));
        Some(outcome)
    }

    /// Called from the CONNECT handler after a TLS handshake against a
    /// minted leaf cert succeeds — at that point we know the device
    /// trusts our CA, regardless of how the file got onto it.
    pub(crate) fn record_cert_trusted_by(&self, ip: IpAddr) -> Option<RecordOutcome> {
        let outcome = self.clients.record_cert_trusted(ip)?;
        self.events
            .publish(crate::events::ProxyEvent::DeviceUpdated(
                outcome.record.clone(),
            ));
        Some(outcome)
    }

    pub fn client_overview(&self) -> Vec<ClientRecord> {
        self.clients.snapshot()
    }

    pub fn throttle_config(&self) -> ThrottleConfig {
        self.throttle
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn update_throttle(&self, config: ThrottleConfig) {
        if let Ok(mut g) = self.throttle.write() {
            *g = config.clone();
        }
        self.events
            .publish(crate::events::ProxyEvent::ThrottleUpdated(config));
    }
    pub fn cert_pem(&self) -> &str {
        self.cert_authority.cert_pem()
    }

    pub fn cert_path(&self) -> PathBuf {
        self.cert_authority.cert_path(&self.config.data_dir)
    }

    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        self.store.list()
    }

    pub fn list_sessions_filtered(&self, filter: &SessionFilter) -> Vec<SessionSummary> {
        self.store.list_filtered(filter)
    }

    pub fn clear_sessions(&self) -> usize {
        let cleared = self.store.clear();
        self.media_bodies.clear();
        cleared
    }

    pub fn clear_sessions_except(&self, keep_ids: &HashSet<String>) -> usize {
        let cleared = self.store.clear_except(keep_ids);
        self.media_bodies.clear_except(keep_ids);
        cleared
    }

    /// Insert a new session (pending or complete) and broadcast
    /// `SessionCreated` so WebUI subscribers see it immediately.
    pub fn record_session(&self, session: Session) {
        let summary = session.summary();
        self.store.insert(session);
        self.events
            .publish(crate::events::ProxyEvent::SessionCreated(summary));
    }

    /// Update an existing session in-place and broadcast `SessionUpdated`
    /// so WebUI subscribers can patch the row without a full re-fetch.
    /// Uses the same `store.insert` path, which is already an upsert.
    pub fn update_session(&self, session: Session) {
        let summary = session.summary();
        self.store.insert(session);
        self.events
            .publish(crate::events::ProxyEvent::SessionUpdated(summary));
    }

    /// Persist the current WebSocket frame list without emitting another
    /// session lifecycle event. Frame subscribers receive `WsMessageReceived`.
    pub(crate) fn update_session_ws_messages(&self, id: &str, messages: &[WsMessage]) {
        if let Some(mut session) = self.store.get(id) {
            session.ws_messages = Some(messages.to_vec());
            self.store.insert(session);
        }
    }

    /// Notify SSE subscribers that the session store was cleared. Called
    /// from the DELETE /sessions HTTP handler.
    pub fn broadcast_sessions_cleared(&self) {
        self.events
            .publish(crate::events::ProxyEvent::SessionsCleared);
    }

    /// Subscribe to the runtime's broadcast bus. Used by the SSE handler
    /// to fan events out to a connected WebUI client.
    ///
    /// Per `EventBus::subscribe`, the returned receiver only observes
    /// events published *after* this call — the SSE handler relies on
    /// this by subscribing **before** building the initial `snapshot`
    /// frame, so no event is dropped during snapshot construction.
    pub fn event_subscriber(&self) -> tokio::sync::broadcast::Receiver<crate::events::ProxyEvent> {
        self.events.subscribe()
    }

    /// Snapshot of the current device list, used by the SSE handler's
    /// initial `snapshot` frame.
    pub fn current_devices(&self) -> Vec<ClientRecord> {
        self.clients.snapshot()
    }

    pub fn get_session(&self, id: &str) -> Option<Session> {
        self.store.get(id)
    }

    pub fn export_sessions_json(&self) -> Result<String> {
        easy_charles_core::export::export_json(&self.store.all())
    }

    pub fn export_sessions_har(&self) -> Result<String> {
        easy_charles_core::export::export_har(&self.store.all())
    }

    pub fn suggested_bind_addresses(&self) -> Vec<String> {
        suggested_access_addresses(&self.config.listen_addr)
    }

    /// LAN endpoints the proxy could be reached on if it were rebound to
    /// `0.0.0.0`. Returned even when the current listen is loopback —
    /// the caller decides whether to display them as a hint.
    pub fn detected_lan_endpoints(&self) -> Vec<String> {
        let port = self
            .config
            .listen_addr
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse::<u16>().ok())
            .unwrap_or(8888);
        detected_lan_endpoints(port)
    }

    pub fn is_loopback_only(&self) -> bool {
        is_loopback_listen(&self.config.listen_addr)
    }

    pub fn has_client_allowlist(&self) -> bool {
        !self.config.client_allowlist.is_empty()
    }

    pub fn mock_rule_count(&self) -> usize {
        self.mocks
            .snapshot()
            .rules
            .iter()
            .filter(|rule| rule.enabled)
            .count()
    }

    pub fn mock_rules(&self) -> easy_charles_core::mock::MockConfig {
        self.mocks.snapshot()
    }

    pub fn create_mock_rule(
        &self,
        rule: easy_charles_core::mock::MockRule,
    ) -> Result<easy_charles_core::mock::MockRule> {
        self.mocks.create(rule)
    }

    pub fn update_mock_rule(
        &self,
        id: &str,
        rule: easy_charles_core::mock::MockRule,
    ) -> Result<Option<easy_charles_core::mock::MockRule>> {
        self.mocks.update(id, rule)
    }

    pub fn delete_mock_rule(&self, id: &str) -> Result<bool> {
        self.mocks.delete(id)
    }

    pub fn reorder_mock_rules(
        &self,
        ids: &[String],
    ) -> Result<easy_charles_core::mock::MockConfig> {
        self.mocks.reorder(ids)
    }

    pub fn replace_mock_rules(
        &self,
        config: easy_charles_core::mock::MockConfig,
    ) -> Result<easy_charles_core::mock::MockConfig> {
        self.mocks.replace(config)
    }

    /// Lossy renderer for printing the allowlist back to the operator.
    pub fn client_allowlist_summary(&self) -> Vec<String> {
        self.config
            .client_allowlist
            .iter()
            .map(|rule| match rule {
                easy_charles_core::config::ClientMatcher::Single(addr) => addr.to_string(),
                easy_charles_core::config::ClientMatcher::CidrV4 { network, prefix } => {
                    format!("{network}/{prefix}")
                }
                easy_charles_core::config::ClientMatcher::Lan => "lan".to_string(),
                easy_charles_core::config::ClientMatcher::Loopback => "loopback".to_string(),
            })
            .collect()
    }

    pub async fn run(self) -> Result<()> {
        self.run_with_ready(|_| {}).await
    }

    /// Same as [`run`] but invokes `on_ready` exactly once after the
    /// listener has bound successfully. Used by the CLI to open the
    /// WebUI in the user's default browser at the right moment.
    pub async fn run_with_ready<F>(self, on_ready: F) -> Result<()>
    where
        F: FnOnce(SocketAddr) + Send + 'static,
    {
        match fdlimit::ensure_min_open_files() {
            Ok(limit) if limit > 0 => {
                eprintln!("file descriptor limit: {limit}");
                if limit < 1024 {
                    eprintln!(
                        "warning: fd limit is very low; a busy browser will likely \
                         exhaust it. Try `ulimit -n 8192` before starting the proxy."
                    );
                }
            }
            Ok(_) => {}
            Err(error) => {
                eprintln!("warning: could not raise RLIMIT_NOFILE: {error}");
            }
        }

        let listener = TcpListener::bind(&self.config.listen_addr)
            .await
            .with_context(|| format!("failed to bind {}", self.config.listen_addr))?;
        let local_addr = listener.local_addr()?;
        on_ready(local_addr);
        let runtime = Arc::new(self);

        loop {
            tokio::select! {
                accept_result = listener.accept() => {
                    match accept_result {
                        Ok((stream, client_addr)) => {
                            let runtime = runtime.clone();
                            tokio::spawn(async move {
                                if let Err(error) =
                                    serve_connection(stream, client_addr, runtime, local_addr).await
                                {
                                    eprintln!("connection error from {client_addr}: {error:#}");
                                }
                            });
                        }
                        Err(error) => {
                            // Treat any accept failure as transient: the most common
                            // case is EMFILE (too many open files) when a browser
                            // floods us with parallel CONNECT tunnels. Log, back off
                            // briefly, and keep serving — never let a single accept
                            // error kill the whole daemon.
                            eprintln!("accept error: {error}");
                            if is_fatal_accept_error(&error) {
                                return Err(error.into());
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
                _ = signal::ctrl_c() => {
                    break;
                }
            }
        }

        Ok(())
    }
}

fn is_fatal_accept_error(error: &io::Error) -> bool {
    // Configuration / programmer errors that won't ever recover on their own.
    matches!(
        error.kind(),
        io::ErrorKind::InvalidInput | io::ErrorKind::PermissionDenied
    )
}

async fn serve_connection<S>(
    stream: TcpStream,
    client_addr: SocketAddr,
    runtime: Arc<ProxyRuntime<S>>,
    local_addr: SocketAddr,
) -> Result<()>
where
    S: SessionStore + 'static,
{
    let service = service_fn(move |request| {
        let runtime = runtime.clone();
        async move {
            Ok::<_, Infallible>(
                handle_request(request, client_addr, runtime, local_addr)
                    .await
                    .unwrap_or_else(web::error_response),
            )
        }
    });

    http1::Builder::new()
        .preserve_header_case(true)
        // Do not force Title-Case on response headers. Some Android SDKs
        // incorrectly read OSS extension headers with case-sensitive keys
        // (for example `x-oss-hash-crc64ecma` for multipart upload CRC).
        // Reclaim FDs from clients that open a TCP connection but never
        // send a request (browser preconnect, port scanners, hung peers).
        // `header_read_timeout` requires an installed timer; hyper panics
        // otherwise on the first request.
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(60))
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await?;

    Ok(())
}

async fn handle_request<S>(
    request: Request<Incoming>,
    client_addr: SocketAddr,
    runtime: Arc<ProxyRuntime<S>>,
    local_addr: SocketAddr,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    if is_local_request(&request, local_addr) {
        return web::handle_local_request(&runtime, request, local_addr, client_addr).await;
    }

    if request.method() == Method::CONNECT {
        return handle_connect(request, client_addr, runtime).await;
    }

    // --- WebSocket upgrade detection ---
    if let Some(upgrade) = request
        .headers()
        .get(http::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
    {
        if upgrade.eq_ignore_ascii_case("websocket") {
            return crate::websocket::handle_websocket_upgrade(
                &runtime,
                request,
                client_addr,
                "ws",
                None,
            )
            .await;
        }
    }

    crate::forward::forward_request(&runtime, request, client_addr, "http".to_string(), None).await
}

fn is_local_request<B>(request: &Request<B>, local_addr: SocketAddr) -> bool {
    // Route every request aimed at this listener to the built-in web surface,
    // including unknown paths. Letting an unknown self-target fall through to
    // `forward_request` would connect back to the listener and recurse until
    // the process exhausts its file descriptors.
    let scheme = request.uri().scheme_str().unwrap_or("http");
    let Some(authority) = crate::util::host_and_port(request.uri(), request.headers()) else {
        return false;
    };
    let (host, port) = crate::util::parse_host_port(&authority, scheme);

    port == local_addr.port() && host_is_this_machine(&host, local_addr.ip())
}

fn host_is_this_machine(host: &str, listen_ip: IpAddr) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return listen_ip.is_unspecified() || listen_ip.is_loopback();
    }

    let Ok(target_ip) = host.parse::<IpAddr>() else {
        return false;
    };

    if !listen_ip.is_unspecified() {
        return target_ip == listen_ip;
    }

    target_ip.is_unspecified()
        || target_ip.is_loopback()
        || crate::addr::host_local_ips().contains(&target_ip)
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;
    use easy_charles_core::config::ProxyConfig;
    use easy_charles_core::model::{BodyPreview, Session};
    use easy_charles_core::storage::MemorySessionStore;
    use std::sync::{Arc, Once};

    /// Install the rustls process-wide crypto provider exactly once.
    /// In production this is done in `main()`; tests don't go through
    /// `main`, so we install it lazily here. `install_default` is a
    /// one-shot global so we guard it with `Once` to keep parallel
    /// tests from racing.
    fn ensure_crypto_provider() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
    }

    /// Wrapper that owns a `ProxyRuntime` together with the temporary
    /// `data_dir` it was built against. The `TempDir` is dropped (and
    /// the directory recursively removed) when the test's binding goes
    /// out of scope — this is what keeps `/tmp` clean across runs.
    /// `Deref` to `ProxyRuntime` keeps call sites unchanged.
    pub(crate) struct TestRuntime {
        pub runtime: ProxyRuntime<MemorySessionStore>,
        _tempdir: tempfile::TempDir,
    }

    impl std::ops::Deref for TestRuntime {
        type Target = ProxyRuntime<MemorySessionStore>;
        fn deref(&self) -> &Self::Target {
            &self.runtime
        }
    }

    /// Build a real `ProxyRuntime<MemorySessionStore>` for unit tests.
    /// Each call gets a fresh temp `data_dir` so concurrent tests don't
    /// race on certificate generation or step on each other's CA files.
    pub(crate) fn test_runtime() -> TestRuntime {
        ensure_crypto_provider();
        let tempdir = tempfile::tempdir().expect("tempdir");
        let config = ProxyConfig {
            listen_addr: "127.0.0.1:0".to_string(),
            data_dir: tempdir.path().to_path_buf(),
            ..Default::default()
        };
        let store = Arc::new(MemorySessionStore::new(100));
        let runtime = ProxyRuntime::new(config, store).expect("test runtime built");
        TestRuntime {
            runtime,
            _tempdir: tempdir,
        }
    }

    /// Construct a minimal `Session` for tests that need a fixture in
    /// the store. Shared across `runtime`, `web::api`, and any other
    /// proxy-crate test that needs a quick session.
    pub(crate) fn mk_session(id: &str) -> Session {
        Session {
            id: id.to_string(),
            started_at: "2026-04-26T00:00:00Z".into(),
            duration_ms: Some(1),
            client_addr: "127.0.0.1:1".into(),
            scheme: "http".into(),
            method: "GET".into(),
            host: "h".into(),
            port: 80,
            path: "/".into(),
            status_code: Some(200),
            request_headers: vec![],
            request_body_preview: BodyPreview {
                size: 0,
                truncated: false,
                is_binary: false,
                summary: String::new(),
                text: String::new(),
            },
            response_headers: vec![],
            response_body_preview: BodyPreview {
                size: 0,
                truncated: false,
                is_binary: false,
                summary: String::new(),
                text: String::new(),
            },
            ws_messages: None,
            error: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(uri: &str, host: Option<&str>) -> Request<()> {
        let mut builder = Request::builder().uri(uri);
        if let Some(host) = host {
            builder = builder.header(http::header::HOST, host);
        }
        builder.body(()).unwrap()
    }

    #[test]
    fn absolute_form_self_target_is_always_local_even_for_unknown_paths() {
        let listen: SocketAddr = "0.0.0.0:8888".parse().unwrap();
        let request = request("http://127.0.0.1:8888/not-a-webui-route", None);

        assert!(is_local_request(&request, listen));
    }

    #[test]
    fn origin_form_self_target_is_local() {
        let listen: SocketAddr = "0.0.0.0:8888".parse().unwrap();
        let request = request("/", Some("127.0.0.1:8888"));

        assert!(is_local_request(&request, listen));
    }

    #[test]
    fn same_machine_on_another_port_is_forwarded_normally() {
        let listen: SocketAddr = "0.0.0.0:8888".parse().unwrap();
        let request = request("http://127.0.0.1:9999/app", None);

        assert!(!is_local_request(&request, listen));
    }

    #[test]
    fn external_host_using_webui_path_is_forwarded_normally() {
        let listen: SocketAddr = "0.0.0.0:8888".parse().unwrap();
        let request = request("http://example.com/app", None);

        assert!(!is_local_request(&request, listen));
    }

    #[test]
    fn clear_sessions_returns_count_and_empties_store() {
        let runtime = test_helpers::test_runtime();
        runtime.store.insert(test_helpers::mk_session("a"));
        runtime.store.insert(test_helpers::mk_session("b"));

        let cleared = runtime.clear_sessions();
        assert_eq!(cleared, 2);
        assert!(runtime.list_sessions().is_empty());
    }

    #[tokio::test]
    async fn record_session_writes_store_and_publishes_session_created() {
        use crate::events::ProxyEvent;
        let test = test_helpers::test_runtime();
        let runtime = std::sync::Arc::new(test.runtime);

        let mut rx = runtime.event_subscriber();
        let session = test_helpers::mk_session("abc");
        runtime.record_session(session);

        assert_eq!(runtime.list_sessions().len(), 1);
        let event = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("event arrived within 200ms")
            .expect("event channel still open");
        match event {
            ProxyEvent::SessionCreated(summary) => assert_eq!(summary.id, "abc"),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn broadcast_sessions_cleared_publishes_event() {
        use crate::events::ProxyEvent;
        let test = test_helpers::test_runtime();
        let runtime = std::sync::Arc::new(test.runtime);
        runtime.store.insert(test_helpers::mk_session("a"));

        let mut rx = runtime.event_subscriber();
        runtime.broadcast_sessions_cleared();

        let event = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("event arrived within 200ms")
            .expect("event channel still open");
        assert!(matches!(event, ProxyEvent::SessionsCleared));
    }

    #[tokio::test]
    async fn record_request_from_emits_device_updated() {
        use crate::events::ProxyEvent;
        use std::net::IpAddr;
        let test = test_helpers::test_runtime();
        let runtime = std::sync::Arc::new(test.runtime);

        let mut rx = runtime.event_subscriber();
        let phone: IpAddr = "192.168.31.55".parse().unwrap();
        runtime.record_request_from(phone);

        let event = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
            .await
            .expect("event arrived within 200ms")
            .expect("event channel still open");
        match event {
            ProxyEvent::DeviceUpdated(rec) => assert_eq!(rec.ip, "192.168.31.55"),
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
