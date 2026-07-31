use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::CONTENT_TYPE;
use hyper::{Method, Request, Response, Uri};
use hyper_util::client::legacy::{connect::HttpConnector, Client};
use hyper_util::rt::TokioExecutor;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("could not reach ec daemon at {server}: {source}")]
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
    request_json::<(), T>(server, Method::GET, path, None).await
}

pub async fn fetch_text(server: &str, path: &str) -> Result<String, ClientError> {
    request_text(server, Method::GET, path, None, None).await
}

pub async fn request_json<TReq, TResp>(
    server: &str,
    method: Method,
    path: &str,
    body: Option<&TReq>,
) -> Result<TResp, ClientError>
where
    TReq: serde::Serialize + ?Sized,
    TResp: serde::de::DeserializeOwned,
{
    let encoded = body
        .map(serde_json::to_vec)
        .transpose()
        .map_err(|error| ClientError::Other(error.into()))?;
    let raw = request_text(server, method, path, encoded, Some("application/json")).await?;
    serde_json::from_str(&raw).map_err(|error| ClientError::Other(error.into()))
}

pub async fn request_text(
    server: &str,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
) -> Result<String, ClientError> {
    let response = request_stream(server, method, path, body, content_type).await?;
    let bytes = response
        .into_body()
        .collect()
        .await
        .map_err(|error| ClientError::Other(anyhow::anyhow!(error.to_string())))?
        .to_bytes();
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub async fn request_stream(
    server: &str,
    method: Method,
    path: &str,
    body: Option<Vec<u8>>,
    content_type: Option<&str>,
) -> Result<Response<Incoming>, ClientError> {
    let client: Client<HttpConnector, Full<Bytes>> =
        Client::builder(TokioExecutor::new()).build(HttpConnector::new());
    let uri: Uri = build_uri(server, path)?;
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(content_type) = content_type {
        builder = builder.header(CONTENT_TYPE, content_type);
    }
    let request = builder
        .body(Full::new(Bytes::from(body.unwrap_or_default())))
        .map_err(|error| ClientError::Other(error.into()))?;
    let response = client
        .request(request)
        .await
        .map_err(|error| ClientError::Unreachable {
            server: server.to_string(),
            source: anyhow::anyhow!(error),
        })?;
    handle_response_status(response, path).await
}

fn build_uri(server: &str, path: &str) -> Result<Uri, ClientError> {
    format!("http://{server}{path}")
        .parse::<Uri>()
        .map_err(|error| {
            ClientError::Other(anyhow::anyhow!("invalid server address {server}: {error}"))
        })
}

async fn handle_response_status(
    response: Response<Incoming>,
    path: &str,
) -> Result<Response<Incoming>, ClientError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response
        .into_body()
        .collect()
        .await
        .map_err(|error| ClientError::Other(anyhow::anyhow!(error.to_string())))?
        .to_bytes();
    let body = String::from_utf8_lossy(&body).into_owned();
    if status.as_u16() == 404 {
        return Err(ClientError::NotFound {
            path: path.to_string(),
        });
    }
    Err(ClientError::HttpStatus {
        status: status.as_u16(),
        body,
    })
}

/// Minimal `application/x-www-form-urlencoded` encoder for query values.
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
        assert!(
            matches!(err, ClientError::Unreachable { .. }),
            "got {err:?}"
        );
    }

    #[test]
    fn url_encode_keeps_unreserved_chars() {
        assert_eq!(url_encode("api.example.com"), "api.example.com");
        assert_eq!(url_encode("hello world"), "hello%20world");
    }
}
