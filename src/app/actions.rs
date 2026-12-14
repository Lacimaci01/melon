//! What the user can do: tab lifecycle, navigation, menus, find, zoom,
//! full screen, bookmarks, downloads and settings.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::App;
use crate::browser::bookmarks;
use crate::browser::downloads::{self, DownloadState};
use crate::browser::engine::{Command, DownloadAction, FindAction};
use crate::browser::history;
use crate::browser::navigation::{InputError, Target, search_target, target_for_input};
use crate::browser::session;
use crate::browser::tabs::{EngineState, Focus, Placement, TabId};
use crate::config;
use crate::platform::windows::{set_clipboard_text, shell_open, show_in_folder, wide};
use crate::search::InternalPage;
use crate::ui::popup::{self, Entry, MenuItem, Popup, PopupKind};
use crate::ui::theme::glyph;
use crate::ui::{Action, Rect, address_bar, search_selector};

const ZOOM_LEVELS: [f32; 15] = [0.3, 0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.2, 1.33, 1.5, 1.7, 2.0, 2.4, 3.0, 4.0];

pub(crate) fn next_zoom(current: f32, dir: i32) -> f32 {
    if dir == 0 {
        return 1.0;
    }
    if dir > 0 {
        ZOOM_LEVELS.iter().copied().find(|&z| z > current + 0.001).unwrap_or(*ZOOM_LEVELS.last().unwrap())
    } else {
        ZOOM_LEVELS.iter().rev().copied().find(|&z| z < current - 0.001).unwrap_or(ZOOM_LEVELS[0])
    }
}

/// Ctrl+Enter completion: "example" becomes https://www.example.com/.
pub(crate) fn complete_dot_com(text: &str) -> Option<String> {
    let t = text.trim();
    let plain = !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    plain.then(|| format!("https://www.{}.com/", t.to_ascii_lowercase()))
}

impl App {
    /* ---------------- tabs ---------------- */

    /// True once the engine runs and this window's engine window is attached:
    /// only then can tabs be created in it (a create for a window the engine
    /// has not opened yet would be dropped).
    pub(crate) fn engine_ready(&self, wid: u32) -> bool {
        self.engine.is_some() && self.win(wid).is_some_and(|w| !w.gecko.is_null())
    }

    /// Creates the engine side of a lazy tab that has a URL to load.
    pub(crate) fn ensure_live(&mut self, wid: u32, id: TabId) {
        if !self.engine_ready(wid) {
            return;
        }
        let Some(tab) = self.win_mut(wid).and_then(|w| w.tabs.get_mut(id)) else { return };
        if tab.engine != EngineState::Lazy {
            return;
        }
        let Some((url, schemeless)) = tab.pending_url.take() else { return };
        tab.url = url.clone();
        tab.engine = EngineState::Live;
        tab.loading = true;
        tab.progress = 0.0;
        let zoom = tab.zoom;
        self.send(Command::Create { id, window: wid, url: Some(url), schemeless });
        if (zoom - 1.0).abs() > 0.001 {
            self.send(Command::Zoom { id, level: zoom });
        }
    }

    /// Makes the engine show what the window's active tab needs.
    pub(crate) fn sync_engine(&mut self, wid: u32) {
        let Some(id) = self.win(wid).and_then(|w| w.tabs.active_id()) else { return };
        self.ensure_live(wid, id);
        let shown = self
            .win(wid)
            .and_then(|w| w.tabs.get(id))
            .filter(|t| !t.is_native() && t.engine == EngineState::Live)
            .map(|t| t.id);
        self.send(Command::Select { window: wid, id: shown });
        self.layout(wid);
    }

    pub(crate) fn activate_tab(&mut self, wid: u32, id: TabId) {
        let Some(win) = self.win_mut(wid) else { return };
        let prev = win.tabs.active_id();
        if prev != Some(id) {
            // Keep unsubmitted address text and the focus spot per tab.
            let typed = address_bar::text(win.address);
            let focused = win.address_focused;
            if let Some(p) = win.tabs.active_mut() {
                if focused {
                    p.focus = Focus::Address;
                    let shown = p.pending_url.as_ref().map_or(p.url.as_str(), |(u, _)| u.as_str());
                    if typed != crate::browser::navigation::display_url(shown) {
                        p.typed = Some(typed);
                    }
                }
            }
            win.scroll = 0;
            // The new tab page's search field is one per window: unsent text
            // does not follow the user to another tab.
            address_bar::set_text(win.start_edit, "");
        }
        if !win.tabs.select(id) {
            return;
        }
        self.close_popup();
        self.sync_engine(wid);
        self.load_page_data(wid);
        self.refresh_address(wid);
        self.refresh_title(wid);
        self.refresh_bookmark_state(wid);
        if let Some(f) = self.win_mut(wid).and_then(|w| w.find.as_mut()) {
            f.status.clear();
        }
        self.restore_focus(wid);
        self.invalidate(wid);
        self.schedule_save();
    }

    pub(crate) fn new_tab(&mut self, wid: u32) {
        let Some(win) = self.win_mut(wid) else { return };
        let id = win.tabs.add("", Placement::End, true);
        // The new tab page's search field takes the focus (Ctrl+L still
        // goes to the address bar).
        if let Some(t) = win.tabs.get_mut(id) {
            t.focus = Focus::Content;
        }
        self.activate_tab(wid, id);
        self.focus_start_search(wid);
    }

    /// Opens address-bar style input in a new tab.
    pub(crate) fn open_url_in_new_tab(&mut self, wid: u32, input: &str, activate: bool) {
        let target = match target_for_input(input, &self.engines) {
            Ok(t) => t,
            Err(InputError::Empty) => return,
            Err(InputError::Blocked(s)) => {
                self.set_notice(wid, format!("Melon does not open {s}: addresses from here."), None);
                return;
            }
        };
        let Some(win) = self.win_mut(wid) else { return };
        let placement = match win.tabs.active_id() {
            Some(a) => Placement::Related(a),
            None => Placement::End,
        };
        let id = match target {
            Target::Internal(page) => win.tabs.add(page.url(), placement, activate),
            Target::Web { url, schemeless } => {
                let id = win.tabs.add("", placement, activate);
                if let Some(t) = win.tabs.get_mut(id) {
                    t.pending_url = Some((url, schemeless));
                    t.focus = Focus::Content;
                }
                id
            }
        };
        if activate {
            self.activate_tab(wid, id);
        } else {
            // A tab opened in the background loads now, so it is ready when
            // it is selected (restored tabs are the ones that wait).
            self.ensure_live(wid, id);
            self.invalidate_chrome(wid);
            self.schedule_save();
        }
    }

    /// Address bar Enter.
    pub(crate) fn navigate_input(&mut self, wid: u32, input: &str) {
        match target_for_input(input, &self.engines) {
            Ok(Target::Internal(page)) => self.open_internal(wid, page),
            Ok(target) => {
                if let Some(id) = self.win(wid).and_then(|w| w.tabs.active_id()) {
                    self.load_target(wid, id, target);
                }
            }
            Err(InputError::Empty) => {}
            Err(InputError::Blocked(s)) => {
                self.set_notice(wid, format!("Melon does not open {s}: addresses typed in the address bar."), None)
            }
        }
    }

    pub(crate) fn load_target(&mut self, wid: u32, id: TabId, target: Target) {
        let Target::Web { url, schemeless } = target else {
            if let Target::Internal(page) = target {
                self.open_internal(wid, page);
            }
            return;
        };
        let ready = self.engine_ready(wid);
        let Some(win) = self.win_mut(wid) else { return };
        let active = win.tabs.active_id() == Some(id);
        let Some(tab) = win.tabs.get_mut(id) else { return };
        if tab.engine == EngineState::Lazy && !ready {
            // The engine (or this window's engine window) is not there yet:
            // the tab loads once it is (sync_engine).
            tab.typed = None;
            tab.pending_url = Some((url, schemeless));
            tab.focus = Focus::Content;
            if active {
                self.close_popup();
                self.layout(wid);
                self.refresh_address(wid);
                self.refresh_title(wid);
            }
            self.invalidate_chrome(wid);
            self.schedule_save();
            return;
        }
        // Title, icon and security stay until the new document commits
        // (the location event resets them); a load can also end as a
        // download and leave the page as it is.
        tab.typed = None;
        tab.url = url.clone();
        tab.pending_url = None;
        tab.loading = true;
        tab.progress = 0.0;
        tab.focus = Focus::Content;
        let create = tab.engine == EngineState::Lazy;
        tab.engine = EngineState::Live;
        let zoom = tab.zoom;
        if create {
            self.send(Command::Create { id, window: wid, url: Some(url), schemeless });
            if (zoom - 1.0).abs() > 0.001 {
                self.send(Command::Zoom { id, level: zoom });
            }
        } else {
            self.send(Command::Navigate { id, url, schemeless });
        }
        if active {
            self.close_popup();
            self.send(Command::Select { window: wid, id: Some(id) });
            self.layout(wid);
            self.refresh_address(wid);
            self.refresh_title(wid);
            self.refresh_bookmark_state(wid);
            self.focus_content(wid);
        }
        self.invalidate_chrome(wid);
        self.schedule_save();
    }

    /// Shows a built-in page: in place of a blank tab, in a tab that already
    /// shows it, or in a new tab.
    pub(crate) fn open_internal(&mut self, wid: u32, page: InternalPage) {
        if page == InternalPage::NewTab {
            return self.new_tab(wid);
        }
        let existing = self
            .win(wid)
            .and_then(|w| w.tabs.iter().find(|t| t.is_native() && t.internal_page() == Some(page.clone())).map(|t| t.id));
        if let Some(existing) = existing {
            self.activate_tab(wid, existing);
            self.load_page_data(wid);
            return;
        }
        let Some(win) = self.win_mut(wid) else { return };
        let replace = win
            .tabs
            .active()
            .filter(|t| t.is_native() && t.internal_page() == Some(InternalPage::NewTab))
            .map(|t| t.id);
        let id = match replace {
            Some(id) => {
                if let Some(t) = win.tabs.get_mut(id) {
                    t.url = page.url().to_owned();
                    t.title.clear();
                    t.typed = None;
                }
                id
            }
            None => {
                let placement = win.tabs.active_id().map_or(Placement::End, |_| Placement::AfterActive);
                win.tabs.add(page.url(), placement, true)
            }
        };
        if let Some(t) = self.win_mut(wid).and_then(|w| w.tabs.get_mut(id)) {
            t.focus = Focus::Content;
        }
        // Force a full re-activation even when the tab was already active.
        if let Some(w) = self.win_mut(wid) {
            w.scroll = 0;
        }
        self.activate_tab(wid, id);
        self.layout(wid);
        self.focus_content(wid);
    }

    /// Starts closing a tab. Live tabs ask the engine first (beforeunload).
    pub(crate) fn close_tab(&mut self, wid: u32, id: TabId, force: bool) {
        let connected = self.engine.is_some();
        let Some(win) = self.win_mut(wid) else { return };
        let Some(tab) = win.tabs.get(id) else { return };
        match tab.engine {
            EngineState::Live if !force && connected => {
                if win.closing.insert(id) {
                    self.send(Command::Close { id, force: false });
                }
                return;
            }
            EngineState::Live | EngineState::Crashed => self.send(Command::Close { id, force: true }),
            EngineState::Lazy => {}
        }
        self.finish_close(wid, id);
    }

    pub(crate) fn finish_close(&mut self, wid: u32, id: TabId) {
        let Some(win) = self.win_mut(wid) else { return };
        win.closing.remove(&id);
        let was_active = win.tabs.active_id() == Some(id);
        if win.tabs.close(id).is_none() {
            return;
        }
        win.icons.remove(&id);
        if win.tabs.is_empty() {
            self.close_window(wid);
            return;
        }
        if was_active {
            if let Some(next) = self.win(wid).and_then(|w| w.tabs.active_id()) {
                self.activate_tab(wid, next);
            }
        } else {
            self.invalidate_chrome(wid);
        }
        self.schedule_save();
    }

    pub(crate) fn close_window(&mut self, wid: u32) {
        if self.popup.as_ref().is_some_and(|p| p.window == wid) {
            self.close_popup();
        }
        let Some(private) = self.win(wid).map(|w| w.private) else { return };
        if !private {
            self.save_now();
        }
        let Some(win) = self.win(wid) else { return };
        let hwnd = win.hwnd;
        let live: Vec<TabId> = win.tabs.iter().filter(|t| t.engine != EngineState::Lazy).map(|t| t.id).collect();
        let gecko = self.detach_gecko(wid);
        if private {
            self.send(Command::CloseWindow { window: wid });
        } else {
            for id in live {
                self.send(Command::Close { id, force: true });
            }
            self.send(Command::Select { window: wid, id: None });
            self.main_gecko_hwnd = gecko;
        }
        self.windows.retain(|w| w.id != wid);
        // SAFETY: destroying our own window; its WM_DESTROY arrives
        // re-entrantly and gets default handling.
        unsafe { DestroyWindow(hwnd) };
        if self.windows.is_empty() {
            self.quit();
        }
    }

    pub(crate) fn restore_session(&mut self, wid: u32) {
        let Some(sess) = self.previous_session.take() else { return };
        let Some(win) = self.win_mut(wid) else { return };
        let blank = win.tabs.len() == 1
            && win.tabs.active().is_some_and(|t| t.is_native() && t.internal_page() == Some(InternalPage::NewTab));
        let blank_id = if blank { win.tabs.active_id() } else { None };
        let mut ids = Vec::with_capacity(sess.tabs.len());
        for st in &sess.tabs {
            let internal = InternalPage::parse(&st.url);
            let id = win.tabs.add(if internal.is_some() { &st.url } else { "" }, Placement::End, false);
            if let Some(t) = win.tabs.get_mut(id) {
                if internal.is_none() {
                    t.pending_url = Some((st.url.clone(), false));
                }
                t.title = st.title.clone();
                t.focus = Focus::Content;
            }
            ids.push(id);
        }
        if let Some(b) = blank_id {
            win.tabs.close(b);
            win.tabs.pop_closed();
        }
        let _ = session::discard_previous(&self.db);
        if let Some(&active) = ids.get(sess.active).or(ids.first()) {
            self.activate_tab(wid, active);
        }
        self.invalidate(wid);
        self.schedule_save();
    }

    /* ---------------- popups ---------------- */

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show_popup(
        &mut self,
        wid: u32,
        kind: PopupKind,
        entries: Vec<Entry>,
        anchor: Rect,
        min_w: i32,
        align_right: bool,
        selected: Option<usize>,
        columns: bool,
    ) {
        // Suggestions update in place while typing; everything else starts
        // a fresh popup.
        let reuse = self
            .popup
            .as_ref()
            .filter(|p| p.kind == PopupKind::Suggestions && kind == PopupKind::Suggestions && p.window == wid)
            .map(|p| p.hwnd);
        if reuse.is_none() || entries.is_empty() {
            self.close_popup();
        }
        if entries.is_empty() {
            return;
        }
        let Some(win) = self.win(wid) else { return };
        let res = win.res.clone();
        let owner = win.hwnd;
        let max_w = if columns { min_w.max(res.m.scale(400)) } else { res.m.scale(560) };
        let (w, h, rects) = popup::measure(&res.m, &res.fonts, &entries, min_w, max_w);
        let w = if columns { min_w.max(w) } else { w };
        let rects: Vec<Rect> = rects.into_iter().map(|r| Rect::new(r.l, r.t, w - (r.l), r.b)).collect();
        let (x, y) = popup::place(anchor, w, h, align_right);
        if let (Some(hwnd), Some(p)) = (reuse, self.popup.as_mut()) {
            p.entries = entries;
            p.selected = selected;
            p.rects = rects;
            p.width = w;
            p.height = h;
            p.columns = columns;
            // SAFETY: our own popup window.
            unsafe {
                SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, null(), 0);
            }
            return;
        }
        let class = wide(super::CLASS_POPUP);
        // SAFETY: owned, non-activating popup window.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                class.as_ptr(),
                null(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                owner,
                null_mut(),
                self.hinstance,
                null(),
            )
        };
        if hwnd.is_null() {
            return;
        }
        let menu = kind != PopupKind::Suggestions;
        super::trace!("show_popup {kind:?} {hwnd:?}");
        self.popup = Some(Popup { hwnd, kind, window: wid, entries, selected, rects, width: w, height: h, columns });
        if menu {
            // Keys go to our window while a menu is open, not to Gecko.
            self.deactivate_gecko(wid);
            // SAFETY: plain focus/capture calls on our windows.
            unsafe { SetFocus(owner) };
        }
        // SAFETY: showing our popup.
        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if menu {
                SetCapture(hwnd);
            }
        }
        self.invalidate_chrome(wid);
    }

    pub(crate) fn close_popup(&mut self) {
        let Some(p) = self.popup.take() else { return };
        super::trace!("close_popup {:?}", p.kind);
        // SAFETY: our own popup window.
        unsafe {
            if GetCapture() == p.hwnd {
                ReleaseCapture();
            }
            DestroyWindow(p.hwnd);
        }
        if p.kind != PopupKind::Suggestions {
            self.restore_focus(p.window);
        }
        self.invalidate_chrome(p.window);
    }

    pub(crate) fn popup_is(&self, wid: u32, kind: PopupKind) -> bool {
        self.popup.as_ref().is_some_and(|p| p.window == wid && p.kind == kind)
    }

    pub(crate) fn show_app_menu(&mut self, wid: u32) {
        let Some(win) = self.win(wid) else { return };
        let zoom = win.active_tab().map_or(1.0, |t| t.zoom);
        let web = win.active_tab().is_some_and(|t| !t.is_native());
        let anchor = self.screen_rect(wid, win.toolbar.menu);
        let e = vec![
            Entry::Item(MenuItem::new("New tab", Action::NewTab).detail("Ctrl+T").icon(glyph::ADD)),
            Entry::Item(MenuItem::new("New private window", Action::NewPrivateWindow).detail("Ctrl+Shift+P")),
            Entry::Separator,
            Entry::Item(MenuItem::new("History", Action::OpenPage(InternalPage::History)).detail("Ctrl+H").icon(glyph::HISTORY)),
            Entry::Item(MenuItem::new("Bookmarks", Action::OpenPage(InternalPage::Bookmarks)).detail("Ctrl+Shift+O").icon(glyph::STAR)),
            Entry::Item(MenuItem::new("Downloads", Action::OpenPage(InternalPage::Downloads)).detail("Ctrl+J").icon(glyph::DOWNLOAD)),
            Entry::Separator,
            Entry::Item(MenuItem::new("Zoom in", Action::ZoomIn).detail("Ctrl++").enabled(web)),
            Entry::Item(MenuItem::new("Zoom out", Action::ZoomOut).detail("Ctrl+-").enabled(web)),
            Entry::Item(
                MenuItem::new(format!("Reset zoom ({}%)", (zoom * 100.0).round() as i32), Action::ZoomReset)
                    .detail("Ctrl+0")
                    .enabled(web && (zoom - 1.0).abs() > 0.001),
            ),
            Entry::Item(MenuItem::new("Find in page", Action::Find).detail("Ctrl+F").icon(glyph::SEARCH).enabled(web)),
            Entry::Item(MenuItem::new("Full screen", Action::Fullscreen).detail("F11")),
            Entry::Separator,
            Entry::Item(MenuItem::new("Settings", Action::OpenPage(InternalPage::Settings)).icon(glyph::SETTINGS)),
            Entry::Item(MenuItem::new("Processes", Action::OpenPage(InternalPage::Processes)).detail("Shift+Esc").icon(glyph::PROCESSES)),
            Entry::Item(MenuItem::new("About Melon", Action::OpenPage(InternalPage::About)).icon(glyph::INFO)),
            Entry::Separator,
            Entry::Item(MenuItem::new("Exit", Action::Exit)),
        ];
        self.show_popup(wid, PopupKind::Menu, e, anchor, 0, true, None, false);
    }

    pub(crate) fn toggle_engine_menu(&mut self, wid: u32) {
        if self.popup_is(wid, PopupKind::EngineSelector) {
            self.close_popup();
            return;
        }
        let Some(win) = self.win(wid) else { return };
        let anchor = self.screen_rect(wid, win.toolbar.engine);
        let min_w = win.res.m.scale(260);
        let entries = search_selector::entries(&self.engines);
        let sel = Some(search_selector::selected_index(&self.engines));
        self.show_popup(wid, PopupKind::EngineSelector, entries, anchor, min_w, false, sel, false);
    }

    pub(crate) fn show_tab_menu(&mut self, wid: u32, id: TabId) {
        let Some(win) = self.win(wid) else { return };
        let others = win.tabs.len() > 1;
        let closed = win.tabs.closed_count() > 0;
        let live = win.tabs.get(id).is_some_and(|t| t.engine == EngineState::Live);
        let e = vec![
            Entry::Item(MenuItem::new("New tab", Action::NewTab).detail("Ctrl+T")),
            Entry::Item(MenuItem::new("Duplicate tab", Action::DuplicateTab(id))),
            Entry::Item(MenuItem::new("Reload tab", Action::ReloadTab(id)).enabled(live)),
            Entry::Separator,
            Entry::Item(MenuItem::new("Close tab", Action::CloseTab(id)).detail("Ctrl+W")),
            Entry::Item(MenuItem::new("Close other tabs", Action::CloseOtherTabs(id)).enabled(others)),
            Entry::Item(MenuItem::new("Reopen closed tab", Action::ReopenClosedTab).detail("Ctrl+Shift+T").enabled(closed)),
        ];
        let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        // SAFETY: plain cursor query.
        unsafe { GetCursorPos(&mut pt) };
        self.show_popup(wid, PopupKind::Menu, e, Rect::new(pt.x, pt.y, pt.x, pt.y), 0, false, None, false);
    }

    /// Address bar suggestions for the current text.
    /// Suggestions for the address bar's text, under the address field.
    pub(crate) fn update_suggestions(&mut self, wid: u32) {
        let Some(win) = self.win(wid) else { return };
        let text = address_bar::text(win.address);
        let field = win.toolbar.field;
        let anchor = self.screen_rect(wid, field);
        self.show_suggestions(wid, &text, anchor, field.w());
    }

    /// Suggestions for the new tab page's search field, under that field.
    pub(crate) fn update_start_suggestions(&mut self, wid: u32) {
        let Some(win) = self.win(wid) else { return };
        let text = address_bar::text(win.start_edit);
        let rc = super::client_rect(win.page);
        let field = crate::ui::pages::start_layout(&win.res.m, rc.w(), rc.h(), win.scroll, win.res.edit_h).field;
        let anchor = super::client_to_screen(win.page, field);
        self.show_suggestions(wid, &text, anchor, field.w());
    }

    fn show_suggestions(&mut self, wid: u32, text: &str, anchor: Rect, min_w: i32) {
        let t = text.trim();
        if t.is_empty() {
            if self.popup_is(wid, PopupKind::Suggestions) {
                self.close_popup();
            }
            return;
        }
        let mut e = Vec::new();
        let engine = self.engines.default_engine().name.clone();
        match target_for_input(t, &self.engines) {
            Ok(Target::Web { url, .. }) => {
                if matches!(crate::search::resolve(t), crate::search::Resolution::Search { .. }) {
                    e.push(Entry::Item(MenuItem::new(t, Action::Go(t.to_owned())).detail(format!("Search with {engine}")).icon(glyph::SEARCH)));
                } else {
                    e.push(Entry::Item(MenuItem::new(url, Action::Go(t.to_owned())).detail("Go to address").icon(glyph::GLOBE)));
                }
            }
            Ok(Target::Internal(page)) => {
                e.push(Entry::Item(MenuItem::new(page.title(), Action::Go(t.to_owned())).detail(page.url()).icon(glyph::SETTINGS)));
            }
            Err(_) => {}
        }
        let mut seen: Vec<String> = Vec::new();
        if let Ok(list) = bookmarks::list(&self.db, t) {
            for b in list.into_iter().take(3) {
                let label = if b.title.trim().is_empty() { b.url.clone() } else { b.title.clone() };
                seen.push(b.url.clone());
                e.push(Entry::Item(MenuItem::new(label, Action::Go(b.url.clone())).detail(b.url).icon(glyph::STAR)));
            }
        }
        if let Ok(list) = history::suggest(&self.db, t, 6) {
            for h in list {
                if seen.contains(&h.url) {
                    continue;
                }
                let label = if h.title.trim().is_empty() { h.url.clone() } else { h.title.clone() };
                e.push(Entry::Item(MenuItem::new(label, Action::Go(h.url.clone())).detail(h.url).icon(glyph::HISTORY)));
            }
        }
        if e.is_empty() {
            if self.popup_is(wid, PopupKind::Suggestions) {
                self.close_popup();
            }
            return;
        }
        self.show_popup(wid, PopupKind::Suggestions, e, anchor, min_w, false, None, true);
    }

    /* ---------------- find, zoom, full screen ---------------- */

    pub(crate) fn open_find(&mut self, wid: u32) {
        let Some(win) = self.win_mut(wid) else { return };
        if win.active_tab().is_none_or(|t| t.is_native() || t.engine != EngineState::Live) {
            return;
        }
        let edit = win.find_edit;
        let opened = win.find.is_none();
        if opened {
            win.find = Some(super::window::FindBar { status: String::new() });
        }
        self.deactivate_gecko(wid);
        if opened {
            self.layout(wid);
        }
        // SAFETY: our edit control.
        unsafe { SetFocus(edit) };
        address_bar::select_all(edit);
        let text = address_bar::text(edit);
        if !text.is_empty() {
            self.find_step(wid, FindAction::Find);
        }
    }

    pub(crate) fn find_step(&mut self, wid: u32, action: FindAction) {
        let Some(win) = self.win(wid) else { return };
        if win.find.is_none() {
            return;
        }
        let text = address_bar::text(win.find_edit);
        let Some(id) = win.tabs.active_id() else { return };
        if text.is_empty() && action != FindAction::Close {
            if let Some(f) = self.win_mut(wid).and_then(|w| w.find.as_mut()) {
                f.status.clear();
            }
            self.invalidate_chrome(wid);
            return;
        }
        self.send(Command::Find { id, text, action });
    }

    pub(crate) fn close_find(&mut self, wid: u32) {
        let had = self.win(wid).is_some_and(|w| w.find.is_some());
        if !had {
            return;
        }
        self.find_step(wid, FindAction::Close);
        if let Some(w) = self.win_mut(wid) {
            w.find = None;
        }
        self.layout(wid);
        self.focus_content(wid);
    }

    pub(crate) fn set_zoom(&mut self, wid: u32, dir: i32) {
        let Some(tab) = self.win_mut(wid).and_then(|w| w.tabs.active_mut()) else { return };
        if tab.is_native() {
            return;
        }
        let level = next_zoom(tab.zoom, dir);
        tab.zoom = level;
        let (id, live) = (tab.id, tab.engine == EngineState::Live);
        if live {
            self.send(Command::Zoom { id, level });
        }
        self.layout(wid);
    }

    pub(crate) fn toggle_fullscreen(&mut self, wid: u32) {
        let Some(win) = self.win_mut(wid) else { return };
        let hwnd = win.hwnd;
        // SAFETY: style and placement changes on our own window.
        unsafe {
            if let Some(fs) = win.fullscreen.take() {
                SetWindowLongPtrW(hwnd, GWL_STYLE, fs.style);
                SetWindowPlacement(hwnd, &fs.placement);
                SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
            } else {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
                let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
                placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                GetWindowPlacement(hwnd, &mut placement);
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi);
                win.fullscreen = Some(super::window::Fullscreen { style, placement });
                let r = mi.rcMonitor;
                SetWindowLongPtrW(hwnd, GWL_STYLE, (style as u32 & !WS_OVERLAPPEDWINDOW | WS_POPUP) as isize);
                SetWindowPos(hwnd, HWND_TOP, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_NOOWNERZORDER);
            }
        }
        self.close_popup();
        self.layout(wid);
    }

    /* ---------------- bookmarks, downloads, settings ---------------- */

    pub(crate) fn toggle_bookmark(&mut self, wid: u32) {
        let Some(tab) = self.win(wid).and_then(|w| w.active_tab()) else { return };
        if tab.is_native() || tab.url.is_empty() {
            return;
        }
        let (url, title) = (tab.url.clone(), tab.title.clone());
        if bookmarks::is_bookmarked(&self.db, &url).unwrap_or(false) {
            let _ = bookmarks::remove_url(&self.db, &url);
        } else {
            let _ = bookmarks::add(&self.db, &url, &title);
        }
        self.bookmarks_changed();
    }

    pub(crate) fn bookmarks_changed(&mut self) {
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for wid in ids {
            self.refresh_bookmark_state(wid);
            self.load_page_data(wid);
        }
    }

    fn history_changed(&mut self) {
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for wid in ids {
            self.load_page_data(wid);
        }
    }

    pub(crate) fn download_action(&mut self, key: u64, action: DownloadAction) {
        let Some(pos) = self.downloads.iter().position(|d| d.key == key) else { return };
        let item = self.downloads[pos].clone();
        let path = std::path::PathBuf::from(&item.record.path);
        match (action, item.record.engine_id) {
            (DownloadAction::Remove, did) => {
                if let Some(did) = did {
                    self.send(Command::Download { did, action });
                }
                if item.record.id > 0 {
                    let _ = downloads::remove(&self.db, item.record.id);
                }
                self.downloads.remove(pos);
            }
            (_, Some(did)) => self.send(Command::Download { did, action }),
            (DownloadAction::Open, None) if item.record.state == DownloadState::Done && path.is_file() => {
                shell_open(&path);
            }
            (DownloadAction::Show, None) if path.exists() => {
                show_in_folder(&path);
            }
            _ => {}
        }
        self.downloads_changed();
    }

    fn clear_finished_downloads(&mut self) {
        let finished: Vec<(u64, Option<u64>)> = self
            .downloads
            .iter()
            .filter(|d| d.record.state.is_final())
            .map(|d| (d.key, d.record.engine_id))
            .collect();
        for (_, did) in &finished {
            if let Some(did) = did {
                self.send(Command::Download { did: *did, action: DownloadAction::Remove });
            }
        }
        self.downloads.retain(|d| !d.record.state.is_final());
        let _ = downloads::clear_finished(&self.db);
        self.downloads_changed();
    }

    fn add_engine(&mut self, wid: u32) {
        let Some(win) = self.win(wid) else { return };
        let (name_edit, url_edit) = (win.engine_name_edit, win.engine_url_edit);
        let name = address_bar::text(name_edit);
        let template = address_bar::text(url_edit);
        match self.engines.add_custom(name.trim(), template.trim()) {
            Ok(_) => {
                let _ = config::save_custom_engines(&mut self.db, &self.engines);
                self.add_engine_error.clear();
                address_bar::set_text(name_edit, "");
                address_bar::set_text(url_edit, "");
            }
            Err(e) => self.add_engine_error = e.to_string(),
        }
        self.engines_changed();
    }

    fn engines_changed(&mut self) {
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for wid in ids {
            self.layout(wid);
        }
    }

    /* ---------------- dispatch ---------------- */

    fn active_id(&self, wid: u32) -> Option<TabId> {
        self.win(wid).and_then(|w| w.tabs.active_id())
    }

    fn active_live(&self, wid: u32) -> Option<TabId> {
        self.win(wid)
            .and_then(|w| w.active_tab())
            .filter(|t| t.engine == EngineState::Live && !t.is_native())
            .map(|t| t.id)
    }

    pub(crate) fn perform(&mut self, wid: u32, action: Action) {
        let hwnd: HWND = self.hwnd_of(wid);
        match action {
            Action::Inert => {}
            Action::Minimize => unsafe {
                // SAFETY: our window.
                ShowWindow(hwnd, SW_MINIMIZE);
            },
            Action::Maximize => unsafe {
                // SAFETY: our window.
                ShowWindow(hwnd, if IsZoomed(hwnd) != 0 { SW_RESTORE } else { SW_MAXIMIZE });
            },
            Action::CloseWindow => unsafe {
                // SAFETY: closing asynchronously, outside this handler.
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            },
            Action::SelectTab(id) => self.activate_tab(wid, id),
            Action::CloseTab(id) => self.close_tab(wid, id, false),
            Action::NewTab => self.new_tab(wid),
            Action::Back => {
                if let Some(id) = self.active_live(wid) {
                    self.send(Command::Back { id });
                }
            }
            Action::Forward => {
                if let Some(id) = self.active_live(wid) {
                    self.send(Command::Forward { id });
                }
            }
            Action::Reload => {
                let crashed = self.win(wid).and_then(|w| w.active_tab()).is_some_and(|t| t.engine == EngineState::Crashed);
                if crashed {
                    self.perform(wid, Action::ReloadCrashed);
                } else if let Some(id) = self.active_live(wid) {
                    self.send(Command::Reload { id, bypass_cache: false });
                }
            }
            Action::Stop => {
                if let Some(id) = self.active_live(wid) {
                    self.send(Command::Stop { id });
                }
            }
            Action::EngineMenu => self.toggle_engine_menu(wid),
            Action::AppMenu => self.show_app_menu(wid),
            Action::ToggleBookmark => self.toggle_bookmark(wid),
            Action::ShowDownloads => self.open_internal(wid, InternalPage::Downloads),
            Action::FocusAddress => self.focus_address(wid, true),
            Action::FocusStartSearch => self.focus_start_search(wid),
            Action::OpenPage(page) => self.open_internal(wid, page),
            Action::NewPrivateWindow => {
                if self.open_private_window(&[]).is_none() {
                    self.set_notice(wid, "Too many private windows were opened in this session.".into(), None);
                }
            }
            Action::ZoomIn => self.set_zoom(wid, 1),
            Action::ZoomOut => self.set_zoom(wid, -1),
            Action::ZoomReset => self.set_zoom(wid, 0),
            Action::Find => self.open_find(wid),
            Action::Fullscreen => self.toggle_fullscreen(wid),
            Action::Exit => {
                let mut ids: Vec<(bool, HWND)> = self.windows.iter().map(|w| (w.private, w.hwnd)).collect();
                ids.sort_by_key(|(p, _)| *p);
                for (_, h) in ids {
                    // SAFETY: async close of our windows, normal window first.
                    unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
                }
            }
            Action::SetSearchEngine(id) => {
                if self.engines.set_default(&id) {
                    let _ = config::save_default_engine(&self.db, &self.engines);
                }
                let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
                for w in ids {
                    // The new tab page's placeholder names the engine.
                    self.layout_page(w);
                    self.invalidate(w);
                }
            }
            Action::Go(input) => self.navigate_input(wid, &input),
            Action::GoNewTab(input) => self.open_url_in_new_tab(wid, &input, true),
            Action::GoNewBackgroundTab(input) => self.open_url_in_new_tab(wid, &input, false),
            Action::GoPrivate(input) => {
                self.open_private_window(&[input]);
            }
            Action::Copy(text) => {
                set_clipboard_text(hwnd, &text);
            }
            Action::SearchFor(q) => {
                if let Some(Target::Web { url, .. }) = search_target(&q, &self.engines, None) {
                    self.open_url_in_new_tab(wid, &url, true);
                }
            }
            Action::EditCmd(cmd) => {
                if let Some(id) = self.context_tab.take().or_else(|| self.active_id(wid)) {
                    self.send(Command::Edit { id, cmd });
                }
            }
            Action::ViewSource => {
                let id = self.context_tab.take().or_else(|| self.active_id(wid));
                let url = id.and_then(|id| self.win(wid).and_then(|w| w.tabs.get(id))).map(|t| t.url.clone());
                if let Some(url) = url.filter(|u| u.starts_with("http") || u.starts_with("file:")) {
                    self.open_url_in_new_tab(wid, &format!("view-source:{url}"), true);
                }
            }
            Action::DuplicateTab(id) => {
                let new = self.win_mut(wid).and_then(|w| w.tabs.duplicate(id));
                if let Some(new) = new {
                    self.activate_tab(wid, new);
                }
            }
            Action::CloseOtherTabs(id) => {
                let others = self.win(wid).map(|w| w.tabs.others(id)).unwrap_or_default();
                for o in others {
                    self.close_tab(wid, o, false);
                }
            }
            Action::ReloadTab(id) => {
                if self.win(wid).and_then(|w| w.tabs.get(id)).is_some_and(|t| t.engine == EngineState::Live) {
                    self.send(Command::Reload { id, bypass_cache: false });
                }
            }
            Action::ReopenClosedTab => {
                let Some(win) = self.win_mut(wid) else { return };
                let Some(closed) = win.tabs.pop_closed() else { return };
                let internal = InternalPage::parse(&closed.url).is_some();
                let id = win.tabs.add(if internal { &closed.url } else { "" }, Placement::End, true);
                if let Some(t) = win.tabs.get_mut(id) {
                    if !internal {
                        t.pending_url = Some((closed.url, false));
                    }
                    t.title = closed.title;
                    t.focus = Focus::Content;
                }
                let last = win.tabs.len() - 1;
                win.tabs.move_tab(last, closed.index.min(last));
                self.activate_tab(wid, id);
            }
            Action::RestoreSession => self.restore_session(wid),
            Action::HistoryDelete(id) => {
                let _ = history::delete(&self.db, id);
                self.history_changed();
            }
            Action::HistoryClear | Action::ClearHistory => {
                let _ = history::clear(&self.db);
                self.settings_status = "History cleared.".into();
                self.history_changed();
                self.invalidate_pages_showing(InternalPage::Settings);
            }
            Action::BookmarkRemove(id) => {
                let _ = bookmarks::remove(&self.db, id);
                self.bookmarks_changed();
            }
            Action::Download(key, a) => self.download_action(key, a),
            Action::DownloadsClear => self.clear_finished_downloads(),
            Action::ToggleRememberHistory => {
                self.settings.remember_history = !self.settings.remember_history;
                let _ = self.settings.save(&self.db);
                self.invalidate_page(wid);
            }
            Action::ToggleOfferRestore => {
                self.settings.offer_restore = !self.settings.offer_restore;
                let _ = self.settings.save(&self.db);
                self.invalidate_page(wid);
            }
            Action::AddEngine => self.add_engine(wid),
            Action::RemoveEngine(id) => {
                if self.engines.remove_custom(&id).is_ok() {
                    let _ = config::save_custom_engines(&mut self.db, &self.engines);
                    let _ = config::save_default_engine(&self.db, &self.engines);
                }
                self.engines_changed();
            }
            Action::ClearCookies | Action::ClearCache => {
                if self.engine.is_none() {
                    self.settings_status = "The engine is not running.".into();
                } else {
                    let cookies = action == Action::ClearCookies;
                    self.clear_label = if cookies { "Cookies and site data".into() } else { "Cache".into() };
                    self.settings_status = format!("Clearing {}…", self.clear_label.to_lowercase());
                    self.send(Command::ClearData { cookies, cache: !cookies });
                }
                self.invalidate_page(wid);
            }
            Action::FindNext => self.find_step(wid, FindAction::Next),
            Action::FindPrev => self.find_step(wid, FindAction::Prev),
            Action::FindClose => self.close_find(wid),
            Action::NoticeClose => self.clear_notice(wid),
            Action::RestartEngine => self.restart_engine(),
            Action::SetTheme(mode) => {
                self.settings.theme = mode;
                self.save_appearance();
            }
            Action::SetAccent(id) => {
                self.settings.accent = id.to_owned();
                self.save_appearance();
            }
            Action::ShiftAutoTime { dark, minutes } => {
                let day = i32::from(crate::ui::theme::MINUTES_PER_DAY);
                let t = if dark { &mut self.settings.auto_dark } else { &mut self.settings.auto_light };
                *t = (i32::from(*t) + i32::from(minutes)).rem_euclid(day) as u16;
                self.save_appearance();
            }
            Action::SetFlag(id, value) => self.set_flag(id, value),
            Action::KillProcess(pid) => self.kill_engine_process(pid),
            Action::CopyDiagnostics => self.copy_diagnostics(wid),
            Action::ReloadCrashed => {
                let Some(tab) = self.win_mut(wid).and_then(|w| w.tabs.active_mut()) else { return };
                if tab.engine == EngineState::Crashed {
                    tab.engine = EngineState::Live;
                    tab.loading = true;
                    let id = tab.id;
                    self.send(Command::Reload { id, bypass_cache: false });
                    self.send(Command::Select { window: wid, id: Some(id) });
                    self.layout(wid);
                    self.focus_content(wid);
                }
            }
        }
    }

    /// Named shortcuts, from the engine's key set or Melon's own keys.
    pub(crate) fn run_shortcut(&mut self, wid: u32, name: &str) {
        super::trace!("shortcut {name} window {wid}");
        if let Some(n) = name.strip_prefix("select_tab_") {
            let index = if n == "last" { 9 } else { n.parse().unwrap_or(0) };
            let target = self.win_mut(wid).and_then(|w| {
                let before = w.tabs.active_id();
                if w.tabs.select_by_shortcut(index) {
                    let after = w.tabs.active_id();
                    // Undo; activate_tab does the selection with side effects.
                    if let Some(b) = before {
                        w.tabs.select(b);
                    }
                    after
                } else {
                    None
                }
            });
            if let Some(id) = target {
                self.activate_tab(wid, id);
            }
            return;
        }
        match name {
            "new_tab" => self.new_tab(wid),
            "close_tab" => {
                if let Some(id) = self.active_id(wid) {
                    self.close_tab(wid, id, false);
                }
            }
            "next_tab" | "prev_tab" => {
                let target = self.win(wid).and_then(|w| {
                    let n = w.tabs.len();
                    if n < 2 {
                        return None;
                    }
                    let i = w.tabs.active_index();
                    let j = if name == "next_tab" { (i + 1) % n } else { (i + n - 1) % n };
                    w.tabs.at(j).map(|t| t.id)
                });
                if let Some(id) = target {
                    self.activate_tab(wid, id);
                }
            }
            "focus_address" => self.focus_address(wid, true),
            "focus_search" => {
                self.focus_address(wid, false);
                if let Some(w) = self.win(wid) {
                    address_bar::set_text(w.address, "? ");
                    address_bar::caret_to_end(w.address);
                }
            }
            "reload" => self.perform(wid, Action::Reload),
            "reload_bypass" => {
                if let Some(id) = self.active_live(wid) {
                    self.send(Command::Reload { id, bypass_cache: true });
                }
            }
            "back" => self.perform(wid, Action::Back),
            "forward" => self.perform(wid, Action::Forward),
            "stop" => {
                let loading = self.win(wid).and_then(|w| w.active_tab()).is_some_and(|t| t.loading);
                if loading {
                    self.perform(wid, Action::Stop);
                } else if self.popup.is_some() {
                    self.close_popup();
                }
            }
            "reopen_tab" => self.perform(wid, Action::ReopenClosedTab),
            "bookmark" => self.toggle_bookmark(wid),
            "history" => self.open_internal(wid, InternalPage::History),
            "bookmarks" => self.open_internal(wid, InternalPage::Bookmarks),
            "downloads" => self.open_internal(wid, InternalPage::Downloads),
            "processes" => self.open_internal(wid, InternalPage::Processes),
            "private_window" => self.perform(wid, Action::NewPrivateWindow),
            "new_window" => match self.main_window() {
                Some(main) => {
                    self.new_tab(main);
                    self.bring_to_front(main);
                }
                None => {
                    self.open_window(false, &[]);
                }
            },
            "zoom_in" => self.set_zoom(wid, 1),
            "zoom_out" => self.set_zoom(wid, -1),
            "zoom_reset" => self.set_zoom(wid, 0),
            "find" => self.open_find(wid),
            "find_next" => self.find_step(wid, FindAction::Next),
            "find_prev" => self.find_step(wid, FindAction::Prev),
            "print" => self.set_notice(wid, "Printing is not available in Melon yet.".into(), None),
            "fullscreen" => self.toggle_fullscreen(wid),
            "view_source" => self.perform(wid, Action::ViewSource),
            "app_menu" => self.show_app_menu(wid),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps() {
        assert_eq!(next_zoom(1.0, 1), 1.1);
        assert_eq!(next_zoom(1.0, -1), 0.9);
        assert_eq!(next_zoom(4.0, 1), 4.0);
        assert_eq!(next_zoom(0.3, -1), 0.3);
        assert_eq!(next_zoom(1.7, 0), 1.0);
        assert_eq!(next_zoom(1.05, 1), 1.1);
    }

    #[test]
    fn dot_com_completion() {
        assert_eq!(complete_dot_com("Example").as_deref(), Some("https://www.example.com/"));
        assert_eq!(complete_dot_com("two words"), None);
        assert_eq!(complete_dot_com("example.org"), None);
        assert_eq!(complete_dot_com(""), None);
    }
}
