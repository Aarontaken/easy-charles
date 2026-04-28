use bytes::Bytes;
use http_body_util::BodyExt;
use hyper::{Method, Request, Uri};
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::TokioExecutor;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("could not reach easy-charles daemon at {server}: {source}")]
    Unreachable {
        server: String,
        #[source]
        source: anyhow::Error,
    },
    #[error("daemon returned {status}: {body}")]
    HttpStatus { status: u16, body: String },
    #[error("resource not found: {path}")]
    NotFound { path: String },
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub async fn fetch_json<T: serde::de::DeserializeOwned>(
    server: &str,
    path: &str,
) -> Result<T, ClientError> {
    let body = fetch_text(server, path).await?;
    serde_json::from_str(&body).map_err(|e| ClientError::Other(e.into()))
}

pub async fn fetch_text(server: &str, path: &str) -> Result<String, ClientError> {
    let client: Client<HttpConnector, http_body_util::Empty<Bytes>> =
        Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = build_uri(server, path)?;

    let response = client
        .request(
            Request::get(uri)
                .body(http_body_util::Empty::new())
                .map_err(|e| ClientError::Other(e.into()))?,
        )
        .await
        .map_err(|e| ClientError::Unreachable {
            server: server.to_string(),
            source: anyhow::anyhow!(e),
        })?;
    handle_response(response, path).await
}

#[allow(dead_code)] // wired up by a later task; keep here so client.rs owns all HTTP verbs.
pub async fn delete_text(server: &str, path: &str) -> Result<String, ClientError> {
    let client: Client<HttpConnector, http_body_util::Empty<Bytes>> =
        Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = build_uri(server, path)?;
    let req = Request::builder()
        .method(Method::DELETE)
        .uri(uri)
        .body(http_body_util::Empty::new())
        .map_err(|e| ClientError::Other(e.into()))?;
    let response = client
        .request(req)
        .await
        .map_err(|e| ClientError::Unreachable {
            server: server.to_string(),
            source: anyhow::anyhow!(e),
        })?;
    handle_response(response, path).await
}

fn build_uri(server: &str, path: &str) -> Result<Uri, ClientError> {
    format!("http://{server}{path}")
        .parse::<Uri>()
        .map_err(|e| ClientError::Other(anyhow::anyhow!("invalid server address {server}: {e}")))
}

async fn handle_response(
    response: hyper::Response<hyper::body::Incoming>,
    path: &str,
) -> Result<String, ClientError> {
    let status = response.status();
    let body = response
        .into_body()
        .collect()
        .await
        .map_err(|e| ClientError::Other(anyhow::anyhow!(e.to_string())))?
        .to_bytes();
    let body_str = String::from_utf8_lossy(&body).to_string();

    if status.as_u16() == 404 {
        return Err(ClientError::NotFound {
            path: path.to_string(),
        });
    }
    if !status.is_success() {
        return Err(ClientError::HttpStatus {
            status: status.as_u16(),
            body: body_str,
        });
    }
    Ok(body_str)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fetch_text_unreachable_returns_unreachable_variant() {
        let err = fetch_text("127.0.0.1:1", "/check").await.unwrap_err();
        assert!(matches!(err, ClientError::Unreachable { .. }), "got {err:?}");
    }

    #[test]
    fn url_encode_keeps_unreserved_chars() {
        assert_eq!(url_encode("api.example.com"), "api.example.com");
        assert_eq!(url_encode("hello world"), "hello%20world");
    }
}
