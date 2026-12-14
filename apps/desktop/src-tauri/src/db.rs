use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, params};
use tao_core::now_secs;

pub const MAX_CLIPBOARD_ITEMS: usize = 500;
pub const MAX_PLUGIN_STORAGE_QUOTA_BYTES: usize = 5 * 1024 * 1024;
const SECS_PER_DAY: i64 = 24 * 60 * 60;

#[derive(Debug, Clone)]
pub struct ClipItem {
    pub id: i64,
    pub text: String,
    pub created_at: i64,
}

pub struct StorageDb {
    connection: Mutex<Connection>,
}

impl StorageDb {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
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
             );
             CREATE TABLE IF NOT EXISTS app_settings (
               key TEXT PRIMARY KEY,
               value TEXT NOT NULL
             );",
        )?;

        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    pub fn load_app_usage(&self) -> HashMap<String, (u32, i64)> {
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

    pub fn record_app_usage(&self, entry_id: &str, uses: u32, last_used_at: i64) {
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

    fn query_clipboard_items(connection: &Connection, limit: usize) -> Vec<ClipItem> {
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

    pub fn insert_clipboard_with_limits(
        &self,
        text: &str,
        retention_days: u32,
        max_items: usize,
    ) -> Option<ClipItem> {
        let created_at = now_secs();
        let max_items = max_items.max(1);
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

        Self::prune_clipboard_locked(&connection, created_at, retention_days, max_items);

        Some(ClipItem {
            id,
            text: text.to_owned(),
            created_at,
        })
    }

    pub fn prune_clipboard(&self, retention_days: u32, max_items: usize) -> Vec<ClipItem> {
        let max_items = max_items.max(1);
        let Ok(connection) = self.connection.lock() else {
            return Vec::new();
        };
        Self::prune_clipboard_locked(&connection, now_secs(), retention_days, max_items);
        Self::query_clipboard_items(&connection, max_items)
    }

    fn prune_clipboard_locked(
        connection: &Connection,
        now: i64,
        retention_days: u32,
        max_items: usize,
    ) {
        if retention_days > 0 {
            let cutoff = now - i64::from(retention_days) * SECS_PER_DAY;
            let _ = connection.execute(
                "DELETE FROM clipboard_items WHERE created_at < ?1",
                params![cutoff],
            );
        }
        let _ = connection.execute(
            "DELETE FROM clipboard_items WHERE id NOT IN (
               SELECT id FROM clipboard_items ORDER BY id DESC LIMIT ?1
             )",
            params![max_items as i64],
        );
    }

    pub fn clear_clipboard(&self) -> Result<(), &'static str> {
        let Ok(connection) = self.connection.lock() else {
            return Err("数据库不可用");
        };
        connection
            .execute("DELETE FROM clipboard_items", [])
            .map(|_| ())
            .map_err(|_| "清空剪贴板历史失败")
    }

    pub fn clear_app_usage(&self) -> Result<(), &'static str> {
        let Ok(connection) = self.connection.lock() else {
            return Err("数据库不可用");
        };
        connection
            .execute("DELETE FROM app_usage", [])
            .map(|_| ())
            .map_err(|_| "清除应用热度统计失败")
    }

    pub fn plugin_get(&self, plugin_id: &str, key: &str) -> Option<String> {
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

    pub fn plugin_set(&self, plugin_id: &str, key: &str, value: &str) -> Result<(), &'static str> {
        let Ok(connection) = self.connection.lock() else {
            return Err("数据库不可用");
        };

        let other_bytes: i64 = connection
            .query_row(
                "SELECT COALESCE(SUM(LENGTH(CAST(key AS BLOB)) + LENGTH(CAST(value AS BLOB))), 0)
                 FROM plugin_storage
                 WHERE plugin_id = ?1 AND key != ?2",
                params![plugin_id, key],
                |row| row.get(0),
            )
            .unwrap_or(0);

        let next_total =
            (other_bytes.max(0) as usize).saturating_add(key.len().saturating_add(value.len()));
        if next_total > MAX_PLUGIN_STORAGE_QUOTA_BYTES {
            return Err("插件 storage 总配额超过 5MB");
        }

        connection
            .execute(
                "INSERT INTO plugin_storage(plugin_id, key, value)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(plugin_id, key) DO UPDATE SET value = excluded.value",
                params![plugin_id, key, value],
            )
            .map(|_| ())
            .map_err(|_| "storage 写入失败")
    }

    pub fn plugin_remove(&self, plugin_id: &str, key: &str) -> Result<(), &'static str> {
        let Ok(connection) = self.connection.lock() else {
            return Err("数据库不可用");
        };
        connection
            .execute(
                "DELETE FROM plugin_storage WHERE plugin_id = ?1 AND key = ?2",
                params![plugin_id, key],
            )
            .map(|_| ())
            .map_err(|_| "storage 删除失败")
    }

    pub fn plugin_keys(&self, plugin_id: &str) -> Vec<String> {
        let Ok(connection) = self.connection.lock() else {
            return Vec::new();
        };
        let Ok(mut statement) = connection
            .prepare("SELECT key FROM plugin_storage WHERE plugin_id = ?1 ORDER BY key ASC")
        else {
            return Vec::new();
        };
        let Ok(rows) = statement.query_map(params![plugin_id], |row| row.get::<_, String>(0))
        else {
            return Vec::new();
        };
        rows.flatten().collect()
    }

    pub fn plugin_clear_storage(&self, plugin_id: &str) -> Result<(), &'static str> {
        let Ok(connection) = self.connection.lock() else {
            return Err("数据库不可用");
        };
        connection
            .execute(
                "DELETE FROM plugin_storage WHERE plugin_id = ?1",
                params![plugin_id],
            )
            .map(|_| ())
            .map_err(|_| "清理插件 storage 失败")
    }

    pub fn setting_get(&self, key: &str) -> Option<String> {
        let Ok(connection) = self.connection.lock() else {
            return None;
        };
        connection
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .ok()
    }

    pub fn setting_set(&self, key: &str, value: &str) -> Result<(), &'static str> {
        let Ok(connection) = self.connection.lock() else {
            return Err("数据库不可用");
        };
        connection
            .execute(
                "INSERT INTO app_settings(key, value)
                 VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map(|_| ())
            .map_err(|_| "配置写入失败")
    }

    pub fn setting_remove(&self, key: &str) -> Result<(), &'static str> {
        let Ok(connection) = self.connection.lock() else {
            return Err("数据库不可用");
        };
        connection
            .execute("DELETE FROM app_settings WHERE key = ?1", params![key])
            .map(|_| ())
            .map_err(|_| "配置删除失败")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_usage_clipboard_dedup_and_plugin_storage() {
        let db_path = std::env::temp_dir().join(format!(
            "tao-db-test-{}-{}.sqlite3",
            std::process::id(),
            now_secs()
        ));
        let db = StorageDb::open(&db_path).expect("db should open");

        db.record_app_usage("com.apple.Safari", 3, 1_700_000_000);
        assert_eq!(
            db.load_app_usage().get("com.apple.Safari"),
            Some(&(3, 1_700_000_000))
        );

        assert!(db.insert_clipboard_with_limits("hello", 30, 500).is_some());
        assert!(db.insert_clipboard_with_limits("hello", 30, 500).is_none());
        assert!(db.insert_clipboard_with_limits("world", 30, 500).is_some());
        let clips = db.prune_clipboard(30, 500);
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].text, "world");

        let pruned = db.prune_clipboard(30, 1);
        assert_eq!(pruned.len(), 1);
        assert_eq!(pruned[0].text, "world");

        assert!(db.clear_clipboard().is_ok());
        assert!(db.prune_clipboard(30, 500).is_empty());

        assert!(db.clear_app_usage().is_ok());
        assert!(db.load_app_usage().is_empty());

        assert!(db.plugin_set("com.tao.json", "draft", "{}").is_ok());
        assert!(db.plugin_set("com.tao.json", "indent", "2").is_ok());
        assert_eq!(
            db.plugin_get("com.tao.json", "draft").as_deref(),
            Some("{}")
        );
        assert_eq!(db.plugin_keys("com.tao.json"), vec!["draft", "indent"]);
        assert!(db.plugin_remove("com.tao.json", "indent").is_ok());
        assert_eq!(db.plugin_keys("com.tao.json"), vec!["draft"]);
        assert!(db.plugin_clear_storage("com.tao.json").is_ok());
        assert!(db.plugin_keys("com.tao.json").is_empty());

        assert!(
            db.setting_set("plugin_registry_url", "https://example.com/registry.json")
                .is_ok()
        );
        assert_eq!(
            db.setting_get("plugin_registry_url").as_deref(),
            Some("https://example.com/registry.json")
        );
        assert!(db.setting_remove("plugin_registry_url").is_ok());
        assert!(db.setting_get("plugin_registry_url").is_none());

        drop(db);
        let _ = std::fs::remove_file(db_path);
    }
}
