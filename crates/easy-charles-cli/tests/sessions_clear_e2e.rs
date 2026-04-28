mod common;

#[tokio::test]
async fn sessions_clear_returns_cleared_count() {
    let addr = common::start_runtime().await;

    let client: hyper_util::client::legacy::Client<
        hyper_util::client::legacy::connect::HttpConnector,
        http_body_util::Empty<bytes::Bytes>,
    > = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build(hyper_util::client::legacy::connect::HttpConnector::new());
    let uri: hyper::Uri = format!("http://{addr}/__easy_charles_api/sessions")
        .parse()
        .unwrap();
    let req = hyper::Request::builder()
        .method(hyper::Method::DELETE)
        .uri(uri)
        .body(http_body_util::Empty::new())
        .unwrap();
    let resp = client.request(req).await.expect("request");
    assert!(resp.status().is_success(), "status was {}", resp.status());
    let body = http_body_util::BodyExt::collect(resp.into_body())
        .await
        .unwrap()
        .to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(
        v.get("cleared").and_then(|x| x.as_u64()).is_some(),
        "expected `cleared` field with u64 value, got: {v}"
    );
}
