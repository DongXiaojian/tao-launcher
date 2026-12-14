use std::str::FromStr;

use serde::{Deserialize, Serialize};
use tao_platform::{
    is_accessibility_trusted, is_autostart_enabled, open_accessibility_settings,
    set_autostart_enabled,
};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

use crate::db::{MAX_CLIPBOARD_ITEMS, StorageDb};
use crate::plugin_store::{DEFAULT_PLUGIN_REGISTRY_URL, apply_registry_url, resolve_registry_url};
use crate::state::AppState;

const SETTING_APP_JSON: &str = "app_settings_json";

pub const DEFAULT_LAUNCHER_HOTKEY: &str = "Alt+Space";
pub const DEFAULT_CLIPBOARD_HOTKEY: &str = "Alt+Shift+KeyV";
const DEFAULT_CLIPBOARD_RETENTION_DAYS: u32 = 30;
const DEFAULT_IDLE_APP_ROWS: u8 = 4;

fn default_launcher_hotkey() -> String {
    DEFAULT_LAUNCHER_HOTKEY.to_owned()
}

fn default_clipboard_hotkey() -> String {
    DEFAULT_CLIPBOARD_HOTKEY.to_owned()
}

fn default_theme() -> String {
    "system".to_owned()
}

fn default_idle_app_rows() -> u8 {
    DEFAULT_IDLE_APP_ROWS
}

fn default_true() -> bool {
    true
}

fn default_clipboard_retention_days() -> u32 {
    DEFAULT_CLIPBOARD_RETENTION_DAYS
}

fn default_clipboard_max_items() -> usize {
    MAX_CLIPBOARD_ITEMS
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default = "default_launcher_hotkey")]
    pub launcher_hotkey: String,
    #[serde(default = "default_clipboard_hotkey")]
    pub clipboard_hotkey: String,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_idle_app_rows")]
    pub idle_app_rows: u8,
    #[serde(default = "default_true")]
    pub hide_on_blur: bool,
    #[serde(default = "default_true")]
    pub smart_plugin_inference: bool,
    #[serde(default = "default_true")]
    pub clipboard_enabled: bool,
    #[serde(default = "default_clipboard_retention_days")]
    pub clipboard_retention_days: u32,
    #[serde(default = "default_clipboard_max_items")]
    pub clipboard_max_items: usize,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            launcher_hotkey: default_launcher_hotkey(),
            clipboard_hotkey: default_clipboard_hotkey(),
            theme: default_theme(),
            idle_app_rows: default_idle_app_rows(),
            hide_on_blur: true,
            smart_plugin_inference: true,
            clipboard_enabled: true,
            clipboard_retention_days: default_clipboard_retention_days(),
            clipboard_max_items: default_clipboard_max_items(),
        }
    }
}

impl AppSettings {
    pub fn load(db: &StorageDb) -> Self {
        let mut settings = db
            .setting_get(SETTING_APP_JSON)
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default();
        settings.sanitize();
        settings
    }

    pub fn save(&self, db: &StorageDb) -> Result<(), String> {
        let serialized =
            serde_json::to_string(self).map_err(|error| format!("序列化设置失败：{error}"))?;
        db.setting_set(SETTING_APP_JSON, &serialized)
            .map_err(str::to_owned)
    }

    pub fn sanitize(&mut self) {
        if parse_hotkey(&self.launcher_hotkey).is_err() {
            self.launcher_hotkey = default_launcher_hotkey();
        }
        if parse_hotkey(&self.clipboard_hotkey).is_err() {
            self.clipboard_hotkey = default_clipboard_hotkey();
        }
        if !matches!(self.theme.as_str(), "system" | "dark" | "light") {
            self.theme = default_theme();
        }
        self.idle_app_rows = self.idle_app_rows.clamp(2, 4);
        if !matches!(self.clipboard_retention_days, 0 | 7 | 30 | 90) {
            self.clipboard_retention_days = default_clipboard_retention_days();
        }
        self.clipboard_max_items = match self.clipboard_max_items {
            0..=250 => 200,
            251..=750 => 500,
            _ => 1000,
        };
    }

    pub fn idle_app_limit(&self) -> usize {
        usize::from(self.idle_app_rows.clamp(2, 4)) * 8
    }
}

#[derive(Debug, Clone, Default)]
pub struct ActiveShortcuts {
    pub launcher: Option<Shortcut>,
    pub clipboard: Option<Shortcut>,
    pub launcher_error: Option<String>,
    pub clipboard_error: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    pub launcher_hotkey: Option<String>,
    pub clipboard_hotkey: Option<String>,
    pub theme: Option<String>,
    pub idle_app_rows: Option<u8>,
    pub hide_on_blur: Option<bool>,
    pub smart_plugin_inference: Option<bool>,
    pub clipboard_enabled: Option<bool>,
    pub clipboard_retention_days: Option<u32>,
    pub clipboard_max_items: Option<usize>,
    pub launch_at_login: Option<bool>,
    pub registry_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    pub settings: AppSettings,
    pub launch_at_login: bool,
    pub registry_url: String,
    pub default_registry_url: &'static str,
    pub accessibility_granted: bool,
    pub launcher_hotkey_error: Option<String>,
    pub clipboard_hotkey_error: Option<String>,
    pub app_count: usize,
    pub plugin_count: usize,
    pub clipboard_count: usize,
    pub version: &'static str,
}

#[tauri::command]
pub fn settings_get(app: AppHandle) -> SettingsSnapshot {
    build_snapshot(&app)
}

#[tauri::command]
pub fn settings_update(patch: SettingsPatch, app: AppHandle) -> Result<SettingsSnapshot, String> {
    let state = app.state::<AppState>();
    let previous = state
        .settings
        .read()
        .map_err(|_| "设置状态不可用".to_owned())?
        .clone();

    let mut next = previous.clone();
    let mut shortcuts_changed = false;
    let mut clipboard_limits_changed = false;
    let mut hide_on_blur_changed = false;

    if let Some(hotkey) = patch.launcher_hotkey {
        let trimmed = hotkey.trim().to_owned();
        let parsed = parse_hotkey(&trimmed)?;
        let clip_parsed = parse_hotkey(
            patch
                .clipboard_hotkey
                .as_deref()
                .map(str::trim)
                .unwrap_or(&next.clipboard_hotkey),
        )?;
        if parsed == clip_parsed {
            return Err("唤起主面板快捷键不能与剪贴板历史快捷键相同".to_owned());
        }
        next.launcher_hotkey = trimmed;
        shortcuts_changed = true;
    }

    if let Some(hotkey) = patch.clipboard_hotkey {
        let trimmed = hotkey.trim().to_owned();
        let parsed = parse_hotkey(&trimmed)?;
        let launcher_parsed = parse_hotkey(&next.launcher_hotkey)?;
        if parsed == launcher_parsed {
            return Err("剪贴板历史快捷键不能与唤起主面板快捷键相同".to_owned());
        }
        next.clipboard_hotkey = trimmed;
        shortcuts_changed = true;
    }

    if let Some(theme) = patch.theme {
        let trimmed = theme.trim();
        if !matches!(trimmed, "system" | "dark" | "light") {
            return Err(format!("不支持的主题模式：{trimmed}"));
        }
        next.theme = trimmed.to_owned();
    }

    if let Some(rows) = patch.idle_app_rows {
        if !(2..=4).contains(&rows) {
            return Err("默认展示行数仅支持 2、3 或 4 行".to_owned());
        }
        next.idle_app_rows = rows;
    }

    if let Some(hide_on_blur) = patch.hide_on_blur
        && next.hide_on_blur != hide_on_blur
    {
        next.hide_on_blur = hide_on_blur;
        hide_on_blur_changed = true;
    }

    if let Some(smart) = patch.smart_plugin_inference {
        next.smart_plugin_inference = smart;
    }

    if let Some(enabled) = patch.clipboard_enabled {
        next.clipboard_enabled = enabled;
    }

    if let Some(days) = patch.clipboard_retention_days {
        if !matches!(days, 0 | 7 | 30 | 90) {
            return Err("保留天数仅支持 7、30、90 天或永久（0）".to_owned());
        }
        next.clipboard_retention_days = days;
        clipboard_limits_changed = true;
    }

    if let Some(max_items) = patch.clipboard_max_items {
        if !matches!(max_items, 200 | 500 | 1000) {
            return Err("剪贴板上限仅支持 200、500 或 1000 条".to_owned());
        }
        next.clipboard_max_items = max_items;
        clipboard_limits_changed = true;
    }

    if let Some(autostart) = patch.launch_at_login {
        set_autostart_enabled(autostart)?;
    }

    if let Some(ref url) = patch.registry_url {
        apply_registry_url(&app, Some(url.as_str()))?;
    }

    if shortcuts_changed && let Err(error) = register_shortcuts_strict(&app, &next, &previous) {
        return Err(error);
    }

    next.save(&state.db)?;
    if let Ok(mut guard) = state.settings.write() {
        *guard = next.clone();
    }

    if hide_on_blur_changed {
        crate::panel::sync_outside_click_monitor(&app);
    }

    if clipboard_limits_changed {
        let pruned = state
            .db
            .prune_clipboard(next.clipboard_retention_days, next.clipboard_max_items);
        if let Ok(mut clip_guard) = state.clipboard.write() {
            *clip_guard = pruned;
        }
    }

    let snapshot = build_snapshot(&app);
    let _ = app.emit("settings:updated", &snapshot.settings);
    Ok(snapshot)
}

#[tauri::command]
pub fn settings_open_accessibility() -> Result<(), String> {
    open_accessibility_settings().map_err(|error| format!("无法打开系统辅助功能设置：{error}"))
}

#[tauri::command]
pub fn settings_clear_clipboard(app: AppHandle) -> Result<SettingsSnapshot, String> {
    let state = app.state::<AppState>();
    state.db.clear_clipboard().map_err(str::to_owned)?;
    if let Ok(mut guard) = state.clipboard.write() {
        guard.clear();
    }
    Ok(build_snapshot(&app))
}

#[tauri::command]
pub fn settings_reset_usage(app: AppHandle) -> Result<SettingsSnapshot, String> {
    let state = app.state::<AppState>();
    state.db.clear_app_usage().map_err(str::to_owned)?;
    if let Ok(mut index) = state.apps.write() {
        index.reset_usage();
    }
    Ok(build_snapshot(&app))
}

/// Register initial shortcuts at startup. Failures are recorded in
/// `AppState.shortcuts` rather than crashing app startup so the user can
/// resolve conflicts inside Settings.
pub fn apply_initial_shortcuts(app: &AppHandle, settings: &AppSettings) {
    let _ = app.global_shortcut().unregister_all();
    let mut active = ActiveShortcuts::default();

    match parse_hotkey(&settings.launcher_hotkey) {
        Ok(shortcut) => match app.global_shortcut().register(shortcut) {
            Ok(()) => active.launcher = Some(shortcut),
            Err(error) => {
                eprintln!(
                    "Tao: failed to register launcher hotkey {}: {error}",
                    settings.launcher_hotkey
                );
                active.launcher_error = Some(format!(
                    "热键 {} 注册失败（可能已被系统或其他应用占用）",
                    settings.launcher_hotkey
                ));
            }
        },
        Err(reason) => active.launcher_error = Some(reason),
    }

    match parse_hotkey(&settings.clipboard_hotkey) {
        Ok(shortcut) => {
            if active.launcher == Some(shortcut) {
                active.clipboard_error = Some("剪贴板热键与唤起热键冲突".to_owned());
            } else {
                match app.global_shortcut().register(shortcut) {
                    Ok(()) => active.clipboard = Some(shortcut),
                    Err(error) => {
                        eprintln!(
                            "Tao: failed to register clipboard hotkey {}: {error}",
                            settings.clipboard_hotkey
                        );
                        active.clipboard_error = Some(format!(
                            "热键 {} 注册失败（可能已被系统或其他应用占用）",
                            settings.clipboard_hotkey
                        ));
                    }
                }
            }
        }
        Err(reason) => active.clipboard_error = Some(reason),
    }

    let state = app.state::<AppState>();
    if let Ok(mut guard) = state.shortcuts.lock() {
        *guard = active;
    }
}

fn register_shortcuts_strict(
    app: &AppHandle,
    next: &AppSettings,
    previous: &AppSettings,
) -> Result<(), String> {
    let next_launcher = parse_hotkey(&next.launcher_hotkey)?;
    let next_clipboard = parse_hotkey(&next.clipboard_hotkey)?;
    if next_launcher == next_clipboard {
        return Err("唤起主面板快捷键不能与剪贴板历史快捷键相同".to_owned());
    }

    let _ = app.global_shortcut().unregister_all();

    if let Err(error) = app.global_shortcut().register(next_launcher) {
        apply_initial_shortcuts(app, previous);
        return Err(format!(
            "唤起热键 {} 注册失败（可能已被系统或其他应用占用）：{error}",
            next.launcher_hotkey
        ));
    }

    if let Err(error) = app.global_shortcut().register(next_clipboard) {
        apply_initial_shortcuts(app, previous);
        return Err(format!(
            "剪贴板热键 {} 注册失败（可能已被系统或其他应用占用）：{error}",
            next.clipboard_hotkey
        ));
    }

    let state = app.state::<AppState>();
    if let Ok(mut guard) = state.shortcuts.lock() {
        *guard = ActiveShortcuts {
            launcher: Some(next_launcher),
            clipboard: Some(next_clipboard),
            launcher_error: None,
            clipboard_error: None,
        };
    }

    Ok(())
}

pub fn parse_hotkey(raw: &str) -> Result<Shortcut, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("快捷键不能为空".to_owned());
    }
    let shortcut =
        Shortcut::from_str(trimmed).map_err(|_| format!("无法识别的快捷键格式：{trimmed}"))?;
    if shortcut.mods.is_empty() {
        return Err("全局快捷键必须包含至少一个修饰键（⌘ / ⌥ / ⌃ / ⇧）".to_owned());
    }
    Ok(shortcut)
}

fn build_snapshot(app: &AppHandle) -> SettingsSnapshot {
    let state = app.state::<AppState>();
    let settings = state
        .settings
        .read()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    let (launcher_hotkey_error, clipboard_hotkey_error) = state
        .shortcuts
        .lock()
        .map(|s| (s.launcher_error.clone(), s.clipboard_error.clone()))
        .unwrap_or((None, None));
    let app_count = state.apps.read().map(|index| index.len()).unwrap_or(0);
    let plugin_count = state.plugins.read().map(|reg| reg.len()).unwrap_or(0);
    let clipboard_count = state.clipboard.read().map(|items| items.len()).unwrap_or(0);

    SettingsSnapshot {
        settings,
        launch_at_login: is_autostart_enabled(),
        registry_url: resolve_registry_url(app),
        default_registry_url: DEFAULT_PLUGIN_REGISTRY_URL,
        accessibility_granted: is_accessibility_trusted(),
        launcher_hotkey_error,
        clipboard_hotkey_error,
        app_count,
        plugin_count,
        clipboard_count,
        version: env!("CARGO_PKG_VERSION"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_hotkeys_requiring_modifiers() {
        assert!(parse_hotkey("Alt+Space").is_ok());
        assert!(parse_hotkey("Alt+Shift+KeyV").is_ok());
        assert!(parse_hotkey("Command+Shift+Space").is_ok());
        assert!(parse_hotkey("Space").is_err());
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("InvalidKey+Foo").is_err());
    }

    #[test]
    fn sanitizes_out_of_range_settings() {
        let mut settings = AppSettings {
            launcher_hotkey: "Space".to_owned(),
            clipboard_hotkey: "Alt+Shift+KeyV".to_owned(),
            theme: "neon".to_owned(),
            idle_app_rows: 9,
            hide_on_blur: false,
            smart_plugin_inference: false,
            clipboard_enabled: false,
            clipboard_retention_days: 15,
            clipboard_max_items: 9999,
        };
        settings.sanitize();

        assert_eq!(settings.launcher_hotkey, DEFAULT_LAUNCHER_HOTKEY);
        assert_eq!(settings.theme, "system");
        assert_eq!(settings.idle_app_rows, 4);
        assert_eq!(settings.idle_app_limit(), 32);
        assert!(!settings.hide_on_blur);
        assert!(!settings.smart_plugin_inference);
        assert_eq!(settings.clipboard_retention_days, 30);
        assert_eq!(settings.clipboard_max_items, 1000);
        assert!(!settings.clipboard_enabled);
    }

    #[test]
    fn defaults_new_boolean_flags_true_for_legacy_json() {
        let parsed: AppSettings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert!(parsed.hide_on_blur);
        assert!(parsed.smart_plugin_inference);
        assert_eq!(parsed.theme, "dark");
    }
}
