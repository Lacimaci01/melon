//! Schema migrations, applied in order inside one transaction each.
//! `PRAGMA user_version` records the applied version.

use rusqlite::{Connection, Result};

const MIGRATIONS: &[&str] = &[
    // v1
    "
    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;

    CREATE TABLE search_engines (
        id       TEXT PRIMARY KEY,
        name     TEXT NOT NULL,
        template TEXT NOT NULL,
        position INTEGER NOT NULL
    ) WITHOUT ROWID;

    CREATE TABLE history (
        id          INTEGER PRIMARY KEY,
        url         TEXT NOT NULL UNIQUE,
        title       TEXT NOT NULL DEFAULT '',
        visit_count INTEGER NOT NULL DEFAULT 1,
        last_visit  INTEGER NOT NULL
    );
    CREATE INDEX history_last_visit ON history(last_visit DESC);

    CREATE TABLE bookmarks (
        id       INTEGER PRIMARY KEY,
        url      TEXT NOT NULL UNIQUE,
        title    TEXT NOT NULL DEFAULT '',
        created  INTEGER NOT NULL,
        position INTEGER NOT NULL
    );

    CREATE TABLE downloads (
        id       INTEGER PRIMARY KEY,
        url      TEXT NOT NULL,
        path     TEXT NOT NULL,
        state    TEXT NOT NULL,
        received INTEGER NOT NULL DEFAULT 0,
        total    INTEGER NOT NULL DEFAULT -1,
        started  INTEGER NOT NULL,
        finished INTEGER
    );
    CREATE INDEX downloads_started ON downloads(started DESC);

    CREATE TABLE session (
        slot     TEXT PRIMARY KEY CHECK (slot IN ('current', 'previous')),
        saved_at INTEGER NOT NULL,
        data     TEXT NOT NULL
    ) WITHOUT ROWID;
    ",
];

pub const LATEST_VERSION: i64 = MIGRATIONS.len() as i64;

/// Brings the schema to the latest version. Refuses databases written by a
/// newer Melon instead of guessing at their layout.
pub fn migrate(conn: &mut Connection) -> Result<MigrationOutcome> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current > LATEST_VERSION {
        return Ok(MigrationOutcome::TooNew(current));
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (index + 1) as i64)?;
        tx.commit()?;
    }
    Ok(MigrationOutcome::Current)
}

#[derive(Debug, PartialEq, Eq)]
pub enum MigrationOutcome {
    Current,
    TooNew(i64),
}
