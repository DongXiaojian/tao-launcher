use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, params};
use tao_core::now_secs;

pub const MAX_CLIPBOARD_ITEMS: usize = 500;
const CLIPBOARD_RETENTION_SECS: i64 = 30 * 24 * 60 * 60;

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

    pub fn load_clipboard(&self) -> Vec<ClipItem> {
        let Ok(connection) = self.connection.lock() else {
            return Vec::new();
        };
        let Ok(mut statement) = connection
            .prepare("SELECT id, text, created_at FROM clipboard_items ORDER BY id DESC LIMIT ?1")
        else {
            return Vec::new();
        };
        let Ok(rows) = statement.query_map([MAX_CLIPBOARD_ITEMS as i64], |row| {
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

    pub fn insert_clipboard(&self, text: &str) -> Option<ClipItem> {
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

        let cutoff = created_at - CLIPBOARD_RETENTION_SECS;
        let _ = connection.execute(
            "DELETE FROM clipboard_items WHERE created_at < ?1",
            params![cutoff],
        );
        let _ = connection.execute(
            "DELETE FROM clipboard_items WHERE id NOT IN (
               SELECT id FROM clipboard_items ORDER BY id DESC LIMIT ?1
             )",
            params![MAX_CLIPBOARD_ITEMS as i64],
        );

        Some(ClipItem {
            id,
            text: text.to_owned(),
            created_at,
        })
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

    pub fn plugin_set(&self, plugin_id: &str, key: &str, value: &str) -> bool {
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

        assert!(db.insert_clipboard("hello").is_some());
        assert!(db.insert_clipboard("hello").is_none());
        assert!(db.insert_clipboard("world").is_some());
        let clips = db.load_clipboard();
        assert_eq!(clips.len(), 2);
        assert_eq!(clips[0].text, "world");

        assert!(db.plugin_set("com.tao.json", "draft", "{}"));
        assert_eq!(
            db.plugin_get("com.tao.json", "draft").as_deref(),
            Some("{}")
        );

        drop(db);
        let _ = std::fs::remove_file(db_path);
    }
}
