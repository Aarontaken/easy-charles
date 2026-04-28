use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{Request, Uri};
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::TokioExecutor;

pub async fn fetch_json<T: serde::de::DeserializeOwned>(server: &str, path: &str) -> Result<T> {
    let body = fetch_text(server, path).await?;
    Ok(serde_json::from_str(&body)?)
}

pub async fn fetch_text(server: &str, path: &str) -> Result<String> {
    let client: Client<HttpConnector, http_body_util::Empty<Bytes>> =
        Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = format!("http://{server}{path}")
        .parse()
        .with_context(|| format!("invalid server address {server}"))?;

    let response = client
        .request(Request::get(uri).body(http_body_util::Empty::new())?)
        .await
        .map_err(|error| anyhow!("failed to contact running easy-charles daemon: {error}"))?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();

    if !status.is_success() {
        return Err(anyhow!(
            "daemon returned {}: {}",
            status,
            String::from_utf8_lossy(&body)
        ));
    }

    Ok(String::from_utf8(body.to_vec())?)
}

/// Minimal `application/x-www-form-urlencoded` encoder for query values.
///
/// We avoid pulling in `percent-encoding` because the only thing we ever
/// pass in are user-provided filters (host, method, path...), which are
/// short ASCII strings.
pub fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}
