use std::collections::BTreeMap;

use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Declarative mock configuration loaded by the CLI and reusable by other
/// frontends. Rules are evaluated from top to bottom; the first match wins.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockConfig {
    #[serde(default)]
    pub rules: Vec<MockRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockRule {
    #[serde(default = "new_rule_id")]
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(rename = "match")]
    pub request: MockRequestMatcher,
    pub response: MockResponse,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockRequestMatcher {
    pub scheme: Option<String>,
    pub method: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    /// Glob pattern matched against the URL path only. `*` matches zero or
    /// more characters and `?` matches one character.
    pub path: Option<String>,
    /// Optional glob pattern matched against the raw query string without `?`.
    pub query: Option<String>,
    /// Header names are case-insensitive. Values use the same glob syntax.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MockResponse {
    #[serde(default = "default_status")]
    pub status: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// UTF-8 response body. Mutually exclusive with `json`.
    pub body: Option<String>,
    /// JSON response body. Mutually exclusive with `body`.
    pub json: Option<serde_json::Value>,
    #[serde(default)]
    pub delay_ms: u64,
}

fn default_true() -> bool {
    true
}

fn new_rule_id() -> String {
    Uuid::new_v4().to_string()
}

fn default_status() -> u16 {
    200
}

impl MockConfig {
    pub fn from_json_str(input: &str) -> Result<Self, String> {
        let config: Self =
            serde_json::from_str(input).map_err(|error| format!("invalid mock JSON: {error}"))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        for (index, rule) in self.rules.iter().enumerate() {
            rule.validate()
                .map_err(|error| format!("mock rule #{}: {error}", index + 1))?;
            if !ids.insert(rule.id.as_str()) {
                return Err(format!(
                    "mock rule #{}: duplicate id '{}'",
                    index + 1,
                    rule.id
                ));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn find_match<'a>(
        &'a self,
        scheme: &str,
        method: &Method,
        host: &str,
        port: u16,
        path: &str,
        query: Option<&str>,
        headers: &HeaderMap,
    ) -> Option<&'a MockRule> {
        self.rules.iter().find(|rule| {
            rule.enabled
                && rule
                    .request
                    .matches(scheme, method, host, port, path, query, headers)
        })
    }
}

impl MockRule {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("id must not be empty".to_string());
        }
        if self.name.trim().is_empty() {
            return Err("name must not be empty".to_string());
        }
        self.request.validate()?;
        self.response.validate()
    }
}

impl MockRequestMatcher {
    fn validate(&self) -> Result<(), String> {
        if let Some(scheme) = &self.scheme {
            if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
                return Err(format!(
                    "unsupported scheme '{scheme}' (expected http or https)"
                ));
            }
        }
        if let Some(method) = &self.method {
            method
                .parse::<Method>()
                .map_err(|_| format!("invalid HTTP method '{method}'"))?;
        }
        for name in self.headers.keys() {
            name.parse::<HeaderName>()
                .map_err(|_| format!("invalid request header name '{name}'"))?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn matches(
        &self,
        scheme: &str,
        method: &Method,
        host: &str,
        port: u16,
        path: &str,
        query: Option<&str>,
        headers: &HeaderMap,
    ) -> bool {
        if self
            .scheme
            .as_deref()
            .is_some_and(|expected| !expected.eq_ignore_ascii_case(scheme))
        {
            return false;
        }
        if self
            .method
            .as_deref()
            .is_some_and(|expected| !expected.eq_ignore_ascii_case(method.as_str()))
        {
            return false;
        }
        if self.host.as_deref().is_some_and(|pattern| {
            !wildcard_match(&pattern.to_ascii_lowercase(), &host.to_ascii_lowercase())
        }) {
            return false;
        }
        if self.port.is_some_and(|expected| expected != port) {
            return false;
        }
        if self
            .path
            .as_deref()
            .is_some_and(|pattern| !wildcard_match(pattern, path))
        {
            return false;
        }
        if self
            .query
            .as_deref()
            .is_some_and(|pattern| !wildcard_match(pattern, query.unwrap_or_default()))
        {
            return false;
        }
        self.headers.iter().all(|(name, pattern)| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| wildcard_match(pattern, value))
        })
    }
}

impl MockResponse {
    fn validate(&self) -> Result<(), String> {
        let status = StatusCode::from_u16(self.status)
            .map_err(|_| format!("invalid response status {}", self.status))?;
        if status.is_informational() {
            return Err(format!(
                "response status {} is informational and cannot be a final mock response",
                self.status
            ));
        }
        if self.body.is_some() && self.json.is_some() {
            return Err("response may contain only one of 'body' or 'json'".to_string());
        }
        for (name, value) in &self.headers {
            let parsed_name = name
                .parse::<HeaderName>()
                .map_err(|_| format!("invalid response header name '{name}'"))?;
            value
                .parse::<HeaderValue>()
                .map_err(|_| format!("invalid value for response header '{name}'"))?;
            if parsed_name == http::header::CONTENT_LENGTH
                || parsed_name == http::header::TRANSFER_ENCODING
            {
                return Err(format!(
                    "response header '{name}' is managed by easy-charles and must be omitted"
                ));
            }
        }
        Ok(())
    }

    pub fn body_bytes(&self) -> Vec<u8> {
        if let Some(json) = &self.json {
            serde_json::to_vec_pretty(json).unwrap_or_default()
        } else {
            self.body.clone().unwrap_or_default().into_bytes()
        }
    }
}

/// Small dependency-free glob matcher used for hosts, paths, queries and
/// header values. Matching is anchored to the whole input.
fn wildcard_match(pattern: &str, value: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let value: Vec<char> = value.chars().collect();
    let mut previous = vec![false; value.len() + 1];
    previous[0] = true;

    for token in pattern {
        let mut current = vec![false; value.len() + 1];
        if token == '*' {
            current[0] = previous[0];
            for index in 1..=value.len() {
                current[index] = previous[index] || current[index - 1];
            }
        } else {
            for index in 1..=value.len() {
                current[index] = previous[index - 1] && (token == '?' || token == value[index - 1]);
            }
        }
        previous = current;
    }

    previous[value.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_matches_first_enabled_rule() {
        let config = MockConfig::from_json_str(
            r#"{
              "rules": [
                {
                  "name": "disabled",
                  "enabled": false,
                  "match": { "host": "api.example.com", "path": "/v1/*" },
                  "response": { "status": 500 }
                },
                {
                  "name": "user detail",
                  "match": {
                    "scheme": "https",
                    "method": "GET",
                    "host": "*.example.com",
                    "path": "/v1/users/?",
                    "query": "source=*",
                    "headers": { "x-flavor": "mock-*" }
                  },
                  "response": { "json": { "id": 7 } }
                }
              ]
            }"#,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-flavor", HeaderValue::from_static("mock-dev"));

        let matched = config
            .find_match(
                "https",
                &Method::GET,
                "api.example.com",
                443,
                "/v1/users/7",
                Some("source=android"),
                &headers,
            )
            .unwrap();
        assert_eq!(matched.name, "user detail");
    }

    #[test]
    fn rejects_ambiguous_body_and_managed_headers() {
        let both = MockConfig::from_json_str(
            r#"{"rules":[{"name":"x","match":{},"response":{"body":"x","json":{}}}]}"#,
        );
        assert!(both.unwrap_err().contains("only one"));

        let managed = MockConfig::from_json_str(
            r#"{"rules":[{"name":"x","match":{},"response":{"headers":{"content-length":"2"}}}]}"#,
        );
        assert!(managed.unwrap_err().contains("managed"));

        let informational = MockConfig::from_json_str(
            r#"{"rules":[{"name":"x","match":{},"response":{"status":101}}]}"#,
        );
        assert!(informational.unwrap_err().contains("informational"));
    }

    #[test]
    fn wildcard_is_anchored() {
        assert!(wildcard_match("/v1/*", "/v1/users/1"));
        assert!(!wildcard_match("/v1/*", "/api/v1/users/1"));
        assert!(wildcard_match("file-?.json", "file-a.json"));
    }
}
