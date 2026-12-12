//! Download records. Gecko performs the transfer (with its own security
//! checks and Mark-of-the-Web); Melon keeps the list and offers actions.

use rusqlite::{Row, params};

use crate::storage::{Database, DbResult, now_ms};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadState {
    Downloading,
    Paused,
    Done,
    Failed,
    Canceled,
}

impl DownloadState {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "downloading" => Self::Downloading,
            "paused" => Self::Paused,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "canceled" => Self::Canceled,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Downloading => "downloading",
            Self::Paused => "paused",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }

    pub fn is_final(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Canceled)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    /// Database id (0 for private downloads, which are never stored).
    pub id: i64,
    /// Engine-side id while the engine knows the download.
    pub engine_id: Option<u64>,
    pub url: String,
    pub path: String,
    pub state: DownloadState,
    pub received: i64,
    pub total: i64,
    pub started: i64,
    pub finished: Option<i64>,
    pub private: bool,
    pub error: String,
}

impl Download {
    pub fn file_name(&self) -> &str {
        self.path.rsplit(['\\', '/']).next().unwrap_or(&self.path)
    }

    pub fn progress(&self) -> Option<f32> {
        (self.total > 0).then(|| (self.received as f32 / self.total as f32).clamp(0.0, 1.0))
    }
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Download> {
    let state: String = r.get(3)?;
    Ok(Download {
        id: r.get(0)?,
        engine_id: None,
        url: r.get(1)?,
        path: r.get(2)?,
        state: DownloadState::parse(&state).unwrap_or(DownloadState::Failed),
        received: r.get(4)?,
        total: r.get(5)?,
        started: r.get(6)?,
        finished: r.get(7)?,
        private: false,
        error: String::new(),
    })
}

pub fn insert(db: &Database, d: &Download) -> DbResult<i64> {
    db.conn()
        .prepare_cached(
            "INSERT INTO downloads(url, path, state, received, total, started, finished)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![d.url, d.path, d.state.as_str(), d.received, d.total, d.started, d.finished])?;
    Ok(db.conn().last_insert_rowid())
}

/// Persists a state change. Progress-only updates are not written: the list
/// shows live progress from memory and the database stores outcomes.
pub fn update(db: &Database, d: &Download) -> DbResult<()> {
    db.conn()
        .prepare_cached(
            "UPDATE downloads SET path = ?2, state = ?3, received = ?4, total = ?5, finished = ?6
             WHERE id = ?1",
        )?
        .execute(params![d.id, d.path, d.state.as_str(), d.received, d.total, d.finished])?;
    Ok(())
}

/// Newest first. Entries interrupted by a crash are reported as failed.
pub fn list(db: &Database, limit: usize) -> DbResult<Vec<Download>> {
    let mut stmt = db.conn().prepare_cached(
        "SELECT id, url, path, state, received, total, started, finished
         FROM downloads ORDER BY started DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit as i64], from_row)?;
    rows.map(|r| {
        r.map(|mut d| {
            if !d.state.is_final() {
                d.state = DownloadState::Failed;
                d.error = "Interrupted when Melon closed".into();
            }
            d
        })
    })
    .collect()
}

pub fn remove(db: &Database, id: i64) -> DbResult<()> {
    db.conn().prepare_cached("DELETE FROM downloads WHERE id = ?1")?.execute([id])?;
    Ok(())
}

pub fn clear_finished(db: &Database) -> DbResult<usize> {
    Ok(db.conn().execute("DELETE FROM downloads WHERE state IN ('done', 'failed', 'canceled')", [])?)
}

pub fn new_record(engine_id: u64, url: &str, path: &str, private: bool) -> Download {
    Download {
        id: 0,
        engine_id: Some(engine_id),
        url: url.to_owned(),
        path: path.to_owned(),
        state: DownloadState::Downloading,
        received: 0,
        total: -1,
        started: now_ms(),
        finished: None,
        private,
        error: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle() {
        let db = Database::open_in_memory().unwrap();
        let mut d = new_record(7, "https://x.example/f.zip", r"C:\Users\u\Downloads\f.zip", false);
        d.id = insert(&db, &d).unwrap();
        assert_eq!(d.file_name(), "f.zip");
        d.state = DownloadState::Done;
        d.received = 100;
        d.total = 100;
        d.finished = Some(now_ms());
        update(&db, &d).unwrap();
        let all = list(&db, 10).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].state, DownloadState::Done);
        assert_eq!(all[0].progress(), Some(1.0));
        assert_eq!(clear_finished(&db).unwrap(), 1);
    }

    #[test]
    fn interrupted_downloads_show_as_failed() {
        let db = Database::open_in_memory().unwrap();
        let d = new_record(1, "https://x.example/a", "a", false);
        insert(&db, &d).unwrap();
        let all = list(&db, 10).unwrap();
        assert_eq!(all[0].state, DownloadState::Failed);
        assert!(!all[0].error.is_empty());
    }

    #[test]
    fn state_strings_roundtrip() {
        for s in [DownloadState::Downloading, DownloadState::Paused, DownloadState::Done, DownloadState::Failed, DownloadState::Canceled] {
            assert_eq!(DownloadState::parse(s.as_str()), Some(s));
        }
        assert_eq!(DownloadState::parse("??"), None);
    }
}
