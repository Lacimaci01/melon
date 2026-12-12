//! Tab list model: order, selection, creation, closing, duplication and the
//! closed-tab stack. Pure data; the UI and the engine follow its state.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::search::InternalPage;

pub type TabId = u64;

/// Ids at or above this value are allocated by the engine (window.open etc.).
pub const ENGINE_TAB_ID_BASE: TabId = 1 << 40;
const MAX_CLOSED: usize = 25;

/// Melon-allocated ids are unique across every window of the process, because
/// all windows share one engine and its tab table.
static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);

fn allocate_id() -> TabId {
    NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Security {
    #[default]
    None,
    Secure,
    Insecure,
    Broken,
}

impl Security {
    /// Maps the engine's security state for the page at `url`. Gecko reports
    /// "insecure" for every page not loaded over TLS, local files and about:
    /// pages included; only a web page fetched without TLS (or an https page
    /// that failed) warrants the warning.
    pub fn from_engine(state: &str, url: &str) -> Security {
        let web = url
            .split_once(':')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"));
        match state {
            "secure" => Security::Secure,
            "broken" => Security::Broken,
            "insecure" if web => Security::Insecure,
            _ => Security::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    Address,
    Content,
}

/// What the engine currently holds for a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EngineState {
    /// No <browser> yet (new, restored or never selected tab): costs nothing.
    #[default]
    Lazy,
    Live,
    Crashed,
}

#[derive(Clone, Debug, Default)]
pub struct Tab {
    pub id: TabId,
    /// Committed URL; empty for a blank new tab.
    pub url: String,
    pub title: String,
    /// 32x32 straight-alpha RGBA, as sent by the engine.
    pub favicon: Option<Box<[u8]>>,
    pub loading: bool,
    pub progress: f32,
    pub can_back: bool,
    pub can_forward: bool,
    pub security: Security,
    pub error_page: bool,
    pub engine: EngineState,
    /// URL to load once the tab's browser is created (lazy and restored tabs).
    pub pending_url: Option<(String, bool)>,
    /// Unsubmitted address bar text, kept per tab across tab switches.
    pub typed: Option<String>,
    pub focus: Focus,
    pub zoom: f32,
    pub opener: Option<TabId>,
}

impl Tab {
    fn new(id: TabId) -> Self {
        Self { id, zoom: 1.0, ..Default::default() }
    }

    pub fn internal_page(&self) -> Option<InternalPage> {
        if self.url.is_empty() {
            return Some(InternalPage::NewTab);
        }
        InternalPage::parse(&self.url)
    }

    /// True for tabs rendered natively by Melon instead of Gecko.
    pub fn is_native(&self) -> bool {
        self.internal_page().is_some() && self.pending_url.is_none()
    }

    pub fn display_title(&self) -> &str {
        if !self.title.trim().is_empty() {
            return &self.title;
        }
        if let Some(page) = self.internal_page() {
            if self.pending_url.is_none() {
                return page.title();
            }
        }
        if let Some((url, _)) = &self.pending_url {
            return url;
        }
        &self.url
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedTab {
    pub url: String,
    pub title: String,
    pub index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    End,
    AfterActive,
    /// After the opener and its earlier opened children (links from a page).
    Related(TabId),
}

#[derive(Debug)]
pub struct TabList {
    tabs: Vec<Tab>,
    active: usize,
    closed: Vec<ClosedTab>,
}

impl Default for TabList {
    fn default() -> Self {
        Self::new()
    }
}

impl TabList {
    /// An empty list; callers immediately add the first tab.
    pub fn new() -> Self {
        Self { tabs: Vec::new(), active: 0, closed: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter()
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active().map(|t| t.id)
    }

    pub fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn at(&self, index: usize) -> Option<&Tab> {
        self.tabs.get(index)
    }

    fn insert_index(&self, placement: Placement) -> usize {
        match placement {
            Placement::End => self.tabs.len(),
            Placement::AfterActive => (self.active + 1).min(self.tabs.len()),
            Placement::Related(opener) => match self.index_of(opener) {
                Some(i) => {
                    let mut at = i + 1;
                    while at < self.tabs.len() && self.tabs[at].opener == Some(opener) {
                        at += 1;
                    }
                    at
                }
                None => self.tabs.len(),
            },
        }
    }

    fn insert(&mut self, mut tab: Tab, placement: Placement, activate: bool) -> TabId {
        let index = self.insert_index(placement);
        if let Placement::Related(opener) = placement {
            tab.opener = Some(opener);
        }
        let id = tab.id;
        self.tabs.insert(index, tab);
        if self.tabs.len() == 1 || activate {
            self.active = index;
        } else if index <= self.active {
            self.active += 1;
        }
        id
    }

    /// Adds a Melon-allocated tab. `url` empty means a blank new tab.
    pub fn add(&mut self, url: &str, placement: Placement, activate: bool) -> TabId {
        let mut tab = Tab::new(allocate_id());
        tab.url = url.to_owned();
        self.insert(tab, placement, activate)
    }

    /// Adds a tab the engine already created (it chose the id).
    pub fn adopt(&mut self, id: TabId, placement: Placement, activate: bool) -> Option<TabId> {
        if id < ENGINE_TAB_ID_BASE || self.get(id).is_some() {
            return None;
        }
        let mut tab = Tab::new(id);
        tab.engine = EngineState::Live;
        tab.focus = Focus::Content;
        Some(self.insert(tab, placement, activate))
    }

    /// Removes a tab. Returns the removed tab; the selection moves to the
    /// right neighbour, or the left one if it was the last tab.
    pub fn close(&mut self, id: TabId) -> Option<Tab> {
        let index = self.index_of(id)?;
        let tab = self.tabs.remove(index);
        let url = tab.pending_url.as_ref().map_or(tab.url.as_str(), |(u, _)| u.as_str());
        // Everything but a blank new tab can be reopened.
        if !url.is_empty() && InternalPage::parse(url) != Some(InternalPage::NewTab) {
            self.closed.push(ClosedTab { url: url.to_owned(), title: tab.title.clone(), index });
            if self.closed.len() > MAX_CLOSED {
                self.closed.remove(0);
            }
        }
        if self.tabs.is_empty() {
            self.active = 0;
        } else if index < self.active || (index == self.active && self.active == self.tabs.len()) {
            self.active -= 1;
        }
        Some(tab)
    }

    pub fn pop_closed(&mut self) -> Option<ClosedTab> {
        self.closed.pop()
    }

    pub fn closed_count(&self) -> usize {
        self.closed.len()
    }

    pub fn select(&mut self, id: TabId) -> bool {
        match self.index_of(id) {
            Some(i) => {
                self.active = i;
                true
            }
            None => false,
        }
    }

    pub fn select_index(&mut self, index: usize) -> bool {
        if index < self.tabs.len() {
            self.active = index;
            true
        } else {
            false
        }
    }

    pub fn select_next(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + 1) % self.tabs.len();
        }
    }

    pub fn select_prev(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
        }
    }

    /// Ctrl+1..Ctrl+8 select tabs 1-8 (if present); Ctrl+9 the last tab.
    pub fn select_by_shortcut(&mut self, n: usize) -> bool {
        match n {
            1..=8 => self.select_index(n - 1),
            9 if !self.tabs.is_empty() => self.select_index(self.tabs.len() - 1),
            _ => false,
        }
    }

    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let active_id = self.active_id();
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(id) = active_id {
            self.active = self.index_of(id).unwrap_or(0);
        }
    }

    /// Copies a tab's URL and title into a new tab right after it.
    pub fn duplicate(&mut self, id: TabId) -> Option<TabId> {
        let index = self.index_of(id)?;
        let src = &self.tabs[index];
        let url = src.pending_url.as_ref().map_or_else(|| src.url.clone(), |(u, _)| u.clone());
        let mut copy = Tab::new(allocate_id());
        copy.title = src.title.clone();
        copy.favicon = src.favicon.clone();
        copy.zoom = src.zoom;
        if InternalPage::parse(&url).is_some() || url.is_empty() {
            copy.url = url;
        } else {
            copy.pending_url = Some((url, false));
        }
        let new_id = copy.id;
        self.tabs.insert(index + 1, copy);
        self.active = index + 1;
        Some(new_id)
    }

    /// Indexes of the tabs other than `id` (for "close other tabs").
    pub fn others(&self, id: TabId) -> Vec<TabId> {
        self.tabs.iter().filter(|t| t.id != id).map(|t| t.id).collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn security_warning_only_for_web_pages() {
        use super::Security;
        assert_eq!(Security::from_engine("insecure", "http://example.org/"), Security::Insecure);
        assert_eq!(Security::from_engine("insecure", "https://expired.badssl.com/"), Security::Insecure);
        assert_eq!(Security::from_engine("insecure", "HTTP://EXAMPLE.ORG/"), Security::Insecure);
        assert_eq!(Security::from_engine("insecure", "file:///C:/page.html"), Security::None);
        assert_eq!(Security::from_engine("insecure", "about:blank"), Security::None);
        assert_eq!(Security::from_engine("insecure", "about:certificate?cert=x"), Security::None);
        assert_eq!(Security::from_engine("insecure", "view-source:http://example.org/"), Security::None);
        assert_eq!(Security::from_engine("insecure", ""), Security::None);
        assert_eq!(Security::from_engine("secure", "https://example.org/"), Security::Secure);
        assert_eq!(Security::from_engine("broken", "https://example.org/"), Security::Broken);
        assert_eq!(Security::from_engine("unknown", "https://example.org/"), Security::None);
    }

    use super::*;

    fn list_with(n: usize) -> (TabList, Vec<TabId>) {
        let mut l = TabList::new();
        let ids = (0..n).map(|i| l.add(&format!("https://{i}.example/"), Placement::End, false)).collect();
        (l, ids)
    }

    fn urls(l: &TabList) -> Vec<String> {
        l.iter().map(|t| t.url.clone()).collect()
    }

    #[test]
    fn first_tab_becomes_active() {
        let (l, ids) = list_with(3);
        assert_eq!(l.active_id(), Some(ids[0]));
        assert_eq!(l.len(), 3);
    }

    #[test]
    fn add_positions() {
        let (mut l, ids) = list_with(3);
        l.select(ids[1]);
        let after = l.add("https://after.example/", Placement::AfterActive, false);
        assert_eq!(l.index_of(after), Some(2));
        assert_eq!(l.active_id(), Some(ids[1]));
        let a = l.add("https://r1.example/", Placement::Related(ids[0]), false);
        let b = l.add("https://r2.example/", Placement::Related(ids[0]), false);
        assert_eq!((l.index_of(a), l.index_of(b)), (Some(1), Some(2)));
        assert_eq!(l.active_id(), Some(ids[1]), "inserting before the active tab keeps it active");
        let end = l.add("", Placement::End, true);
        assert_eq!(l.active_id(), Some(end));
        assert!(l.active().unwrap().is_native());
    }

    #[test]
    fn close_selects_right_then_left() {
        let (mut l, ids) = list_with(3);
        l.select(ids[1]);
        l.close(ids[1]);
        assert_eq!(l.active_id(), Some(ids[2]));
        l.close(ids[2]);
        assert_eq!(l.active_id(), Some(ids[0]));
        l.close(ids[0]);
        assert!(l.is_empty() && l.active().is_none());
    }

    #[test]
    fn close_before_active_keeps_selection() {
        let (mut l, ids) = list_with(4);
        l.select(ids[2]);
        l.close(ids[0]);
        assert_eq!(l.active_id(), Some(ids[2]));
        l.close(ids[3]);
        assert_eq!(l.active_id(), Some(ids[2]));
    }

    #[test]
    fn reopen_closed_tabs() {
        let (mut l, ids) = list_with(2);
        let blank = l.add("", Placement::End, false);
        l.close(blank);
        assert_eq!(l.closed_count(), 0, "blank tabs are not remembered");
        l.close(ids[1]);
        let c = l.pop_closed().unwrap();
        assert_eq!((c.url.as_str(), c.index), ("https://1.example/", 1));
        assert!(l.pop_closed().is_none());
        let newtab = l.add("melon:newtab", Placement::End, false);
        l.close(newtab);
        assert_eq!(l.closed_count(), 0, "a new tab page is not remembered");
        let history = l.add("melon:history", Placement::End, false);
        l.close(history);
        assert_eq!(l.pop_closed().unwrap().url, "melon:history");
    }

    #[test]
    fn keyboard_selection() {
        let (mut l, ids) = list_with(10);
        assert!(l.select_by_shortcut(3));
        assert_eq!(l.active_id(), Some(ids[2]));
        assert!(l.select_by_shortcut(9));
        assert_eq!(l.active_id(), Some(ids[9]));
        assert!(l.select_by_shortcut(8));
        assert_eq!(l.active_id(), Some(ids[7]));
        l.select_next();
        l.select_next();
        l.select_next();
        assert_eq!(l.active_id(), Some(ids[0]), "next wraps around");
        l.select_prev();
        assert_eq!(l.active_id(), Some(ids[9]), "previous wraps around");
        let (mut short, sids) = list_with(2);
        assert!(!short.select_by_shortcut(5));
        assert!(short.select_by_shortcut(9));
        assert_eq!(short.active_id(), Some(sids[1]));
        assert!(!short.select_by_shortcut(0));
    }

    #[test]
    fn duplicate_inserts_after_and_activates() {
        let (mut l, ids) = list_with(3);
        l.get_mut(ids[0]).unwrap().title = "Zero".into();
        let d = l.duplicate(ids[0]).unwrap();
        assert_eq!(l.index_of(d), Some(1));
        assert_eq!(l.active_id(), Some(d));
        let t = l.get(d).unwrap();
        assert_eq!(t.pending_url.as_ref().unwrap().0, "https://0.example/");
        assert_eq!(t.display_title(), "Zero");
        assert_eq!(t.engine, EngineState::Lazy);
    }

    #[test]
    fn move_keeps_active_tab() {
        let (mut l, ids) = list_with(4);
        l.select(ids[1]);
        l.move_tab(1, 3);
        assert_eq!(l.active_id(), Some(ids[1]));
        assert_eq!(urls(&l)[3], "https://1.example/");
        l.move_tab(0, 9);
        assert_eq!(l.len(), 4);
    }

    #[test]
    fn adopt_engine_tabs() {
        let (mut l, ids) = list_with(2);
        assert!(l.adopt(5, Placement::End, false).is_none(), "melon id range is refused");
        let id = l.adopt(ENGINE_TAB_ID_BASE + 1, Placement::Related(ids[0]), true).unwrap();
        assert_eq!(l.index_of(id), Some(1));
        assert_eq!(l.get(id).unwrap().engine, EngineState::Live);
        assert!(l.adopt(id, Placement::End, false).is_none(), "duplicate ids are refused");
        assert_eq!(l.others(id).len(), 2);
    }
}
