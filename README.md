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

- `crates/easy-charles-core`: shared domain models and capture abstractions
- `crates/easy-charles-proxy`: proxy runtime and MITM pipeline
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

This repository now includes a working Rust workspace with:

- a CLI for start, cert export, and session inspection
- a minimal browser-based session viewer at `/app`
- an Android-oriented setup page at `/setup`
