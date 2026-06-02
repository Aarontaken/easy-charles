use serde::{Deserialize, Serialize};

/// A named bandwidth preset.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThrottlePreset {
    pub name: String,
    /// Bytes per second download limit. `None` = unlimited.
    pub download_bps: Option<u64>,
    /// Bytes per second upload limit. `None` = unlimited.
    pub upload_bps: Option<u64>,
}

impl ThrottlePreset {
    pub fn all() -> Vec<Self> {
        vec![
            Self { name: "Off".into(),        download_bps: None,      upload_bps: None },
            Self { name: "2G (EDGE)".into(),   download_bps: Some(296 * 1000 / 8), upload_bps: Some(236 * 1000 / 8) },
            Self { name: "3G (HSPA)".into(),   download_bps: Some(7_200 * 1000 / 8), upload_bps: Some(2_000 * 1000 / 8) },
            Self { name: "4G (LTE)".into(),    download_bps: Some(100_000 * 1000 / 8), upload_bps: Some(50_000 * 1000 / 8) },
            Self { name: "Slow WiFi".into(),   download_bps: Some(10_000 * 1000 / 8), upload_bps: Some(5_000 * 1000 / 8) },
            Self { name: "Custom".into(),      download_bps: Some(100_000), upload_bps: Some(50_000) },
        ]
    }
}

/// Runtime throttle configuration, shared behind an `Arc<RwLock<…>>`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ThrottleConfig {
    /// When `true`, rate-limiting is active.
    pub enabled: bool,
    /// Download limit in bytes per second. `None` = unlimited.
    pub download_bps: Option<u64>,
    /// Upload limit in bytes per second. `None` = unlimited.
    pub upload_bps: Option<u64>,
    /// Name of the active preset, or `"Custom"` when the user has tweaked values.
    pub preset_name: String,
}

impl Default for ThrottleConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            download_bps: None,
            upload_bps: None,
            preset_name: "Off".to_string(),
        }
    }
}

impl ThrottleConfig {
    /// Select a preset by name, returning the new config (enabled=true if
    /// the preset has any limit, false if "Off").
    pub fn from_preset(name: &str) -> Option<Self> {
        ThrottlePreset::all()
            .into_iter()
            .find(|p| p.name == name)
            .map(|p| Self {
                enabled: p.download_bps.is_some() || p.upload_bps.is_some(),
                download_bps: p.download_bps,
                upload_bps: p.upload_bps,
                preset_name: p.name,
            })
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
    }

    #[test]
    fn preset_off_has_no_limits() {
        let cfg = ThrottleConfig::from_preset("Off").unwrap();
        assert!(!cfg.enabled);
        assert_eq!(cfg.download_bps, None);
        assert_eq!(cfg.upload_bps, None);
    }

    #[test]
    fn preset_2g_has_sensible_limits() {
        let cfg = ThrottleConfig::from_preset("2G (EDGE)").unwrap();
        assert!(cfg.enabled);
        assert!(cfg.download_bps.unwrap() > 0);
        assert!(cfg.upload_bps.unwrap() > 0);
    }

    #[test]
    fn preset_4g_has_higher_limits_than_2g() {
        let g2 = ThrottleConfig::from_preset("2G (EDGE)").unwrap();
        let g4 = ThrottleConfig::from_preset("4G (LTE)").unwrap();
        assert!(g4.download_bps.unwrap() > g2.download_bps.unwrap());
    }

    #[test]
    fn unknown_preset_returns_none() {
        assert!(ThrottleConfig::from_preset("8G").is_none());
    }

    #[test]
    fn custom_preset_exists() {
        let cfg = ThrottleConfig::from_preset("Custom").unwrap();
        assert_eq!(cfg.preset_name, "Custom");
        assert!(cfg.enabled);
    }

    #[test]
    fn throttle_config_serializes_and_deserializes() {
        let cfg = ThrottleConfig {
            enabled: true,
            download_bps: Some(500_000),
            upload_bps: Some(100_000),
            preset_name: "3G (HSPA)".to_string(),
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let roundtrip: ThrottleConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, cfg);
    }
}
