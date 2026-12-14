//! File locations and persisted settings.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::params;

use crate::browser::session::WindowState;
use crate::search::{SearchEngine, SearchEngines};
use crate::storage::{Database, DbResult};
use crate::ui::theme::{MINUTES_PER_DAY, ThemeMode};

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
pub const KEY_THEME: &str = "appearance.theme";
pub const KEY_ACCENT: &str = "appearance.accent";
pub const KEY_AUTO_LIGHT: &str = "appearance.auto_light";
pub const KEY_AUTO_DARK: &str = "appearance.auto_dark";
const FLAG_PREFIX: &str = "flag.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub remember_history: bool,
    /// Show the "Restore Previous Session" button on the start page.
    pub offer_restore: bool,
    pub window: Option<WindowState>,
    pub theme: ThemeMode,
    /// An id from `theme::ACCENTS`.
    pub accent: String,
    /// Automatic theme: light from this time, minutes after local midnight.
    pub auto_light: u16,
    /// Automatic theme: dark from this time.
    pub auto_dark: u16,
    /// Experimental features the user switched on or off (melon://flags),
    /// by flag id. Flags not in here keep the engine's default.
    pub flags: BTreeMap<String, bool>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            remember_history: true,
            offer_restore: true,
            window: None,
            theme: ThemeMode::Dark,
            accent: crate::ui::theme::DEFAULT_ACCENT.to_owned(),
            auto_light: 7 * 60,
            auto_dark: 19 * 60,
            flags: BTreeMap::new(),
        }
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
        if let Some(m) = db.get_setting(KEY_THEME)?.as_deref().and_then(ThemeMode::parse) {
            s.theme = m;
        }
        if let Some(a) = db.get_setting(KEY_ACCENT)?.filter(|a| crate::ui::theme::ACCENTS.iter().any(|x| x.0 == a)) {
            s.accent = a;
        }
        let minutes = |v: Option<String>| v.and_then(|v| v.parse::<u16>().ok()).filter(|m| *m < MINUTES_PER_DAY);
        if let Some(m) = minutes(db.get_setting(KEY_AUTO_LIGHT)?) {
            s.auto_light = m;
        }
        if let Some(m) = minutes(db.get_setting(KEY_AUTO_DARK)?) {
            s.auto_dark = m;
        }
        for flag in FLAGS {
            if let Some(v) = db.get_setting(&format!("{FLAG_PREFIX}{}", flag.id))? {
                s.flags.insert(flag.id.to_owned(), v == "1");
            }
        }
        Ok(s)
    }

    pub fn save(&self, db: &Database) -> DbResult<()> {
        db.set_setting(KEY_REMEMBER_HISTORY, if self.remember_history { "1" } else { "0" })?;
        db.set_setting(KEY_SESSION_PROMPT, if self.offer_restore { "1" } else { "0" })?;
        db.set_setting(KEY_THEME, self.theme.id())?;
        db.set_setting(KEY_ACCENT, &self.accent)?;
        db.set_setting(KEY_AUTO_LIGHT, &self.auto_light.to_string())?;
        db.set_setting(KEY_AUTO_DARK, &self.auto_dark.to_string())?;
        for flag in FLAGS {
            let key = format!("{FLAG_PREFIX}{}", flag.id);
            match self.flags.get(flag.id) {
                Some(on) => db.set_setting(&key, if *on { "1" } else { "0" })?,
                None => db.delete_setting(&key)?,
            }
        }
        match self.window {
            Some(w) => db.set_setting(KEY_WINDOW, &format_window(&w)),
            None => db.delete_setting(KEY_WINDOW),
        }
    }
}

/* ---------------- experimental features (melon://flags) ---------------- */

/// The value a flag gives its Gecko preference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagValue {
    Bool(bool),
    Int(i32),
}

/// An experimental feature: a Gecko preference with an "on" and an "off"
/// value. Every pref here exists in the Gecko runtime Melon ships with.
#[derive(Clone, Copy, Debug)]
pub struct Flag {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub pref: &'static str,
    pub on: FlagValue,
    pub off: FlagValue,
    /// Takes effect only when the engine restarts.
    pub restart: bool,
}

impl Flag {
    pub fn value(&self, on: bool) -> FlagValue {
        if on { self.on } else { self.off }
    }

    pub fn pref_value(&self, on: bool) -> crate::browser::engine::PrefValue {
        match self.value(on) {
            FlagValue::Bool(b) => crate::browser::engine::PrefValue::Bool(b),
            FlagValue::Int(i) => crate::browser::engine::PrefValue::Int(i),
        }
    }

    /// Whether an engine value means "on" (None: neither value, or unset).
    pub fn engine_is_on(&self, v: &crate::browser::engine::PrefValue) -> Option<bool> {
        match v {
            crate::browser::engine::PrefValue::Bool(b) => self.is_on(FlagValue::Bool(*b)),
            crate::browser::engine::PrefValue::Int(i) => self.is_on(FlagValue::Int(*i)),
            crate::browser::engine::PrefValue::Str(_) => None,
        }
    }

    /// Whether an engine value means "on" (None: neither value).
    pub fn is_on(&self, v: FlagValue) -> Option<bool> {
        if v == self.on {
            Some(true)
        } else if v == self.off {
            Some(false)
        } else {
            None
        }
    }
}

pub const FLAGS: &[Flag] = &[
    Flag {
        id: "smooth-scrolling",
        title: "Smooth scrolling",
        description: "Animate scrolling with the mouse wheel and keyboard. Off scrolls in plain steps.",
        pref: "general.smoothScroll",
        on: FlagValue::Bool(true),
        off: FlagValue::Bool(false),
        restart: false,
    },
    Flag {
        id: "global-privacy-control",
        title: "Global Privacy Control",
        description: "Send the Sec-GPC signal, asking websites not to sell or share your data.",
        pref: "privacy.globalprivacycontrol.enabled",
        on: FlagValue::Bool(true),
        off: FlagValue::Bool(false),
        restart: false,
    },
    Flag {
        id: "block-audible-autoplay",
        title: "Block autoplay with sound",
        description: "Media with sound waits for a click before it plays. Muted media still autoplays.",
        pref: "media.autoplay.default",
        on: FlagValue::Int(1),
        off: FlagValue::Int(0),
        restart: false,
    },
    Flag {
        id: "resist-fingerprinting",
        title: "Resist fingerprinting",
        description: "Report generic values (time zone, screen size, fonts) to pages. Some sites may break.",
        pref: "privacy.resistFingerprinting",
        on: FlagValue::Bool(true),
        off: FlagValue::Bool(false),
        restart: false,
    },
    Flag {
        id: "software-rendering",
        title: "Software rendering",
        description: "Draw pages on the CPU instead of the GPU. Use it when pages draw wrongly.",
        pref: "gfx.webrender.software",
        on: FlagValue::Bool(true),
        off: FlagValue::Bool(false),
        restart: true,
    },
];

pub fn flag(id: &str) -> Option<&'static Flag> {
    FLAGS.iter().find(|f| f.id == id)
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
            theme: ThemeMode::Auto,
            accent: "teal".into(),
            auto_light: 6 * 60 + 30,
            auto_dark: 21 * 60,
            flags: [("smooth-scrolling".to_owned(), false), ("global-privacy-control".to_owned(), true)].into(),
        };
        s.save(&db).unwrap();
        assert_eq!(Settings::load(&db).unwrap(), s);
        // A flag back at its default is removed, not stored as a value.
        let mut s2 = s.clone();
        s2.flags.remove("smooth-scrolling");
        s2.save(&db).unwrap();
        assert_eq!(Settings::load(&db).unwrap().flags.len(), 1);
        // Invalid stored values fall back to the defaults.
        db.set_setting(KEY_THEME, "sepia").unwrap();
        db.set_setting(KEY_ACCENT, "neon").unwrap();
        db.set_setting(KEY_AUTO_LIGHT, "9999").unwrap();
        let d = Settings::default();
        let l = Settings::load(&db).unwrap();
        assert_eq!((l.theme, l.accent.as_str(), l.auto_light), (d.theme, d.accent.as_str(), d.auto_light));
    }

    #[test]
    fn flags_are_unique_and_map_both_ways() {
        let mut ids = std::collections::HashSet::new();
        for f in FLAGS {
            assert!(ids.insert(f.id), "duplicate {}", f.id);
            assert_ne!(f.on, f.off);
            assert_eq!(f.is_on(f.value(true)), Some(true));
            assert_eq!(f.is_on(f.value(false)), Some(false));
            assert_eq!(flag(f.id).map(|x| x.pref), Some(f.pref));
        }
        assert_eq!(flag("block-audible-autoplay").unwrap().is_on(FlagValue::Int(5)), None);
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
