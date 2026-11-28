//! Minimal v1 plugin host: manifest loading and entry HTML loading.
//!
//! This is the first vertical slice. Installation, signatures, custom
//! protocols and permission prompts follow in later milestones.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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

        let manifest_path = dir.join("plugin.json");
        let Ok(manifest_text) = std::fs::read_to_string(&manifest_path) else {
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

        plugins.push(InstalledPlugin {
            manifest,
            dir: root_canonical,
            html,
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
