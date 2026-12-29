use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Daemon {
    child: Child,
    server: String,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn pick_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 0");
    listener.local_addr().expect("local addr").port()
}

fn start_daemon(workdir: &std::path::Path) -> Daemon {
    let port = pick_port();
    start_daemon_on_port(workdir, port)
}

fn start_daemon_on_port(workdir: &std::path::Path, port: u16) -> Daemon {
    let bin = env!("CARGO_BIN_EXE_ec");
    let server = format!("127.0.0.1:{port}");
    let ready = workdir.join("ready.json");
    let child = Command::new(bin)
        .args([
            "start",
            "--no-open",
            "--listen",
            &server,
            "--ready-file",
            ready.to_str().expect("ready path"),
        ])
        .current_dir(workdir)
        .env("EASY_CHARLES_DATA_DIR", workdir.join("ec-data"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn daemon");

    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "daemon did not become ready");
        std::thread::sleep(Duration::from_millis(50));
    }
    Daemon { child, server }
}

fn run(workdir: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ec"))
        .args(args)
        .current_dir(workdir)
        .output()
        .expect("run ec")
}

#[test]
fn management_commands_cover_existing_daemon_apis() {
    let dir = tempfile::tempdir().expect("tempdir");
    let daemon = start_daemon(dir.path());

    let list = run(
        dir.path(),
        &[
            "ls",
            "--server",
            &daemon.server,
            "--status-class",
            "5",
            "--device",
            "127.0.0.1",
            "--mime",
            "application/json",
            "--min-size",
            "1k",
            "--json",
        ],
    );
    assert!(
        list.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&list.stdout).unwrap(),
        serde_json::json!([])
    );

    let throttle = run(
        dir.path(),
        &[
            "throttle",
            "preset",
            "3g",
            "--server",
            &daemon.server,
            "--json",
        ],
    );
    assert!(
        throttle.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&throttle.stderr)
    );
    let throttle: serde_json::Value = serde_json::from_slice(&throttle.stdout).unwrap();
    assert_eq!(throttle["preset_name"], "3G (HSPA)");
    assert_eq!(throttle["download_bps"], 200_000);

    let mocks_file = dir.path().join("rules.json");
    std::fs::write(
        &mocks_file,
        serde_json::to_vec_pretty(&serde_json::json!({
            "rules": [
                {
                    "id": "reorder /?%",
                    "name": "CLI rule",
                    "enabled": true,
                    "match": { "host": "api.example.com", "path": "/v1/*" },
                    "response": { "status": 201, "json": { "ok": true } }
                },
                {
                    "id": "reorder",
                    "name": "Reserved route name",
                    "enabled": false,
                    "match": { "path": "/never" },
                    "response": { "status": 204 }
                }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let apply = run(
        dir.path(),
        &[
            "mock",
            "apply",
            "--file",
            mocks_file.to_str().unwrap(),
            "--server",
            &daemon.server,
            "--json",
        ],
    );
    assert!(
        apply.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&apply.stderr)
    );
    let applied: serde_json::Value = serde_json::from_slice(&apply.stdout).unwrap();
    assert_eq!(applied["active_count"], 1);
    assert_eq!(applied["rules"][0]["id"], "reorder /?%");

    let mut proxy = std::net::TcpStream::connect(&daemon.server).expect("connect proxy");
    proxy
        .write_all(
            b"GET http://api.example.com/v1/test HTTP/1.1\r\nHost: api.example.com\r\nConnection: close\r\n\r\n",
        )
        .expect("write proxied request");
    let mut response = String::new();
    proxy.read_to_string(&mut response).expect("read response");
    assert!(response.starts_with("HTTP/1.1 201"), "{response}");

    let captured = run(
        dir.path(),
        &[
            "ls",
            "--host",
            "api.example.com",
            "--server",
            &daemon.server,
            "--json",
        ],
    );
    assert!(captured.status.success());
    let captured: serde_json::Value = serde_json::from_slice(&captured.stdout).unwrap();
    let captured_id = captured[0]["id"].as_str().expect("captured id");
    let body_file = dir.path().join("response.json");
    let body = run(
        dir.path(),
        &[
            "body",
            "--id",
            captured_id,
            "--dir",
            "resp",
            "--out",
            body_file.to_str().unwrap(),
            "--server",
            &daemon.server,
        ],
    );
    assert!(
        body.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&body.stderr)
    );
    let downloaded: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&body_file).unwrap()).unwrap();
    assert_eq!(downloaded["ok"], true);

    let disable = run(
        dir.path(),
        &[
            "mock",
            "disable",
            "--id",
            "reorder /?%",
            "--server",
            &daemon.server,
            "--json",
        ],
    );
    assert!(
        disable.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&disable.stderr)
    );
    let disabled: serde_json::Value = serde_json::from_slice(&disable.stdout).unwrap();
    assert_eq!(disabled["enabled"], false);

    let enable_reserved = run(
        dir.path(),
        &[
            "mock",
            "enable",
            "--id",
            "reorder",
            "--server",
            &daemon.server,
            "--json",
        ],
    );
    assert!(
        enable_reserved.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&enable_reserved.stderr)
    );
    let enabled: serde_json::Value = serde_json::from_slice(&enable_reserved.stdout).unwrap();
    assert_eq!(enabled["enabled"], true);

    let clear = run(
        dir.path(),
        &[
            "clear",
            "--keep",
            captured_id,
            "--server",
            &daemon.server,
            "--json",
        ],
    );
    assert!(
        clear.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&clear.stderr)
    );
    let cleared: serde_json::Value = serde_json::from_slice(&clear.stdout).unwrap();
    assert_eq!(cleared["cleared"], 0);
    assert_eq!(cleared["kept"], 1);

    let clear_human = run(dir.path(), &["clear", "--server", &daemon.server]);
    assert!(clear_human.status.success());
    assert_eq!(
        String::from_utf8(clear_human.stdout).unwrap(),
        "cleared 1 sessions\n"
    );

    let ws = run(
        dir.path(),
        &["ws", "ls", "--server", &daemon.server, "--json"],
    );
    assert!(
        ws.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ws.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&ws.stdout).unwrap(),
        serde_json::json!([])
    );

    let missing_body = run(
        dir.path(),
        &[
            "body",
            "--id",
            "missing",
            "--dir",
            "resp",
            "--out",
            "body.bin",
            "--server",
            &daemon.server,
        ],
    );
    assert_eq!(missing_body.status.code(), Some(4));
}

#[test]
fn invalid_rfc3339_filter_is_rejected_by_cli() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run(dir.path(), &["ls", "--since", "not-a-timestamp"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("RFC3339"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn watch_does_not_retry_permanent_request_errors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut watch = Command::new(env!("CARGO_BIN_EXE_ec"))
        .args(["watch", "--server", "not a valid address"])
        .current_dir(dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn watch");

    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        if let Some(status) = watch.try_wait().expect("watch status") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = watch.kill();
            let _ = watch.wait();
            panic!("watch retried a permanent URI error");
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    assert_eq!(status.code(), Some(1));
}

#[test]
fn watch_retries_until_daemon_becomes_available() {
    let dir = tempfile::tempdir().expect("tempdir");
    let port = pick_port();
    let server = format!("127.0.0.1:{port}");
    let mut watch = Command::new(env!("CARGO_BIN_EXE_ec"))
        .args([
            "watch", "--event", "snapshot", "--jsonl", "--server", &server,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn watch");
    let stdout = watch.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });

    std::thread::sleep(Duration::from_millis(300));
    assert!(
        watch.try_wait().unwrap().is_none(),
        "watch exited before daemon started"
    );
    let _daemon = start_daemon_on_port(dir.path(), port);
    let line = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("snapshot after daemon starts");
    let _ = watch.kill();
    let _ = watch.wait();
    let event: serde_json::Value = serde_json::from_str(line.trim()).expect("jsonl event");
    assert_eq!(event["event"], "snapshot");
}

#[test]
fn interrupted_body_download_preserves_existing_destination() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let server = listener.local_addr().unwrap().to_string();
    let server_thread = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("accept");
        let mut request = [0u8; 2048];
        let _ = socket.read(&mut request);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
            .expect("partial response");
    });

    let dir = tempfile::tempdir().expect("tempdir");
    let destination = dir.path().join("body.bin");
    std::fs::write(&destination, b"original").unwrap();
    let output = run(
        dir.path(),
        &[
            "body",
            "--id",
            "session",
            "--dir",
            "resp",
            "--out",
            destination.to_str().unwrap(),
            "--server",
            &server,
        ],
    );
    server_thread.join().unwrap();
    assert!(
        !output.status.success(),
        "partial download unexpectedly succeeded"
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"original");
}

#[test]
fn watch_emits_jsonl_snapshot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let daemon = start_daemon(dir.path());
    let mut watch = Command::new(env!("CARGO_BIN_EXE_ec"))
        .args([
            "watch",
            "--event",
            "snapshot",
            "--jsonl",
            "--no-reconnect",
            "--server",
            &daemon.server,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn watch");
    let stdout = watch.stdout.take().expect("stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    let line = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("snapshot line within timeout");
    let _ = watch.kill();
    let _ = watch.wait();

    let event: serde_json::Value = serde_json::from_str(line.trim()).expect("jsonl event");
    assert_eq!(event["event"], "snapshot");
    assert!(event["data"]["sessions"].is_array());
    assert!(event["data"]["devices"].is_array());
}
