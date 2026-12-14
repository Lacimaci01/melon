//! Browser windows: creation, layout, painting, focus and the embedded Gecko
//! window.
//!
//! Focus between the native UI and Gecko: Gecko's top-level nsWindow only
//! activates its focus manager on WM_SETFOCUS when a WM_ACTIVATE(WA_ACTIVE)
//! came first, and only deactivates on WM_ACTIVATE with the "minimized" flag
//! or a WM_KILLFOCUS that follows a WM_ACTIVATE(WA_INACTIVE). As a child
//! window it never gets WM_ACTIVATE from the system, so Melon sends those
//! itself whenever focus moves into or out of the content area.

use std::collections::{HashMap, HashSet};
use std::ptr::{null, null_mut};
use std::rc::Rc;

use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::{App, Res, client_rect};
use crate::browser::bookmarks::{self, Bookmark};
use crate::browser::engine::Command;
use crate::browser::history::{self, HistoryEntry};
use crate::browser::navigation::{Target, display_url, target_for_input};
use crate::browser::session::{self, Session, SessionTab, WindowState};
use crate::browser::tabs::{EngineState, Focus, Placement, Tab, TabId, TabList};
use crate::performance::Mark;
use crate::platform::windows::wide;
use crate::search::InternalPage;
use crate::ui::gdi::{self, Align, BackBuffer, Image, Rect};
use crate::ui::internal;
use crate::ui::pages::{self, NewTabView, PageCtx};
use crate::ui::settings::{self, SettingsView};
use crate::ui::tab_bar::{self, StripView};
use crate::ui::theme::{glyph, pal};
use crate::ui::toolbar::{self, ToolbarLayout, ToolbarView};
use crate::ui::{Action, Hits, Pointer, address_bar};

pub(crate) const ID_ADDRESS: usize = 100;
pub(crate) const ID_FIND: usize = 101;
pub(crate) const ID_HISTORY_SEARCH: usize = 102;
pub(crate) const ID_ENGINE_NAME: usize = 103;
pub(crate) const ID_ENGINE_URL: usize = 104;
pub(crate) const ID_START_SEARCH: usize = 105;

pub(crate) struct Notice {
    pub text: String,
    pub action: Option<(String, Action)>,
}

pub(crate) struct FindBar {
    pub status: String,
}

pub(crate) struct Drag {
    pub id: TabId,
    pub x: i32,
    pub moving: bool,
}

pub(crate) struct Fullscreen {
    pub style: isize,
    pub placement: WINDOWPLACEMENT,
}

pub(crate) struct Win {
    /// Engine window id (1 for the normal window).
    pub id: u32,
    pub hwnd: HWND,
    pub page: HWND,
    pub private: bool,
    pub tabs: TabList,
    pub gecko: HWND,
    pub gecko_active: bool,
    /// An open_window command for this (private) window reached the engine.
    pub engine_window_requested: bool,
    pub res: Rc<Res>,
    pub back: BackBuffer,
    pub page_back: BackBuffer,
    pub hits: Hits,
    pub page_hits: Hits,
    pub ptr: Pointer,
    pub page_ptr: Pointer,
    pub tracking: bool,
    pub tracking_nc: bool,
    pub page_tracking: bool,
    pub toolbar: ToolbarLayout,
    pub content: Rect,
    pub address: HWND,
    pub find_edit: HWND,
    pub history_edit: HWND,
    pub engine_name_edit: HWND,
    pub engine_url_edit: HWND,
    /// The search field on the new tab page.
    pub start_edit: HWND,
    /// Its placeholder text, which names the default search engine.
    pub start_cue: String,
    pub address_focused: bool,
    pub icons: HashMap<TabId, Image>,
    pub scroll: i32,
    pub page_height: i32,
    pub history: Vec<HistoryEntry>,
    pub history_truncated: bool,
    pub bookmarks: Vec<Bookmark>,
    pub bookmarked: bool,
    pub notice: Option<Notice>,
    pub find: Option<FindBar>,
    /// Tabs waiting for the engine's beforeunload decision.
    pub closing: HashSet<TabId>,
    pub drag: Option<Drag>,
    pub fullscreen: Option<Fullscreen>,
    pub active: bool,
    pub painted: bool,
}

impl Win {
    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.active()
    }

    pub fn chrome_h(&self) -> i32 {
        if self.fullscreen.is_some() { 0 } else { self.res.m.chrome_h() }
    }

    pub fn notice_rect(&self) -> Rect {
        let top = self.chrome_h();
        let w = client_rect(self.hwnd).w();
        match self.notice {
            Some(_) => Rect::new(0, top, w, top + self.res.m.notice_h),
            None => Rect::new(0, top, w, top),
        }
    }

    pub fn findbar_rect(&self) -> Rect {
        let rc = client_rect(self.hwnd);
        match self.find {
            Some(_) => Rect::new(0, rc.b - self.res.m.findbar_h, rc.r, rc.b),
            None => Rect::new(0, rc.b, rc.r, rc.b),
        }
    }

    /// Normal-state geometry for persistence.
    pub fn placement(&self) -> Option<WindowState> {
        if self.fullscreen.is_some() {
            let p = &self.fullscreen.as_ref()?.placement;
            let r = p.rcNormalPosition;
            return Some(WindowState {
                x: r.left,
                y: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
                maximized: p.showCmd == SW_SHOWMAXIMIZED as u32,
            });
        }
        // SAFETY: valid window, correctly sized struct.
        unsafe {
            let mut p: WINDOWPLACEMENT = std::mem::zeroed();
            p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(self.hwnd, &mut p) == 0 || IsIconic(self.hwnd) != 0 && p.showCmd == 0 {
                return None;
            }
            let r = p.rcNormalPosition;
            Some(WindowState {
                x: r.left,
                y: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
                maximized: IsZoomed(self.hwnd) != 0 || (p.flags & WPF_RESTORETOMAXIMIZED) != 0 && IsIconic(self.hwnd) != 0,
            })
        }
    }

    /// The restorable part of this window's tabs.
    pub fn session(&self, window: Option<WindowState>) -> Session {
        let mut tabs = Vec::new();
        let mut active = 0;
        for (i, t) in self.tabs.iter().enumerate() {
            let url = t.pending_url.as_ref().map_or(t.url.as_str(), |(u, _)| u.as_str());
            if session::is_restorable(url) {
                if i <= self.tabs.active_index() {
                    active = tabs.len();
                }
                tabs.push(SessionTab { url: url.to_owned(), title: t.title.clone() });
            }
        }
        let active = active.min(tabs.len().saturating_sub(1));
        session::new_session(window, active, tabs)
    }
}

/// Engine-side state of a tab that should be on screen.
fn shows_page(tab: &Tab) -> bool {
    tab.is_native() || tab.engine == EngineState::Crashed
}

fn set_pos(hwnd: HWND, r: Rect, show: bool, extra: SET_WINDOW_POS_FLAGS) {
    if hwnd.is_null() {
        return;
    }
    let flags = SWP_NOZORDER | SWP_NOACTIVATE | extra | if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
    // SAFETY: valid window handle.
    unsafe { SetWindowPos(hwnd, null_mut(), r.l, r.t, r.w().max(0), r.h().max(0), flags) };
}

fn send_activate(gecko: HWND, wparam: usize) {
    let mut result = 0usize;
    // SAFETY: bounded cross-process send; a hung engine cannot block us long.
    unsafe {
        SendMessageTimeoutW(gecko, WM_ACTIVATE, wparam, 0, SMTO_ABORTIFHUNG | SMTO_NORMAL, 250, &mut result);
    }
}

impl App {
    /* ---------------- creation ---------------- */

    pub(crate) fn create_window(&mut self, id: u32, private: bool, urls: &[String]) -> Option<u32> {
        let class = wide(super::CLASS_MAIN);
        let title = wide(if private { "Melon Private" } else { "Melon" });
        // SAFETY: window creation; the id travels in lpCreateParams.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                null_mut(),
                null_mut(),
                self.hinstance,
                id as usize as *const core::ffi::c_void,
            )
        };
        if hwnd.is_null() {
            return None;
        }
        // SAFETY: valid window.
        let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
        let res = self.res_for(dpi);
        let m = res.m;

        super::appearance::apply_frame_colors(hwnd, private);

        let page_class = wide(super::CLASS_PAGE);
        // SAFETY: child window creation.
        let page = unsafe {
            CreateWindowExW(
                0,
                page_class.as_ptr(),
                null(),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                hwnd,
                null_mut(),
                self.hinstance,
                id as usize as *const core::ffi::c_void,
            )
        };
        let notify = super::WM_APP_EDIT;
        let address = address_bar::create(hwnd, ID_ADDRESS, res.fonts.ui, "Search or enter address", notify);
        let find_edit = address_bar::create(hwnd, ID_FIND, res.fonts.ui, "Find in page", notify);
        let history_edit = address_bar::create(page, ID_HISTORY_SEARCH, res.fonts.ui, "Search history", notify);
        let engine_name_edit = address_bar::create(page, ID_ENGINE_NAME, res.fonts.ui, "My search", notify);
        let engine_url_edit =
            address_bar::create(page, ID_ENGINE_URL, res.fonts.ui, "https://example.com/search?q={searchTerms}", notify);
        let start_edit = address_bar::create(page, ID_START_SEARCH, res.fonts.ui, "", notify);

        let mut tabs = TabList::new();
        let mut first = None;
        for u in urls {
            let id = match target_for_input(u, &self.engines) {
                Ok(Target::Web { url, schemeless }) => {
                    let id = tabs.add("", Placement::End, false);
                    if let Some(t) = tabs.get_mut(id) {
                        t.pending_url = Some((url, schemeless));
                        t.focus = Focus::Content;
                    }
                    id
                }
                Ok(Target::Internal(page)) => tabs.add(page.url(), Placement::End, false),
                Err(_) => continue,
            };
            first.get_or_insert(id);
        }
        if tabs.is_empty() {
            let id = tabs.add("", Placement::End, true);
            // The new tab page's search field takes the focus.
            if let Some(t) = tabs.get_mut(id) {
                t.focus = Focus::Content;
            }
            first = Some(id);
        }
        if let Some(f) = first {
            tabs.select(f);
        }

        let win = Win {
            id,
            hwnd,
            page,
            private,
            tabs,
            gecko: null_mut(),
            gecko_active: false,
            engine_window_requested: false,
            res: res.clone(),
            back: BackBuffer::default(),
            page_back: BackBuffer::default(),
            hits: Hits::default(),
            page_hits: Hits::default(),
            ptr: Pointer::default(),
            page_ptr: Pointer::default(),
            tracking: false,
            tracking_nc: false,
            page_tracking: false,
            toolbar: ToolbarLayout::default(),
            content: Rect::default(),
            address,
            find_edit,
            history_edit,
            engine_name_edit,
            engine_url_edit,
            start_edit,
            start_cue: String::new(),
            address_focused: false,
            icons: HashMap::new(),
            scroll: 0,
            page_height: 0,
            history: Vec::new(),
            history_truncated: false,
            bookmarks: Vec::new(),
            bookmarked: false,
            notice: None,
            find: None,
            closing: HashSet::new(),
            drag: None,
            fullscreen: None,
            active: true,
            painted: false,
        };
        self.windows.push(win);
        if let (Some(n), false) = (self.db_notice.take(), private) {
            self.set_notice(id, n, None);
        }

        // Placement: the saved one for the normal window, an offset copy of
        // the normal window for private windows, else a centered default.
        let mut show = SW_SHOWNORMAL;
        // SAFETY: placement calls on our own window with valid structs.
        unsafe {
            let saved = if private { None } else { self.settings.window };
            let mut p: WINDOWPLACEMENT = std::mem::zeroed();
            p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            GetWindowPlacement(hwnd, &mut p);
            let mut placed = false;
            if let Some(w) = saved {
                let r = RECT { left: w.x, top: w.y, right: w.x + w.width, bottom: w.y + w.height };
                if !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_null() {
                    p.rcNormalPosition = r;
                    p.showCmd = SW_HIDE as u32;
                    SetWindowPlacement(hwnd, &p);
                    if w.maximized {
                        show = SW_SHOWMAXIMIZED;
                    }
                    placed = true;
                }
            }
            if !placed {
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY);
                let mut mi: MONITORINFO = std::mem::zeroed();
                mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                GetMonitorInfoW(mon, &mut mi);
                let work = Rect::from_win(&mi.rcWork);
                let w = m.scale(1280).min(work.w() - m.scale(40));
                let h = m.scale(820).min(work.h() - m.scale(40));
                let offset = if private { m.scale(32) } else { 0 };
                let x = work.l + (work.w() - w) / 2 + offset;
                let y = work.t + (work.h() - h) / 2 + offset;
                SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            SetWindowPos(hwnd, null_mut(), 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            ShowWindow(hwnd, show);
        }
        self.timeline.mark(Mark::WindowShown);
        self.layout(id);
        if let Some(active) = self.win(id).and_then(|w| w.tabs.active_id()) {
            self.activate_tab(id, active);
        }
        Some(id)
    }

    /* ---------------- layout ---------------- */

    pub(crate) fn show_downloads_button(&self) -> Option<bool> {
        let mut any = false;
        let mut running = false;
        for d in &self.downloads {
            if d.record.engine_id.is_some() {
                any = true;
                running |= !d.record.state.is_final();
            }
        }
        any.then_some(running)
    }

    pub(crate) fn layout(&mut self, wid: u32) {
        let dl = self.show_downloads_button().is_some();
        let Some(win) = self.win_mut(wid) else { return };
        let rc = client_rect(win.hwnd);
        if rc.is_empty() {
            return;
        }
        let res = win.res.clone();
        let m = &res.m;
        let zoomed = win.active_tab().is_some_and(|t| (t.zoom - 1.0).abs() > 0.001);
        win.toolbar = toolbar::layout(m, rc.w(), res.edit_h, dl, zoomed);
        let notice = win.notice_rect();
        let find = win.findbar_rect();
        win.content = Rect::new(0, notice.b, rc.r, find.t.max(notice.b));

        set_pos(win.address, win.toolbar.edit, win.fullscreen.is_none(), 0);
        let find_edit = Rect::new(
            m.pad + 1 + m.scale(8),
            find.t + (m.findbar_h - res.edit_h) / 2,
            m.pad + m.scale(260) - m.scale(8),
            find.t + (m.findbar_h + res.edit_h) / 2,
        );
        set_pos(win.find_edit, find_edit, win.find.is_some(), 0);

        let (page, gecko) = match win.active_tab() {
            Some(t) if shows_page(t) => (true, false),
            Some(t) => (false, t.engine == EngineState::Live),
            None => (false, false),
        };
        set_pos(win.page, win.content, page, 0);
        if !win.gecko.is_null() {
            set_pos(win.gecko, win.content, gecko, SWP_ASYNCWINDOWPOS);
        }
        self.layout_page(wid);
        self.invalidate(wid);
    }

    /// Positions the EDIT controls that belong to the active built-in page.
    pub(crate) fn layout_page(&mut self, wid: u32) {
        let cue = format!("Search with {} or enter address", self.engines.default_engine().name);
        let engine_count = self.engines.all().len();
        let Some(win) = self.win_mut(wid) else { return };
        if win.start_cue != cue {
            address_bar::set_cue(win.start_edit, &cue);
            win.start_cue = cue;
        }
        let page = win.active_tab().filter(|t| t.is_native()).and_then(|t| t.internal_page());
        let rc = client_rect(win.page);
        let m = &win.res.m;
        let edit_h = win.res.edit_h;
        let start = page == Some(InternalPage::NewTab);
        let history = page == Some(InternalPage::History);
        let settings = page == Some(InternalPage::Settings);
        set_pos(win.start_edit, pages::start_layout(m, rc.w(), rc.h(), win.scroll, edit_h).edit, start, 0);
        set_pos(win.history_edit, pages::history_search_rect(m, rc.w(), win.scroll, edit_h), history, 0);
        let (a, b) = settings::edit_rects(m, rc.w(), win.scroll, edit_h, engine_count);
        set_pos(win.engine_name_edit, a, settings, 0);
        set_pos(win.engine_url_edit, b, settings, 0);
    }

    pub(crate) fn invalidate(&self, wid: u32) {
        if let Some(w) = self.win(wid) {
            // SAFETY: valid windows.
            unsafe {
                InvalidateRect(w.hwnd, null(), 0);
                InvalidateRect(w.page, null(), 0);
            }
        }
    }

    pub(crate) fn invalidate_chrome(&self, wid: u32) {
        if let Some(w) = self.win(wid) {
            // SAFETY: valid window.
            unsafe { InvalidateRect(w.hwnd, null(), 0) };
        }
    }

    pub(crate) fn invalidate_page(&self, wid: u32) {
        if let Some(w) = self.win(wid) {
            // SAFETY: valid window.
            unsafe { InvalidateRect(w.page, null(), 0) };
        }
    }

    pub(crate) fn invalidate_progress(&self, wid: u32) {
        if let Some(w) = self.win(wid) {
            let r = toolbar::progress_rect(&w.res.m, &w.toolbar).to_win();
            // SAFETY: valid window.
            unsafe { InvalidateRect(w.hwnd, &r, 0) };
        }
    }

    /* ---------------- painting ---------------- */

    pub(crate) fn paint_main(&mut self, wid: u32) {
        let engine_name = self.engines.default_engine().name.clone();
        let downloads = self.show_downloads_button();
        let menu_open = self
            .popup
            .as_ref()
            .is_some_and(|p| p.window == wid && p.kind == crate::ui::popup::PopupKind::EngineSelector);
        let Some(i) = self.win_index(wid) else { return };
        let bookmarked = self.windows[i].bookmarked;
        let win = &mut self.windows[i];
        let res = win.res.clone();
        let (m, fonts) = (&res.m, &res.fonts);
        // SAFETY: standard WM_PAINT handling.
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(win.hwnd, &mut ps);
            let rc = client_rect(win.hwnd);
            let dc = win.back.prepare(hdc, rc.w(), rc.h());
            win.hits.clear();
            let maximized = IsZoomed(win.hwnd) != 0;
            if win.fullscreen.is_none() {
                let view = StripView {
                    tabs: &win.tabs,
                    icons: &win.icons,
                    private: win.private,
                    maximized,
                    active_window: win.active,
                };
                tab_bar::paint(dc, m, fonts, rc.w(), &view, &win.ptr, &mut win.hits);
                let tab = win.tabs.active();
                let tv = ToolbarView {
                    can_back: tab.is_some_and(|t| t.can_back && !shows_page(t)),
                    can_forward: tab.is_some_and(|t| t.can_forward && !shows_page(t)),
                    loading: tab.is_some_and(|t| t.loading && !shows_page(t)),
                    progress: tab.map_or(0.0, |t| t.progress),
                    security: tab.map_or(Default::default(), |t| t.security),
                    native: tab.is_none_or(shows_page),
                    bookmarked,
                    engine_name: &engine_name,
                    engine_menu_open: menu_open,
                    address_focused: win.address_focused,
                    zoom: tab.map_or(1.0, |t| t.zoom),
                    downloads,
                    private: win.private,
                };
                toolbar::paint(dc, m, fonts, &win.toolbar, &tv, &win.ptr, &mut win.hits);
            }
            if let Some(n) = &win.notice {
                let r = Rect::new(0, win.chrome_h(), rc.w(), win.chrome_h() + m.notice_h);
                gdi::fill(dc, r, pal().notice);
                gdi::glyph(dc, Rect::xywh(r.l + m.pad, r.t, m.scale(24), r.h()), glyph::WARNING, fonts.icon, pal().warning);
                let close = Rect::xywh(r.r - m.scale(36), r.t + (r.h() - m.scale(26)) / 2, m.scale(26), m.scale(26));
                let mut text_r = Rect::new(r.l + m.pad + m.scale(32), r.t, close.l - m.pad, r.b);
                if let Some((label, action)) = &n.action {
                    let w = gdi::text_width(dc, label, fonts.ui) + m.scale(24);
                    let br = Rect::xywh(close.l - m.pad - w, r.t + (r.h() - m.scale(24)) / 2, w, m.scale(24));
                    let bg = if win.ptr.is_hover(action) { pal().button_hover } else { pal().button };
                    gdi::fill(dc, br, bg);
                    gdi::text(dc, br, label, fonts.ui, pal().text, Align::Center);
                    win.hits.add(br, action.clone());
                    text_r.r = br.l - m.pad;
                }
                gdi::text(dc, text_r, &n.text, fonts.ui, pal().text, Align::Left);
                if let Some(bg) = win.ptr.button_bg(&Action::NoticeClose) {
                    gdi::fill(dc, close, bg);
                }
                gdi::glyph(dc, close, glyph::CANCEL, fonts.icon_small, pal().text_dim);
                win.hits.add(close, Action::NoticeClose);
            }
            // Behind the page/Gecko children (visible while neither covers it).
            gdi::fill(dc, win.content, pal().page);
            if let Some(f) = &win.find {
                let r = win.findbar_rect();
                gdi::fill(dc, r, pal().toolbar);
                gdi::fill(dc, Rect::new(r.l, r.t, r.r, r.t + 1), pal().divider);
                let field = Rect::new(m.pad, r.t + (m.findbar_h - m.field_h) / 2, m.pad + m.scale(260), r.t + (m.findbar_h + m.field_h) / 2);
                gdi::fill(dc, field, pal().field);
                gdi::frame(dc, field, pal().field_border);
                let b = m.button;
                let by = r.t + (m.findbar_h - b) / 2;
                let prev = Rect::xywh(field.r + m.scale(6), by, b, b);
                let next = Rect::xywh(prev.r + m.scale(2), by, b, b);
                for (br, g, a) in [(prev, glyph::UP, Action::FindPrev), (next, glyph::CHEVRON_DOWN, Action::FindNext)] {
                    if let Some(bg) = win.ptr.button_bg(&a) {
                        gdi::fill(dc, br, bg);
                    }
                    gdi::glyph(dc, br, g, fonts.icon_small, pal().text);
                    win.hits.add(br, a);
                }
                let close = Rect::xywh(r.r - m.scale(6) - b, by, b, b);
                if let Some(bg) = win.ptr.button_bg(&Action::FindClose) {
                    gdi::fill(dc, close, bg);
                }
                gdi::glyph(dc, close, glyph::CANCEL, fonts.icon_small, pal().text);
                win.hits.add(close, Action::FindClose);
                gdi::text(dc, Rect::new(next.r + m.scale(12), r.t, close.l - m.pad, r.b), &f.status, fonts.small, pal().text_dim, Align::Left);
            }
            win.back.present(hdc, Rect::from_win(&ps.rcPaint));
            EndPaint(win.hwnd, &ps);
        }
        if !self.windows[i].painted {
            self.windows[i].painted = true;
            self.timeline.mark(Mark::FirstPaint);
        }
    }

    pub(crate) fn about_lines(&self) -> Vec<String> {
        let engine = match &self.link {
            super::Link::Starting => "starting".to_owned(),
            super::Link::Connected => format!("running (process {})", self.engine_pid),
            super::Link::Failed(r) => format!("stopped: {r}"),
        };
        vec![
            format!("Melon {}", env!("CARGO_PKG_VERSION")),
            format!(
                "Gecko {}",
                if self.gecko_version.is_empty() { "(not connected)" } else { self.gecko_version.as_str() }
            ),
            format!("Engine: {engine}"),
            format!("Data folder: {}", self.paths.data_dir.display()),
            format!("Gecko runtime: {}", self.paths.gecko_dir.display()),
        ]
    }

    pub(crate) fn paint_page(&mut self, wid: u32) {
        let about = self.about_lines();
        // Data of Melon's information pages, gathered only for the page shown.
        let shown = self.win(wid).and_then(|w| w.active_tab()).filter(|t| t.is_native()).and_then(|t| t.internal_page());
        let sections = match shown {
            Some(InternalPage::About) => self.about_sections(),
            Some(InternalPage::Diagnostics) => self.diagnostics_sections(),
            _ => Vec::new(),
        };
        let flag_rows = if shown == Some(InternalPage::Flags) { self.flag_rows() } else { Vec::new() };
        let (proc_rows, proc_note) =
            if shown == Some(InternalPage::Processes) { self.proc_rows() } else { (Vec::new(), String::new()) };
        let engine_summary = self.engine_summary();
        let connected = matches!(self.link, super::Link::Connected);
        let system_dark = if shown == Some(InternalPage::Settings) { crate::platform::windows::system_prefers_dark() } else { None };
        let Some(i) = self.win_index(wid) else { return };
        let restore = if self.settings.offer_restore && !self.windows[i].private {
            self.previous_session.as_ref().map(|s| s.tabs.len())
        } else {
            None
        };
        let win = &mut self.windows[i];
        let res = win.res.clone();
        // SAFETY: standard WM_PAINT handling.
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(win.page, &mut ps);
            let rc = client_rect(win.page);
            let dc = win.page_back.prepare(hdc, rc.w(), rc.h());
            win.page_hits.clear();
            gdi::fill(dc, rc, pal().page);
            let mut ctx = PageCtx {
                dc,
                m: &res.m,
                fonts: &res.fonts,
                width: rc.w(),
                height: rc.h(),
                scroll: win.scroll,
                ptr: &win.page_ptr,
                hits: &mut win.page_hits,
            };
            let height = match win.tabs.active() {
                Some(t) if t.engine == EngineState::Crashed => {
                    let url = t.url.clone();
                    pages::paint_crashed(&mut ctx, &url)
                }
                Some(t) => match t.internal_page() {
                    page @ (Some(InternalPage::NewTab) | None) => {
                        let n = win.bookmarks.len().min(8);
                        // The search field exists only on the real new tab page.
                        let search = (page.is_some() && t.is_native()).then(|| GetFocus() == win.start_edit);
                        pages::paint_new_tab(
                            &mut ctx,
                            &NewTabView {
                                restore,
                                bookmarks: &win.bookmarks[..n],
                                private: win.private,
                                logo: res.logo.as_ref(),
                                search,
                                edit_h: res.edit_h,
                            },
                        )
                    }
                    Some(InternalPage::History) => {
                        let q = address_bar::text(win.history_edit);
                        pages::paint_history(&mut ctx, &win.history, &q, win.history_truncated, self.settings.remember_history)
                    }
                    Some(InternalPage::Bookmarks) => pages::paint_bookmarks(&mut ctx, &win.bookmarks),
                    Some(InternalPage::Downloads) => pages::paint_downloads(&mut ctx, &self.downloads),
                    Some(InternalPage::About) => internal::paint_about(
                        &mut ctx,
                        &internal::AboutView {
                            logo: res.logo.as_ref(),
                            version: env!("CARGO_PKG_VERSION"),
                            engine: &engine_summary,
                            sections: &sections,
                        },
                    ),
                    Some(InternalPage::Diagnostics) => internal::paint_diagnostics(&mut ctx, &sections, &self.diag_status),
                    Some(InternalPage::Flags) => internal::paint_flags(&mut ctx, &flag_rows, connected),
                    Some(InternalPage::Processes) => internal::paint_processes(&mut ctx, &proc_rows, &proc_note),
                    Some(InternalPage::Settings) => settings::paint(
                        &mut ctx,
                        &SettingsView {
                            theme: self.settings.theme,
                            accent: &self.settings.accent,
                            auto_light: self.settings.auto_light,
                            auto_dark: self.settings.auto_dark,
                            system_dark,
                            dark_now: pal().dark,
                            engines: &self.engines,
                            remember_history: self.settings.remember_history,
                            offer_restore: self.settings.offer_restore,
                            add_error: &self.add_engine_error,
                            status: &self.settings_status,
                            about: &about,
                        },
                    ),
                },
                None => 0,
            };
            win.page_height = height;
            win.page_back.present(hdc, Rect::from_win(&ps.rcPaint));
            EndPaint(win.page, &ps);
        }
    }

    /// Reloads the data a built-in page shows.
    pub(crate) fn load_page_data(&mut self, wid: u32) {
        let Some(i) = self.win_index(wid) else { return };
        let page = self.windows[i].active_tab().filter(|t| t.is_native()).and_then(|t| t.internal_page());
        match page {
            Some(InternalPage::NewTab) | Some(InternalPage::Bookmarks) => {
                self.windows[i].bookmarks = bookmarks::list(&self.db, "").unwrap_or_default();
            }
            Some(InternalPage::History) => {
                let q = address_bar::text(self.windows[i].history_edit);
                let list = history::list(&self.db, &q, 500, 0).unwrap_or_default();
                self.windows[i].history_truncated = list.len() >= 500;
                self.windows[i].history = list;
            }
            Some(p @ (InternalPage::Flags | InternalPage::Processes)) => self.request_page_data(p),
            Some(InternalPage::Diagnostics) => self.diag_status.clear(),
            _ => {}
        }
        self.invalidate_page(wid);
    }

    /* ---------------- the Gecko window ---------------- */

    /// Turns the engine's top-level window into a child of `wid`.
    pub(crate) fn attach_gecko(&mut self, wid: u32, hwnd: usize) {
        let Some(win) = self.win_mut(wid) else { return };
        let g = hwnd as HWND;
        // SAFETY: the handle comes from the authenticated engine; IsWindow
        // guards against a stale value. Style changes precede SetParent as
        // the SetParent documentation requires.
        unsafe {
            if IsWindow(g) == 0 {
                return;
            }
            let mut style = GetWindowLongPtrW(g, GWL_STYLE) as u32;
            style &= !(WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_BORDER | WS_DLGFRAME);
            style |= WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS;
            SetWindowLongPtrW(g, GWL_STYLE, style as isize);
            let mut ex = GetWindowLongPtrW(g, GWL_EXSTYLE) as u32;
            ex &= !(WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_DLGMODALFRAME | WS_EX_TOPMOST | WS_EX_NOPARENTNOTIFY);
            SetWindowLongPtrW(g, GWL_EXSTYLE, ex as isize);
            SetParent(g, win.hwnd);
            SetWindowPos(g, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_HIDEWINDOW);
        }
        let main = win.hwnd;
        win.gecko = g;
        win.gecko_active = false;
        self.reclaim_activation(main);
        self.layout(wid);
        let wants_content = self
            .win(wid)
            .and_then(|w| w.active_tab())
            .is_some_and(|t| t.focus == Focus::Content && !shows_page(t));
        // SAFETY: plain focus query.
        let foreground = self.win(wid).is_some_and(|w| unsafe { GetForegroundWindow() } == w.hwnd);
        if wants_content && foreground {
            self.focus_content(wid);
        }
    }

    /// Hands the engine window back to the desktop (hidden) before the
    /// Melon window that holds it is destroyed.
    pub(crate) fn detach_gecko(&mut self, wid: u32) -> Option<usize> {
        let win = self.win_mut(wid)?;
        if win.gecko.is_null() {
            return None;
        }
        let g = win.gecko;
        win.gecko = null_mut();
        win.gecko_active = false;
        // SAFETY: valid (or already dead, then these fail harmlessly) window.
        unsafe {
            ShowWindow(g, SW_HIDE);
            let style = (GetWindowLongPtrW(g, GWL_STYLE) as u32 & !WS_CHILD) | WS_POPUP;
            SetParent(g, null_mut());
            SetWindowLongPtrW(g, GWL_STYLE, style as isize);
            SetWindowPos(g, null_mut(), -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        Some(g as usize)
    }

    fn activate_gecko(&mut self, wid: u32) {
        if let Some(win) = self.win_mut(wid) {
            if !win.gecko.is_null() && !win.gecko_active {
                win.gecko_active = true;
                send_activate(win.gecko, WA_ACTIVE as usize);
            }
        }
    }

    pub(crate) fn deactivate_gecko(&mut self, wid: u32) {
        if let Some(win) = self.win_mut(wid) {
            if !win.gecko.is_null() && win.gecko_active {
                win.gecko_active = false;
                // HIWORD != 0 ("minimized") makes Gecko deactivate at once.
                send_activate(win.gecko, (WA_INACTIVE as usize) | (1 << 16));
            }
        }
    }

    /* ---------------- focus ---------------- */

    /// Gecko activates a window it opens, at times after Melon has made it
    /// a child: activation then sits on a (possibly hidden) child of ours and
    /// keys go to the engine window. Hand it back to the Melon window. The
    /// threads share input state once the engine window is our child, so
    /// SetActiveWindow is allowed.
    pub(crate) fn reclaim_activation(&self, hwnd: HWND) {
        // SAFETY: plain window calls on our own window and its child.
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_null() && fg != hwnd && GetAncestor(fg, GA_ROOT) == hwnd {
                let a = windows_sys::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow(hwnd);
                let b = SetForegroundWindow(hwnd);
                super::trace!("reclaim activation from {fg:?}: active={a:?} fg={b} now={:?}", GetForegroundWindow());
            }
        }
    }

    /// True while `wid` is the foreground window. Focus is only moved inside
    /// the foreground window: SetFocus into a background window would
    /// activate it and steal activation from the window the user is in. A
    /// background window just records where focus goes; WM_ACTIVATE puts it
    /// there later.
    pub(crate) fn is_foreground(&self, wid: u32) -> bool {
        // SAFETY: plain window query.
        self.win(wid).is_some_and(|w| unsafe { GetForegroundWindow() } == w.hwnd)
    }

    pub(crate) fn focus_address(&mut self, wid: u32, select_all: bool) {
        self.deactivate_gecko(wid);
        let foreground = self.is_foreground(wid);
        let Some(win) = self.win_mut(wid) else { return };
        if let Some(t) = win.tabs.active_mut() {
            t.focus = Focus::Address;
        }
        if !foreground {
            return;
        }
        // SAFETY: valid window.
        unsafe { SetFocus(win.address) };
        if select_all {
            address_bar::select_all(win.address);
        }
    }

    pub(crate) fn focus_content(&mut self, wid: u32) {
        let foreground = self.is_foreground(wid);
        let Some(win) = self.win_mut(wid) else { return };
        let Some(tab) = win.tabs.active_mut() else { return };
        tab.focus = Focus::Content;
        let id = tab.id;
        let page = shows_page(tab);
        let live = tab.engine == EngineState::Live;
        // On the new tab page, content focus means its search field.
        let start = tab.is_native() && tab.internal_page() == Some(InternalPage::NewTab);
        if !foreground {
            if page {
                self.deactivate_gecko(wid);
            }
            return;
        }
        if page {
            let p = if start { win.start_edit } else { win.page };
            self.deactivate_gecko(wid);
            // SAFETY: valid window.
            unsafe { SetFocus(p) };
        } else if live && !win.gecko.is_null() {
            let g = win.gecko;
            self.activate_gecko(wid);
            // SAFETY: Gecko's window is a child of ours, so the threads share
            // input state and SetFocus is allowed.
            unsafe { SetFocus(g) };
            self.send(Command::Focus { id });
        }
    }

    /// Gives focus back to where the active tab had it (on the new tab page,
    /// Content means its search field).
    pub(crate) fn restore_focus(&mut self, wid: u32) {
        let Some(tab) = self.win(wid).and_then(|w| w.active_tab()) else { return };
        if tab.focus == Focus::Address {
            self.focus_address(wid, false);
        } else {
            self.focus_content(wid);
        }
    }

    pub(crate) fn focus_start_search(&mut self, wid: u32) {
        let foreground = self.is_foreground(wid);
        let Some(win) = self.win_mut(wid) else { return };
        let Some(tab) = win.tabs.active_mut() else { return };
        if !(tab.is_native() && tab.internal_page() == Some(InternalPage::NewTab)) {
            return;
        }
        tab.focus = Focus::Content;
        let edit = win.start_edit;
        self.deactivate_gecko(wid);
        if foreground {
            // SAFETY: our own edit control.
            unsafe { SetFocus(edit) };
        }
    }

    /// A click landed in the Gecko window (WM_PARENTNOTIFY): activate Gecko
    /// before it processes the click so the click can focus content.
    pub(crate) fn gecko_clicked(&mut self, wid: u32) {
        let Some(win) = self.win_mut(wid) else { return };
        if win.gecko.is_null() {
            return;
        }
        let g = win.gecko;
        if let Some(t) = win.tabs.active_mut() {
            t.focus = Focus::Content;
        }
        self.activate_gecko(wid);
        // SAFETY: see focus_content.
        unsafe {
            if GetFocus() != g {
                SetFocus(g);
            }
        }
        self.sync_address_focus(wid);
    }

    /// Re-reads whether the address field has focus and repaints its frame.
    pub(crate) fn sync_address_focus(&mut self, wid: u32) {
        let Some(win) = self.win_mut(wid) else { return };
        // SAFETY: plain focus query.
        let focused = unsafe { GetFocus() } == win.address;
        if focused != win.address_focused {
            win.address_focused = focused;
            self.invalidate_chrome(wid);
        }
    }

    /* ---------------- address bar and title ---------------- */

    pub(crate) fn refresh_address(&mut self, wid: u32) {
        let Some(win) = self.win(wid) else { return };
        let Some(t) = win.active_tab() else { return };
        let text = match &t.typed {
            Some(typed) => typed.clone(),
            None => {
                let url = t.pending_url.as_ref().map_or(t.url.as_str(), |(u, _)| u.as_str());
                display_url(url).to_owned()
            }
        };
        address_bar::set_text(win.address, &text);
    }

    pub(crate) fn refresh_title(&mut self, wid: u32) {
        let Some(win) = self.win(wid) else { return };
        let base = if win.private { "Melon Private" } else { "Melon" };
        let title = match win.active_tab() {
            Some(t) if !t.display_title().is_empty() => format!("{} - {base}", t.display_title()),
            _ => base.to_owned(),
        };
        let w = wide(&title);
        // SAFETY: valid window and string.
        unsafe { SetWindowTextW(win.hwnd, w.as_ptr()) };
    }

    pub(crate) fn refresh_bookmark_state(&mut self, wid: u32) {
        let Some(i) = self.win_index(wid) else { return };
        let url = self.windows[i].active_tab().map(|t| t.url.clone()).unwrap_or_default();
        let b = !url.is_empty() && bookmarks::is_bookmarked(&self.db, &url).unwrap_or(false);
        if self.windows[i].bookmarked != b {
            self.windows[i].bookmarked = b;
            self.invalidate_chrome(wid);
        }
    }

    pub(crate) fn set_notice(&mut self, wid: u32, text: String, action: Option<(String, Action)>) {
        if let Some(w) = self.win_mut(wid) {
            w.notice = Some(Notice { text, action });
        }
        self.layout(wid);
    }

    pub(crate) fn clear_notice(&mut self, wid: u32) {
        let had = self.win_mut(wid).is_some_and(|w| w.notice.take().is_some());
        if had {
            self.layout(wid);
        }
    }

    /// Converts favicon pixels into a cached bitmap for the window's DPI.
    pub(crate) fn update_icon(&mut self, wid: u32, id: TabId) {
        let Some(win) = self.win_mut(wid) else { return };
        let size = win.res.m.icon;
        let img = win
            .tabs
            .get(id)
            .and_then(|t| t.favicon.as_ref())
            .and_then(|px| {
                let src = ((px.len() / 4) as f64).sqrt() as usize;
                Image::from_rgba(px, src, size)
            });
        match img {
            Some(img) => {
                win.icons.insert(id, img);
            }
            None => {
                win.icons.remove(&id);
            }
        }
    }

    /// Re-creates fonts and icons after a DPI change.
    pub(crate) fn apply_dpi(&mut self, wid: u32, dpi: u32) {
        let res = self.res_for(dpi);
        let ids: Vec<TabId> = match self.win_mut(wid) {
            Some(win) => {
                win.res = res.clone();
                for e in [win.address, win.find_edit, win.history_edit, win.engine_name_edit, win.engine_url_edit, win.start_edit] {
                    address_bar::set_font(e, res.fonts.ui);
                }
                win.back.release();
                win.page_back.release();
                win.tabs.iter().map(|t| t.id).collect()
            }
            None => return,
        };
        for id in ids {
            self.update_icon(wid, id);
        }
        self.layout(wid);
    }

    /// Screen rect of a toolbar element, for anchoring popups.
    pub(crate) fn screen_rect(&self, wid: u32, r: Rect) -> Rect {
        match self.win(wid) {
            Some(w) => super::client_to_screen(w.hwnd, r),
            None => r,
        }
    }

    pub(crate) fn hwnd_of(&self, wid: u32) -> HWND {
        self.win(wid).map_or(null_mut(), |w| w.hwnd)
    }
}
