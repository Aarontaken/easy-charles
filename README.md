# easy-charles

[English](README.md) | [简体中文](README.zh-CN.md)

An Android-first HTTP debugging proxy inspired by Charles, rebuilt around a small Rust core.

## Install

### Homebrew (recommended on macOS and Linux)

```bash
brew install Aarontaken/tap/easy-charles
```

Upgrade later with:

```bash
brew upgrade easy-charles
```

### Shell installer

The release installer detects macOS/Linux and the current CPU architecture,
then installs `ec` into Cargo's bin directory:

```bash
curl --proto '=https' --tlsv1.2 -LsSf \
  https://github.com/Aarontaken/easy-charles/releases/latest/download/easy-charles-cli-installer.sh | sh
```

You can also download an archive and its SHA-256 checksum directly from the
[latest GitHub release](https://github.com/Aarontaken/easy-charles/releases/latest).

### Build from source

This requires a Rust toolchain:

```bash
cargo install --git https://github.com/Aarontaken/easy-charles.git easy-charles-cli --locked
```

## 60-Second Android Quick Start

```bash
ec
```

That's it. The proxy starts on `0.0.0.0:8888`, auto-restricts to LAN
clients (so your Mac apps don't drown the log), and opens the WebUI in
your default browser. The WebUI's quick-access panel shows:

- The exact `host:port` to put in your phone's Wi-Fi proxy settings.
- A QR code your phone can scan to download the easy-charles CA cert.
- A live list of devices that have connected — green if the cert is
  installed, amber if not.

Useful flags:

- `--no-open` — skip the auto-launched browser.
- `--allow-client <SPEC>` (repeatable) — override the auto-LAN allowlist
  (e.g. `--allow-client 192.168.31.42` to capture exactly one phone).
- `--upstream-proxy HOST:PORT` — forward all captured traffic through an
  existing proxy (ClashX / Surge / mihomo). Required when an existing
  TUN-mode tool would otherwise re-intercept easy-charles itself.
- `--max-sessions N` — cap the number of captured sessions retained in memory
  (default `5000`).
- `--max-body-bytes SIZE` — cap per-direction body preview memory; supports
  `k`, `m`, `g` suffixes (default `1m`). Uploads/downloads still stream through.
- `--max-media-body-bytes SIZE` — cap one complete image/audio/video/PDF/font
  cached on disk for reliable WebUI preview (default `64m`).
- `--max-media-cache-bytes SIZE` — cap the aggregate on-disk media preview
  cache; oldest complete entries are evicted first (default `512m`).
- `--mock-file PATH` — optional advanced import/seed for Mock rules. Most users
  can create and manage rules directly in the WebUI; see
  [Mock response rules](docs/mock-rules.md).
- `--ready-file PATH` — write a small JSON file (atomically) once the
  daemon is bound, so an automation agent can poll and then read the
  effective `primary_address`, `listen`, `cert_url`, and `pid`.
- `--data-dir PATH` — directory for the generated CA, persisted Mock rules
  and media preview cache. It defaults to the per-user data directory
  (`~/Library/Application Support/easy-charles` on macOS,
  `$XDG_DATA_HOME/easy-charles` or `~/.local/share/easy-charles` on Linux)
  and can also be set with `EASY_CHARLES_DATA_DIR`. The CA no longer depends
  on the launch directory: on the first start after upgrading, a legacy
  `./.easy-charles` (CA + `mock-rules.json`) is copied into the new directory
  automatically, leaving the old directory in place.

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

- CLI zero-config entry: `ec` (no args) starts phone capture on
  `0.0.0.0:8888`, auto-applies a LAN allowlist, and opens the WebUI.
  Use `--no-open` to skip the browser.
- Short commands: `ec ls`, `ec show --id …`, `ec body --id …`, `ec clear`,
  `ec dev`, `ec watch`, `ec mock`, `ec throttle`, `ec ws`,
  `ec cert --out ca.pem`, and `ec export --out capture.har`.
- `start --upstream-proxy HOST:PORT` forwards every captured request
  through an upstream HTTP proxy via CONNECT tunnel — useful when your
  system is already behind ClashX/Surge/V2Ray and you still want to
  MITM inspect the traffic.
- `start --allow-client <SPEC>` (repeatable) restricts MITM/forward to
  matching client IPs only. `<SPEC>` can be an IP, a CIDR, `lan`
  (RFC1918) or `loopback`. When you bind to a non-loopback address
  without passing this flag, easy-charles defaults to `lan` so noisy
  Mac apps don't pollute the capture. The local web UI / API stays
  reachable regardless.
- `ec ls` exposes the full server-side filter set: host, method, exact status
  or status class, path, device, MIME, minimum duration/size, and time window.
- `ec body` downloads captured request/response bodies, while
  `ec clear --keep` preserves selected sessions during cleanup.
- `ec mock` manages persisted rules (CRUD, enable/disable, reorder, atomic
  apply, import/export), and `ec throttle` manages presets or custom rates.
- `ec watch --jsonl` streams SSE events; `ec ws` lists, shows, watches, and
  exports captured WebSocket messages.
- HTTP/1.1 proxying + HTTPS MITM with an auto-generated root CA.
- WebUI Mock Studio: create a rule from scratch or directly from a captured
  request, edit JSON/text responses, enable/disable, reorder, duplicate, and
  delete rules. Changes are persisted automatically and take effect instantly.
  Unmatched traffic still goes upstream.
- In-memory session store with FIFO eviction.
- Embedded web UI at `/app` with a quick-access onboarding panel (live
  proxy address, scan-to-install cert QR code, live connected-clients
  list). Sessions and devices update in real time over an SSE
  subscription to `/__easy_charles_api/events` — captured requests
  appear within the connection's RTT (<100ms on LAN). Android
  onboarding page at `/setup`, cert download at `/cert`, health check
  at `/check`.
- Inspect experience at `/app`: type/size columns, JSON tree viewer with
  jq-path copy, inline media preview (image/video/audio/font/PDF), mute
  rules with import/export, field-prefix search
  (`host:`/`path:`/`status:`/`mime:`/`device:`/`method:`), advanced
  filter drawer, starred sessions, follow-latest with "new N" chip, and
  virtual-scrolled table once a filter exceeds 200 rows.
- JSON API:
  - `/__easy_charles_api/sessions` — advanced filters plus selective clearing.
  - `/__easy_charles_api/sessions/<id>`
  - `/__easy_charles_api/sessions/<id>/body?dir=req|resp` — raw body download.
  - `/__easy_charles_api/export?format=json|har`
  - `/__easy_charles_api/mocks` — CRUD, reorder, and atomic bulk replacement.
  - `/__easy_charles_api/throttle` — inspect and update throttling.
  - `/__easy_charles_api/status` — JSON snapshot of proxy address, cert
    URL, allowlist, and connected clients.
  - `/__easy_charles_api/events` — `text/event-stream` (SSE). On
    connect, the server writes one `event: snapshot` frame with the
    full sessions + devices state, then pushes session, device, throttle,
    and WebSocket event frames as state changes. The WebUI consumes this directly; agents can also
    `curl -N` it. Heartbeat comment line every 30s.
  - `/__easy_charles_api/qr?text=<url>&scale=<1-20>` — SVG QR code for
    arbitrary text; used by the WebUI to render the cert-download QR.
- Unit tests cover pure helpers (`util`, `addr`, `time`, query parsing,
  storage, exporters) and the upstream CONNECT connector (including an
  end-to-end tunnel test against a fake proxy)

What is **not** implemented yet (tracked in `docs/architecture.md`):

- request **replay**
- **breakpoints** before forwarding
- on-disk **persistence** (the `SessionStore` trait is in place, but only an
  in-memory implementation exists)
- curl export / favorites
- rewrite rules

## For agents / automation

The CLI is designed to be driven by an automation agent end-to-end without
scraping human-readable output. Every command that talks to a running
daemon supports `--json` for machine-readable output, exits with a graded
exit code, and avoids prompts.

### Boot the daemon and wait for readiness

```bash
ec start --no-open --listen 127.0.0.1:8888 \
    --ready-file /tmp/easy-charles.ready &
while [ ! -f /tmp/easy-charles.ready ]; do sleep 0.1; done
cat /tmp/easy-charles.ready
# {
#   "cert_url":       "http://127.0.0.1:8888/cert",
#   "listen":         "127.0.0.1:8888",
#   "pid":            12345,
#   "primary_address":"127.0.0.1:8888"
# }
```

The ready file is written **atomically** (tmp + rename + fsync), so
agents can poll for its existence and trust whatever they read. If the
write fails (bad path, permission denied) the daemon exits with code 3
rather than silently leaving the agent waiting forever.

### Probe / introspect / list / clear (all support `--json`)

```bash
ec check                            # exit 0 if reachable, 2 if not
ec status   --json                  # primary address, cert URL, allowlist, loopback flag
ec dev      --json                  # phones / mac apps that have connected
ec ls       --json                  # captured HTTP sessions, with optional filters
ec show --id <id> --json            # full request/response for one session
ec body --id <id> --dir resp --out response.bin
ec clear --keep <id>                # clear while preserving selected sessions
ec watch --jsonl                    # stream daemon events as JSON Lines
ec mock ls --json                   # manage persisted mock rules
ec throttle preset 3g --json        # update network throttling
ec ws watch --id <id> --jsonl       # stream WebSocket messages
```

Every read command accepts `--server HOST:PORT` (default `127.0.0.1:8888`)
so agents can talk to a non-default daemon.

### Exit codes

| Code | Meaning |
|------|---------|
| 0    | Success |
| 1    | Usage / argument error (matches `clap`'s default) |
| 2    | Daemon is unreachable at the given `--server` |
| 3    | Daemon returned an error or malformed response |
| 4    | Resource not found (e.g. `sessions show --id <missing>`) |

Agents should branch on these instead of parsing stderr.

## Development

```bash
cargo build
cargo test
cargo clippy --all-targets
```

Run the latest source without replacing the globally installed `ec`:

```bash
cargo run --release -p easy-charles-cli
```

Release artifacts and the Homebrew formula are generated by cargo-dist when a
matching version tag is pushed. Maintainer setup and release steps are in
[docs/releasing.md](docs/releasing.md).
