//! SQLite connection: opening, tuning, corruption recovery, settings.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};

use super::migrations::{self, MigrationOutcome};

pub use rusqlite::Error as DbError;
pub type DbResult<T> = Result<T, DbError>;

pub struct Database {
    conn: Connection,
    path: Option<PathBuf>,
    /// Set when a corrupt or unreadable database was moved aside at startup.
    pub recovered_from: Option<PathBuf>,
}

impl Database {
    /// Opens (or creates) the database at `path`. A database that cannot be
    /// read or fails its quick integrity check is renamed to
    /// `<name>.corrupt-<unix-ms>` and replaced by an empty one, so bad data on
    /// disk never prevents the browser from starting.
    pub fn open(path: &Path) -> DbResult<Self> {
        match Self::open_checked(path) {
            Ok(db) => Ok(db),
            Err(first_error) => {
                let aside = path.with_extension(format!("sqlite.corrupt-{}", now_ms()));
                if std::fs::rename(path, &aside).is_err() {
                    return Err(first_error);
                }
                for suffix in ["-wal", "-shm"] {
                    let side = PathBuf::from(format!("{}{suffix}", path.display()));
                    let _ = std::fs::remove_file(side);
                }
                let mut db = Self::open_checked(path)?;
                db.recovered_from = Some(aside);
                Ok(db)
            }
        }
    }

    fn open_checked(path: &Path) -> DbResult<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(path, flags)?;
        let mut db = Self { conn, path: Some(path.to_owned()), recovered_from: None };
        db.configure(true)?;
        let ok: String = db.conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if ok != "ok" {
            return Err(DbError::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
                Some(ok),
            ));
        }
        db.migrate()?;
        Ok(db)
    }

    /// In-memory database for tests and private browsing.
    pub fn open_in_memory() -> DbResult<Self> {
        let conn = Connection::open_in_memory()?;
        let mut db = Self { conn, path: None, recovered_from: None };
        db.configure(false)?;
        db.migrate()?;
        Ok(db)
    }

    fn configure(&mut self, on_disk: bool) -> DbResult<()> {
        if on_disk {
            // WAL: readers never block the writer; NORMAL sync is durable
            // across application crashes and only risks the last commit on
            // power loss, which is acceptable for browser state.
            self.conn.pragma_update(None, "journal_mode", "WAL")?;
            self.conn.pragma_update(None, "synchronous", "NORMAL")?;
        }
        self.conn.pragma_update(None, "foreign_keys", true)?;
        self.conn.pragma_update(None, "temp_store", "MEMORY")?;
        // 2 MiB page cache keeps memory small; browser data sets are tiny.
        self.conn.pragma_update(None, "cache_size", -2048)?;
        self.conn.busy_timeout(std::time::Duration::from_secs(2))?;
        Ok(())
    }

    fn migrate(&mut self) -> DbResult<()> {
        match migrations::migrate(&mut self.conn)? {
            MigrationOutcome::Current => Ok(()),
            MigrationOutcome::TooNew(v) => Err(DbError::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISMATCH),
                Some(format!("database schema v{v} is newer than this Melon build")),
            )),
        }
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn schema_version(&self) -> DbResult<i64> {
        self.conn.query_row("PRAGMA user_version", [], |r| r.get(0))
    }

    /* ---------- settings (string key/value) ---------- */

    pub fn get_setting(&self, key: &str) -> DbResult<Option<String>> {
        self.conn
            .prepare_cached("SELECT value FROM settings WHERE key = ?1")?
            .query_row([key], |r| r.get(0))
            .optional()
    }

    /// Writes only when the value actually changes.
    pub fn set_setting(&self, key: &str, value: &str) -> DbResult<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value
                 WHERE settings.value IS NOT excluded.value",
            )?
            .execute(params![key, value])?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> DbResult<()> {
        self.conn.prepare_cached("DELETE FROM settings WHERE key = ?1")?.execute([key])?;
        Ok(())
    }

    /// Checkpoints the WAL into the main file (on clean shutdown).
    pub fn checkpoint(&self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Escapes `%`, `_` and `\` for a `LIKE ... ESCAPE '\'` pattern.
pub fn like_pattern(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('%');
    for c in text.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_and_reports_version() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.schema_version().unwrap(), migrations::LATEST_VERSION);
    }

    #[test]
    fn settings_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(db.get_setting("a").unwrap(), None);
        db.set_setting("a", "1").unwrap();
        db.set_setting("a", "2").unwrap();
        assert_eq!(db.get_setting("a").unwrap().as_deref(), Some("2"));
        db.delete_setting("a").unwrap();
        assert_eq!(db.get_setting("a").unwrap(), None);
    }

    #[test]
    fn unchanged_setting_is_not_rewritten() {
        let db = Database::open_in_memory().unwrap();
        db.set_setting("k", "v").unwrap();
        let before = db.conn().total_changes();
        db.set_setting("k", "v").unwrap();
        assert_eq!(db.conn().total_changes(), before);
    }

    #[test]
    fn like_escaping() {
        assert_eq!(like_pattern("50%_a\\b"), "%50\\%\\_a\\\\b%");
    }

    #[test]
    fn corrupt_file_is_moved_aside() {
        let dir = std::env::temp_dir().join(format!("melon-db-test-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("melon.sqlite");
        std::fs::write(&path, b"this is definitely not a sqlite database, just garbage bytes.......").unwrap();
        let db = Database::open(&path).unwrap();
        assert!(db.recovered_from.as_ref().is_some_and(|p| p.exists()));
        db.set_setting("x", "y").unwrap();
        drop(db);
        let reopened = Database::open(&path).unwrap();
        assert_eq!(reopened.get_setting("x").unwrap().as_deref(), Some("y"));
        assert!(reopened.recovered_from.is_none());
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newer_schema_is_refused_not_clobbered() {
        let dir = std::env::temp_dir().join(format!("melon-db-new-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("melon.sqlite");
        {
            let db = Database::open(&path).unwrap();
            db.conn().pragma_update(None, "user_version", 99).unwrap();
        }
        // A newer schema is moved aside (never migrated down) and a fresh db created.
        let db = Database::open(&path).unwrap();
        assert!(db.recovered_from.is_some());
        assert_eq!(db.schema_version().unwrap(), migrations::LATEST_VERSION);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
