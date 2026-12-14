//! Native Win32 user interface: window chrome, address bar, search engine
//! selector, popups and the built-in pages. Drawing is plain GDI into a back
//! buffer; every clickable thing is a [`Hit`] recorded while painting, so
//! painting and hit testing can never disagree.

pub mod address_bar;
pub mod gdi;
pub mod internal;
pub mod pages;
pub mod popup;
pub mod search_selector;
pub mod settings;
pub mod tab_bar;
pub mod theme;
pub mod toolbar;

use crate::browser::engine::{DownloadAction, EditCommand};
use crate::browser::tabs::TabId;
use crate::search::InternalPage;
use theme::ThemeMode;
pub use gdi::Rect;

/// Everything a click (or a menu item) can do.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Swallows clicks without doing anything (keeps the area from being a
    /// caption drag area).
    Inert,
    Minimize,
    Maximize,
    CloseWindow,
    SelectTab(TabId),
    CloseTab(TabId),
    NewTab,
    Back,
    Forward,
    Reload,
    Stop,
    EngineMenu,
    AppMenu,
    ToggleBookmark,
    ShowDownloads,
    FocusAddress,
    /// Focus the search field on the new tab page.
    FocusStartSearch,
    OpenPage(InternalPage),
    NewPrivateWindow,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Find,
    Fullscreen,
    Exit,
    SetSearchEngine(String),
    /// Resolve as address bar input and load in the current tab.
    Go(String),
    GoNewTab(String),
    GoNewBackgroundTab(String),
    GoPrivate(String),
    Copy(String),
    SearchFor(String),
    EditCmd(EditCommand),
    ViewSource,
    DuplicateTab(TabId),
    CloseOtherTabs(TabId),
    ReloadTab(TabId),
    ReopenClosedTab,
    RestoreSession,
    HistoryDelete(i64),
    HistoryClear,
    BookmarkRemove(i64),
    Download(u64, DownloadAction),
    DownloadsClear,
    ToggleRememberHistory,
    ToggleOfferRestore,
    AddEngine,
    RemoveEngine(String),
    ClearHistory,
    ClearCookies,
    ClearCache,
    FindNext,
    FindPrev,
    FindClose,
    NoticeClose,
    RestartEngine,
    ReloadCrashed,
    /// Settings > Appearance.
    SetTheme(ThemeMode),
    SetAccent(&'static str),
    /// Moves an automatic-theme time by some minutes (dark: the dark time).
    ShiftAutoTime { dark: bool, minutes: i16 },
    /// melon://flags: on, off, or None for the engine default.
    SetFlag(&'static str, Option<bool>),
    /// melon://processes: ends a web content process.
    KillProcess(u32),
    /// melon://diagnostics: copies the report.
    CopyDiagnostics,
}

impl Action {
    /// Actions that fire on mouse-down rather than on release.
    pub fn on_press(&self) -> bool {
        matches!(self, Action::SelectTab(_))
    }
}

/// A clickable rectangle recorded during painting.
#[derive(Clone, Debug)]
pub struct Hit {
    pub rect: Rect,
    pub action: Action,
}

#[derive(Default)]
pub struct Hits {
    items: Vec<Hit>,
}

impl Hits {
    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn add(&mut self, rect: Rect, action: Action) {
        if !rect.is_empty() {
            self.items.push(Hit { rect, action });
        }
    }

    /// The topmost (last added) hit under the point.
    pub fn at(&self, x: i32, y: i32) -> Option<&Hit> {
        self.items.iter().rev().find(|h| h.rect.contains(x, y))
    }

    pub fn rect_of(&self, action: &Action) -> Option<Rect> {
        self.items.iter().rev().find(|h| &h.action == action).map(|h| h.rect)
    }
}

/// Pointer state the painters need to draw hover and pressed feedback.
#[derive(Clone, Debug, Default)]
pub struct Pointer {
    pub hover: Option<Action>,
    pub pressed: Option<Action>,
}

impl Pointer {
    pub fn is_hover(&self, a: &Action) -> bool {
        self.hover.as_ref() == Some(a)
    }

    pub fn is_pressed(&self, a: &Action) -> bool {
        self.pressed.as_ref() == Some(a) && self.is_hover(a)
    }

    /// Background for a flat button in its current state, if any.
    pub fn button_bg(&self, a: &Action) -> Option<u32> {
        if self.is_pressed(a) {
            Some(theme::pal().pressed)
        } else if self.is_hover(a) {
            Some(theme::pal().hover)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topmost_hit_wins() {
        let mut h = Hits::default();
        h.add(Rect::xywh(0, 0, 100, 30), Action::SelectTab(1));
        h.add(Rect::xywh(80, 5, 16, 16), Action::CloseTab(1));
        assert_eq!(h.at(85, 10).unwrap().action, Action::CloseTab(1));
        assert_eq!(h.at(10, 10).unwrap().action, Action::SelectTab(1));
        assert!(h.at(200, 10).is_none());
        assert_eq!(h.rect_of(&Action::CloseTab(1)), Some(Rect::xywh(80, 5, 16, 16)));
    }
}
