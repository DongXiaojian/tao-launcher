use std::time::Duration;

use tao_platform::ClipboardReader;
use tauri::{
    AppHandle, Emitter, Manager,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
};

use crate::db::MAX_CLIPBOARD_ITEMS;
use crate::panel::show_panel;
use crate::state::{AppState, MAX_CLIPBOARD_TEXT_BYTES, refresh_app_index};

pub fn build_tray(app: &mut tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "打开 Tao", true, None::<&str>)?;
    let clipboard = MenuItem::with_id(app, "clipboard", "剪贴板历史", true, None::<&str>)?;
    let store = MenuItem::with_id(app, "store", "插件商店", true, None::<&str>)?;
    let settings = MenuItem::with_id(app, "settings", "设置…", true, None::<&str>)?;
    let reindex = MenuItem::with_id(app, "reindex", "重新索引应用", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 Tao", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&open, &clipboard, &store, &settings, &reindex, &quit],
    )?;

    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png"))?;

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
            "store" => {
                show_panel(app);
                let _ = app.emit("panel:store", ());
            }
            "settings" => {
                show_panel(app);
                let _ = app.emit("panel:settings", ());
            }
            "reindex" => {
                let handle = app.clone();
                std::thread::spawn(move || refresh_app_index(&handle));
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .build(app)?;

    Ok(())
}

pub fn start_background_workers(app: &AppHandle) {
    let refresh_app = app.clone();
    let interval = app_index_refresh_interval();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(interval);
            refresh_app_index(&refresh_app);
        }
    });

    let clipboard_app = app.clone();
    std::thread::spawn(move || clipboard_watcher(clipboard_app));
}

fn app_index_refresh_interval() -> Duration {
    std::env::var("TAO_INDEX_REFRESH_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
        .unwrap_or_else(|| Duration::from_secs(20 * 60))
}

fn clipboard_watcher(app: AppHandle) {
    let mut reader = ClipboardReader::new();

    loop {
        std::thread::sleep(Duration::from_millis(350));

        let Some(text) = reader.poll_public_text(MAX_CLIPBOARD_TEXT_BYTES) else {
            continue;
        };
        let Some(state) = app.try_state::<AppState>() else {
            continue;
        };
        let (enabled, retention_days, max_items) = state
            .settings
            .read()
            .map(|s| {
                (
                    s.clipboard_enabled,
                    s.clipboard_retention_days,
                    s.clipboard_max_items,
                )
            })
            .unwrap_or((true, 30, MAX_CLIPBOARD_ITEMS));
        if !enabled {
            continue;
        }
        let Some(item) = state
            .db
            .insert_clipboard_with_limits(&text, retention_days, max_items)
        else {
            continue;
        };

        if let Ok(mut items) = state.clipboard.write() {
            items.insert(0, item);
            items.truncate(max_items);
        }

        #[cfg(debug_assertions)]
        eprintln!("Tao: captured clipboard text ({} bytes)", text.len());
    }
}
