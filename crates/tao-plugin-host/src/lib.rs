//! Minimal v1 plugin host: manifest loading, search matching and storage validation.
//!
//! Installation, signatures, custom protocols and permission prompts follow in
//! later milestones.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tao_core::{ResultItem, ResultKind, text_match_score};

pub const MAX_STORAGE_KEY_BYTES: usize = 256;
pub const MAX_STORAGE_VALUE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub entry: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub icon: Option<String>,
}

#[derive(Debug, Clone)]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub dir: PathBuf,
    pub html: String,
    name_lower: String,
    keywords_lower: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct PluginRegistry {
    plugins: Vec<InstalledPlugin>,
}

impl PluginRegistry {
    pub fn load(root: &Path) -> Self {
        Self {
            plugins: load_plugins(root),
        }
    }

    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    pub fn get(&self, id: &str) -> Option<&InstalledPlugin> {
        self.plugins.iter().find(|plugin| plugin.manifest.id == id)
    }

    pub fn search(&self, query: &str, allow_empty: bool, limit: usize) -> Vec<ResultItem> {
        let query = query.trim().to_lowercase();
        if query.is_empty() && !allow_empty {
            return Vec::new();
        }

        self.plugins
            .iter()
            .filter_map(|plugin| {
                let score =
                    text_match_score(&plugin.name_lower, &query, Some(300.0), 900.0, 750.0, 600.0)
                        .or_else(|| {
                            plugin
                                .keywords_lower
                                .iter()
                                .any(|keyword| keyword.contains(&query))
                                .then_some(600.0)
                        })?;

                let subtitle = if plugin.manifest.description.is_empty() {
                    format!("插件 · v{}", plugin.manifest.version)
                } else {
                    plugin.manifest.description.clone()
                };

                Some(ResultItem {
                    id: format!("plugin:{}", plugin.manifest.id),
                    kind: ResultKind::Plugin,
                    title: plugin.manifest.name.clone(),
                    subtitle,
                    hint: "进入 ↩".to_owned(),
                    icon: None,
                    score,
                })
            })
            .take(limit)
            .collect()
    }

    pub fn validate_storage_key(&self, plugin_id: &str, key: &str) -> Result<(), &'static str> {
        if self.get(plugin_id).is_none() {
            return Err("插件不存在");
        }
        if key.is_empty() || key.len() > MAX_STORAGE_KEY_BYTES {
            return Err("无效的 storage key");
        }
        Ok(())
    }

    pub fn validate_storage_write(
        &self,
        plugin_id: &str,
        key: &str,
        value: &str,
    ) -> Result<(), &'static str> {
        self.validate_storage_key(plugin_id, key)?;
        if value.len() > MAX_STORAGE_VALUE_BYTES {
            return Err("storage value 超过 64KB");
        }
        Ok(())
    }
}

pub fn load_plugins(root: &Path) -> Vec<InstalledPlugin> {
    let Ok(read_dir) = std::fs::read_dir(root) else {
        return Vec::new();
    };

    let mut plugins = Vec::new();

    for entry in read_dir.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }

        let Ok(manifest_text) = std::fs::read_to_string(dir.join("plugin.json")) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<PluginManifest>(&manifest_text) else {
            continue;
        };

        if !valid_id(&manifest.id) || manifest.name.trim().is_empty() {
            continue;
        }

        let Ok(root_canonical) = std::fs::canonicalize(&dir) else {
            continue;
        };
        let Ok(entry_canonical) = std::fs::canonicalize(dir.join(&manifest.entry)) else {
            continue;
        };
        if !entry_canonical.starts_with(&root_canonical) {
            continue;
        }

        let Ok(html) = std::fs::read_to_string(&entry_canonical) else {
            continue;
        };

        let name_lower = manifest.name.to_lowercase();
        let keywords_lower = manifest
            .keywords
            .iter()
            .map(|keyword| keyword.to_lowercase())
            .collect();

        plugins.push(InstalledPlugin {
            manifest,
            dir: root_canonical,
            html,
            name_lower,
            keywords_lower,
        });
    }

    plugins.sort_by(|left, right| left.manifest.name.cmp(&right.manifest.name));
    plugins
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ".-_".contains(character))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tao_core::now_secs;

    fn temp_plugin_root(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "tao-plugin-{tag}-{}-{}",
            std::process::id(),
            now_secs()
        ))
    }

    #[test]
    fn validates_plugin_ids() {
        assert!(valid_id("com.tao.json-format_1"));
        assert!(!valid_id(""));
        assert!(!valid_id("../escape"));
        assert!(!valid_id("invalid space"));
    }

    #[test]
    fn rejects_entry_path_traversal_and_searches_valid_plugins() {
        let root = temp_plugin_root("traversal");
        let valid_dir = root.join("json");
        let bad_dir = root.join("evil");
        std::fs::create_dir_all(&valid_dir).unwrap();
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(root.join("outside.html"), "<p>secret</p>").unwrap();

        std::fs::write(
            valid_dir.join("plugin.json"),
            r#"{"id":"com.tao.json","name":"JSON 格式化","version":"1.0.0","entry":"index.html","keywords":["美化"]}"#,
        )
        .unwrap();
        std::fs::write(valid_dir.join("index.html"), "<main>ok</main>").unwrap();

        std::fs::write(
            bad_dir.join("plugin.json"),
            r#"{"id":"com.tao.evil","name":"Evil","version":"1.0.0","entry":"../outside.html"}"#,
        )
        .unwrap();

        let registry = PluginRegistry::load(&root);
        assert_eq!(registry.len(), 1);
        assert!(registry.get("com.tao.evil").is_none());
        assert_eq!(registry.search("美化", false, 5).len(), 1);
        assert!(registry.search("", false, 5).is_empty());
        assert_eq!(registry.search("", true, 5).len(), 1);

        assert!(
            registry
                .validate_storage_key("com.tao.json", "draft")
                .is_ok()
        );
        assert!(registry.validate_storage_key("com.tao.json", "").is_err());
        assert!(registry.validate_storage_key("missing", "draft").is_err());

        let _ = std::fs::remove_dir_all(root);
    }
}
