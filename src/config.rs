//! File locations and persisted settings.

use std::path::{Path, PathBuf};

use rusqlite::params;

use crate::browser::session::WindowState;
use crate::search::{SearchEngine, SearchEngines};
use crate::storage::{Database, DbResult};

/* ---------------- paths ---------------- */

#[derive(Clone, Debug)]
pub struct Paths {
    /// Per-user data: %LOCALAPPDATA%\Melon
    pub data_dir: PathBuf,
    pub database: PathBuf,
    pub engine_profile: PathBuf,
    /// Gecko runtime directory containing firefox.exe.
    pub gecko_dir: PathBuf,
    /// Engine host application directory containing application.ini.
    pub engine_dir: PathBuf,
}

#[derive(Debug)]
pub enum ConfigError {
    NoDataDir,
    GeckoNotFound(Vec<PathBuf>),
    EngineNotFound(Vec<PathBuf>),
    Io(std::io::Error),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDataDir => write!(f, "LOCALAPPDATA is not set, so Melon has nowhere to store its data."),
            Self::GeckoNotFound(tried) => write!(
                f,
                "The Gecko runtime (runtime\\gecko\\firefox.exe) was not found. Run scripts\\setup-runtime.ps1 or set MELON_GECKO_DIR.\nSearched:\n{}",
                list(tried)
            ),
            Self::EngineNotFound(tried) => write!(
                f,
                "The engine host (engine\\application.ini) was not found. Set MELON_ENGINE_DIR.\nSearched:\n{}",
                list(tried)
            ),
            Self::Io(e) => write!(f, "Could not create Melon's data folder: {e}"),
        }
    }
}

fn list(paths: &[PathBuf]) -> String {
    paths.iter().map(|p| format!("  {}", p.display())).collect::<Vec<_>>().join("\n")
}

impl Paths {
    /// Release layout: `<exe dir>\runtime\gecko` and `<exe dir>\engine`.
    /// Development: the same folders found by walking up from target\<profile>.
    /// `MELON_DATA_DIR`, `MELON_GECKO_DIR` and `MELON_ENGINE_DIR` override.
    pub fn discover() -> Result<Self, ConfigError> {
        let data_dir = match std::env::var_os("MELON_DATA_DIR") {
            Some(d) => PathBuf::from(d),
            None => PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(ConfigError::NoDataDir)?).join("Melon"),
        };
        std::fs::create_dir_all(&data_dir).map_err(ConfigError::Io)?;

        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
        let gecko_dir = locate(
            std::env::var_os("MELON_GECKO_DIR").map(PathBuf::from),
            exe_dir.as_deref(),
            Path::new("runtime").join("gecko").as_path(),
            "firefox.exe",
        )
        .map_err(ConfigError::GeckoNotFound)?;
        let engine_dir = locate(
            std::env::var_os("MELON_ENGINE_DIR").map(PathBuf::from),
            exe_dir.as_deref(),
            Path::new("engine"),
            "application.ini",
        )
        .map_err(ConfigError::EngineNotFound)?;

        Ok(Self {
            database: data_dir.join("melon.sqlite"),
            engine_profile: data_dir.join("engine-profile"),
            data_dir,
            gecko_dir,
            engine_dir,
        })
    }
}

fn locate(explicit: Option<PathBuf>, exe_dir: Option<&Path>, rel: &Path, marker: &str) -> Result<PathBuf, Vec<PathBuf>> {
    let mut tried = Vec::new();
    if let Some(dir) = explicit {
        if dir.join(marker).is_file() {
            return Ok(dir);
        }
        tried.push(dir);
        return Err(tried);
    }
    let mut cur = exe_dir;
    for _ in 0..4 {
        let Some(dir) = cur else { break };
        let candidate = dir.join(rel);
        if candidate.join(marker).is_file() {
            return Ok(candidate);
        }
        tried.push(candidate);
        cur = dir.parent();
    }
    Err(tried)
}

/* ---------------- settings ---------------- */

pub const KEY_SEARCH_DEFAULT: &str = "search.default";
pub const KEY_REMEMBER_HISTORY: &str = "privacy.remember_history";
pub const KEY_WINDOW: &str = "window.placement";
pub const KEY_SESSION_PROMPT: &str = "session.offer_restore";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub remember_history: bool,
    /// Show the "Restore Previous Session" button on the start page.
    pub offer_restore: bool,
    pub window: Option<WindowState>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { remember_history: true, offer_restore: true, window: None }
    }
}

impl Settings {
    pub fn load(db: &Database) -> DbResult<Self> {
        let mut s = Self::default();
        if let Some(v) = db.get_setting(KEY_REMEMBER_HISTORY)? {
            s.remember_history = v != "0";
        }
        if let Some(v) = db.get_setting(KEY_SESSION_PROMPT)? {
            s.offer_restore = v != "0";
        }
        s.window = db.get_setting(KEY_WINDOW)?.as_deref().and_then(parse_window);
        Ok(s)
    }

    pub fn save(&self, db: &Database) -> DbResult<()> {
        db.set_setting(KEY_REMEMBER_HISTORY, if self.remember_history { "1" } else { "0" })?;
        db.set_setting(KEY_SESSION_PROMPT, if self.offer_restore { "1" } else { "0" })?;
        match self.window {
            Some(w) => db.set_setting(KEY_WINDOW, &format_window(&w)),
            None => db.delete_setting(KEY_WINDOW),
        }
    }
}

pub fn format_window(w: &WindowState) -> String {
    format!("{},{},{},{},{}", w.x, w.y, w.width, w.height, u8::from(w.maximized))
}

pub fn parse_window(s: &str) -> Option<WindowState> {
    let p: Vec<&str> = s.split(',').collect();
    if p.len() != 5 {
        return None;
    }
    let n = |i: usize| p[i].trim().parse::<i32>().ok();
    let w = WindowState { x: n(0)?, y: n(1)?, width: n(2)?, height: n(3)?, maximized: p[4].trim() == "1" };
    (w.width >= 200 && w.height >= 150 && w.width <= 32768 && w.height <= 32768).then_some(w)
}

/* ---------------- search engine persistence ---------------- */

pub fn load_search_engines(db: &Database) -> DbResult<SearchEngines> {
    let mut stmt = db.conn().prepare_cached("SELECT id, name, template FROM search_engines ORDER BY position")?;
    let custom = stmt
        .query_map([], |r| {
            Ok(SearchEngine { id: r.get(0)?, name: r.get(1)?, template: r.get(2)?, builtin: false })
        })?
        .filter_map(Result::ok)
        .filter(|e| crate::search::engines::validate_template(&e.template).is_ok())
        .collect();
    let default = db.get_setting(KEY_SEARCH_DEFAULT)?.unwrap_or_else(|| crate::search::engines::DEFAULT_ENGINE_ID.into());
    Ok(SearchEngines::new(custom, &default))
}

/// Persists the default engine only (the common, immediate case).
pub fn save_default_engine(db: &Database, engines: &SearchEngines) -> DbResult<()> {
    db.set_setting(KEY_SEARCH_DEFAULT, &engines.default_engine().id)
}

/// Rewrites the custom engine list in one transaction.
pub fn save_custom_engines(db: &mut Database, engines: &SearchEngines) -> DbResult<()> {
    let tx = db.conn_mut().transaction()?;
    tx.execute("DELETE FROM search_engines", [])?;
    {
        let mut insert = tx.prepare("INSERT INTO search_engines(id, name, template, position) VALUES (?1, ?2, ?3, ?4)")?;
        for (pos, e) in engines.custom().enumerate() {
            insert.execute(params![e.id, e.name, e.template, pos as i64])?;
        }
    }
    tx.commit()?;
    save_default_engine(db, engines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_persist() {
        let db = Database::open_in_memory().unwrap();
        assert_eq!(Settings::load(&db).unwrap(), Settings::default());
        let s = Settings {
            remember_history: false,
            offer_restore: false,
            window: Some(WindowState { x: -8, y: 0, width: 1280, height: 900, maximized: true }),
        };
        s.save(&db).unwrap();
        assert_eq!(Settings::load(&db).unwrap(), s);
    }

    #[test]
    fn window_placement_validation() {
        assert_eq!(parse_window("1,2,800,600,0"), Some(WindowState { x: 1, y: 2, width: 800, height: 600, maximized: false }));
        assert_eq!(parse_window("1,2,10,600,0"), None);
        assert_eq!(parse_window("garbage"), None);
        assert_eq!(parse_window("1,2,800,600"), None);
    }

    #[test]
    fn search_engine_selection_persists() {
        let mut db = Database::open_in_memory().unwrap();
        let mut engines = load_search_engines(&db).unwrap();
        assert_eq!(engines.default_engine().id, "google");
        engines.set_default("ecosia");
        save_default_engine(&db, &engines).unwrap();
        assert_eq!(load_search_engines(&db).unwrap().default_engine().id, "ecosia");

        let id = engines.add_custom("Docs", "https://docs.rs/releases/search?query={searchTerms}").unwrap();
        engines.set_default(&id);
        save_custom_engines(&mut db, &engines).unwrap();
        let reloaded = load_search_engines(&db).unwrap();
        assert_eq!(reloaded.default_engine().name, "Docs");
        assert_eq!(reloaded.custom().count(), 1);
    }

    #[test]
    fn invalid_stored_engines_are_ignored() {
        let db = Database::open_in_memory().unwrap();
        db.conn()
            .execute("INSERT INTO search_engines VALUES ('custom-1','Bad','javascript:{searchTerms}',0)", [])
            .unwrap();
        db.set_setting(KEY_SEARCH_DEFAULT, "custom-1").unwrap();
        let engines = load_search_engines(&db).unwrap();
        assert_eq!(engines.custom().count(), 0);
        assert_eq!(engines.default_engine().id, "google");
    }

    #[test]
    fn locate_walks_up() {
        let base = std::env::temp_dir().join(format!("melon-locate-{}", crate::storage::now_ms()));
        let exe = base.join("target").join("debug");
        std::fs::create_dir_all(&exe).unwrap();
        std::fs::create_dir_all(base.join("engine")).unwrap();
        std::fs::write(base.join("engine").join("application.ini"), "").unwrap();
        let found = locate(None, Some(&exe), Path::new("engine"), "application.ini").unwrap();
        assert_eq!(found, base.join("engine"));
        assert!(locate(None, Some(&exe), Path::new("nope"), "x").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
