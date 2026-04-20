use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ProxyConfig {
    pub listen_addr: String,
    pub max_body_bytes: usize,
    pub max_sessions: usize,
    pub data_dir: PathBuf,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0:8888".to_string(),
            max_body_bytes: 1024 * 1024,
            max_sessions: 5_000,
            data_dir: PathBuf::from(".easy-charles"),
        }
    }
}
