mod common;

use std::sync::Arc;

use easy_charles_core::config::ProxyConfig;
use easy_charles_core::mock::MockConfig;
use easy_charles_core::storage::{MemorySessionStore, SessionStore};
use easy_charles_proxy::ProxyRuntime;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn matching_request_returns_mock_without_upstream_and_is_captured() {
    common::install_crypto();
    let mocks = MockConfig::from_json_str(
        r#"{
          "rules": [{
            "name": "offline user",
            "match": {
              "scheme": "http",
              "method": "GET",
              "host": "does-not-exist.invalid",
              "path": "/users/*"
            },
            "response": {
              "status": 201,
              "json": { "id": 42, "mocked": true }
            }
          }]
        }"#,
    )
    .unwrap();
    let tempdir = tempfile::tempdir().unwrap();
    let config = ProxyConfig {
        listen_addr: "127.0.0.1:0".into(),
        data_dir: tempdir.path().to_path_buf(),
        mocks,
        ..ProxyConfig::default()
    };
    let store = Arc::new(MemorySessionStore::new(10));
    let runtime = ProxyRuntime::new(config, store.clone()).unwrap();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        runtime
            .run_with_ready(move |addr| {
                let _ = ready_tx.send(addr);
            })
            .await
    });
    let addr = ready_rx.await.unwrap();

    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            b"GET http://does-not-exist.invalid/users/42 HTTP/1.1\r\n\
              Host: does-not-exist.invalid\r\n\
              Connection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response = String::from_utf8(response).unwrap();

    assert!(response.starts_with("HTTP/1.1 201"), "{response}");
    assert!(response.contains("x-easy-charles-mock: true"), "{response}");
    assert!(response.contains(r#""mocked": true"#), "{response}");

    let sessions = store.all();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].host, "does-not-exist.invalid");
    assert_eq!(sessions[0].status_code, Some(201));
    assert_eq!(sessions[0].response_body_preview.size, 32);

    task.abort();
}
