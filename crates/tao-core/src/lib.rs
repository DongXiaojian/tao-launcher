//! Tao domain models shared by the Tauri host and search crates.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ResultKind {
    App,
    Command,
    File,
    Clipboard,
    Plugin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultItem {
    pub id: String,
    pub kind: ResultKind,
    pub title: String,
    pub subtitle: String,
    pub hint: String,
    /// Optional data URL for a real app icon. `None` means the frontend
    /// should use its generic type glyph.
    pub icon: Option<String>,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    All,
    Apps,
    Commands,
    Files,
    Clipboard,
    Plugins,
}

impl Scope {
    pub fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or("all") {
            "apps" => Self::Apps,
            "commands" => Self::Commands,
            "files" => Self::Files,
            "clipboard" => Self::Clipboard,
            "plugins" => Self::Plugins,
            _ => Self::All,
        }
    }
}
