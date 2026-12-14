//! Engine events: keeping tabs, history and downloads in step with Gecko.

use crate::browser::downloads::{self, DownloadState};
use crate::browser::engine::{Command, ContextInfo, Event};
use crate::browser::history;
use crate::browser::tabs::{EngineState, Placement, Security, TabId};
use crate::performance::Mark;
use crate::search::InternalPage;
use crate::ui::Action;
use crate::ui::pages::DownloadItem;

use super::{App, Link};

impl App {
    pub(crate) fn on_event(&mut self, ev: Event) {
        if super::trace_enabled() && !matches!(ev, Event::Progress { .. } | Event::Favicon { .. }) {
            // The hello carries the IPC token: never write it anywhere.
            let s = match &ev {
                Event::Hello { gecko, pid, hwnd, .. } => format!("Hello {{ gecko: {gecko}, pid: {pid}, hwnd: {hwnd:?} }}"),
                other => format!("{other:?}"),
            };
            let end = s.char_indices().nth(200).map_or(s.len(), |(i, _)| i);
            super::trace!("event {}", &s[..end]);
        }
        let bench_step = self.bench_event(&ev);
        self.handle_event(ev);
        if bench_step {
            self.bench_step();
        }
    }

    fn handle_event(&mut self, ev: Event) {
        match ev {
            Event::Hello { gecko, hwnd, pid, .. } => {
                self.link = Link::Connected;
                self.gecko_version = gecko;
                self.gecko_pid = pid;
                self.timeline.mark(Mark::EngineConnected);
                self.send_engine_prefs();
                match self.main_window() {
                    Some(wid) => self.attach_gecko(wid, hwnd),
                    None => self.main_gecko_hwnd = Some(hwnd),
                }
                let ids: Vec<(u32, bool, bool)> =
                    self.windows.iter().map(|w| (w.id, w.private, w.engine_window_requested)).collect();
                for (wid, private, requested) in ids {
                    if private && !requested {
                        self.send(Command::OpenWindow { window: wid, private: true });
                        if let Some(w) = self.win_mut(wid) {
                            w.engine_window_requested = true;
                        }
                    }
                    self.sync_engine(wid);
                }
            }
            Event::WindowReady { window, hwnd, .. } => {
                if self.win(window).is_some() {
                    self.attach_gecko(window, hwnd);
                    self.sync_engine(window);
                }
            }
            Event::Location { id, url, back, forward, error, same_document } => {
                let Some(wid) = self.win_of_tab(id) else { return };
                let remember = self.settings.remember_history;
                let Some(win) = self.win_mut(wid) else { return };
                let private = win.private;
                let active = win.tabs.active_id() == Some(id);
                let editing = active && win.address_focused;
                let Some(tab) = win.tabs.get_mut(id) else { return };
                tab.url = url.clone();
                tab.can_back = back;
                tab.can_forward = forward;
                tab.error_page = error;
                tab.pending_url = None;
                if !same_document {
                    tab.title.clear();
                    tab.favicon = None;
                }
                if !editing {
                    tab.typed = None;
                }
                if !same_document {
                    win.icons.remove(&id);
                }
                // A same-document change (pushState) keeps the page's title,
                // and no title event follows for it.
                let title = if same_document { tab.title.clone() } else { String::new() };
                if !private && remember && !error && history::is_recordable(&url) {
                    let _ = history::record_visit(&self.db, &url, &title);
                }
                if active {
                    self.refresh_address(wid);
                    self.refresh_bookmark_state(wid);
                    self.refresh_title(wid);
                }
                self.invalidate_chrome(wid);
                self.schedule_save();
            }
            Event::State { id, loading, back, forward, url } => {
                let Some(wid) = self.win_of_tab(id) else { return };
                let Some(win) = self.win_mut(wid) else { return };
                let active = win.tabs.active_id() == Some(id);
                let editing = active && win.address_focused;
                let Some(tab) = win.tabs.get_mut(id) else { return };
                tab.loading = loading;
                // A load that turned into a download never commits: show the
                // page that is still there instead of the download's URL.
                let reverted = match url {
                    Some(u) if !loading && u != tab.url && tab.pending_url.is_none() => {
                        tab.url = u;
                        if !editing {
                            tab.typed = None;
                        }
                        true
                    }
                    _ => false,
                };
                if let Some(b) = back {
                    tab.can_back = b;
                }
                if let Some(f) = forward {
                    tab.can_forward = f;
                }
                if loading {
                    tab.progress = 0.0;
                } else {
                    tab.progress = 0.0;
                    if self.timeline.get(Mark::FirstPageLoaded).is_none() {
                        self.timeline.mark(Mark::FirstPageLoaded);
                    }
                }
                if reverted && active {
                    self.refresh_address(wid);
                    self.refresh_bookmark_state(wid);
                    self.refresh_title(wid);
                }
                self.invalidate_chrome(wid);
            }
            Event::Progress { id, value } => {
                let Some(wid) = self.win_of_tab(id) else { return };
                let Some(win) = self.win_mut(wid) else { return };
                let active = win.tabs.active_id() == Some(id);
                if let Some(tab) = win.tabs.get_mut(id) {
                    tab.progress = value;
                }
                if active {
                    self.invalidate_progress(wid);
                }
            }
            Event::Security { id, state } => {
                let Some(wid) = self.win_of_tab(id) else { return };
                let Some(win) = self.win_mut(wid) else { return };
                if let Some(tab) = win.tabs.get_mut(id) {
                    // The engine sends Location before Security, so tab.url
                    // is the page this state belongs to.
                    tab.security = Security::from_engine(&state, &tab.url);
                }
                self.invalidate_chrome(wid);
            }
            Event::Title { id, title } => {
                let Some(wid) = self.win_of_tab(id) else { return };
                let remember = self.settings.remember_history;
                let Some(win) = self.win_mut(wid) else { return };
                let private = win.private;
                let active = win.tabs.active_id() == Some(id);
                let Some(tab) = win.tabs.get_mut(id) else { return };
                tab.title = title.clone();
                let url = tab.url.clone();
                if !private && remember && history::is_recordable(&url) {
                    let _ = history::update_title(&self.db, &url, &title);
                }
                if active {
                    self.refresh_title(wid);
                }
                self.invalidate_chrome(wid);
                self.schedule_save();
            }
            Event::Favicon { id, rgba, .. } => {
                let Some(wid) = self.win_of_tab(id) else { return };
                if let Some(tab) = self.win_mut(wid).and_then(|w| w.tabs.get_mut(id)) {
                    tab.favicon = Some(rgba.into_boxed_slice());
                }
                self.update_icon(wid, id);
                self.invalidate_chrome(wid);
            }
            Event::TabOpened { id, window, opener, url, background } => {
                let Some(win) = self.win_mut(window) else {
                    self.send(Command::Close { id, force: true });
                    return;
                };
                let placement = match opener {
                    Some(o) if win.tabs.get(o).is_some() => Placement::Related(o),
                    _ => Placement::AfterActive,
                };
                if win.tabs.adopt(id, placement, false).is_none() {
                    return;
                }
                if let Some(tab) = win.tabs.get_mut(id) {
                    tab.url = url.filter(|u| u != "about:blank").unwrap_or_default();
                    // A blank URL would otherwise read as the new tab page.
                    if tab.url.is_empty() {
                        tab.url = "about:blank".into();
                    }
                    tab.loading = true;
                }
                if background {
                    self.invalidate_chrome(window);
                } else {
                    self.activate_tab(window, id);
                }
                self.schedule_save();
            }
            Event::CloseRequest { id } => {
                if let Some(wid) = self.win_of_tab(id) {
                    self.close_tab(wid, id, true);
                }
            }
            Event::Closed { id } => {
                if let Some(wid) = self.win_of_tab(id) {
                    self.finish_close(wid, id);
                }
            }
            Event::CloseCanceled { id } => {
                if let Some(wid) = self.win_of_tab(id) {
                    if let Some(w) = self.win_mut(wid) {
                        w.closing.remove(&id);
                    }
                }
            }
            Event::Crashed { id } => {
                let Some(wid) = self.win_of_tab(id) else { return };
                if let Some(tab) = self.win_mut(wid).and_then(|w| w.tabs.get_mut(id)) {
                    tab.engine = EngineState::Crashed;
                    tab.loading = false;
                }
                self.layout(wid);
            }
            Event::NavError { id, url, reason } => {
                let Some(wid) = self.win_of_tab(id) else { return };
                if let Some(tab) = self.win_mut(wid).and_then(|w| w.tabs.get_mut(id)) {
                    tab.loading = false;
                }
                let shown: String = url.chars().take(200).collect();
                let text = match reason.as_str() {
                    "blocked-scheme" => format!("Melon does not open this kind of address: {shown}"),
                    "invalid-uri" => format!("This address is not valid: {shown}"),
                    _ => format!("Could not load {shown}"),
                };
                self.set_notice(wid, text, None);
            }
            Event::Shortcut { name, window } => {
                if self.win(window).is_some() {
                    self.run_shortcut(window, &name);
                }
            }
            Event::ContextMenu { id, info } => {
                if let Some(wid) = self.win_of_tab(id) {
                    self.show_context_menu(wid, id, info);
                }
            }
            Event::Download { did, url, path, state, received, total, private, error } => {
                self.on_download(did, url, path, &state, received, total, private, error);
            }
            Event::DownloadRemoved { did } => {
                if let Some(pos) = self.downloads.iter().position(|d| d.record.engine_id == Some(did)) {
                    let item = self.downloads.remove(pos);
                    if item.record.id > 0 {
                        let _ = downloads::remove(&self.db, item.record.id);
                    }
                    self.downloads_changed();
                }
            }
            Event::FindResult { id, found } => self.set_find_status(id, if found { None } else { Some("Not found".into()) }),
            Event::FindCount { id, current, total } => {
                let s = if total == 0 { "Not found".to_owned() } else { format!("{current} of {total}") };
                self.set_find_status(id, Some(s));
            }
            Event::DataCleared { failed } => {
                self.settings_status = if failed == 0 {
                    format!("{} cleared.", self.clear_label)
                } else {
                    format!("{}: some data could not be cleared.", self.clear_label)
                };
                self.invalidate_pages_showing(InternalPage::Settings);
            }
            // Only benchmarks send pings; bench_event above consumed it.
            Event::Pong { .. } => {}
            Event::Prefs { values } => self.on_prefs(values),
            Event::ProcInfo { processes } => self.on_proc_info(processes),
        }
    }

    fn set_find_status(&mut self, id: TabId, status: Option<String>) {
        let Some(wid) = self.win_of_tab(id) else { return };
        if let Some(f) = self.win_mut(wid).and_then(|w| w.find.as_mut()) {
            if let Some(s) = status {
                f.status = s;
            } else if f.status == "Not found" {
                f.status.clear();
            }
        }
        self.invalidate_chrome(wid);
    }

    #[allow(clippy::too_many_arguments)]
    fn on_download(&mut self, did: u64, url: String, path: String, state: &str, received: i64, total: i64, private: bool, error: String) {
        let state = DownloadState::parse(state).unwrap_or(DownloadState::Downloading);
        let had_button = self.show_downloads_button().is_some();
        if let Some(item) = self.downloads.iter_mut().find(|d| d.record.engine_id == Some(did)) {
            let changed = item.record.state != state || item.record.path != path;
            item.record.state = state;
            item.record.received = received;
            item.record.total = total;
            item.record.path = path;
            item.record.error = error;
            if state.is_final() && item.record.finished.is_none() {
                item.record.finished = Some(crate::storage::now_ms());
            }
            if changed && !item.record.private && item.record.id > 0 {
                let _ = downloads::update(&self.db, &item.record);
            }
        } else {
            let mut record = downloads::new_record(did, &url, &path, private);
            record.state = state;
            record.received = received;
            record.total = total;
            record.error = error;
            if !private {
                if let Ok(id) = downloads::insert(&self.db, &record) {
                    record.id = id;
                }
            }
            let key = self.next_download_key;
            self.next_download_key += 1;
            self.downloads.insert(0, DownloadItem { key, record });
        }
        if !had_button {
            let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
            for wid in ids {
                self.layout(wid);
            }
        }
        self.downloads_changed();
    }

    /// Repaints whatever shows download state.
    pub(crate) fn downloads_changed(&mut self) {
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for wid in ids {
            self.invalidate_chrome(wid);
        }
        self.invalidate_pages_showing(InternalPage::Downloads);
    }

    pub(crate) fn invalidate_pages_showing(&self, page: InternalPage) {
        for w in &self.windows {
            if w.active_tab().filter(|t| t.is_native()).and_then(|t| t.internal_page()) == Some(page) {
                self.invalidate_page(w.id);
            }
        }
    }

    /// The engine is gone: every live tab falls back to a lazy tab that
    /// reloads its URL once a new engine runs.
    pub(crate) fn engine_failed(&mut self, reason: String) {
        // A running engine that went away is a crash or a kill; the socket
        // error says nothing useful. A start that failed keeps its reason.
        let text = if matches!(self.link, Link::Connected) {
            "The Gecko engine stopped unexpectedly.".to_owned()
        } else {
            format!("The Gecko engine could not start: {reason}")
        };
        super::trace!("engine failed: {reason}");
        self.link = Link::Failed(reason);
        if let Some(e) = self.engine.take() {
            e.kill();
        }
        self.main_gecko_hwnd = None;
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for wid in ids {
            if let Some(win) = self.win_mut(wid) {
                win.gecko = std::ptr::null_mut();
                win.gecko_active = false;
                win.engine_window_requested = false;
                win.closing.clear();
                for i in 0..win.tabs.len() {
                    let Some(id) = win.tabs.at(i).map(|t| t.id) else { continue };
                    let Some(t) = win.tabs.get_mut(id) else { continue };
                    if t.engine != EngineState::Lazy {
                        t.engine = EngineState::Lazy;
                        if !t.url.is_empty() && InternalPage::parse(&t.url).is_none() {
                            t.pending_url = Some((t.url.clone(), false));
                        }
                    }
                    t.loading = false;
                    t.progress = 0.0;
                }
            }
            self.set_notice(wid, text.clone(), Some(("Restart engine".into(), Action::RestartEngine)));
        }
    }

    pub(crate) fn restart_engine(&mut self) {
        if self.engine.is_some() {
            return;
        }
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for wid in ids {
            self.clear_notice(wid);
        }
        self.start_engine();
        // Windows and active tabs are re-created when the hello arrives.
    }

    /// Builds the page context menu from what the engine reported.
    pub(crate) fn show_context_menu(&mut self, wid: u32, id: TabId, info: ContextInfo) {
        use crate::browser::engine::EditCommand;
        use crate::ui::popup::{Entry, MenuItem, PopupKind};
        use crate::ui::theme::glyph;

        self.context_tab = Some(id);
        let mut e: Vec<Entry> = Vec::new();
        let sep = |e: &mut Vec<Entry>| {
            if !e.is_empty() && !matches!(e.last(), Some(Entry::Separator)) {
                e.push(Entry::Separator);
            }
        };
        if !info.link.is_empty() {
            e.push(Entry::Item(MenuItem::new("Open link in new tab", Action::GoNewBackgroundTab(info.link.clone()))));
            e.push(Entry::Item(MenuItem::new("Open link in private window", Action::GoPrivate(info.link.clone()))));
            e.push(Entry::Item(MenuItem::new("Copy link", Action::Copy(info.link.clone()))));
        }
        if !info.media.is_empty() {
            sep(&mut e);
            let what = if info.media_kind == "image" { "image" } else { "media" };
            e.push(Entry::Item(MenuItem::new(format!("Open {what} in new tab"), Action::GoNewTab(info.media.clone()))));
            e.push(Entry::Item(MenuItem::new(format!("Copy {what} address"), Action::Copy(info.media.clone()))));
        }
        if info.editable {
            sep(&mut e);
            e.push(Entry::Item(MenuItem::new("Undo", Action::EditCmd(EditCommand::Undo)).detail("Ctrl+Z")));
            e.push(Entry::Item(MenuItem::new("Cut", Action::EditCmd(EditCommand::Cut)).detail("Ctrl+X")));
            e.push(Entry::Item(MenuItem::new("Copy", Action::EditCmd(EditCommand::Copy)).detail("Ctrl+C")));
            e.push(Entry::Item(MenuItem::new("Paste", Action::EditCmd(EditCommand::Paste)).detail("Ctrl+V")));
            e.push(Entry::Item(MenuItem::new("Select all", Action::EditCmd(EditCommand::SelectAll)).detail("Ctrl+A")));
        } else if !info.selection.trim().is_empty() {
            sep(&mut e);
            e.push(Entry::Item(MenuItem::new("Copy", Action::EditCmd(EditCommand::Copy)).detail("Ctrl+C")));
        }
        let sel = info.selection.trim();
        if !sel.is_empty() {
            let short: String = sel.chars().take(32).collect();
            let short = if sel.chars().count() > 32 { format!("{short}…") } else { short };
            let engine = self.engines.default_engine().name.clone();
            e.push(Entry::Item(
                MenuItem::new(format!("Search {engine} for \"{short}\""), Action::SearchFor(sel.to_owned())).icon(glyph::SEARCH),
            ));
        }
        if info.link.is_empty() && info.media.is_empty() && !info.editable && sel.is_empty() {
            let tab = self.win(wid).and_then(|w| w.tabs.get(id));
            let (back, fwd) = tab.map_or((false, false), |t| (t.can_back, t.can_forward));
            e.push(Entry::Item(MenuItem::new("Back", Action::Back).detail("Alt+Left").enabled(back)));
            e.push(Entry::Item(MenuItem::new("Forward", Action::Forward).detail("Alt+Right").enabled(fwd)));
            e.push(Entry::Item(MenuItem::new("Reload", Action::Reload).detail("Ctrl+R")));
            e.push(Entry::Separator);
            e.push(Entry::Item(MenuItem::new("Bookmark page", Action::ToggleBookmark).detail("Ctrl+D")));
            e.push(Entry::Item(MenuItem::new("Select all", Action::EditCmd(EditCommand::SelectAll)).detail("Ctrl+A")));
            e.push(Entry::Item(MenuItem::new("View page source", Action::ViewSource).detail("Ctrl+U")));
        }
        if matches!(e.last(), Some(Entry::Separator)) {
            e.pop();
        }
        let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        // SAFETY: plain cursor query.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt) };
        let anchor = crate::ui::Rect::new(pt.x, pt.y, pt.x, pt.y);
        self.show_popup(wid, PopupKind::Menu, e, anchor, 0, false, None, false);
    }
}
