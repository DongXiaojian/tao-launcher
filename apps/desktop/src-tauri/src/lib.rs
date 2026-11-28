use std::cmp::Ordering as CmpOrdering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use core_graphics::event::{CGEvent, CGEventFlags};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use rusqlite::{Connection, params};
use serde::Serialize;
use tao_core::{ResultItem, ResultKind, Scope};
use tao_plugin_host::{InstalledPlugin, load_plugins};
use tao_search::{AppIndex, launch_app, open_path, search_files};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    // macOS `Boolean` is an unsigned char.
    fn AXIsProcessTrusted() -> u8;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

use tauri::{
    AppHandle, Emitter, Manager, Monitor, PhysicalPosition, PhysicalSize, WebviewWindow, Window,
    WindowEvent,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};
use tauri_nspanel::objc2_app_kit::{
    NSApplicationActivationOptions, NSPasteboard, NSPasteboardTypeString, NSRunningApplication,
    NSWorkspace,
};
use tauri_nspanel::objc2_foundation::NSString;
use tauri_nspanel::{
    CollectionBehavior, ManagerExt as PanelManagerExt, PanelLevel, StyleMask, WebviewWindowExt,
    tauri_panel,
};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

tauri_panel! {
    panel!(LauncherPanel {
        config: {
            can_become_key_window: true,
            can_become_main_window: false,
            is_floating_panel: true
        }
    })
}

/// The app that was frontmost before the panel was shown. We keep only the
/// pid: AppKit objects are main-thread-bound and must not be stored in a
/// cross-thread state.
#[derive(Default)]
struct FocusState {
    previous_pid: AtomicI32,
}

/// Remember where the user left the panel on each display for this session.
#[derive(Default)]
struct PanelState {
    positions: Mutex<HashMap<String, PhysicalPosition<i32>>>,
}

#[derive(Clone)]
struct ClipItem {
    id: i64,
    text: String,
    created_at: i64,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn relative_time(created_at: i64) -> String {
    let age = (now_secs() - created_at).max(0);
    if age < 60 {
        "刚刚".to_owned()
    } else if age < 3_600 {
        format!("{} 分钟前", age / 60)
    } else if age < 86_400 {
        format!("{} 小时前", age / 3_600)
    } else {
        format!("{} 天前", age / 86_400)
    }
}

struct UsageDb {
    connection: Mutex<Connection>,
}

impl UsageDb {
    fn open(path: &Path) -> rusqlite::Result<Self> {
        let connection = Connection::open(path)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }

        connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS app_usage (
               entry_id TEXT PRIMARY KEY,
               uses INTEGER NOT NULL DEFAULT 0,
               last_used_at INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS clipboard_items (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               text TEXT NOT NULL,
               created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_clipboard_created
               ON clipboard_items(created_at DESC);
             CREATE TABLE IF NOT EXISTS plugin_storage (
               plugin_id TEXT NOT NULL,
               key TEXT NOT NULL,
               value TEXT NOT NULL,
               PRIMARY KEY (plugin_id, key)
             );",
        )?;

        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    fn load(&self) -> HashMap<String, (u32, i64)> {
        let Ok(connection) = self.connection.lock() else {
            return HashMap::new();
        };
        let Ok(mut statement) =
            connection.prepare("SELECT entry_id, uses, last_used_at FROM app_usage")
        else {
            return HashMap::new();
        };
        let Ok(rows) = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (row.get::<_, i64>(1)?.max(0) as u32, row.get::<_, i64>(2)?),
            ))
        }) else {
            return HashMap::new();
        };

        rows.flatten().collect()
    }

    fn record(&self, entry_id: &str, uses: u32, last_used_at: i64) {
        let Ok(connection) = self.connection.lock() else {
            return;
        };
        let _ = connection.execute(
            "INSERT INTO app_usage(entry_id, uses, last_used_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(entry_id) DO UPDATE SET
               uses = excluded.uses,
               last_used_at = excluded.last_used_at",
            params![entry_id, i64::from(uses), last_used_at],
        );
    }

    fn load_clipboard(&self, limit: usize) -> Vec<ClipItem> {
        let Ok(connection) = self.connection.lock() else {
            return Vec::new();
        };
        let Ok(mut statement) = connection
            .prepare("SELECT id, text, created_at FROM clipboard_items ORDER BY id DESC LIMIT ?1")
        else {
            return Vec::new();
        };
        let Ok(rows) = statement.query_map([limit as i64], |row| {
            Ok(ClipItem {
                id: row.get(0)?,
                text: row.get(1)?,
                created_at: row.get(2)?,
            })
        }) else {
            return Vec::new();
        };

        rows.flatten().collect()
    }

    fn insert_clipboard(&self, text: &str) -> Option<ClipItem> {
        let created_at = now_secs();
        let Ok(connection) = self.connection.lock() else {
            return None;
        };

        let latest: Option<String> = connection
            .query_row(
                "SELECT text FROM clipboard_items ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .ok();
        if latest.as_deref() == Some(text) {
            return None;
        }

        connection
            .execute(
                "INSERT INTO clipboard_items(text, created_at) VALUES (?1, ?2)",
                params![text, created_at],
            )
            .ok()?;
        let id = connection.last_insert_rowid();

        // Keep local history bounded: 30 days and 500 items.
        let cutoff = created_at - 30 * 24 * 60 * 60;
        let _ = connection.execute(
            "DELETE FROM clipboard_items WHERE created_at < ?1",
            params![cutoff],
        );
        let _ = connection.execute(
            "DELETE FROM clipboard_items WHERE id NOT IN (
               SELECT id FROM clipboard_items ORDER BY id DESC LIMIT 500
             )",
            [],
        );

        Some(ClipItem {
            id,
            text: text.to_owned(),
            created_at,
        })
    }

    fn plugin_get(&self, plugin_id: &str, key: &str) -> Option<String> {
        let Ok(connection) = self.connection.lock() else {
            return None;
        };
        connection
            .query_row(
                "SELECT value FROM plugin_storage WHERE plugin_id = ?1 AND key = ?2",
                params![plugin_id, key],
                |row| row.get(0),
            )
            .ok()
    }

    fn plugin_set(&self, plugin_id: &str, key: &str, value: &str) -> bool {
        let Ok(connection) = self.connection.lock() else {
            return false;
        };
        connection
            .execute(
                "INSERT INTO plugin_storage(plugin_id, key, value)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(plugin_id, key) DO UPDATE SET value = excluded.value",
                params![plugin_id, key, value],
            )
            .is_ok()
    }
}

struct SearchState {
    apps: RwLock<AppIndex>,
    usage: UsageDb,
    clipboard: RwLock<Vec<ClipItem>>,
    plugins: Vec<InstalledPlugin>,
}

fn rebuild_app_index(state: &SearchState) -> Option<AppIndex> {
    let mut index = AppIndex::scan();
    index.apply_usage(&state.usage.load());
    let current = state.apps.read().ok()?;
    index.carry_over_icons(&current);
    Some(index)
}

fn reindex_apps(state: &SearchState) -> Option<usize> {
    let index = rebuild_app_index(state)?;
    let mut current = state.apps.write().ok()?;
    *current = index;
    Some(current.len())
}

fn app_index_refresh_interval() -> Duration {
    std::env::var("TAO_INDEX_REFRESH_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(20 * 60))
}

/// Rebuild the app index off the UI thread, then fill in new app icons on the
/// AppKit main thread. Existing icons are carried over so a background scan
/// never makes the whole list lose its artwork.
fn refresh_app_index(app: &AppHandle) {
    let Some(state) = app.try_state::<SearchState>() else {
        return;
    };
    let Some(index) = rebuild_app_index(&state) else {
        return;
    };

    {
        let Ok(mut current) = state.apps.write() else {
            return;
        };
        *current = index;
    }

    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(state) = app_handle.try_state::<SearchState>() else {
            return;
        };
        let Ok(mut index) = state.apps.write() else {
            return;
        };
        index.hydrate_missing_icons();
        let count = index.len();
        drop(index);
        let _ = app_handle.emit("app-index:updated", count);
    });
}

fn start_app_index_refresher(app: AppHandle) {
    let interval = app_index_refresh_interval();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(interval);
            refresh_app_index(&app);
        }
    });
}

fn clipboard_items(
    state: &SearchState,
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

    items
        .iter()
        .filter(|item| query.is_empty() || item.text.to_lowercase().contains(&query))
        .take(limit)
        .enumerate()
        .map(|(index, item)| {
            let first_line = item
                .text
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(120)
                .collect::<String>();
            let title = if first_line.is_empty() {
                "（空白内容）".to_owned()
            } else {
                first_line
            };

            ResultItem {
                id: format!("clip:{}", item.id),
                kind: ResultKind::Clipboard,
                title,
                subtitle: format!("剪贴板 · {}", relative_time(item.created_at)),
                hint: "↵ 粘贴".to_owned(),
                icon: None,
                score: 460.0 - index as f64,
            }
        })
        .collect()
}

fn pasteboard_string_type() -> &'static tauri_nspanel::objc2_app_kit::NSPasteboardType {
    // AppKit exposes the pasteboard UTI as an extern static.
    unsafe { NSPasteboardTypeString }
}

fn plugin_items(
    plugins: &[InstalledPlugin],
    query: &str,
    allow_empty: bool,
    limit: usize,
) -> Vec<ResultItem> {
    let query = query.trim().to_lowercase();
    if query.is_empty() && !allow_empty {
        return Vec::new();
    }

    plugins
        .iter()
        .filter_map(|plugin| {
            let name = plugin.manifest.name.to_lowercase();
            let keyword_match = plugin
                .manifest
                .keywords
                .iter()
                .any(|keyword| keyword.to_lowercase().contains(&query));
            let score = if query.is_empty() {
                300.0
            } else if name == query {
                900.0
            } else if name.starts_with(&query) {
                750.0
            } else if name.contains(&query) || keyword_match {
                600.0
            } else {
                return None;
            };

            Some(ResultItem {
                id: format!("plugin:{}", plugin.manifest.id),
                kind: ResultKind::Plugin,
                title: plugin.manifest.name.clone(),
                subtitle: if plugin.manifest.description.is_empty() {
                    format!("插件 · v{}", plugin.manifest.version)
                } else {
                    plugin.manifest.description.clone()
                },
                hint: "↵ 进入".to_owned(),
                icon: None,
                score,
            })
        })
        .take(limit)
        .collect()
}

fn write_clipboard(text: &str) {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let value = NSString::from_str(text);
    pasteboard.setString_forType(&value, pasteboard_string_type());
}

/// Send Command+V to a specific process. Requires Accessibility; callers must
/// check `AXIsProcessTrusted` first and fall back to copy-only when denied.
fn paste_into_pid(pid: i32) {
    const V_KEY: u16 = 9;

    let Ok(source) = CGEventSource::new(CGEventSourceStateID::HIDSystemState) else {
        return;
    };
    let source_up = source.clone();

    if let Ok(down) = CGEvent::new_keyboard_event(source, V_KEY, true) {
        down.set_flags(CGEventFlags::CGEventFlagCommand);
        down.post_to_pid(pid);
    }

    std::thread::sleep(Duration::from_millis(15));

    if let Ok(up) = CGEvent::new_keyboard_event(source_up, V_KEY, false) {
        up.set_flags(CGEventFlags::CGEventFlagCommand);
        up.post_to_pid(pid);
    }
}

fn clipboard_watcher(app: AppHandle) {
    let pasteboard = NSPasteboard::generalPasteboard();
    let mut last_change_count = pasteboard.changeCount();
    let mut last_text = String::new();

    loop {
        std::thread::sleep(Duration::from_millis(350));

        let change_count = pasteboard.changeCount();
        if change_count == last_change_count {
            continue;
        }
        last_change_count = change_count;

        let private = pasteboard
            .types()
            .map(|types| {
                types.iter().any(|type_name| {
                    matches!(
                        type_name.to_string().as_str(),
                        "org.nspasteboard.ConcealedType"
                            | "org.nspasteboard.TransientType"
                            | "org.nspasteboard.AutoGeneratedType"
                    )
                })
            })
            .unwrap_or(false);
        if private {
            continue;
        }

        let Some(text) = pasteboard.stringForType(pasteboard_string_type()) else {
            continue;
        };
        let text = text.to_string();
        if text.is_empty() || text.len() > 1_000_000 || text == last_text {
            continue;
        }
        last_text = text.clone();

        let Some(state) = app.try_state::<SearchState>() else {
            continue;
        };
        let Some(item) = state.usage.insert_clipboard(&text) else {
            continue;
        };
        if let Ok(mut items) = state.clipboard.write() {
            items.insert(0, item);
            items.truncate(500);
        }

        #[cfg(debug_assertions)]
        eprintln!("Tao: captured clipboard text ({} bytes)", text.len());
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bootstrap {
    app_count: usize,
    version: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PasteOutcome {
    pasted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginSource {
    id: String,
    name: String,
    html: String,
}

fn remember_frontmost(app: &AppHandle) {
    let Some(state) = app.try_state::<FocusState>() else {
        return;
    };

    let pid = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|application| application.processIdentifier())
        .unwrap_or(-1);

    // When called while Tao is already frontmost, keep the previous value.
    if pid > 0 && pid != std::process::id() as i32 {
        state.previous_pid.store(pid, Ordering::Relaxed);
    }
}

fn restore_frontmost(app: &AppHandle) {
    let Some(state) = app.try_state::<FocusState>() else {
        return;
    };

    let pid = state.previous_pid.swap(-1, Ordering::Relaxed);
    if pid <= 0 {
        return;
    }

    let _ = app.run_on_main_thread(move || {
        if let Some(application) =
            NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        {
            let _ = application.activateWithOptions(NSApplicationActivationOptions::empty());
        }
    });
}

/// Reset the saved target when the panel hides because the user clicked
/// another app; in that case the user already chose where focus should go.
fn forget_frontmost(app: &AppHandle) {
    if let Some(state) = app.try_state::<FocusState>() {
        state.previous_pid.store(-1, Ordering::Relaxed);
    }
}

fn monitor_at(monitors: &[Monitor], x: f64, y: f64) -> Option<Monitor> {
    monitors
        .iter()
        .find(|monitor| {
            let origin = monitor.position();
            let size = monitor.size();
            x >= f64::from(origin.x)
                && y >= f64::from(origin.y)
                && x < f64::from(origin.x + size.width as i32)
                && y < f64::from(origin.y + size.height as i32)
        })
        .cloned()
}

fn monitor_key(monitor: &Monitor) -> String {
    let position = monitor.position();
    let size = monitor.size();
    format!(
        "{}:{}x{}+{}+{}",
        monitor.name().map(String::as_str).unwrap_or("display"),
        size.width,
        size.height,
        position.x,
        position.y
    )
}

fn monitor_for_position(window: &Window, position: PhysicalPosition<i32>) -> Option<Monitor> {
    let size = window.outer_size().unwrap_or(PhysicalSize::new(760, 520));
    let center_x = f64::from(position.x) + f64::from(size.width) / 2.0;
    let center_y = f64::from(position.y) + f64::from(size.height) / 2.0;
    let monitors = window.available_monitors().ok()?;
    monitor_at(&monitors, center_x, center_y)
}

fn remember_panel_position(app: &AppHandle, window: &Window, position: PhysicalPosition<i32>) {
    let Some(monitor) = monitor_for_position(window, position) else {
        return;
    };
    let Some(state) = app.try_state::<PanelState>() else {
        return;
    };
    if let Ok(mut positions) = state.positions.lock() {
        positions.insert(monitor_key(&monitor), position);
    }
}

fn position_is_visible(
    window: &WebviewWindow,
    monitor: &Monitor,
    position: PhysicalPosition<i32>,
) -> bool {
    let size = window.outer_size().unwrap_or(PhysicalSize::new(760, 520));
    let origin = monitor.position();
    let monitor_size = monitor.size();
    let right = f64::from(position.x) + f64::from(size.width);
    let bottom = f64::from(position.y) + f64::from(size.height);

    position.x >= origin.x
        && position.y >= origin.y
        && right <= f64::from(origin.x + monitor_size.width as i32)
        && bottom <= f64::from(origin.y + monitor_size.height as i32)
}

fn position_panel(app: &AppHandle, window: &WebviewWindow) {
    let monitors = window.available_monitors().unwrap_or_default();
    let monitor = app
        .cursor_position()
        .ok()
        .and_then(|cursor| monitor_at(&monitors, cursor.x, cursor.y))
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten());

    let Some(monitor) = monitor else {
        return;
    };

    let key = monitor_key(&monitor);
    let saved = app.try_state::<PanelState>().and_then(|state| {
        state
            .positions
            .lock()
            .ok()
            .and_then(|positions| positions.get(&key).copied())
    });
    if let Some(position) = saved
        && position_is_visible(window, &monitor, position)
    {
        let _ = window.set_position(position);
        return;
    }

    let scale = monitor.scale_factor();
    let screen = monitor.size();
    let origin = monitor.position();
    let window_size = window.outer_size().unwrap_or(PhysicalSize::new(760, 520));
    let x = origin.x + screen.width.saturating_sub(window_size.width) as i32 / 2;
    let available_height = screen.height.saturating_sub(window_size.height);
    let y_offset = (f64::from(screen.height) * 0.16)
        .max(72.0 * scale)
        .min((f64::from(available_height) - 24.0 * scale).max(72.0 * scale));
    let y = origin.y + y_offset.round() as i32;

    let _ = window.set_position(PhysicalPosition::new(x, y));
}

fn show_panel(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };

    remember_frontmost(app);
    position_panel(app, &window);

    match app.get_webview_panel("main") {
        Ok(panel) => panel.show_and_make_key(),
        Err(_) => {
            // Fallback while the panel conversion is unavailable.
            let _ = window.show();
            let _ = window.set_focus();
        }
    }

    let _ = app.emit("panel:shown", ());
}

fn hide_panel_impl(app: &AppHandle, restore_focus: bool) {
    match app.get_webview_panel("main") {
        Ok(panel) => panel.hide(),
        Err(_) => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.hide();
            }
        }
    }

    let _ = app.emit("panel:hidden", ());

    if restore_focus {
        restore_frontmost(app);
    } else {
        forget_frontmost(app);
    }
}

fn toggle_panel(app: &AppHandle) {
    let visible = app
        .get_webview_panel("main")
        .map(|panel| panel.is_visible())
        .or_else(|_| {
            app.get_webview_window("main")
                .map(|window| window.is_visible().unwrap_or(false))
                .ok_or(tauri_nspanel::Error::PanelNotFound)
        })
        .unwrap_or(false);

    if visible {
        hide_panel_impl(app, true);
    } else {
        show_panel(app);
    }
}

fn build_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "打开 Tao", true, None::<&str>)?;
    let clipboard = MenuItem::with_id(app, "clipboard", "剪贴板历史", true, None::<&str>)?;
    let reindex = MenuItem::with_id(app, "reindex", "重新索引应用", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 Tao", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &clipboard, &reindex, &quit])?;

    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png"))?;

    // Tauri registers the tray in the app's resource table; dropping this
    // handle does not remove the menu bar item.
    let _tray = TrayIconBuilder::new()
        .icon(icon)
        .icon_as_template(true)
        .menu(&menu)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_panel(app),
            "clipboard" => {
                show_panel(app);
                let _ = app.emit("panel:scope", "clipboard");
            }
            "reindex" => {
                if let Some(state) = app.try_state::<SearchState>()
                    && let Some(count) = reindex_apps(state.inner())
                {
                    let _ = app.emit("app-index:updated", count);
                }
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .build(app)?;

    Ok(())
}

#[tauri::command]
fn hide_panel(app: AppHandle) {
    hide_panel_impl(&app, true);
}

#[tauri::command]
fn toggle_panel_command(app: AppHandle) {
    toggle_panel(&app);
}

fn command_items(query: &str) -> Vec<ResultItem> {
    const COMMANDS: [(&str, &str, &str); 2] = [
        ("cmd:reindex", "重新索引应用", "命令 · 刷新应用索引"),
        ("cmd:quit", "退出 Tao", "命令 · 退出应用"),
    ];

    let query = query.trim().to_lowercase();

    COMMANDS
        .iter()
        .filter_map(|(id, title, subtitle)| {
            let title_lower = title.to_lowercase();
            let score = if query.is_empty() {
                90.0
            } else if title_lower == query {
                900.0
            } else if title_lower.starts_with(&query) {
                700.0
            } else if title_lower.contains(&query) {
                400.0
            } else {
                return None;
            };

            Some(ResultItem {
                id: (*id).to_owned(),
                kind: ResultKind::Command,
                title: (*title).to_owned(),
                subtitle: (*subtitle).to_owned(),
                hint: "↵ 执行".to_owned(),
                icon: None,
                score,
            })
        })
        .collect()
}

#[tauri::command]
fn bootstrap(state: tauri::State<'_, SearchState>) -> Bootstrap {
    let app_count = state.apps.read().map(|index| index.len()).unwrap_or(0);

    Bootstrap {
        app_count,
        version: env!("CARGO_PKG_VERSION"),
    }
}

#[tauri::command]
async fn search(
    mut query: String,
    scope: String,
    app: AppHandle,
) -> Result<Vec<ResultItem>, String> {
    let mut scope = Scope::parse(Some(scope.as_str()));

    let command_rest = query
        .trim_start()
        .strip_prefix('>')
        .or_else(|| query.trim_start().strip_prefix('＞'))
        .map(str::to_owned);
    if let Some(rest) = command_rest {
        scope = Scope::Commands;
        query = rest.trim_start().to_owned();
    }

    let result_limit = if query.trim().is_empty() { 200 } else { 50 };
    let (mut items, include_files) = {
        let state = app.state::<SearchState>();
        let index = state.apps.read().map_err(|_| "索引不可用".to_owned())?;

        let mut items = Vec::new();
        if matches!(scope, Scope::All | Scope::Apps) {
            items.extend(index.search(&query, result_limit));
        }
        if matches!(scope, Scope::All | Scope::Commands) {
            items.extend(command_items(&query));
        }
        if matches!(scope, Scope::All | Scope::Plugins) {
            let plugin_scope = matches!(scope, Scope::Plugins);
            items.extend(plugin_items(
                &state.plugins,
                &query,
                plugin_scope,
                if plugin_scope { 20 } else { 3 },
            ));
        }
        if matches!(scope, Scope::All | Scope::Clipboard) {
            let clipboard_limit = if matches!(scope, Scope::Clipboard) {
                20
            } else {
                10
            };
            items.extend(clipboard_items(
                state.inner(),
                &query,
                matches!(scope, Scope::Clipboard),
                clipboard_limit,
            ));
        }

        (items, matches!(scope, Scope::All | Scope::Files))
    };

    if include_files && query.chars().count() >= 2 {
        let file_query = query.clone();
        if let Ok(file_items) =
            tauri::async_runtime::spawn_blocking(move || search_files(&file_query, 30)).await
        {
            items.extend(file_items);
        }
    }

    items.sort_by(|left, right| {
        right
            .score
            .partial_cmp(&left.score)
            .unwrap_or(CmpOrdering::Equal)
    });
    items.truncate(result_limit);

    #[cfg(debug_assertions)]
    eprintln!("Tao: search {:?} -> {} items", query, items.len());

    Ok(items)
}

#[tauri::command]
fn plugin_source(id: String, state: tauri::State<'_, SearchState>) -> Result<PluginSource, String> {
    state
        .plugins
        .iter()
        .find(|plugin| plugin.manifest.id == id)
        .map(|plugin| PluginSource {
            id: plugin.manifest.id.clone(),
            name: plugin.manifest.name.clone(),
            html: plugin.html.clone(),
        })
        .ok_or_else(|| "插件不存在".to_owned())
}

#[tauri::command]
fn plugin_storage_get(
    plugin_id: String,
    key: String,
    state: tauri::State<'_, SearchState>,
) -> Result<Option<String>, String> {
    if !state
        .plugins
        .iter()
        .any(|plugin| plugin.manifest.id == plugin_id)
    {
        return Err("插件不存在".to_owned());
    }
    if key.is_empty() || key.len() > 256 {
        return Err("无效的 storage key".to_owned());
    }

    Ok(state.usage.plugin_get(&plugin_id, &key))
}

#[tauri::command]
fn plugin_storage_set(
    plugin_id: String,
    key: String,
    value: String,
    state: tauri::State<'_, SearchState>,
) -> Result<(), String> {
    if !state
        .plugins
        .iter()
        .any(|plugin| plugin.manifest.id == plugin_id)
    {
        return Err("插件不存在".to_owned());
    }
    if key.is_empty() || key.len() > 256 {
        return Err("无效的 storage key".to_owned());
    }
    if value.len() > 64 * 1024 {
        return Err("storage value 超过 64KB".to_owned());
    }

    if state.usage.plugin_set(&plugin_id, &key, &value) {
        Ok(())
    } else {
        Err("storage 写入失败".to_owned())
    }
}

#[tauri::command]
fn clipboard_paste(
    item_id: String,
    app: AppHandle,
    state: tauri::State<'_, SearchState>,
) -> Result<PasteOutcome, String> {
    let id = item_id
        .strip_prefix("clip:")
        .ok_or_else(|| "无效剪贴板条目".to_owned())?
        .parse::<i64>()
        .map_err(|_| "无效剪贴板条目".to_owned())?;

    let text = state
        .clipboard
        .read()
        .map_err(|_| "剪贴板不可用".to_owned())?
        .iter()
        .find(|item| item.id == id)
        .map(|item| item.text.clone())
        .ok_or_else(|| "剪贴板条目不存在".to_owned())?;

    // Always put the item on the clipboard first: this is the guaranteed
    // fallback when Accessibility is unavailable.
    write_clipboard(&text);

    let trusted = unsafe { AXIsProcessTrusted() != 0 };
    let secure_input = unsafe { IsSecureEventInputEnabled() != 0 };
    if !trusted || secure_input {
        return Ok(PasteOutcome { pasted: false });
    }

    let target_pid = app
        .try_state::<FocusState>()
        .map(|focus| focus.previous_pid.load(Ordering::Relaxed))
        .unwrap_or(-1);

    if target_pid <= 0 {
        return Ok(PasteOutcome { pasted: false });
    }

    hide_panel_impl(&app, false);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        paste_into_pid(target_pid);
    });

    Ok(PasteOutcome { pasted: true })
}

#[tauri::command]
fn execute(
    item_id: String,
    app: AppHandle,
    state: tauri::State<'_, SearchState>,
) -> Result<(), String> {
    if let Some(id) = item_id.strip_prefix("clip:") {
        let id = id.parse::<i64>().map_err(|_| "无效剪贴板条目".to_owned())?;
        let text = state
            .clipboard
            .read()
            .map_err(|_| "剪贴板不可用".to_owned())?
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.text.clone())
            .ok_or_else(|| "剪贴板条目不存在".to_owned())?;

        write_clipboard(&text);
        return Ok(());
    }

    if let Some(path) = item_id.strip_prefix("file:") {
        return open_path(Path::new(path)).map_err(|error| error.to_string());
    }

    if let Some(entry_id) = item_id.strip_prefix("app:") {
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
            state.usage.record(entry_id, uses, last_used_at);
        }

        return Ok(());
    }

    match item_id.as_str() {
        "cmd:quit" => {
            app.exit(0);
            Ok(())
        }
        "cmd:reindex" => {
            if let Some(count) = reindex_apps(state.inner()) {
                let _ = app.emit("app-index:updated", count);
            }
            Ok(())
        }
        _ => Err("未知条目".to_owned()),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let shortcut = Shortcut::new(Some(Modifiers::ALT), Code::Space);
    let shortcut_handler = shortcut;
    let clipboard_shortcut = Shortcut::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::KeyV);
    let clipboard_shortcut_handler = clipboard_shortcut;
    let dev_show = std::env::var_os("TAO_DEV_SHOW").is_some();

    tauri::Builder::default()
        // Must be the first plugin: a second launch should surface the existing
        // panel instead of starting another menu bar instance.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show_panel(app);
        }))
        .plugin(tauri_nspanel::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }

                    if shortcut == &shortcut_handler {
                        toggle_panel(app);
                    } else if shortcut == &clipboard_shortcut_handler {
                        show_panel(app);
                        let _ = app.emit("panel:scope", "clipboard");
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            hide_panel,
            toggle_panel_command,
            bootstrap,
            search,
            execute,
            clipboard_paste,
            plugin_source,
            plugin_storage_get,
            plugin_storage_set
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            {
                // Tao lives in the menu bar, never in the Dock.
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }

            app.manage(FocusState::default());
            app.manage(PanelState::default());

            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let usage = UsageDb::open(&data_dir.join("tao.sqlite3"))?;

            let mut app_index = AppIndex::scan();
            app_index.apply_usage(&usage.load());
            let clipboard = usage.load_clipboard(200);

            let plugin_root = std::env::var_os("TAO_PLUGIN_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/examples")
                });
            let plugins = load_plugins(&plugin_root);

            eprintln!(
                "Tao: indexed {} applications ({} icons), {} clipboard items, {} plugins",
                app_index.len(),
                app_index.icon_count(),
                clipboard.len(),
                plugins.len()
            );
            app.manage(SearchState {
                apps: RwLock::new(app_index),
                usage,
                clipboard: RwLock::new(clipboard),
                plugins,
            });

            start_app_index_refresher(app.handle().clone());

            let watcher_app = app.handle().clone();
            std::thread::spawn(move || clipboard_watcher(watcher_app));

            build_tray(app)?;

            let window = app
                .get_webview_window("main")
                .expect("main window should exist");
            let panel = window.to_panel::<LauncherPanel>()?;

            // Non-activating: clicking/focusing the panel must not activate Tao
            // or switch the user away from the app they were using.
            panel.add_style_mask(StyleMask::empty().nonactivating_panel().value())?;
            panel.set_level(PanelLevel::Status.value());
            panel.set_collection_behavior(
                CollectionBehavior::new()
                    .can_join_all_spaces()
                    .full_screen_auxiliary()
                    .value(),
            );
            // NSPanel hides itself when the app deactivates by default. That is
            // fatal for a menu-bar utility; we own the show/hide policy.
            panel.set_hides_on_deactivate(false);
            panel.set_released_when_closed(false);
            panel.set_opaque(false);
            panel.set_transparent(true);

            if let Err(error) = app.global_shortcut().register(shortcut) {
                eprintln!("Tao: failed to register Option+Space: {error}");
            }
            if let Err(error) = app.global_shortcut().register(clipboard_shortcut) {
                eprintln!("Tao: failed to register Option+Shift+V: {error}");
            }

            if dev_show {
                show_panel(app.handle());
            }

            Ok(())
        })
        .on_window_event(move |window, event| {
            if let WindowEvent::Moved(position) = event
                && window.label() == "main"
            {
                remember_panel_position(window.app_handle(), window, *position);
            }

            if dev_show {
                return;
            }
            if let WindowEvent::Focused(false) = event
                && window.label() == "main"
            {
                hide_panel_impl(window.app_handle(), false);
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Tao");
}
