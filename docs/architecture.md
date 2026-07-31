# Architecture

## 1. Product Shape

The right target is a **small, opinionated debugging proxy** rather than a general network Swiss army knife.

If the main scenario is Android app debugging, the MVP should optimize for:

- quick first capture
- easy HTTPS interception
- low-friction session filtering
- request replay during API debugging

That means the product should behave like:

- a local daemon
- a reusable Rust library
- a thin CLI
- a future thin desktop shell

## 2. MVP Features

### Must Have

- HTTP/1.1 and HTTPS proxying
- CONNECT tunnel handling
- MITM with generated root CA
- session storage in memory with optional persistence
- search by host, path, method, status
- request/response headers and body preview
- replay request
- breakpoints before forwarding
- export as JSON or HAR

### Nice Soon

- QR code for mobile onboarding
- Android helper web page
- body pretty-print for JSON
- host pinning / favorites
- curl export

### Skip Early

- complex rewrite rules
- websocket inspector
- external scripting runtime
- bandwidth throttling
- team sharing / cloud sync

## 3. High-Level Architecture

```text
+-------------------+       +----------------------+
| GUI / Desktop App | ----> | application service  |
+-------------------+       +----------------------+
             \                        |
              \                       v
               \             +----------------------+
                -----------> | easy-charles-core    |
                             +----------------------+
                                        |
                                        v
                             +----------------------+
                             | easy-charles-proxy   |
                             +----------------------+
                                        |
                                        v
                             +----------------------+
                             | network + cert store |
                             +----------------------+

+-------------------+
| easy-charles-cli  |
+-------------------+
          |
          v
 application service / core
```

The key rule is:

**UI never owns capture logic.**

Everything operational should be callable from CLI first, and then reused from GUI.

## 4. Crate Responsibilities

### `easy-charles-core`

Owns:

- session models
- filter language
- storage traits
- event definitions
- shared config structs

Should not own:

- UI code
- OS-specific windowing
- transport implementation details

### `easy-charles-proxy`

Owns:

- socket listeners
- CONNECT handling
- upstream forwarding
- TLS interception pipeline
- certificate generation helpers
- emit captured sessions into storage/events

### `easy-charles-cli`

Owns:

- user-facing commands
- daemon startup
- cert install helpers
- session export / inspect commands

Future desktop app should call the same application layer rather than reimplement proxy control.

## 5. Android-First Onboarding

This is the most important product differentiation.

The fastest path is not “open many settings pages and read docs”.
The fastest path is “show me exactly what to tap”.

Recommended flow:

1. Start proxy.
2. Print host, port, certificate URL, and QR code payload.
3. Serve a local onboarding page at something like `http://<host>:<port>/setup`.
4. That page gives:
   - Wi-Fi proxy instructions
   - CA certificate download button
   - Android version-specific hints
   - test button to confirm interception works

For power users, add optional ADB helpers:

- `adb reverse` for selected workflows
- open Wi-Fi settings guidance
- verify device connectivity

Important note:

Some Android apps use certificate pinning. The MVP should clearly label those failures rather than pretending interception is broken globally.

## 6. CLI-First Design

If CLI support matters later, it should matter now.

Today the CLI ships these commands, all designed to be driven by either a
human at the terminal or an automation agent:

```bash
# Daemon control
ec start [--no-open] [--listen HOST:PORT] [--allow-client SPEC]
         [--upstream-proxy HOST:PORT] [--max-sessions N]
         [--max-body-bytes SIZE] [--max-media-body-bytes SIZE]
         [--max-media-cache-bytes SIZE] [--ready-file PATH]
ec cert export --out ca.pem

# Probes (agent-friendly: --json + graded exit codes 0/2/3)
ec check  [--server HOST:PORT] [--json]
ec status [--server HOST:PORT] [--json]
ec dev    [--server HOST:PORT] [--json]

# Captured-session inspection
ec ls [--host ..] [--method ..] [--status ..] [--status-class ..]
      [--device ..] [--mime ..] [--min-duration-ms ..] [--min-size ..]
      [--since ..] [--until ..] [--json]
ec show --id <id> [--json]
ec body --id <id> --dir req|resp --out PATH
ec clear [--keep <id> ...] [--json]
ec export --format json|har --out capture.har

# Runtime configuration and real-time inspection
ec mock <ls|show|create|update|delete|enable|disable|reorder|export|apply>
ec throttle <show|off|preset|set>
ec watch [--event NAME] [--jsonl]
ec ws <ls|show|watch|export>
```

Aspirational commands not yet implemented:

```bash
ec replay --session <id>      # planned
ec cert install               # planned
```

This pushes the project toward:

- stable config objects
- explicit service boundaries
- machine-readable output (every read command supports `--json`)
- graded exit codes (0 ok / 1 usage / 2 unreachable / 3 daemon error / 4 not found)
- zero prompts, so agents can drive the entire workflow end-to-end

## 7. Data Model

Suggested session shape:

- `id`
- `started_at`
- `duration_ms`
- `client_addr`
- `target_host`
- `target_port`
- `scheme`
- `method`
- `path`
- `status_code`
- `request_headers`
- `request_body`
- `response_headers`
- `response_body`
- `tags`
- `pinned`
- `breakpoint_state`

Store bodies with size limits and lazy persistence so large captures do not freeze the app.

## 8. Recommended Technical Choices

- Runtime: `tokio`
- CLI: `clap`
- HTTP: `hyper` or `axum`-adjacent primitives where useful
- TLS: `rustls`
- Persistence: start with `sled` or `sqlite`, but keep behind traits
- Serialization: `serde`
- Terminal output: `comfy-table` / `ratatui` later if needed

I would avoid building the desktop app directly into the first milestone.
Start with daemon + CLI + helper web UI, then add a shell.

## 9. Suggested Build Order

### Phase 1

- plain HTTP proxy capture
- in-memory session list
- CLI start command

### Phase 2

- CA generation
- HTTPS MITM
- Android helper page

### Phase 3

- replay
- breakpoints
- export

### Phase 4

- desktop shell
- stronger search UX

## 10. Recommendation

If you want this project to stay simple and actually ship, the best first product is:

**“A Rust-based local proxy daemon with a lightweight CLI and an Android setup page.”**

That gives you:

- the core Charles value
- a fast path for Android
- a clean foundation for later GUI support
- no early overinvestment in desktop chrome
