mod common;

use hyper::Method;

#[tokio::test]
async fn check_against_running_runtime_succeeds() {
    let addr = common::start_runtime().await;
    let (status, body) = common::http(addr, Method::GET, "/check").await;
    assert!(status.is_success(), "status was {status}");
    let v: serde_json::Value = serde_json::from_slice(&body).expect("json body");
    assert_eq!(v["status"], "ok", "expected status=ok, got: {v}");
    assert!(v.get("listen").is_some(), "expected listen field, got: {v}");
}
