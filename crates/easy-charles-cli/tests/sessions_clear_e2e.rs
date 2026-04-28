mod common;

use hyper::Method;

#[tokio::test]
async fn sessions_clear_returns_cleared_count() {
    let addr = common::start_runtime().await;
    let (status, body) = common::http(addr, Method::DELETE, "/__easy_charles_api/sessions").await;
    assert!(status.is_success(), "status was {status}");
    let v: serde_json::Value = serde_json::from_slice(&body).expect("json body");
    assert!(
        v.get("cleared").and_then(|x| x.as_u64()).is_some(),
        "expected `cleared` field with u64 value, got: {v}"
    );
}
