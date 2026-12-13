mod commands;
mod db;
mod panel;
mod plugin_archive;
mod plugin_broker;
mod plugin_protocol;
mod plugin_store;
mod state;
mod tray;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

use tao_plugin_host::{PLUGIN_PROTOCOL_SCHEME, PluginRegistry};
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
        .register_uri_scheme_protocol(PLUGIN_PROTOCOL_SCHEME, plugin_protocol::handle_request)
        .invoke_handler(tauri::generate_handler![
            commands::hide_panel,
            commands::set_panel_height,
            commands::bootstrap,
            commands::search,
            commands::execute,
            commands::clipboard_paste,
            plugin_broker::plugin_open,
            plugin_broker::plugin_close,
            plugin_broker::plugin_bridge,
            plugin_store::plugin_store_config,
            plugin_store::plugin_store_list,
            plugin_store::plugin_store_set_registry_url,
            plugin_store::plugin_store_install,
            plugin_store::plugin_store_uninstall,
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

            let user_plugin_dir = data_dir.join("plugins");
            std::fs::create_dir_all(&user_plugin_dir)?;

            let mut plugin_roots = Vec::new();
            if let Some(custom_dir) = std::env::var_os("TAO_PLUGIN_DIR") {
                plugin_roots.push(PathBuf::from(custom_dir));
            } else {
                if let Ok(resource_dir) = app.path().resource_dir() {
                    let bundled_plugins = resource_dir.join("plugins");
                    if bundled_plugins.exists() {
                        plugin_roots.push(bundled_plugins);
                    }
                }
                let workspace_examples =
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/examples");
                if workspace_examples.exists() {
                    plugin_roots.push(workspace_examples);
                }
            }
            plugin_roots.push(user_plugin_dir.clone());

            let plugins = PluginRegistry::load_from_roots(&plugin_roots);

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
                plugins: RwLock::new(plugins),
                plugin_roots,
                user_plugin_dir,
                active_plugin: Mutex::new(None),
                store_cache: Mutex::new(None),
                store_inflight: Mutex::new(HashSet::new()),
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
