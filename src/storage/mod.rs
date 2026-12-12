//! Persistent browser data in SQLite: settings, search engines, history,
//! bookmarks, downloads and session snapshots.

pub mod database;
pub mod migrations;

pub use database::{Database, DbError, DbResult, like_pattern, now_ms};
