use std::path::Path;
use std::sync::Mutex;

use nookim_sdk::{ModuleId, module::module_storage_prefix};
use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("storage lock poisoned")]
    Poisoned,
}

pub type StorageResult<T> = Result<T, StorageError>;

/// 单写串行化 SQLite 隔离存储：强制 WAL + secure_delete，并按模块 ID 隔离命名空间。
pub struct ScopedStorage {
    conn: Mutex<Connection>,
}

impl ScopedStorage {
    pub fn open_file(path: &Path) -> StorageResult<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> StorageResult<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> StorageResult<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA secure_delete = ON;
            PRAGMA busy_timeout = 3000;
            CREATE TABLE IF NOT EXISTS module_states (
                module_id TEXT PRIMARY KEY,
                enabled INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS module_kv (
                namespaced_key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            ",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn get_module_enabled(&self, module_id: ModuleId) -> StorageResult<Option<bool>> {
        let conn = self.conn.lock().map_err(|_| StorageError::Poisoned)?;
        let row: Option<i64> = conn
            .query_row(
                "SELECT enabled FROM module_states WHERE module_id = ?1",
                params![module_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(row.map(|v| v != 0))
    }

    pub fn set_module_enabled(&self, module_id: ModuleId, enabled: bool) -> StorageResult<()> {
        let conn = self.conn.lock().map_err(|_| StorageError::Poisoned)?;
        conn.execute(
            "INSERT INTO module_states (module_id, enabled) VALUES (?1, ?2)
             ON CONFLICT(module_id) DO UPDATE SET enabled = excluded.enabled",
            params![module_id, if enabled { 1 } else { 0 }],
        )?;
        Ok(())
    }

    pub fn put_kv(&self, module_id: ModuleId, key: &str, value: &str) -> StorageResult<()> {
        let ns_key = format!("{}{}", module_storage_prefix(module_id), key);
        let conn = self.conn.lock().map_err(|_| StorageError::Poisoned)?;
        conn.execute(
            "INSERT INTO module_kv (namespaced_key, value) VALUES (?1, ?2)
             ON CONFLICT(namespaced_key) DO UPDATE SET value = excluded.value",
            params![ns_key, value],
        )?;
        Ok(())
    }

    pub fn get_kv(&self, module_id: ModuleId, key: &str) -> StorageResult<Option<String>> {
        let ns_key = format!("{}{}", module_storage_prefix(module_id), key);
        let conn = self.conn.lock().map_err(|_| StorageError::Poisoned)?;
        let val = conn
            .query_row(
                "SELECT value FROM module_kv WHERE namespaced_key = ?1",
                params![ns_key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val)
    }
}
