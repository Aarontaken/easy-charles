use serde::{Deserialize, Serialize};

/// Runtime throttle configuration, shared behind an `Arc<RwLock<…>>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThrottleConfig {
    /// When `true`, rate-limiting is active.
    pub enabled: bool,
    /// Download limit in bytes per second. `None` = unlimited.
    pub download_bps: Option<u64>,
    /// Upload limit in bytes per second. `None` = unlimited.
    pub upload_bps: Option<u64>,
    /// One-way latency added before forwarding each upstream request.
    #[serde(default)]
    pub latency_ms: Option<u64>,
    /// Name of the active preset, or `"Custom"` when the user has tweaked values.
    pub preset_name: String,
}

impl Default for ThrottleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            download_bps: None,
            upload_bps: None,
            latency_ms: None,
            preset_name: "Off".to_string(),
        }
    }
}

impl ThrottleConfig {
    pub fn off() -> Self {
        Self::default()
    }

    pub fn preset(name: &str) -> Option<Self> {
        match name {
            "2G (EDGE)" => Some(Self {
                enabled: true,
                download_bps: Some(35_000),
                upload_bps: Some(32_000),
                latency_ms: Some(400),
                preset_name: name.to_string(),
            }),
            "3G (HSPA)" => Some(Self {
                enabled: true,
                download_bps: Some(200_000),
                upload_bps: Some(96_000),
                latency_ms: Some(150),
                preset_name: name.to_string(),
            }),
            "4G (LTE)" => Some(Self {
                enabled: true,
                download_bps: Some(12_500_000),
                upload_bps: Some(6_250_000),
                latency_ms: Some(40),
                preset_name: name.to_string(),
            }),
            "Slow WiFi" => Some(Self {
                enabled: true,
                download_bps: Some(1_250_000),
                upload_bps: Some(625_000),
                latency_ms: Some(60),
                preset_name: name.to_string(),
            }),
            "Off" => Some(Self::off()),
            _ => None,
        }
    }

    pub fn presets() -> Vec<Self> {
        ["Off", "2G (EDGE)", "3G (HSPA)", "4G (LTE)", "Slow WiFi"]
            .into_iter()
            .filter_map(Self::preset)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_disabled() {
        let cfg = ThrottleConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.download_bps, None);
        assert_eq!(cfg.upload_bps, None);
        assert_eq!(cfg.latency_ms, None);
    }

    #[test]
    fn throttle_config_serializes_and_deserializes() {
        let cfg = ThrottleConfig {
            enabled: true,
            download_bps: Some(500_000),
            upload_bps: Some(100_000),
            latency_ms: Some(400),
            preset_name: "3G (HSPA)".to_string(),
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains("\"latency_ms\":400"));
        let roundtrip: ThrottleConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, cfg);
    }

    #[test]
    fn named_presets_are_shared_and_stable() {
        let three_g = ThrottleConfig::preset("3G (HSPA)").expect("preset");
        assert!(three_g.enabled);
        assert_eq!(three_g.download_bps, Some(200_000));
        assert_eq!(three_g.upload_bps, Some(96_000));
        assert_eq!(three_g.latency_ms, Some(150));
        assert_eq!(ThrottleConfig::preset("unknown"), None);
    }
}
