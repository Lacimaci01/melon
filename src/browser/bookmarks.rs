//! Bookmarks: a flat, ordered list keyed by URL.

use rusqlite::{OptionalExtension, Row, params};

use crate::storage::{Database, DbResult, like_pattern, now_ms};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub created: i64,
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<Bookmark> {
    Ok(Bookmark { id: r.get(0)?, url: r.get(1)?, title: r.get(2)?, created: r.get(3)? })
}

/// Adds a bookmark at the end, or updates the title if the URL is already bookmarked.
pub fn add(db: &Database, url: &str, title: &str) -> DbResult<i64> {
    if url.is_empty() || url.len() > 8192 {
        return Err(rusqlite::Error::InvalidParameterName("url".into()));
    }
    let title: String = title.chars().take(1024).collect();
    db.conn()
        .prepare_cached(
            "INSERT INTO bookmarks(url, title, created, position)
             VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(position), -1) + 1 FROM bookmarks))
             ON CONFLICT(url) DO UPDATE SET title = excluded.title",
        )?
        .execute(params![url, title, now_ms()])?;
    db.conn().query_row("SELECT id FROM bookmarks WHERE url = ?1", [url], |r| r.get(0))
}

pub fn remove_url(db: &Database, url: &str) -> DbResult<bool> {
    Ok(db.conn().prepare_cached("DELETE FROM bookmarks WHERE url = ?1")?.execute([url])? > 0)
}

pub fn remove(db: &Database, id: i64) -> DbResult<bool> {
    Ok(db.conn().prepare_cached("DELETE FROM bookmarks WHERE id = ?1")?.execute([id])? > 0)
}

pub fn rename(db: &Database, id: i64, title: &str) -> DbResult<()> {
    let title: String = title.chars().take(1024).collect();
    db.conn().prepare_cached("UPDATE bookmarks SET title = ?2 WHERE id = ?1")?.execute(params![id, title])?;
    Ok(())
}

pub fn is_bookmarked(db: &Database, url: &str) -> DbResult<bool> {
    Ok(db
        .conn()
        .prepare_cached("SELECT 1 FROM bookmarks WHERE url = ?1")?
        .query_row([url], |_| Ok(()))
        .optional()?
        .is_some())
}

/// All bookmarks in user order, optionally filtered by URL or title.
pub fn list(db: &Database, query: &str) -> DbResult<Vec<Bookmark>> {
    let query = query.trim();
    let mut stmt = db.conn().prepare_cached(
        "SELECT id, url, title, created FROM bookmarks
         WHERE ?1 = '' OR url LIKE ?2 ESCAPE '\\' OR title LIKE ?2 ESCAPE '\\'
         ORDER BY position",
    )?;
    let rows = stmt.query_map(params![query, like_pattern(query)], from_row)?;
    rows.collect()
}

/// Moves bookmark `id` to `index` (0-based) in a single transaction.
pub fn move_to(db: &mut Database, id: i64, index: usize) -> DbResult<()> {
    let tx = db.conn_mut().transaction()?;
    let mut ids: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM bookmarks ORDER BY position")?;
        stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    if let Some(from) = ids.iter().position(|&x| x == id) {
        let moved = ids.remove(from);
        ids.insert(index.min(ids.len()), moved);
        let mut update = tx.prepare("UPDATE bookmarks SET position = ?2 WHERE id = ?1")?;
        for (pos, bid) in ids.iter().enumerate() {
            update.execute(params![bid, pos as i64])?;
        }
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_list_remove() {
        let db = Database::open_in_memory().unwrap();
        let a = add(&db, "https://a.example/", "A").unwrap();
        add(&db, "https://b.example/", "B").unwrap();
        assert!(is_bookmarked(&db, "https://a.example/").unwrap());
        let again = add(&db, "https://a.example/", "A2").unwrap();
        assert_eq!(a, again);
        let all = list(&db, "").unwrap();
        assert_eq!(all.iter().map(|b| b.title.as_str()).collect::<Vec<_>>(), ["A2", "B"]);
        assert_eq!(list(&db, "b.ex").unwrap().len(), 1);
        assert!(remove_url(&db, "https://a.example/").unwrap());
        assert!(!is_bookmarked(&db, "https://a.example/").unwrap());
        assert!(add(&db, "", "x").is_err());
    }

    #[test]
    fn reorder_and_rename() {
        let mut db = Database::open_in_memory().unwrap();
        let ids: Vec<i64> = ["1", "2", "3"].iter().map(|n| add(&db, &format!("https://{n}.example/"), n).unwrap()).collect();
        move_to(&mut db, ids[2], 0).unwrap();
        rename(&db, ids[0], "one").unwrap();
        let titles: Vec<_> = list(&db, "").unwrap().into_iter().map(|b| b.title).collect();
        assert_eq!(titles, ["3", "one", "2"]);
        assert!(remove(&db, ids[1]).unwrap());
        assert_eq!(list(&db, "").unwrap().len(), 2);
    }
}
