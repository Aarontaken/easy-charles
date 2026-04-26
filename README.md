# easy-charles

An Android-first HTTP debugging proxy inspired by Charles, rebuilt around a small Rust core.

## Goals

- Keep the product focused on the 20% of features that solve 80% of debugging work.
- Feel fast to start, fast to capture, and fast to search.
- Make the core reusable from GUI and CLI from day one.
- Optimize onboarding for Android devices.

## Product Direction

This project is not trying to clone all of Charles.

The first version should focus on:

- HTTP/HTTPS proxy capture
- installable local CA certificate
- request list with filters and search
- request/response detail viewer
- breakpoint / repeat / compose request
- export session data

Not in v1:

- full rewrite engine
- throttling / bandwidth simulation
- websocket deep tooling
- map local / reverse proxy complexity
- heavy embedded browser tooling

## Android-First Access

The fastest onboarding path should be:

1. Start proxy locally with one command.
2. Show a short connect code or QR code in GUI/CLI.
3. Android user opens a tiny helper page on the same LAN.
4. Page explains:
   - set Wi-Fi proxy host/port
   - install CA certificate
   - optional ADB shortcut for power users
5. Proxy verifies setup with a live test request.

This keeps the tool usable without forcing a desktop-only workflow.

## Workspace Layout

- `crates/easy-charles-core`: shared domain models, session store trait, and exporters
- `crates/easy-charles-proxy`: proxy runtime, MITM pipeline, and the embedded web UI
  - `runtime.rs` accept loop + request classification
  - `connect.rs` CONNECT handling and TLS interception
  - `forward.rs` upstream forwarding + session capture
  - `web/` local HTTP surface (`/setup`, `/app`, `/cert`, `/check`, JSON API)
  - `util.rs` / `addr.rs` / `time.rs` pure helpers, fully unit tested
- `crates/easy-charles-cli`: CLI entrypoint for local runs and automation
- `docs/architecture.md`: MVP scope and technical design

## Why Rust

Rust is a strong fit here because the hot path is a long-running network service:

- good latency and memory profile
- reliable concurrency for many connections
- clean shared core between daemon, CLI, and later desktop shell
- easier to expose as a library if you later want plugin or scripting support

## Suggested Milestones

1. Single-process proxy daemon with session capture.
2. CLI plus a lightweight web UI for start, cert, and session inspection.
3. Simple desktop shell that calls into the same core.
4. Android helper onboarding page and QR flow.

## Current Status

What works today:

- CLI: `start`, `cert export`, `sessions list/show/export` (JSON & HAR)
- `start --upstream-proxy HOST:PORT` forwards every captured request
  through an upstream HTTP proxy via CONNECT tunnel — useful when your
  system is already behind ClashX/Surge/V2Ray and you still want to
  MITM inspect the traffic
- `start --allow-client <SPEC>` (repeatable) restricts MITM/forward to
  matching client IPs only, so noisy local apps don't pollute the
  capture. `<SPEC>` can be an IP, a CIDR, `lan` (RFC1918) or
  `loopback`. The local web UI / API stays reachable regardless.
  Typical Android-only setup:

  ```bash
  easy-charles start --listen 0.0.0.0:8888 --allow-client lan \
                     --upstream-proxy 127.0.0.1:7897
  ```
- `sessions list` supports server-side filtering: `--host`, `--method`, `--status`, `--path`
- HTTP/1.1 proxying + HTTPS MITM with an auto-generated root CA
- In-memory session store with FIFO eviction
- Embedded web UI at `/app`, Android onboarding page at `/setup`,
  cert download at `/cert`, health check at `/check`
- JSON API (`/__easy_charles_api/sessions[?host=..&method=..&status=..&path=..]`,
  `/__easy_charles_api/sessions/<id>`, `/__easy_charles_api/export?format=json|har`)
- Unit tests cover pure helpers (`util`, `addr`, `time`, query parsing,
  storage, exporters) and the upstream CONNECT connector (including an
  end-to-end tunnel test against a fake proxy)

What is **not** implemented yet (tracked in `docs/architecture.md`):

- request **replay**
- **breakpoints** before forwarding
- on-disk **persistence** (the `SessionStore` trait is in place, but only an
  in-memory implementation exists)
- QR code / curl export / favorites
- websocket inspection, throttling, rewrite rules

## Development

```bash
cargo build
cargo test
cargo clippy --all-targets
```
