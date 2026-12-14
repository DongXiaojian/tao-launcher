use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, RwLock};

use tao_platform::frontmost_pid;
use tao_plugin_host::PluginRegistry;
use tao_search::AppIndex;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition};

use crate::db::{ClipItem, StorageDb};

pub const MAX_CLIPBOARD_TEXT_BYTES: usize = 1_000_000;

/// The app that was frontmost before the panel was shown. Stores only a PID so
/// it can safely cross threads without holding AppKit objects.
#[derive(Default)]
pub struct FocusState {
    previous_pid: AtomicI32,
}

impl FocusState {
    pub fn remember_current(&self) {
        if let Some(pid) = frontmost_pid() {
            self.previous_pid.store(pid, Ordering::Relaxed);
        }
    }

    pub fn take(&self) -> Option<i32> {
        let pid = self.previous_pid.swap(-1, Ordering::Relaxed);
        (pid > 0).then_some(pid)
    }

    pub fn get(&self) -> Option<i32> {
        let pid = self.previous_pid.load(Ordering::Relaxed);
        (pid > 0).then_some(pid)
    }

    pub fn clear(&self) {
        self.previous_pid.store(-1, Ordering::Relaxed);
    }
}

/// Session-scoped per-display panel positions.
#[derive(Default)]
pub struct PanelState {
    pub positions: Mutex<HashMap<String, PhysicalPosition<i32>>>,
}

pub struct AppState {
    pub apps: RwLock<AppIndex>,
    pub db: StorageDb,
    pub clipboard: RwLock<Vec<ClipItem>>,
    pub plugins: RwLock<PluginRegistry>,
    pub plugin_roots: Vec<PathBuf>,
    pub user_plugin_dir: PathBuf,
    pub active_plugin: Mutex<Option<String>>,
    pub store_cache: Mutex<Option<crate::plugin_store::StoreCache>>,
    pub store_inflight: Mutex<HashSet<String>>,
    pub settings: RwLock<crate::settings::AppSettings>,
    pub shortcuts: Mutex<crate::settings::ActiveShortcuts>,
}

pub fn reload_plugins(state: &AppState) -> usize {
    let next = PluginRegistry::load_from_roots(&state.plugin_roots);
    let count = next.len();
    if let Ok(mut guard) = state.plugins.write() {
        *guard = next;
    }
    count
}

/// Rebuild the app index and plugin registry off the UI thread, carry over
/// cached icons, then hydrate any newly discovered app icons on the AppKit main
/// thread and notify the frontend.
pub fn refresh_app_index(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };

    let _ = reload_plugins(&state);

    let mut next_index = AppIndex::scan();
    next_index.apply_usage(&state.db.load_app_usage());

    if let Ok(current) = state.apps.read() {
        next_index.carry_over_icons(&current);
    }
    if let Ok(mut current) = state.apps.write() {
        *current = next_index;
    } else {
        return;
    }

    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(state) = app_handle.try_state::<AppState>() else {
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
