use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use anyhow::{anyhow, Context, Result};
use easy_charles_core::mock::{MockConfig, MockRule};
use http::{HeaderMap, Method};
use uuid::Uuid;

/// Thread-safe, atomically persisted mock rule repository.
///
/// Reads stay entirely in memory on the request hot path. Mutations clone the
/// small rule set, validate it, persist it atomically, and only then publish it
/// to readers so a disk error never leaves memory and disk out of sync.
pub(crate) struct MockRuleStore {
    rules: RwLock<MockConfig>,
    path: PathBuf,
}

impl MockRuleStore {
    pub(crate) fn load(data_dir: &Path, initial: MockConfig) -> Result<Self> {
        fs::create_dir_all(data_dir)
            .with_context(|| format!("failed to create data dir {}", data_dir.display()))?;
        let path = data_dir.join("mock-rules.json");
        let rules = if !initial.rules.is_empty() {
            initial
        } else if path.exists() {
            let json = fs::read_to_string(&path)
                .with_context(|| format!("failed to read persisted mocks {}", path.display()))?;
            MockConfig::from_json_str(&json).map_err(anyhow::Error::msg)?
        } else {
            MockConfig::default()
        };
        rules.validate().map_err(anyhow::Error::msg)?;

        let store = Self {
            rules: RwLock::new(rules.clone()),
            path,
        };
        store.persist(&rules)?;
        Ok(store)
    }

    pub(crate) fn snapshot(&self) -> MockConfig {
        self.rules
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn find_match(
        &self,
        scheme: &str,
        method: &Method,
        host: &str,
        port: u16,
        path: &str,
        query: Option<&str>,
        headers: &HeaderMap,
    ) -> Option<MockRule> {
        self.rules
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .find_match(scheme, method, host, port, path, query, headers)
            .cloned()
    }

    pub(crate) fn create(&self, mut rule: MockRule) -> Result<MockRule> {
        rule.id = Uuid::new_v4().to_string();
        rule.validate().map_err(anyhow::Error::msg)?;
        self.mutate(|config| config.rules.push(rule.clone()))?;
        Ok(rule)
    }

    pub(crate) fn update(&self, id: &str, mut rule: MockRule) -> Result<Option<MockRule>> {
        rule.id = id.to_string();
        rule.validate().map_err(anyhow::Error::msg)?;
        let mut found = false;
        self.mutate(|config| {
            if let Some(existing) = config.rules.iter_mut().find(|item| item.id == id) {
                *existing = rule.clone();
                found = true;
            }
        })?;
        Ok(found.then_some(rule))
    }

    pub(crate) fn delete(&self, id: &str) -> Result<bool> {
        let mut found = false;
        self.mutate(|config| {
            let before = config.rules.len();
            config.rules.retain(|rule| rule.id != id);
            found = config.rules.len() != before;
        })?;
        Ok(found)
    }

    pub(crate) fn reorder(&self, ids: &[String]) -> Result<MockConfig> {
        let current = self.snapshot();
        if ids.len() != current.rules.len() {
            return Err(anyhow!("reorder ids must contain every rule exactly once"));
        }
        let expected: std::collections::HashSet<_> =
            current.rules.iter().map(|rule| rule.id.as_str()).collect();
        let received: std::collections::HashSet<_> = ids.iter().map(String::as_str).collect();
        if expected != received || received.len() != ids.len() {
            return Err(anyhow!("reorder ids must contain every rule exactly once"));
        }
        self.mutate(|config| {
            let mut reordered = Vec::with_capacity(config.rules.len());
            for id in ids {
                let index = config
                    .rules
                    .iter()
                    .position(|rule| &rule.id == id)
                    .expect("reorder ids validated");
                reordered.push(config.rules.remove(index));
            }
            config.rules = reordered;
        })?;
        Ok(self.snapshot())
    }

    pub(crate) fn replace(&self, config: MockConfig) -> Result<MockConfig> {
        config.validate().map_err(anyhow::Error::msg)?;
        let mut guard = self
            .rules
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.persist(&config)?;
        *guard = config.clone();
        Ok(config)
    }

    fn mutate(&self, apply: impl FnOnce(&mut MockConfig)) -> Result<()> {
        let mut guard = self
            .rules
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut next = guard.clone();
        apply(&mut next);
        next.validate().map_err(anyhow::Error::msg)?;
        self.persist(&next)?;
        *guard = next;
        Ok(())
    }

    fn persist(&self, config: &MockConfig) -> Result<()> {
        let json = serde_json::to_vec_pretty(config)?;
        let tmp = self.path.with_extension("json.tmp");
        let mut file = fs::File::create(&tmp)
            .with_context(|| format!("failed to create {}", tmp.display()))?;
        file.write_all(&json)?;
        file.sync_all()?;
        fs::rename(&tmp, &self.path).with_context(|| {
            format!(
                "failed to atomically replace mock rules {}",
                self.path.display()
            )
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str) -> MockRule {
        serde_json::from_value(serde_json::json!({
            "name": name,
            "match": { "path": "/v1/*" },
            "response": { "json": { "ok": true } }
        }))
        .unwrap()
    }

    #[test]
    fn mutations_persist_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let store = MockRuleStore::load(dir.path(), MockConfig::default()).unwrap();
        let created = store.create(rule("first")).unwrap();
        assert_eq!(store.snapshot().rules.len(), 1);

        let mut changed = created.clone();
        changed.name = "changed".into();
        store.update(&created.id, changed).unwrap().unwrap();
        drop(store);

        let reloaded = MockRuleStore::load(dir.path(), MockConfig::default()).unwrap();
        assert_eq!(reloaded.snapshot().rules[0].name, "changed");
        assert!(reloaded.delete(&created.id).unwrap());
        assert!(reloaded.snapshot().rules.is_empty());
    }

    #[test]
    fn replace_is_atomic_and_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let store = MockRuleStore::load(dir.path(), MockConfig::default()).unwrap();
        let config = MockConfig {
            rules: vec![rule("replacement")],
        };
        store.replace(config).unwrap();
        drop(store);

        let reloaded = MockRuleStore::load(dir.path(), MockConfig::default()).unwrap();
        assert_eq!(reloaded.snapshot().rules[0].name, "replacement");
    }
}
