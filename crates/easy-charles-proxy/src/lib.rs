mod cert;

use std::convert::Infallible;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use cert::CertAuthority;
use easy_charles_core::config::ProxyConfig;
use easy_charles_core::model::{BodyPreview, Header, Session, SessionSummary};
use easy_charles_core::storage::SessionStore;
use http::header::{CONTENT_TYPE, HOST};
use http::{Method, Request, Response, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::upgrade;
use hyper::{server::conn::http1, Method as HyperMethod};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::signal;
use url::Url;
use uuid::Uuid;

pub type ProxyBody = Full<Bytes>;

pub struct ProxyRuntime<S>
where
    S: SessionStore + 'static,
{
    config: ProxyConfig,
    store: Arc<S>,
    cert_authority: Arc<CertAuthority>,
    client: Client<hyper_rustls::HttpsConnector<HttpConnector>, ProxyBody>,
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
        }
    }
}

#[derive(Clone)]
struct SharedState<S>
where
    S: SessionStore + 'static,
{
    runtime: ProxyRuntime<S>,
    local_addr: SocketAddr,
}

impl<S> ProxyRuntime<S>
where
    S: SessionStore + 'static,
{
    pub fn new(config: ProxyConfig, store: Arc<S>) -> Result<Self> {
        let mut connector = HttpConnector::new();
        connector.enforce_http(false);
        let client = Client::builder(TokioExecutor::new()).build(
            HttpsConnectorBuilder::new()
                .with_webpki_roots()
                .https_or_http()
                .enable_http1()
                .wrap_connector(connector),
        );

        let cert_authority = Arc::new(CertAuthority::load_or_create(&config.data_dir)?);

        Ok(Self {
            config,
            store,
            cert_authority,
            client,
        })
    }

    pub fn cert_pem(&self) -> &str {
        self.cert_authority.cert_pem()
    }

    pub fn cert_path(&self) -> std::path::PathBuf {
        self.cert_authority.cert_path(&self.config.data_dir)
    }

    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        self.store.list()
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

    pub async fn run(self) -> Result<()> {
        let listener = TcpListener::bind(&self.config.listen_addr)
            .await
            .with_context(|| format!("failed to bind {}", self.config.listen_addr))?;
        let local_addr = listener.local_addr()?;
        let shared = Arc::new(SharedState {
            runtime: self,
            local_addr,
        });

        loop {
            tokio::select! {
                accept_result = listener.accept() => {
                    let (stream, client_addr) = accept_result?;
                    let shared = shared.clone();
                    tokio::spawn(async move {
                        if let Err(error) = serve_connection(stream, client_addr, shared).await {
                            eprintln!("connection error: {error:#}");
                        }
                    });
                }
                _ = signal::ctrl_c() => {
                    break;
                }
            }
        }

        Ok(())
    }
}

async fn serve_connection<S>(
    stream: TcpStream,
    client_addr: SocketAddr,
    shared: Arc<SharedState<S>>,
) -> Result<()>
where
    S: SessionStore + 'static,
{
    let service = service_fn(move |request| {
        let shared = shared.clone();
        async move {
            Ok::<_, Infallible>(
                handle_request(request, client_addr, shared)
                    .await
                    .unwrap_or_else(error_response),
            )
        }
    });

    http1::Builder::new()
        .preserve_header_case(true)
        .title_case_headers(true)
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades()
        .await?;

    Ok(())
}

async fn handle_request<S>(
    request: Request<Incoming>,
    client_addr: SocketAddr,
    shared: Arc<SharedState<S>>,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    if is_local_request(&request) {
        return shared
            .runtime
            .handle_local_request(request, shared.local_addr)
            .await;
    }

    if request.method() == HyperMethod::CONNECT {
        return handle_connect(request, client_addr, shared).await;
    }

    shared
        .runtime
        .forward_request(request, client_addr, "http".to_string(), None)
        .await
}

fn is_local_request(request: &Request<Incoming>) -> bool {
    if request.uri().scheme().is_some() {
        return false;
    }

    let path = request.uri().path();
    matches!(
        path,
        "/setup"
            | "/app"
            | "/cert"
            | "/check"
            | "/__easy_charles_api/sessions"
            | "/__easy_charles_api/export"
    ) || path.starts_with("/__easy_charles_api/sessions/")
}

async fn handle_connect<S>(
    request: Request<Incoming>,
    client_addr: SocketAddr,
    shared: Arc<SharedState<S>>,
) -> Result<Response<ProxyBody>>
where
    S: SessionStore + 'static,
{
    let authority = request
        .uri()
        .authority()
        .map(|value| value.as_str().to_string())
        .ok_or_else(|| anyhow!("CONNECT request missing authority"))?;
    let host = authority
        .split(':')
        .next()
        .ok_or_else(|| anyhow!("CONNECT request missing host"))?
        .to_string();

    let runtime = shared.runtime.clone();
    tokio::spawn(async move {
        if let Err(error) = runtime
            .intercept_tls(request, client_addr, authority.clone(), host)
            .await
        {
            eprintln!("tls intercept failed for {authority}: {error:#}");
        }
    });

    Response::builder()
        .status(StatusCode::OK)
        .body(Full::new(Bytes::new()))
        .map_err(Into::into)
}

impl<S> ProxyRuntime<S>
where
    S: SessionStore + 'static,
{
    async fn intercept_tls(
        &self,
        request: Request<Incoming>,
        client_addr: SocketAddr,
        authority: String,
        host: String,
    ) -> Result<()> {
        let upgraded = upgrade::on(request).await?;
        let acceptor = self.cert_authority.build_acceptor(&host)?;
        let tls_stream = acceptor.accept(TokioIo::new(upgraded)).await?;
        let runtime = self.clone();

        let service = service_fn(move |request| {
            let runtime = runtime.clone();
            let host = authority.clone();
            async move {
                Ok::<_, Infallible>(
                    runtime
                        .forward_request(request, client_addr, "https".to_string(), Some(host))
                        .await
                        .unwrap_or_else(error_response),
                )
            }
        });

        http1::Builder::new()
            .preserve_header_case(true)
            .title_case_headers(true)
            .serve_connection(TokioIo::new(tls_stream), service)
            .await?;

        Ok(())
    }

    async fn handle_local_request(
        &self,
        request: Request<Incoming>,
        local_addr: SocketAddr,
    ) -> Result<Response<ProxyBody>> {
        match (request.method(), request.uri().path()) {
            (&Method::GET, "/setup") => self.setup_response(local_addr),
            (&Method::GET, "/app") => self.app_response(local_addr),
            (&Method::GET, "/check") => self.check_response(local_addr),
            (&Method::GET, "/cert") => self.cert_response(),
            (&Method::GET, "/__easy_charles_api/sessions") => self.sessions_response(),
            (&Method::GET, "/__easy_charles_api/export") => self.export_response(request.uri()),
            _ if request
                .uri()
                .path()
                .starts_with("/__easy_charles_api/sessions/") =>
            {
                let id = request
                    .uri()
                    .path()
                    .trim_start_matches("/__easy_charles_api/sessions/");
                self.session_detail_response(id)
            }
            _ => response(
                StatusCode::NOT_FOUND,
                "text/plain; charset=utf-8",
                "not found",
            ),
        }
    }

    fn setup_response(&self, local_addr: SocketAddr) -> Result<Response<ProxyBody>> {
        let addresses = suggested_access_addresses(&local_addr.to_string());
        let current_addr = addresses
            .first()
            .cloned()
            .unwrap_or_else(|| local_addr.to_string());
        let address_list = addresses
            .iter()
            .map(|addr| format!("<li><code>{addr}</code></li>"))
            .collect::<Vec<_>>()
            .join("");
        let html = format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>easy-charles setup</title><style>body{{font-family:-apple-system,BlinkMacSystemFont,Segoe UI,sans-serif;max-width:760px;margin:0 auto;padding:24px;line-height:1.6;background:#f5f3ef;color:#1f2937}}code,a{{word-break:break-all}}.card{{background:#fff;border-radius:16px;padding:20px;box-shadow:0 8px 30px rgba(15,23,42,.08);margin:16px 0}}h1,h2{{margin-top:0}}ul{{padding-left:20px}}.hint{{color:#6b7280}}</style></head><body><h1>easy-charles Android setup</h1><div class=\"card\"><strong>Suggested proxy addresses</strong><ul>{address_list}</ul><p><strong>Setup page:</strong> <a href=\"http://{current_addr}/setup\">http://{current_addr}/setup</a><br><strong>Certificate:</strong> <a href=\"http://{current_addr}/cert\">http://{current_addr}/cert</a><br><strong>Check:</strong> <a href=\"http://{current_addr}/check\">http://{current_addr}/check</a></p><p class=\"hint\">Use <code>127.0.0.1:{port}</code> for this Mac only. Use a LAN IP like <code>192.168.x.x:{port}</code> for Android or other devices.</p></div><div class=\"card\"><h2>Android Wi-Fi proxy</h2><p>Open the current Wi-Fi network details, choose manual proxy, then set host to one of the LAN addresses above and port to {port}.</p><p class=\"hint\">This v1 only supports same-LAN + manual Wi-Fi proxy.</p></div><div class=\"card\"><h2>Install certificate</h2><p>Download the root CA from the certificate link above, then install and trust it on Android. If HTTPS still fails, the app may use certificate pinning.</p></div><div class=\"card\"><h2>Verify</h2><p>Open the check link above from Android to confirm the device can reach this service, then browse any HTTP or HTTPS site through the proxy.</p></div></body></html>",
            current_addr = current_addr,
            address_list = address_list,
            port = local_addr.port(),
        );
        response(StatusCode::OK, "text/html; charset=utf-8", html)
    }

    fn app_response(&self, local_addr: SocketAddr) -> Result<Response<ProxyBody>> {
        let app_base = format!("http://{}/app", local_addr);
        let html = format!(
            r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>easy-charles</title>
  <style>
    :root {{
      --bg: #f3efe7;
      --panel: rgba(255,255,255,0.84);
      --panel-strong: #fffdf8;
      --line: rgba(59, 43, 24, 0.12);
      --text: #1f2937;
      --muted: #6b7280;
      --accent: #b45309;
      --accent-soft: rgba(180, 83, 9, 0.12);
      --ok: #166534;
      --error: #b91c1c;
    }}
    * {{ box-sizing: border-box; }}
    body {{
      margin: 0;
      font-family: ui-sans-serif, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      color: var(--text);
      background:
        radial-gradient(circle at top left, rgba(251,191,36,0.18), transparent 32%),
        linear-gradient(180deg, #f8f5ef 0%, #efe8de 100%);
      min-height: 100vh;
    }}
    .shell {{
      display: grid;
      grid-template-columns: 380px 1fr;
      min-height: 100vh;
    }}
    .sidebar, .detail {{
      padding: 24px;
    }}
    .sidebar {{
      border-right: 1px solid var(--line);
      background: rgba(255, 251, 245, 0.72);
      backdrop-filter: blur(12px);
    }}
    .detail {{
      background: rgba(248, 244, 236, 0.55);
    }}
    .card {{
      background: var(--panel);
      border: 1px solid var(--line);
      border-radius: 18px;
      box-shadow: 0 12px 40px rgba(62, 39, 19, 0.08);
    }}
    .hero {{
      padding: 18px;
      margin-bottom: 16px;
    }}
    .hero h1 {{
      margin: 0 0 6px;
      font-size: 26px;
    }}
    .hero p {{
      margin: 0;
      color: var(--muted);
    }}
    .toolbar {{
      display: grid;
      gap: 10px;
      padding: 16px;
      margin-bottom: 16px;
    }}
    .toolbar-row {{
      display: flex;
      gap: 10px;
      align-items: center;
    }}
    input {{
      width: 100%;
      border: 1px solid var(--line);
      border-radius: 12px;
      padding: 11px 12px;
      font: inherit;
      background: #fff;
    }}
    button, .link {{
      border: 0;
      border-radius: 12px;
      padding: 10px 14px;
      font: inherit;
      cursor: pointer;
      background: var(--accent);
      color: white;
      text-decoration: none;
      display: inline-flex;
      align-items: center;
      justify-content: center;
    }}
    .link.secondary, button.secondary {{
      background: var(--accent-soft);
      color: var(--accent);
    }}
    .session-list {{
      display: grid;
      gap: 10px;
      max-height: calc(100vh - 260px);
      overflow: auto;
      padding-right: 4px;
    }}
    .session-item {{
      padding: 14px;
      border: 1px solid var(--line);
      border-radius: 16px;
      background: var(--panel-strong);
      cursor: pointer;
      transition: transform .12s ease, border-color .12s ease, background .12s ease;
    }}
    .session-item:hover {{
      transform: translateY(-1px);
      border-color: rgba(180, 83, 9, 0.34);
    }}
    .session-item.active {{
      background: #fff7ed;
      border-color: rgba(180, 83, 9, 0.55);
    }}
    .session-top, .meta {{
      display: flex;
      align-items: center;
      justify-content: space-between;
      gap: 12px;
    }}
    .session-top strong {{
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }}
    .badge {{
      font-size: 12px;
      padding: 4px 8px;
      border-radius: 999px;
      background: rgba(31, 41, 55, 0.08);
      color: var(--muted);
      flex: none;
    }}
    .badge.ok {{ background: rgba(22, 101, 52, 0.12); color: var(--ok); }}
    .badge.error {{ background: rgba(185, 28, 28, 0.12); color: var(--error); }}
    .path {{
      margin: 8px 0 10px;
      font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
      font-size: 12px;
      color: var(--muted);
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }}
    .meta {{
      font-size: 12px;
      color: var(--muted);
    }}
    .detail-grid {{
      display: grid;
      gap: 16px;
    }}
    .detail-card {{
      padding: 18px;
    }}
    .detail-header {{
      display: flex;
      flex-wrap: wrap;
      gap: 12px;
      align-items: center;
      justify-content: space-between;
      margin-bottom: 16px;
    }}
    .detail-header h2 {{
      margin: 0;
      font-size: 22px;
    }}
    .kv {{
      display: grid;
      grid-template-columns: 140px 1fr;
      gap: 10px 14px;
      font-size: 14px;
    }}
    .kv div:nth-child(odd) {{
      color: var(--muted);
    }}
    .two-col {{
      display: grid;
      grid-template-columns: 1fr 1fr;
      gap: 16px;
    }}
    .block-title {{
      margin: 0 0 10px;
      font-size: 14px;
      text-transform: uppercase;
      letter-spacing: .08em;
      color: var(--muted);
    }}
    .body-meta {{
      margin: 0 0 10px;
      font-size: 12px;
      color: var(--muted);
    }}
    pre {{
      margin: 0;
      white-space: pre-wrap;
      word-break: break-word;
      font-size: 12px;
      line-height: 1.55;
      padding: 14px;
      border-radius: 14px;
      background: #1f2937;
      color: #f9fafb;
      overflow: auto;
      min-height: 84px;
    }}
    .empty {{
      display: grid;
      place-items: center;
      min-height: calc(100vh - 48px);
      text-align: center;
      color: var(--muted);
    }}
    .status {{
      font-size: 13px;
      color: var(--muted);
    }}
    @media (max-width: 960px) {{
      .shell {{ grid-template-columns: 1fr; }}
      .sidebar {{ border-right: 0; border-bottom: 1px solid var(--line); }}
      .session-list {{ max-height: 360px; }}
      .two-col {{ grid-template-columns: 1fr; }}
    }}
  </style>
</head>
<body>
  <div class="shell">
    <aside class="sidebar">
      <section class="hero card">
        <h1>easy-charles</h1>
        <p>Fast session browsing for the proxy already running on this machine.</p>
      </section>
      <section class="toolbar card">
        <div class="toolbar-row">
          <input id="search" type="search" placeholder="Filter by host, path, method or status">
        </div>
        <div class="toolbar-row">
          <button id="refresh">Refresh</button>
          <a class="link secondary" href="/setup">Setup</a>
          <a class="link secondary" href="/__easy_charles_api/export?format=har">Export HAR</a>
        </div>
        <div class="status" id="status">Loading sessions from {app_base}</div>
      </section>
      <div class="session-list" id="session-list"></div>
    </aside>
    <main class="detail">
      <div id="detail-root" class="empty">
        <div>
          <h2>No session selected</h2>
          <p>Pick a request on the left to inspect headers, bodies, and timing.</p>
        </div>
      </div>
    </main>
  </div>

  <script>
    const state = {{
      sessions: [],
      filtered: [],
      selectedId: null,
      search: ""
    }};

    const listEl = document.getElementById("session-list");
    const detailRoot = document.getElementById("detail-root");
    const searchEl = document.getElementById("search");
    const refreshEl = document.getElementById("refresh");
    const statusEl = document.getElementById("status");

    function escapeHtml(value) {{
      return String(value ?? "")
        .replaceAll("&", "&amp;")
        .replaceAll("<", "&lt;")
        .replaceAll(">", "&gt;")
        .replaceAll('"', "&quot;");
    }}

    function formatStatus(session) {{
      if (session.error) return `<span class="badge error">${{escapeHtml(session.error)}}</span>`;
      if (session.status_code) return `<span class="badge ok">${{session.status_code}}</span>`;
      return `<span class="badge">pending</span>`;
    }}

    function applyFilter() {{
      const query = state.search.trim().toLowerCase();
      state.filtered = state.sessions.filter((session) => {{
        if (!query) return true;
        const haystack = [
          session.method,
          session.scheme,
          session.host,
          session.path,
          session.status_code ?? "",
          session.error ?? ""
        ].join(" ").toLowerCase();
        return haystack.includes(query);
      }});

      if (state.selectedId && !state.filtered.some((session) => session.id === state.selectedId)) {{
        state.selectedId = state.filtered[0]?.id ?? null;
      }}
    }}

    function renderList() {{
      if (!state.filtered.length) {{
        listEl.innerHTML = `<div class="card session-item"><strong>No sessions yet</strong><div class="path">Open a page through the proxy, then refresh.</div></div>`;
        return;
      }}

      listEl.innerHTML = state.filtered.map((session) => `
        <article class="session-item ${{session.id === state.selectedId ? "active" : ""}}" data-id="${{session.id}}">
          <div class="session-top">
            <strong>${{escapeHtml(session.method)}} ${{escapeHtml(session.host)}}:${{session.port}}</strong>
            ${{formatStatus(session)}}
          </div>
          <div class="path">${{escapeHtml(session.scheme)}}://${{escapeHtml(session.host)}}:${{session.port}}${{escapeHtml(session.path)}}</div>
          <div class="meta">
            <span>${{escapeHtml(session.started_at)}}</span>
            <span>${{session.duration_ms ? `${{session.duration_ms}}ms` : "-"}}</span>
          </div>
        </article>
      `).join("");

      for (const item of listEl.querySelectorAll(".session-item[data-id]")) {{
        item.addEventListener("click", () => {{
          state.selectedId = item.dataset.id;
          renderList();
          loadDetail(state.selectedId);
        }});
      }}
    }}

    function renderDetail(session) {{
      if (!session) {{
        detailRoot.className = "empty";
        detailRoot.innerHTML = `<div><h2>No session selected</h2><p>Pick a request on the left to inspect headers, bodies, and timing.</p></div>`;
        return;
      }}

      detailRoot.className = "detail-grid";
      detailRoot.innerHTML = `
        <section class="card detail-card">
          <div class="detail-header">
            <div>
              <h2>${{escapeHtml(session.method)}} ${{escapeHtml(session.host)}}:${{session.port}}</h2>
              <div class="path">${{escapeHtml(session.scheme)}}://${{escapeHtml(session.host)}}:${{session.port}}${{escapeHtml(session.path)}}</div>
            </div>
            <div>${{formatStatus(session)}}</div>
          </div>
          <div class="kv">
            <div>Session ID</div><div><code>${{escapeHtml(session.id)}}</code></div>
            <div>Started At</div><div>${{escapeHtml(session.started_at)}}</div>
            <div>Client</div><div>${{escapeHtml(session.client_addr)}}</div>
            <div>Duration</div><div>${{session.duration_ms ? `${{session.duration_ms}}ms` : "-"}}</div>
            <div>Error</div><div>${{escapeHtml(session.error ?? "-")}}</div>
          </div>
        </section>
        <section class="two-col">
          <article class="card detail-card">
            <h3 class="block-title">Request Headers</h3>
            <pre>${{escapeHtml(formatHeaders(session.request_headers))}}</pre>
          </article>
          <article class="card detail-card">
            <h3 class="block-title">Response Headers</h3>
            <pre>${{escapeHtml(formatHeaders(session.response_headers))}}</pre>
          </article>
        </section>
        <section class="two-col">
          <article class="card detail-card">
            <h3 class="block-title">Request Body</h3>
            <div class="body-meta">${{escapeHtml(bodySummary(session.request_body_preview))}}</div>
            <pre>${{escapeHtml(formatBody(session.request_body_preview))}}</pre>
          </article>
          <article class="card detail-card">
            <h3 class="block-title">Response Body</h3>
            <div class="body-meta">${{escapeHtml(bodySummary(session.response_body_preview))}}</div>
            <pre>${{escapeHtml(formatBody(session.response_body_preview))}}</pre>
          </article>
        </section>
      `;
    }}

    function formatHeaders(headers) {{
      if (!headers?.length) return "(empty)";
      return headers.map((header) => `${{header.name}}: ${{header.value}}`).join("\\n");
    }}

    function formatBody(body) {{
      if (!body) return "(empty)";
      const suffix = body.truncated ? "\\n\\n[truncated]" : "";
      const content = body.text || "(empty)";
      if (body.is_binary && content !== "(empty)") {{
        return `Binary response preview in hex:\\n\\n${{content}}${{suffix}}`;
      }}
      return `${{content}}${{suffix}}`;
    }}

    function bodySummary(body) {{
      if (!body) return "No preview";
      const size = typeof body.size === "number" ? `${{body.size}} bytes` : "unknown size";
      const mode = body.summary || (body.is_binary ? "binary preview" : "text preview");
      return `${{mode}} • ${{size}}`;
    }}

    async function loadSessions() {{
      statusEl.textContent = "Refreshing sessions...";
      const response = await fetch("/__easy_charles_api/sessions", {{ cache: "no-store" }});
      if (!response.ok) throw new Error(`Failed to load sessions: ${{response.status}}`);
      state.sessions = await response.json();
      if (!state.selectedId && state.sessions.length) {{
        state.selectedId = state.sessions[0].id;
      }}
      applyFilter();
      renderList();
      if (state.selectedId) {{
        await loadDetail(state.selectedId);
      }} else {{
        renderDetail(null);
      }}
      statusEl.textContent = `Loaded ${{state.sessions.length}} sessions`;
    }}

    async function loadDetail(id) {{
      if (!id) return renderDetail(null);
      statusEl.textContent = `Loading session ${{id.slice(0, 8)}}...`;
      const response = await fetch(`/__easy_charles_api/sessions/${{id}}`, {{ cache: "no-store" }});
      if (!response.ok) {{
        renderDetail(null);
        statusEl.textContent = `Failed to load session detail (${{response.status}})`;
        return;
      }}
      const session = await response.json();
      renderDetail(session);
      statusEl.textContent = `Viewing ${{session.method}} ${{session.host}}`;
    }}

    searchEl.addEventListener("input", (event) => {{
      state.search = event.target.value;
      applyFilter();
      renderList();
    }});

    refreshEl.addEventListener("click", () => {{
      loadSessions().catch(renderError);
    }});

    function renderError(error) {{
      console.error(error);
      statusEl.textContent = error.message;
      detailRoot.className = "empty";
      detailRoot.innerHTML = `<div><h2>Unable to load sessions</h2><p>${{escapeHtml(error.message)}}</p></div>`;
    }}

    loadSessions().catch(renderError);
    setInterval(() => loadSessions().catch(renderError), 4000);
  </script>
</body>
</html>"#,
        );
        response(StatusCode::OK, "text/html; charset=utf-8", html)
    }

    fn check_response(&self, local_addr: SocketAddr) -> Result<Response<ProxyBody>> {
        let body = serde_json::to_string_pretty(&json!({
            "status": "ok",
            "listen": local_addr.to_string(),
            "message": "Open this URL from Android to verify LAN access, then configure Wi-Fi proxy to this host and port.",
        }))?;
        response(StatusCode::OK, "application/json; charset=utf-8", body)
    }

    fn cert_response(&self) -> Result<Response<ProxyBody>> {
        response(
            StatusCode::OK,
            "application/x-pem-file",
            self.cert_authority.cert_pem().to_string(),
        )
    }

    fn sessions_response(&self) -> Result<Response<ProxyBody>> {
        let body = serde_json::to_string_pretty(&self.store.list())?;
        response(StatusCode::OK, "application/json; charset=utf-8", body)
    }

    fn session_detail_response(&self, id: &str) -> Result<Response<ProxyBody>> {
        match self.store.get(id) {
            Some(session) => response(
                StatusCode::OK,
                "application/json; charset=utf-8",
                serde_json::to_string_pretty(&session)?,
            ),
            None => response(
                StatusCode::NOT_FOUND,
                "text/plain; charset=utf-8",
                "session not found",
            ),
        }
    }

    fn export_response(&self, uri: &Uri) -> Result<Response<ProxyBody>> {
        let format = uri
            .query()
            .and_then(|query| {
                query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("format="))
            })
            .unwrap_or("json");

        let body = match format {
            "har" => self.export_sessions_har()?,
            _ => self.export_sessions_json()?,
        };

        response(StatusCode::OK, "application/json; charset=utf-8", body)
    }

    async fn forward_request(
        &self,
        request: Request<Incoming>,
        client_addr: SocketAddr,
        default_scheme: String,
        forced_host: Option<String>,
    ) -> Result<Response<ProxyBody>> {
        let started_at = Instant::now();
        let request_id = Uuid::new_v4().to_string();

        let (parts, body) = request.into_parts();
        let request_bytes = body.collect().await?.to_bytes();

        let scheme = parts
            .uri
            .scheme_str()
            .map(ToString::to_string)
            .unwrap_or(default_scheme);
        let host_and_port = forced_host
            .unwrap_or_else(|| host_and_port(&parts.uri, &parts.headers).unwrap_or_default());
        let (host, port) = parse_host_port(&host_and_port, &scheme)?;
        let path = upstream_path(&parts.uri);
        let upstream_uri = build_upstream_uri(&scheme, &host, port, &path)?;

        let request_headers = headers_to_vec(&parts.headers);
        let request_body_preview = preview_body(&request_bytes, self.config.max_body_bytes);

        let mut builder = Request::builder()
            .method(parts.method.clone())
            .uri(upstream_uri.clone())
            .version(parts.version);
        for (name, value) in &parts.headers {
            if name != HOST {
                builder = builder.header(name, value);
            }
        }
        builder = builder.header(HOST, host_header(&host, port, &scheme));
        let upstream_request = builder.body(Full::new(request_bytes.clone()))?;

        let response_result = self.client.request(upstream_request).await;

        match response_result {
            Ok(response) => {
                let status = response.status();
                let response_headers = headers_to_vec(response.headers());
                let response_bytes = response.into_body().collect().await?.to_bytes();
                let response_body_preview =
                    preview_body(&response_bytes, self.config.max_body_bytes);

                self.store.insert(Session {
                    id: request_id,
                    started_at: chrono_like_timestamp(),
                    duration_ms: Some(started_at.elapsed().as_millis()),
                    client_addr: client_addr.to_string(),
                    scheme,
                    method: parts.method.as_str().to_string(),
                    host,
                    port,
                    path,
                    status_code: Some(status.as_u16()),
                    request_headers,
                    request_body_preview,
                    response_headers: response_headers.clone(),
                    response_body_preview,
                    error: None,
                });

                let mut builder = Response::builder().status(status);
                for header in response_headers {
                    builder = builder.header(header.name, header.value);
                }
                Ok(builder.body(Full::new(response_bytes))?)
            }
            Err(error) => {
                self.store.insert(Session {
                    id: request_id,
                    started_at: chrono_like_timestamp(),
                    duration_ms: Some(started_at.elapsed().as_millis()),
                    client_addr: client_addr.to_string(),
                    scheme,
                    method: parts.method.as_str().to_string(),
                    host,
                    port,
                    path,
                    status_code: None,
                    request_headers,
                    request_body_preview,
                    response_headers: vec![],
                    response_body_preview: BodyPreview {
                        size: 0,
                        truncated: false,
                        is_binary: false,
                        summary: "empty".to_string(),
                        text: String::new(),
                    },
                    error: Some(error.to_string()),
                });

                response(
                    StatusCode::BAD_GATEWAY,
                    "text/plain; charset=utf-8",
                    format!("proxy error: {error}"),
                )
            }
        }
    }
}

fn response(
    status: StatusCode,
    content_type: &str,
    body: impl Into<String>,
) -> Result<Response<ProxyBody>> {
    Ok(Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .body(Full::new(Bytes::from(body.into())))?)
}

fn error_response(error: anyhow::Error) -> Response<ProxyBody> {
    response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "text/plain; charset=utf-8",
        format!("internal error: {error:#}"),
    )
    .unwrap_or_else(|_| Response::new(Full::new(Bytes::from_static(b"internal error"))))
}

fn parse_host_port(value: &str, scheme: &str) -> Result<(String, u16)> {
    if let Some((host, port)) = value.rsplit_once(':') {
        if let Ok(port) = port.parse::<u16>() {
            return Ok((host.to_string(), port));
        }
    }

    let default_port = if scheme == "https" { 443 } else { 80 };
    Ok((value.to_string(), default_port))
}

fn host_and_port(uri: &Uri, headers: &http::HeaderMap) -> Option<String> {
    uri.authority()
        .map(|authority| authority.as_str().to_string())
        .or_else(|| {
            headers
                .get(HOST)
                .and_then(|value| value.to_str().ok())
                .map(ToString::to_string)
        })
}

fn upstream_path(uri: &Uri) -> String {
    if uri.scheme().is_some() {
        if let Ok(url) = Url::parse(&uri.to_string()) {
            let mut path = url.path().to_string();
            if let Some(query) = url.query() {
                path.push('?');
                path.push_str(query);
            }
            return if path.is_empty() {
                "/".to_string()
            } else {
                path
            };
        }
    }

    let mut path = uri.path().to_string();
    if let Some(query) = uri.query() {
        path.push('?');
        path.push_str(query);
    }
    if path.is_empty() {
        "/".to_string()
    } else {
        path
    }
}

fn build_upstream_uri(scheme: &str, host: &str, port: u16, path: &str) -> Result<Uri> {
    format!("{scheme}://{host}:{port}{path}")
        .parse()
        .map_err(Into::into)
}

fn host_header(host: &str, port: u16, scheme: &str) -> String {
    let default_port = if scheme == "https" { 443 } else { 80 };
    if port == default_port {
        host.to_string()
    } else {
        format!("{host}:{port}")
    }
}

fn headers_to_vec(headers: &http::HeaderMap) -> Vec<Header> {
    headers
        .iter()
        .map(|(name, value)| Header {
            name: name.as_str().to_string(),
            value: value.to_str().unwrap_or("<binary>").to_string(),
        })
        .collect()
}

fn preview_body(body: &[u8], max_body_bytes: usize) -> BodyPreview {
    let preview_bytes = body
        .iter()
        .copied()
        .take(max_body_bytes)
        .collect::<Vec<_>>();
    let is_binary = looks_binary(&preview_bytes);
    let text = if is_binary {
        preview_bytes
            .iter()
            .take(64)
            .map(|byte| format!("{byte:02x}"))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        String::from_utf8_lossy(&preview_bytes).into_owned()
    };
    BodyPreview {
        size: body.len(),
        truncated: body.len() > max_body_bytes,
        is_binary,
        summary: if body.is_empty() {
            "empty".to_string()
        } else if is_binary {
            "binary preview (hex)".to_string()
        } else {
            "utf-8 text".to_string()
        },
        text,
    }
}

fn looks_binary(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }

    let mut suspicious = 0usize;
    for &byte in bytes {
        if byte == 0 {
            return true;
        }
        let is_allowed_control = matches!(byte, b'\n' | b'\r' | b'\t' | 0x08 | 0x0C);
        if byte < 0x20 && !is_allowed_control {
            suspicious += 1;
        }
    }

    suspicious * 8 > bytes.len()
}

fn chrono_like_timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{now}Z")
}

fn suggested_access_addresses(listen_addr: &str) -> Vec<String> {
    let port = listen_addr
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .unwrap_or(8888);

    let mut addresses = Vec::new();
    addresses.push(format!("127.0.0.1:{port}"));

    for ip in candidate_local_ips() {
        let addr = format!("{ip}:{port}");
        if !addresses.contains(&addr) {
            addresses.push(addr);
        }
    }

    if let Some(host) = listen_addr.strip_prefix("0.0.0.0:") {
        let loopback = format!("127.0.0.1:{host}");
        if !addresses.contains(&loopback) {
            addresses.insert(0, loopback);
        }
    } else if !listen_addr.starts_with("127.0.0.1:")
        && !addresses.contains(&listen_addr.to_string())
    {
        addresses.insert(0, listen_addr.to_string());
    }

    addresses
}

fn candidate_local_ips() -> Vec<IpAddr> {
    let mut ips = Vec::new();

    for target in ["1.1.1.1:80", "8.8.8.8:80"] {
        if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
            if socket.connect(target).is_ok() {
                if let Ok(local_addr) = socket.local_addr() {
                    let ip = local_addr.ip();
                    if is_lan_ip(ip) && !ips.contains(&ip) {
                        ips.push(ip);
                    }
                }
            }
        }
    }

    ips
}

fn is_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ipv4) => is_private_ipv4(ipv4),
        IpAddr::V6(ipv6) => ipv6.is_unique_local(),
    }
}

fn is_private_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    matches!((a, b), (10, _) | (172, 16..=31) | (192, 168))
}
