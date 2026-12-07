use std::cmp::Ordering;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use tao_core::{ResultItem, ResultKind, Scope, now_secs, relative_time_zh};
use tao_platform::{can_simulate_paste, launch_app, open_path, paste_into_pid, write_clipboard};
use tao_search::{fuzzy_text_score, search_files};
use tauri::{AppHandle, Manager};

use crate::panel::{hide_panel_with_focus_policy, resize_panel_height};
use crate::state::{AppState, FocusState, refresh_app_index};

/// Maximum apps shown in the 8×2 top icon grid.
const MAX_APP_GRID_ITEMS: usize = 16;
/// Maximum lower-section row items (files, plugins, commands, clipboard).
const MAX_ROW_ITEMS: usize = 30;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrap {
    pub app_count: usize,
    pub version: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasteOutcome {
    pub pasted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSource {
    pub id: String,
    pub name: String,
    pub html: String,
}

#[tauri::command]
pub fn hide_panel(app: AppHandle) {
    hide_panel_with_focus_policy(&app, true);
}

#[tauri::command]
pub fn set_panel_height(height: f64, app: AppHandle) {
    resize_panel_height(&app, height);
}

#[tauri::command]
pub fn bootstrap(state: tauri::State<'_, AppState>) -> Bootstrap {
    let app_count = state.apps.read().map(|index| index.len()).unwrap_or(0);
    Bootstrap {
        app_count,
        version: env!("CARGO_PKG_VERSION"),
    }
}

#[tauri::command]
pub async fn search(
    mut query: String,
    scope: String,
    app: AppHandle,
) -> Result<Vec<ResultItem>, String> {
    let mut scope = Scope::parse(Some(scope.as_str()));

    if let Some(rest) = strip_command_prefix(&query) {
        scope = Scope::Commands;
        query = rest.to_owned();
    }

    let is_empty_query = query.trim().is_empty();

    // Non-search default view ("All" or "Apps"): strictly show up to 2 rows (16)
    // of most recently/frequently used applications and nothing below.
    if is_empty_query && matches!(scope, Scope::All | Scope::Apps) {
        let state = app.state::<AppState>();
        let index = state.apps.read().map_err(|_| "索引不可用".to_owned())?;
        return Ok(index.search("", MAX_APP_GRID_ITEMS));
    }

    let (app_items, mut row_items, include_files) = {
        let state = app.state::<AppState>();
        let index = state.apps.read().map_err(|_| "索引不可用".to_owned())?;

        let app_items = if matches!(scope, Scope::All | Scope::Apps) {
            index.search(&query, MAX_APP_GRID_ITEMS)
        } else {
            Vec::new()
        };

        let mut row_items = Vec::new();
        if matches!(scope, Scope::All | Scope::Commands) {
            row_items.extend(command_items(&query));
        }
        if matches!(scope, Scope::All | Scope::Plugins) {
            let plugin_scope = matches!(scope, Scope::Plugins);
            row_items.extend(state.plugins.search(
                &query,
                plugin_scope,
                if plugin_scope { 20 } else { 6 },
            ));
        }
        if matches!(scope, Scope::All | Scope::Clipboard) {
            let clip_scope = matches!(scope, Scope::Clipboard);
            row_items.extend(clipboard_items(
                state.inner(),
                &query,
                clip_scope,
                if clip_scope { MAX_ROW_ITEMS } else { 8 },
            ));
        }

        (
            app_items,
            row_items,
            matches!(scope, Scope::All | Scope::Files),
        )
    };

    if include_files && query.chars().count() >= 2 {
        let file_query = query.clone();
        if let Ok(file_items) =
            tauri::async_runtime::spawn_blocking(move || search_files(&file_query, 24)).await
        {
            row_items.extend(file_items);
        }
    }

    row_items.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(Ordering::Equal)
    });
    row_items.truncate(MAX_ROW_ITEMS);

    let mut items = app_items;
    items.extend(row_items);

    #[cfg(debug_assertions)]
    eprintln!("Tao: search {:?} -> {} items", query, items.len());

    Ok(items)
}

#[tauri::command]
pub fn plugin_source(
    id: String,
    state: tauri::State<'_, AppState>,
) -> Result<PluginSource, String> {
    state
        .plugins
        .get(&id)
        .map(|plugin| PluginSource {
            id: plugin.manifest.id.clone(),
            name: plugin.manifest.name.clone(),
            html: plugin.html.clone(),
        })
        .ok_or_else(|| "插件不存在".to_owned())
}

#[tauri::command]
pub fn plugin_storage_get(
    plugin_id: String,
    key: String,
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, String> {
    state
        .plugins
        .validate_storage_key(&plugin_id, &key)
        .map_err(str::to_owned)?;

    Ok(state.db.plugin_get(&plugin_id, &key))
}

#[tauri::command]
pub fn plugin_storage_set(
    plugin_id: String,
    key: String,
    value: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    state
        .plugins
        .validate_storage_write(&plugin_id, &key, &value)
        .map_err(str::to_owned)?;

    if state.db.plugin_set(&plugin_id, &key, &value) {
        Ok(())
    } else {
        Err("storage 写入失败".to_owned())
    }
}

#[tauri::command]
pub fn clipboard_paste(
    item_id: String,
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<PasteOutcome, String> {
    copy_clipboard_item(state.inner(), &item_id)?;

    if !can_simulate_paste() {
        return Ok(PasteOutcome { pasted: false });
    }

    let Some(target_pid) = app.try_state::<FocusState>().and_then(|focus| focus.get()) else {
        return Ok(PasteOutcome { pasted: false });
    };

    hide_panel_with_focus_policy(&app, false);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        paste_into_pid(target_pid);
    });

    Ok(PasteOutcome { pasted: true })
}

#[tauri::command]
pub async fn execute(item_id: String, app: AppHandle) -> Result<(), String> {
    if item_id.starts_with("clip:") {
        let state = app.state::<AppState>();
        return copy_clipboard_item(state.inner(), &item_id);
    }

    if let Some(path) = item_id.strip_prefix("file:") {
        return open_path(Path::new(path)).map_err(|error| error.to_string());
    }

    if let Some(entry_id) = item_id.strip_prefix("app:") {
        let state = app.state::<AppState>();
        let entry = state
            .apps
            .read()
            .map_err(|_| "索引不可用".to_owned())?
            .get(entry_id)
            .cloned()
            .ok_or_else(|| "应用不存在".to_owned())?;

        launch_app(&entry.path).map_err(|error| error.to_string())?;

        let usage = state
            .apps
            .write()
            .ok()
            .and_then(|mut index| index.bump_usage(entry_id));
        if let Some((uses, last_used_at)) = usage {
            state.db.record_app_usage(entry_id, uses, last_used_at);
        }

        return Ok(());
    }

    match item_id.as_str() {
        "cmd:quit" => {
            app.exit(0);
            Ok(())
        }
        "cmd:reindex" => {
            let handle = app.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || refresh_app_index(&handle)).await;
            Ok(())
        }
        _ => Err("未知条目".to_owned()),
    }
}

fn copy_clipboard_item(state: &AppState, item_id: &str) -> Result<(), String> {
    let id = item_id
        .strip_prefix("clip:")
        .and_then(|raw| raw.parse::<i64>().ok())
        .ok_or_else(|| "无效剪贴板条目".to_owned())?;

    let text = state
        .clipboard
        .read()
        .map_err(|_| "剪贴板不可用".to_owned())?
        .iter()
        .find(|item| item.id == id)
        .map(|item| item.text.clone())
        .ok_or_else(|| "剪贴板条目不存在".to_owned())?;

    write_clipboard(&text);
    Ok(())
}

fn strip_command_prefix(query: &str) -> Option<&str> {
    let trimmed = query.trim_start();
    trimmed
        .strip_prefix('>')
        .or_else(|| trimmed.strip_prefix('＞'))
        .map(str::trim_start)
}

fn command_items(query: &str) -> Vec<ResultItem> {
    const COMMANDS: [(&str, &str, &str); 2] = [
        ("cmd:reindex", "重新索引应用", "命令 · 刷新应用索引"),
        ("cmd:quit", "退出 Tao", "命令 · 退出应用"),
    ];

    COMMANDS
        .iter()
        .filter_map(|(id, title, subtitle)| {
            let score = fuzzy_text_score(title, query, Some(90.0))?;

            Some(ResultItem {
                id: (*id).to_owned(),
                kind: ResultKind::Command,
                title: (*title).to_owned(),
                subtitle: (*subtitle).to_owned(),
                hint: "执行 ↩".to_owned(),
                icon: None,
                score,
            })
        })
        .collect()
}

fn clipboard_items(
    state: &AppState,
    query: &str,
    allow_empty: bool,
    limit: usize,
) -> Vec<ResultItem> {
    let Ok(items) = state.clipboard.read() else {
        return Vec::new();
    };
    let query = query.trim().to_lowercase();
    if query.is_empty() && !allow_empty {
        return Vec::new();
    }

    let now = now_secs();
    items
        .iter()
        .filter(|item| query.is_empty() || item.text.to_lowercase().contains(&query))
        .take(limit)
        .enumerate()
        .map(|(index, item)| {
            let first_line: String = item
                .text
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(120)
                .collect();
            let title = if first_line.is_empty() {
                "（空白内容）".to_owned()
            } else {
                first_line
            };

            ResultItem {
                id: format!("clip:{}", item.id),
                kind: ResultKind::Clipboard,
                title,
                subtitle: format!("剪贴板 · {}", relative_time_zh(item.created_at, now)),
                hint: "粘贴 ↩".to_owned(),
                icon: None,
                score: 460.0 - index as f64,
            }
        })
        .collect()
}
