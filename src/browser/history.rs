//! Browsing history: one row per URL (visit count + last visit), which keeps
//! the table small and lookups cheap.

use rusqlite::{OptionalExtension, Row, params};

use crate::storage::{Database, DbResult, like_pattern, now_ms};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub visit_count: i64,
    pub last_visit: i64,
}

const MAX_URL: usize = 8192;
const MAX_TITLE: usize = 1024;

/// URLs worth remembering: web pages and local files, not internal or error pages.
pub fn is_recordable(url: &str) -> bool {
    url.len() <= MAX_URL
        && (url.starts_with("https://") || url.starts_with("http://") || url.starts_with("file:///"))
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry { id: r.get(0)?, url: r.get(1)?, title: r.get(2)?, visit_count: r.get(3)?, last_visit: r.get(4)? })
}

fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn record_visit(db: &Database, url: &str, title: &str) -> DbResult<()> {
    record_visit_at(db, url, title, now_ms())
}

pub fn record_visit_at(db: &Database, url: &str, title: &str, at: i64) -> DbResult<()> {
    if !is_recordable(url) {
        return Ok(());
    }
    db.conn()
        .prepare_cached(
            "INSERT INTO history(url, title, visit_count, last_visit) VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(url) DO UPDATE SET
                visit_count = visit_count + 1,
                last_visit = excluded.last_visit,
                title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE history.title END",
        )?
        .execute(params![url, clip(title, MAX_TITLE), at])?;
    Ok(())
}

/// Updates the title of an already recorded URL (titles arrive after the visit).
pub fn update_title(db: &Database, url: &str, title: &str) -> DbResult<()> {
    if title.is_empty() || !is_recordable(url) {
        return Ok(());
    }
    db.conn()
        .prepare_cached("UPDATE history SET title = ?2 WHERE url = ?1 AND title IS NOT ?2")?
        .execute(params![url, clip(title, MAX_TITLE)])?;
    Ok(())
}

/// Newest first. `query` filters by URL or title (case-insensitive for ASCII).
pub fn list(db: &Database, query: &str, limit: usize, offset: usize) -> DbResult<Vec<HistoryEntry>> {
    let query = query.trim();
    let mut out = Vec::new();
    if query.is_empty() {
        let mut stmt = db.conn().prepare_cached(
            "SELECT id, url, title, visit_count, last_visit FROM history
             ORDER BY last_visit DESC LIMIT ?1 OFFSET ?2",
        )?;
        for row in stmt.query_map(params![limit as i64, offset as i64], from_row)? {
            out.push(row?);
        }
    } else {
        let pattern = like_pattern(query);
        let mut stmt = db.conn().prepare_cached(
            "SELECT id, url, title, visit_count, last_visit FROM history
             WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
             ORDER BY last_visit DESC LIMIT ?2 OFFSET ?3",
        )?;
        for row in stmt.query_map(params![pattern, limit as i64, offset as i64], from_row)? {
            out.push(row?);
        }
    }
    Ok(out)
}

/// Address bar suggestions: frequently and recently visited matches.
pub fn suggest(db: &Database, text: &str, limit: usize) -> DbResult<Vec<HistoryEntry>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let pattern = like_pattern(text);
    let mut stmt = db.conn().prepare_cached(
        "SELECT id, url, title, visit_count, last_visit FROM history
         WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
         ORDER BY (visit_count * 4 + last_visit / 86400000) DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![pattern, limit as i64], from_row)?;
    rows.collect()
}

pub fn get(db: &Database, url: &str) -> DbResult<Option<HistoryEntry>> {
    db.conn()
        .prepare_cached("SELECT id, url, title, visit_count, last_visit FROM history WHERE url = ?1")?
        .query_row([url], from_row)
        .optional()
}

pub fn delete(db: &Database, id: i64) -> DbResult<()> {
    db.conn().prepare_cached("DELETE FROM history WHERE id = ?1")?.execute([id])?;
    Ok(())
}

pub fn clear(db: &Database) -> DbResult<()> {
    db.conn().execute("DELETE FROM history", [])?;
    Ok(())
}

pub fn count(db: &Database) -> DbResult<i64> {
    db.conn().query_row("SELECT COUNT(*) FROM history", [], |r| r.get(0))
}

/// History entries kept across sessions. Suggestions scan the table on each
/// keystroke (about 0.15 us per row in `cargo bench`), so the table is
/// bounded: 20,000 rows keep a suggestion query near 3 ms.
pub const HISTORY_LIMIT: usize = 20_000;

/// Keeps at most `keep` entries (oldest removed). Run off the startup path.
pub fn prune(db: &Database, keep: usize) -> DbResult<usize> {
    let removed = db.conn().execute(
        "DELETE FROM history WHERE id IN (
            SELECT id FROM history ORDER BY last_visit DESC LIMIT -1 OFFSET ?1)",
        [keep as i64],
    )?;
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_aggregates_visits() {
        let db = Database::open_in_memory().unwrap();
        record_visit_at(&db, "https://a.example/", "A", 1000).unwrap();
        record_visit_at(&db, "https://a.example/", "", 2000).unwrap();
        record_visit_at(&db, "https://b.example/", "B", 1500).unwrap();
        let all = list(&db, "", 10, 0).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].url, "https://a.example/");
        assert_eq!((all[0].visit_count, all[0].last_visit, all[0].title.as_str()), (2, 2000, "A"));
        assert_eq!(count(&db).unwrap(), 2);
    }

    #[test]
    fn ignores_internal_and_error_urls() {
        let db = Database::open_in_memory().unwrap();
        for url in ["about:blank", "melon:history", "about:neterror?e=x", "data:text/html,x", "javascript:x"] {
            record_visit(&db, url, "x").unwrap();
        }
        assert_eq!(count(&db).unwrap(), 0);
    }

    #[test]
    fn titles_search_and_delete() {
        let db = Database::open_in_memory().unwrap();
        record_visit_at(&db, "https://rust-lang.org/", "", 1).unwrap();
        update_title(&db, "https://rust-lang.org/", "Rust Programming Language").unwrap();
        record_visit_at(&db, "https://example.com/100%_off", "Sale", 2).unwrap();
        assert_eq!(list(&db, "programming", 10, 0).unwrap().len(), 1);
        assert_eq!(list(&db, "100%_", 10, 0).unwrap().len(), 1);
        assert_eq!(list(&db, "%", 10, 0).unwrap().len(), 1, "% must be literal");
        let hit = get(&db, "https://rust-lang.org/").unwrap().unwrap();
        delete(&db, hit.id).unwrap();
        assert!(get(&db, "https://rust-lang.org/").unwrap().is_none());
        clear(&db).unwrap();
        assert_eq!(count(&db).unwrap(), 0);
    }

    #[test]
    fn suggestions_rank_frequent_first() {
        let db = Database::open_in_memory().unwrap();
        for _ in 0..5 {
            record_visit_at(&db, "https://docs.rs/", "Docs.rs", 10).unwrap();
        }
        record_visit_at(&db, "https://docs.example/", "Docs", 20).unwrap();
        let s = suggest(&db, "docs", 5).unwrap();
        assert_eq!(s[0].url, "https://docs.rs/");
        assert!(suggest(&db, "  ", 5).unwrap().is_empty());
    }

    #[test]
    fn prune_keeps_newest() {
        let db = Database::open_in_memory().unwrap();
        for i in 0..10 {
            record_visit_at(&db, &format!("https://e.example/{i}"), "", i).unwrap();
        }
        assert_eq!(prune(&db, 3).unwrap(), 7);
        let left: Vec<_> = list(&db, "", 10, 0).unwrap().into_iter().map(|e| e.last_visit).collect();
        assert_eq!(left, [9, 8, 7]);
    }

    #[test]
    fn long_titles_are_clipped_on_char_boundary() {
        let db = Database::open_in_memory().unwrap();
        let title = "é".repeat(2000);
        record_visit(&db, "https://t.example/", &title).unwrap();
        let e = get(&db, "https://t.example/").unwrap().unwrap();
        assert!(e.title.len() <= MAX_TITLE && e.title.chars().all(|c| c == 'é'));
    }
}
