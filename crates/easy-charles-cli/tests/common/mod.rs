#![allow(dead_code)]

use std::sync::{Arc, Once};

use easy_charles_core::config::ProxyConfig;
use easy_charles_core::storage::MemorySessionStore;
use easy_charles_proxy::ProxyRuntime;
use rustls::crypto::ring;

static CRYPTO: Once = Once::new();

pub fn install_crypto() {
    CRYPTO.call_once(|| {
        let _ = ring::default_provider().install_default();
    });
}

pub async fn start_runtime() -> std::net::SocketAddr {
    install_crypto();
    let tempdir = tempfile::tempdir().expect("tempdir");
    let config = ProxyConfig {
        listen_addr: "127.0.0.1:0".into(),
        data_dir: tempdir.path().to_path_buf(),
        ..ProxyConfig::default()
    };
    let store = Arc::new(MemorySessionStore::new(config.max_sessions));
    let runtime = ProxyRuntime::new(config, store).expect("runtime");
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let _tempdir = tempdir;
        let _ = runtime
            .run_with_ready(move |addr| {
                let _ = tx.send(addr);
            })
            .await;
    });
    rx.await.expect("ready")
}

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper::{Method, Request, StatusCode, Uri};
use hyper_util::client::legacy::{connect::HttpConnector, Client as LegacyClient};
use hyper_util::rt::TokioExecutor;

pub async fn http(addr: std::net::SocketAddr, method: Method, path: &str) -> (StatusCode, Bytes) {
    let client: LegacyClient<HttpConnector, Empty<Bytes>> =
        LegacyClient::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = format!("http://{addr}{path}").parse().expect("uri");
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .body(Empty::<Bytes>::new())
        .expect("request");
    let resp: hyper::Response<Incoming> = client.request(req).await.expect("request");
    let status = resp.status();
    let body = BodyExt::collect(resp.into_body())
        .await
        .expect("body")
        .to_bytes();
    (status, body)
}
