//! Session snapshots.
//!
//! The running window's tabs are saved to the `current` slot (debounced, and
//! once more at exit). At startup `current` becomes `previous`, and the start
//! page offers a "Restore Previous Session" button for it. Nothing is loaded
//! until the user clicks it. Damaged snapshots are discarded, never trusted.

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::storage::{Database, DbResult, now_ms};

pub const FORMAT_VERSION: u64 = 1;
const MAX_TABS: usize = 500;
const MAX_URL: usize = 8192;
const MAX_TITLE: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTab {
    pub url: String,
    pub title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowState {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub saved_at: i64,
    pub window: Option<WindowState>,
    pub active: usize,
    pub tabs: Vec<SessionTab>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SessionError {
    Malformed,
    UnsupportedVersion(u64),
    Empty,
}

/// Restorable URLs: the web, local files and Melon's own pages.
pub fn is_restorable(url: &str) -> bool {
    !url.is_empty()
        && url.len() <= MAX_URL
        && (url.starts_with("https://")
            || url.starts_with("http://")
            || url.starts_with("file:///")
            || (url.starts_with("melon:") && !url.eq_ignore_ascii_case("melon:newtab")))
}

impl Session {
    pub fn to_json(&self) -> String {
        let tabs: Vec<Value> = self.tabs.iter().map(|t| json!({ "url": t.url, "title": t.title })).collect();
        let window = self.window.map(|w| {
            json!({ "x": w.x, "y": w.y, "w": w.width, "h": w.height, "maximized": w.maximized })
        });
        json!({
            "v": FORMAT_VERSION,
            "saved_at": self.saved_at,
            "window": window,
            "active": self.active,
            "tabs": tabs,
        })
        .to_string()
    }

    /// Parses a snapshot defensively: unknown fields are ignored, bad tab
    /// entries are skipped, sizes are bounded and the active index clamped.
    pub fn from_json(text: &str) -> Result<Self, SessionError> {
        let v: Value = serde_json::from_str(text).map_err(|_| SessionError::Malformed)?;
        let obj = v.as_object().ok_or(SessionError::Malformed)?;
        let version = obj.get("v").and_then(Value::as_u64).ok_or(SessionError::Malformed)?;
        if version != FORMAT_VERSION {
            return Err(SessionError::UnsupportedVersion(version));
        }
        let raw_tabs = obj.get("tabs").and_then(Value::as_array).ok_or(SessionError::Malformed)?;
        let raw_active = obj.get("active").and_then(Value::as_u64).unwrap_or(0) as usize;
        let mut tabs = Vec::new();
        let mut active = 0;
        for (i, t) in raw_tabs.iter().enumerate() {
            let Some(url) = t.get("url").and_then(Value::as_str) else { continue };
            if !is_restorable(url) {
                continue;
            }
            if tabs.len() >= MAX_TABS {
                break;
            }
            if i == raw_active {
                active = tabs.len();
            }
            let title = t.get("title").and_then(Value::as_str).unwrap_or("");
            tabs.push(SessionTab { url: url.to_owned(), title: title.chars().take(MAX_TITLE).collect() });
        }
        if tabs.is_empty() {
            return Err(SessionError::Empty);
        }
        let window = obj.get("window").and_then(Value::as_object).and_then(|w| {
            let num = |k: &str| w.get(k).and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok());
            let state = WindowState {
                x: num("x")?,
                y: num("y")?,
                width: num("w")?,
                height: num("h")?,
                maximized: w.get("maximized").and_then(Value::as_bool).unwrap_or(false),
            };
            (state.width > 0 && state.height > 0).then_some(state)
        });
        Ok(Self {
            saved_at: obj.get("saved_at").and_then(Value::as_i64).unwrap_or(0),
            window,
            active: active.min(tabs.len() - 1),
            tabs,
        })
    }
}

/// Saves the running session. An empty session clears the slot so a run
/// with only blank tabs does not replace nothing with nothing.
pub fn save_current(db: &Database, session: &Session) -> DbResult<()> {
    if session.tabs.is_empty() {
        db.conn().prepare_cached("DELETE FROM session WHERE slot = 'current'")?.execute([])?;
        return Ok(());
    }
    db.conn()
        .prepare_cached(
            "INSERT INTO session(slot, saved_at, data) VALUES ('current', ?1, ?2)
             ON CONFLICT(slot) DO UPDATE SET saved_at = excluded.saved_at, data = excluded.data
             WHERE session.data IS NOT excluded.data",
        )?
        .execute(params![session.saved_at.max(1), session.to_json()])?;
    Ok(())
}

/// At startup: the last run's `current` snapshot becomes `previous`.
pub fn rotate_at_startup(db: &mut Database) -> DbResult<()> {
    let tx = db.conn_mut().transaction()?;
    let has_current: bool = tx
        .query_row("SELECT 1 FROM session WHERE slot = 'current'", [], |_| Ok(()))
        .optional()?
        .is_some();
    if has_current {
        tx.execute("DELETE FROM session WHERE slot = 'previous'", [])?;
        tx.execute("UPDATE session SET slot = 'previous' WHERE slot = 'current'", [])?;
    }
    tx.commit()
}

/// The previous session, if one exists and is intact. A damaged snapshot is
/// deleted so it is not offered again.
pub fn load_previous(db: &Database) -> DbResult<Option<Session>> {
    let data: Option<String> = db
        .conn()
        .query_row("SELECT data FROM session WHERE slot = 'previous'", [], |r| r.get(0))
        .optional()?;
    let Some(data) = data else { return Ok(None) };
    match Session::from_json(&data) {
        Ok(s) => Ok(Some(s)),
        Err(_) => {
            discard_previous(db)?;
            Ok(None)
        }
    }
}

pub fn discard_previous(db: &Database) -> DbResult<()> {
    db.conn().execute("DELETE FROM session WHERE slot = 'previous'", [])?;
    Ok(())
}

pub fn new_session(window: Option<WindowState>, active: usize, tabs: Vec<SessionTab>) -> Session {
    Session { saved_at: now_ms(), window, active, tabs }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Session {
        Session {
            saved_at: 42,
            window: Some(WindowState { x: 10, y: 20, width: 1200, height: 800, maximized: true }),
            active: 1,
            tabs: vec![
                SessionTab { url: "https://a.example/".into(), title: "A".into() },
                SessionTab { url: "https://b.example/?q=1".into(), title: "B \"quoted\"".into() },
                SessionTab { url: "melon:history".into(), title: "History".into() },
            ],
        }
    }

    #[test]
    fn json_roundtrip() {
        let s = sample();
        assert_eq!(Session::from_json(&s.to_json()), Ok(s));
    }

    #[test]
    fn corrupted_snapshots_are_rejected() {
        assert_eq!(Session::from_json(""), Err(SessionError::Malformed));
        assert_eq!(Session::from_json("{\"v\":1,\"tabs\":[{\"url\":\"https://a"), Err(SessionError::Malformed));
        assert_eq!(Session::from_json("[1,2,3]"), Err(SessionError::Malformed));
        assert_eq!(Session::from_json("{\"v\":9,\"tabs\":[]}"), Err(SessionError::UnsupportedVersion(9)));
        assert_eq!(Session::from_json("{\"v\":1,\"tabs\":[]}"), Err(SessionError::Empty));
        assert_eq!(Session::from_json("{\"v\":1}"), Err(SessionError::Malformed));
    }

    #[test]
    fn bad_entries_are_skipped_and_active_follows() {
        let text = r#"{"v":1,"active":3,"tabs":[
            {"url":"javascript:alert(1)"},{"url":42},{"url":"https://ok.example/"},
            {"url":"https://active.example/","title":7},{"nope":true}],
            "window":{"x":0,"y":0,"w":-5,"h":10}}"#;
        let s = Session::from_json(text).unwrap();
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.active, 1);
        assert_eq!(s.tabs[1].title, "");
        assert_eq!(s.window, None);
    }

    #[test]
    fn active_out_of_range_is_clamped() {
        let s = Session::from_json(r#"{"v":1,"active":99,"tabs":[{"url":"https://a.example/"}]}"#).unwrap();
        assert_eq!(s.active, 0);
    }

    #[test]
    fn rotation_and_restore_flow() {
        let mut db = Database::open_in_memory().unwrap();
        rotate_at_startup(&mut db).unwrap();
        assert_eq!(load_previous(&db).unwrap(), None, "first run has nothing to restore");

        save_current(&db, &sample()).unwrap();
        rotate_at_startup(&mut db).unwrap();
        assert_eq!(load_previous(&db).unwrap(), Some(sample()));

        // A run that never saves keeps the previous snapshot available.
        rotate_at_startup(&mut db).unwrap();
        assert_eq!(load_previous(&db).unwrap(), Some(sample()));

        discard_previous(&db).unwrap();
        assert_eq!(load_previous(&db).unwrap(), None);
    }

    #[test]
    fn damaged_previous_is_discarded() {
        let db = Database::open_in_memory().unwrap();
        db.conn().execute("INSERT INTO session(slot, saved_at, data) VALUES ('previous', 1, '{broken')", []).unwrap();
        assert_eq!(load_previous(&db).unwrap(), None);
        let rows: i64 = db.conn().query_row("SELECT COUNT(*) FROM session", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn empty_session_clears_current() {
        let mut db = Database::open_in_memory().unwrap();
        save_current(&db, &sample()).unwrap();
        save_current(&db, &new_session(None, 0, Vec::new())).unwrap();
        rotate_at_startup(&mut db).unwrap();
        assert_eq!(load_previous(&db).unwrap(), None);
    }

    #[test]
    fn restorable_urls() {
        assert!(is_restorable("https://a.example/"));
        assert!(is_restorable("melon:bookmarks"));
        assert!(!is_restorable("melon:newtab"));
        assert!(!is_restorable("about:blank"));
        assert!(!is_restorable("data:text/html,x"));
        assert!(!is_restorable(""));
    }
}
