use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn pick_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind 0");
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    port
}

#[test]
fn start_with_ready_file_writes_payload_atomically() {
    let bin = env!("CARGO_BIN_EXE_ec");
    let dir = tempfile::tempdir().expect("tempdir");
    let ready = dir.path().join("ready.json");
    let port = pick_port();
    let listen = format!("127.0.0.1:{port}");

    let mut child = Command::new(bin)
        .args([
            "start",
            "--no-open",
            "--listen",
            &listen,
            "--ready-file",
            ready.to_str().unwrap(),
        ])
        .env("EASY_CHARLES_DATA_DIR", dir.path().join("ec-data"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");

    let deadline = Instant::now() + Duration::from_secs(15);
    let payload = loop {
        if ready.exists() {
            if let Ok(buf) = std::fs::read(&ready) {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf) {
                    break v;
                }
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let mut err = String::new();
            if let Some(mut s) = child.stderr.take() {
                let _ = s.read_to_string(&mut err);
            }
            panic!("ready file did not appear in 15s. stderr was: {err}");
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    let _ = child.kill();
    let _ = child.wait();

    assert_eq!(
        payload["primary_address"],
        serde_json::json!(listen),
        "primary_address mismatch: {payload}"
    );
    assert_eq!(
        payload["listen"],
        serde_json::json!(listen),
        "listen mismatch: {payload}"
    );
    assert_eq!(
        payload["cert_url"],
        serde_json::json!(format!("http://{listen}/cert")),
        "cert_url mismatch: {payload}"
    );
    assert!(payload["pid"].is_u64(), "pid not u64: {payload}");

    let tmp = ready.with_extension("tmp");
    assert!(
        !tmp.exists(),
        "tmp sibling should not exist after atomic rename: {}",
        tmp.display()
    );
}
