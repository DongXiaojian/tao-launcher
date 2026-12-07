mod commands;
mod db;
mod panel;
mod state;
mod tray;

use std::path::PathBuf;
use std::sync::RwLock;

use tao_plugin_host::PluginRegistry;
use tao_search::AppIndex;
use tauri::{Emitter, Manager, WindowEvent};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

use crate::db::StorageDb;
use crate::panel::{
    configure_panel, hide_panel_with_focus_policy, remember_panel_position, show_panel,
    toggle_panel,
};
use crate::state::{AppState, FocusState, PanelState};
use crate::tray::{build_tray, start_background_workers};

pub fn run() {
    let launcher_shortcut = Shortcut::new(Some(Modifiers::ALT), Code::Space);
    let clipboard_shortcut = Shortcut::new(Some(Modifiers::ALT | Modifiers::SHIFT), Code::KeyV);
    let dev_show = std::env::var_os("TAO_DEV_SHOW").is_some();

    tauri::Builder::default()
        // Must be registered first: a second launch surfaces the existing panel.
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
                    if shortcut == &launcher_shortcut {
                        toggle_panel(app);
                    } else if shortcut == &clipboard_shortcut {
                        show_panel(app);
                        let _ = app.emit("panel:scope", "clipboard");
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            commands::hide_panel,
            commands::set_panel_height,
            commands::bootstrap,
            commands::search,
            commands::execute,
            commands::clipboard_paste,
            commands::plugin_source,
            commands::plugin_storage_get,
            commands::plugin_storage_set,
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            app.manage(FocusState::default());
            app.manage(PanelState::default());

            let data_dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            let db = StorageDb::open(&data_dir.join("tao.sqlite3"))?;

            let mut app_index = AppIndex::scan();
            app_index.apply_usage(&db.load_app_usage());
            let clipboard = db.load_clipboard();

            let plugin_root = std::env::var_os("TAO_PLUGIN_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/examples")
                });
            let plugins = PluginRegistry::load(&plugin_root);

            eprintln!(
                "Tao: indexed {} applications ({} icons), {} clipboard items, {} plugins",
                app_index.len(),
                app_index.icon_count(),
                clipboard.len(),
                plugins.len()
            );

            app.manage(AppState {
                apps: RwLock::new(app_index),
                db,
                clipboard: RwLock::new(clipboard),
                plugins,
            });

            start_background_workers(app.handle());
            build_tray(app)?;

            let window = app
                .get_webview_window("main")
                .expect("main window should exist");
            configure_panel(&window)?;

            if let Err(error) = app.global_shortcut().register(launcher_shortcut) {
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
            if window.label() != "main" {
                return;
            }
            match event {
                WindowEvent::Moved(position) => {
                    remember_panel_position(window.app_handle(), window, *position);
                }
                WindowEvent::Focused(false) if !dev_show => {
                    hide_panel_with_focus_policy(window.app_handle(), false);
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Tao");
}
