//! Window messages: pointer and keyboard input, hit testing of the custom
//! frame, edit control notifications and keyboard shortcuts.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, ScreenToClient};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use super::window::{ID_ADDRESS, ID_ENGINE_NAME, ID_ENGINE_URL, ID_FIND, ID_HISTORY_SEARCH, ID_START_SEARCH};
use super::{App, DEFER_FOCUS, DEFER_LAYOUT, DEFER_PAINT, WM_APP_DEFER, WM_APP_EDIT, client_rect, frame_thickness};
use crate::browser::engine::FindAction;
use crate::browser::tabs::Focus;
use crate::ui::popup::PopupKind;
use crate::ui::{Action, address_bar, tab_bar};

// From WinUser.h (windows-sys keeps these in feature modules Melon does not
// otherwise need).
const WM_MOUSELEAVE: u32 = 0x02A3;
const MK_LBUTTON: usize = 0x0001;
const MK_CONTROL: usize = 0x0008;

fn lo(l: LPARAM) -> i32 {
    (l & 0xffff) as i16 as i32
}

fn hi(l: LPARAM) -> i32 {
    ((l >> 16) & 0xffff) as i16 as i32
}

fn key_down(vk: u16) -> bool {
    // SAFETY: GetKeyState has no preconditions.
    unsafe { GetKeyState(vk as i32) < 0 }
}

/// Maps a key press to a named shortcut (the same names the engine sends).
pub(crate) fn shortcut_for(vk: u16, ctrl: bool, shift: bool, alt: bool, in_edit: bool) -> Option<&'static str> {
    const DIGITS: [&str; 8] =
        ["select_tab_1", "select_tab_2", "select_tab_3", "select_tab_4", "select_tab_5", "select_tab_6", "select_tab_7", "select_tab_8"];
    let letter = |c: u8| vk == c as u16;
    Some(match (ctrl, shift, alt) {
        (true, false, false) => match vk {
            _ if letter(b'T') => "new_tab",
            _ if letter(b'W') => "close_tab",
            VK_F4 => "close_tab",
            VK_TAB | VK_NEXT => "next_tab",
            VK_PRIOR => "prev_tab",
            0x31..=0x38 => DIGITS[(vk - 0x31) as usize],
            0x39 => "select_tab_last",
            VK_NUMPAD1..=VK_NUMPAD8 => DIGITS[(vk - VK_NUMPAD1) as usize],
            VK_NUMPAD9 => "select_tab_last",
            _ if letter(b'L') => "focus_address",
            _ if letter(b'K') || letter(b'E') => "focus_search",
            _ if letter(b'R') => "reload",
            VK_F5 => "reload_bypass",
            _ if letter(b'D') => "bookmark",
            _ if letter(b'H') => "history",
            _ if letter(b'J') => "downloads",
            _ if letter(b'N') => "new_window",
            VK_OEM_PLUS | VK_ADD => "zoom_in",
            VK_OEM_MINUS | VK_SUBTRACT => "zoom_out",
            0x30 | VK_NUMPAD0 => "zoom_reset",
            _ if letter(b'F') => "find",
            _ if letter(b'U') => "view_source",
            _ if letter(b'P') => "print",
            _ => return None,
        },
        (true, true, false) => match vk {
            _ if letter(b'T') => "reopen_tab",
            VK_TAB => "prev_tab",
            _ if letter(b'R') => "reload_bypass",
            _ if letter(b'P') => "private_window",
            _ if letter(b'O') => "bookmarks",
            VK_OEM_PLUS => "zoom_in",
            _ => return None,
        },
        (false, false, true) => match vk {
            VK_LEFT => "back",
            VK_RIGHT => "forward",
            _ if letter(b'D') => "focus_address",
            _ if letter(b'F') => "app_menu",
            _ => return None,
        },
        (false, false, false) => match vk {
            VK_F5 => "reload",
            VK_F6 => "focus_address",
            VK_F11 => "fullscreen",
            VK_F3 => "find_next",
            VK_F10 => "app_menu",
            VK_ESCAPE if !in_edit => "stop",
            VK_BROWSER_BACK => "back",
            VK_BROWSER_FORWARD => "forward",
            VK_BROWSER_REFRESH => "reload",
            _ => return None,
        },
        (false, true, false) => match vk {
            VK_F5 => "reload_bypass",
            VK_F3 => "find_prev",
            VK_ESCAPE => "processes",
            _ => return None,
        },
        _ => return None,
    })
}

impl App {
    /// Called from the message loop before dispatch. True swallows the key.
    pub(crate) fn pre_translate(&mut self, msg: &MSG) -> bool {
        let keydown = matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN);
        if let Some(p) = &self.popup {
            if p.kind != PopupKind::Suggestions {
                if !keydown {
                    return matches!(msg.message, WM_CHAR | WM_SYSCHAR);
                }
                let wid = p.window;
                match msg.wParam as u16 {
                    VK_UP => self.popup_move(-1),
                    VK_DOWN | VK_TAB => self.popup_move(1),
                    VK_RETURN | VK_SPACE => {
                        let action = self.popup.as_ref().and_then(|p| p.selected.and_then(|i| p.action_at(i)));
                        self.close_popup();
                        if let Some(a) = action {
                            self.perform(wid, a);
                        }
                    }
                    VK_ESCAPE | VK_MENU | VK_F10 => self.close_popup(),
                    _ => {}
                }
                return true;
            }
        }
        if !keydown {
            return false;
        }
        // SAFETY: plain window queries.
        let root = unsafe { GetAncestor(msg.hwnd, GA_ROOT) };
        let Some(win) = self.windows.iter().find(|w| w.hwnd == root) else { return false };
        let wid = win.id;
        let edits = [win.address, win.find_edit, win.history_edit, win.engine_name_edit, win.engine_url_edit, win.start_edit];
        let in_edit = edits.contains(&msg.hwnd);
        let vk = msg.wParam as u16;
        let Some(name) = shortcut_for(vk, key_down(VK_CONTROL), key_down(VK_SHIFT), key_down(VK_MENU), in_edit) else {
            return false;
        };
        // Ctrl+F4 etc. are fine, but plain F-keys inside the page search
        // fields keep their default meaning except the browser ones above.
        self.run_shortcut(wid, name);
        true
    }

    fn popup_move(&mut self, delta: i32) {
        if let Some(p) = self.popup.as_mut() {
            p.move_selection(delta);
            // SAFETY: our popup window.
            unsafe { InvalidateRect(p.hwnd, std::ptr::null(), 0) };
        }
    }

    /* ---------------- main window ---------------- */

    pub(crate) fn main_message(&mut self, wid: u32, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        self.win(wid)?;
        match msg {
            WM_SETTINGCHANGE => {
                // The Windows app theme changed ("ImmersiveColorSet").
                if lparam != 0 {
                    // SAFETY: for WM_SETTINGCHANGE a non-zero lParam is a
                    // NUL-terminated string from the system.
                    let area = unsafe {
                        let p = lparam as *const u16;
                        let mut n = 0;
                        while n < 64 && *p.add(n) != 0 {
                            n += 1;
                        }
                        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
                    };
                    if area == "ImmersiveColorSet" {
                        self.on_system_theme_change();
                    }
                }
                None
            }
            WM_TIMECHANGE => {
                self.on_system_theme_change();
                None
            }
            WM_PAINT => {
                self.paint_main(wid);
                Some(0)
            }
            WM_SIZE => {
                if wparam as u32 == SIZE_MINIMIZED {
                    if let Some(w) = self.win_mut(wid) {
                        w.back.release();
                        w.page_back.release();
                    }
                } else {
                    self.layout(wid);
                }
                if self.popup.as_ref().is_some_and(|p| p.window == wid) {
                    self.close_popup();
                }
                self.schedule_save();
                Some(0)
            }
            WM_MOVE | WM_EXITSIZEMOVE => {
                if self.popup.as_ref().is_some_and(|p| p.window == wid) {
                    self.close_popup();
                }
                self.schedule_save();
                None
            }
            WM_DPICHANGED => {
                // SAFETY: lparam is the suggested RECT for the new DPI.
                unsafe {
                    let r = &*(lparam as *const windows_sys::Win32::Foundation::RECT);
                    SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                self.apply_dpi(wid, (wparam & 0xffff) as u32);
                Some(0)
            }
            WM_NCHITTEST => Some(self.hit_test(wid, hwnd, wparam, lparam)),
            WM_NCMOUSEMOVE => {
                let over_max = wparam as u32 == HTMAXBUTTON;
                let win = self.win_mut(wid)?;
                if over_max && !win.tracking_nc {
                    win.tracking_nc = true;
                    track(hwnd, TME_LEAVE | TME_NONCLIENT);
                }
                let hover = over_max.then_some(Action::Maximize);
                if win.ptr.hover != hover {
                    win.ptr.hover = hover;
                    self.invalidate_chrome(wid);
                }
                None
            }
            WM_NCMOUSELEAVE => {
                let win = self.win_mut(wid)?;
                win.tracking_nc = false;
                if win.ptr.hover == Some(Action::Maximize) {
                    win.ptr.hover = None;
                    win.ptr.pressed = None;
                    self.invalidate_chrome(wid);
                }
                None
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wparam as u32 == HTMAXBUTTON => {
                self.win_mut(wid)?.ptr.pressed = Some(Action::Maximize);
                self.invalidate_chrome(wid);
                Some(0)
            }
            WM_NCLBUTTONUP if wparam as u32 == HTMAXBUTTON => {
                let pressed = self.win_mut(wid)?.ptr.pressed.take();
                if pressed == Some(Action::Maximize) {
                    self.perform(wid, Action::Maximize);
                }
                self.invalidate_chrome(wid);
                Some(0)
            }
            WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN => {
                self.close_popup();
                None
            }
            WM_MOUSEMOVE => {
                self.main_mouse_move(wid, hwnd, lo(lparam), hi(lparam), wparam);
                Some(0)
            }
            WM_MOUSELEAVE => {
                let win = self.win_mut(wid)?;
                win.tracking = false;
                if win.ptr.hover.take().is_some() {
                    self.invalidate_chrome(wid);
                }
                Some(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = (lo(lparam), hi(lparam));
                let action = self.win(wid)?.hits.at(x, y).map(|h| h.action.clone());
                let win = self.win_mut(wid)?;
                win.ptr.pressed = action.clone();
                // SAFETY: capture for our own window.
                unsafe { SetCapture(hwnd) };
                if let Some(Action::SelectTab(id)) = &action {
                    win.drag = Some(super::window::Drag { id: *id, x, moving: false });
                }
                self.invalidate_chrome(wid);
                if let Some(a) = action.filter(Action::on_press) {
                    self.perform(wid, a);
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = (lo(lparam), hi(lparam));
                // SAFETY: releasing our capture.
                unsafe { ReleaseCapture() };
                let hit = self.win(wid)?.hits.at(x, y).map(|h| h.action.clone());
                let win = self.win_mut(wid)?;
                let pressed = win.ptr.pressed.take();
                win.drag = None;
                self.invalidate_chrome(wid);
                if let (Some(p), Some(h)) = (pressed, hit) {
                    if p == h && !p.on_press() {
                        self.perform(wid, p);
                    }
                }
                Some(0)
            }
            WM_MBUTTONUP => {
                let hit = self.win(wid)?.hits.at(lo(lparam), hi(lparam)).map(|h| h.action.clone());
                if let Some(Action::SelectTab(id) | Action::CloseTab(id)) = hit {
                    self.close_tab(wid, id, false);
                }
                Some(0)
            }
            WM_RBUTTONUP => {
                let hit = self.win(wid)?.hits.at(lo(lparam), hi(lparam)).map(|h| h.action.clone());
                if let Some(Action::SelectTab(id) | Action::CloseTab(id)) = hit {
                    self.show_tab_menu(wid, id);
                }
                Some(0)
            }
            WM_XBUTTONUP => {
                let button = ((wparam >> 16) & 0xffff) as u16;
                self.perform(wid, if button == XBUTTON1 { Action::Back } else { Action::Forward });
                Some(1)
            }
            WM_CAPTURECHANGED => {
                if let Some(w) = self.win_mut(wid) {
                    w.drag = None;
                }
                None
            }
            WM_PARENTNOTIFY => {
                let event = (wparam & 0xffff) as u32;
                if matches!(event, WM_LBUTTONDOWN | WM_MBUTTONDOWN | WM_RBUTTONDOWN | WM_XBUTTONDOWN) {
                    let pt = POINT { x: lo(lparam), y: hi(lparam) };
                    let win = self.win(wid)?;
                    // Only a click on the visible Gecko window counts; built-in
                    // pages and their fields share the content area.
                    // SAFETY: plain window query on our own window.
                    let child = unsafe { ChildWindowFromPointEx(hwnd, pt, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT) };
                    if !win.gecko.is_null() && child == win.gecko {
                        self.close_popup();
                        self.gecko_clicked(wid);
                    }
                }
                Some(0)
            }
            WM_ACTIVATE => {
                let state = (wparam & 0xffff) as u32;
                let active = state != WA_INACTIVE;
                super::trace!("WM_ACTIVATE window {wid} state {state} other {:?}", lparam as HWND);
                // Activation moving to our own engine child: take it back
                // once this activation change is over.
                // SAFETY: plain window query.
                if !active && lparam != 0 && unsafe { GetAncestor(lparam as HWND, GA_ROOT) } == hwnd {
                    // SAFETY: posting to our own window.
                    unsafe { PostMessageW(hwnd, WM_APP_DEFER, DEFER_FOCUS, 0) };
                    return Some(0);
                }
                if let Some(w) = self.win_mut(wid) {
                    w.active = active;
                }
                if active {
                    self.restore_focus(wid);
                } else {
                    if self.popup.as_ref().is_some_and(|p| p.window == wid && p.kind == PopupKind::Suggestions) {
                        self.close_popup();
                    }
                    self.deactivate_gecko(wid);
                }
                self.invalidate_chrome(wid);
                Some(0)
            }
            WM_SETFOCUS => {
                // The frame itself only holds focus while a menu is open.
                None
            }
            WM_COMMAND => {
                let id = wparam & 0xffff;
                let code = ((wparam >> 16) & 0xffff) as u32;
                if code == EN_CHANGE {
                    self.edit_changed(wid, id);
                }
                Some(0)
            }
            WM_APP_EDIT => {
                self.edit_event(wid, wparam >> 8, wparam & 0xff, lparam);
                Some(0)
            }
            WM_APP_DEFER => {
                match wparam {
                    DEFER_LAYOUT => self.layout(wid),
                    DEFER_PAINT => self.invalidate_chrome(wid),
                    DEFER_FOCUS => {
                        // A WM_ACTIVATE that arrived re-entrantly (or one
                        // that moved activation into our engine child). Act
                        // on the activation state now, not the one it
                        // reported: activation may have moved on since.
                        self.reclaim_activation(hwnd);
                        let active = self.is_foreground(wid);
                        if let Some(w) = self.win_mut(wid) {
                            w.active = active;
                        }
                        if active {
                            self.restore_focus(wid);
                        } else {
                            self.deactivate_gecko(wid);
                        }
                        self.invalidate_chrome(wid);
                    }
                    _ => {}
                }
                Some(0)
            }
            WM_MOUSEWHEEL => {
                // Wheel over a built-in page while the frame has focus.
                let pt = POINT { x: lo(lparam), y: hi(lparam) };
                let win = self.win(wid)?;
                let page = win.page;
                let mut local = pt;
                // SAFETY: valid window.
                unsafe { ScreenToClient(page, &mut local) };
                if client_rect(page).contains(local.x, local.y) {
                    self.scroll_page(wid, -((wparam >> 16) as i16 as i32));
                }
                Some(0)
            }
            WM_SYSCOMMAND => {
                if (wparam & 0xfff0) as u32 == SC_KEYMENU && (lparam == 0 || lparam == 'f' as isize) {
                    self.show_app_menu(wid);
                    return Some(0);
                }
                None
            }
            WM_QUERYENDSESSION => {
                self.save_now();
                self.db.checkpoint();
                Some(1)
            }
            WM_CLOSE => {
                self.close_window(wid);
                Some(0)
            }
            _ => None,
        }
    }

    fn hit_test(&mut self, wid: u32, hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: default hit testing does not call back into us.
        let def = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, wparam, lparam) };
        if def as u32 != HTCLIENT {
            return def;
        }
        let Some(win) = self.win(wid) else { return def };
        if win.fullscreen.is_some() {
            return HTCLIENT as LRESULT;
        }
        let mut pt = POINT { x: lo(lparam), y: hi(lparam) };
        // SAFETY: valid window.
        unsafe { ScreenToClient(hwnd, &mut pt) };
        let rc = client_rect(hwnd);
        // SAFETY: plain window query.
        let maximized = unsafe { IsZoomed(hwnd) } != 0;
        let dpi = win.res.m.dpi;
        if !maximized {
            let f = frame_thickness(dpi);
            if pt.y < f {
                return if pt.x < f * 2 {
                    HTTOPLEFT
                } else if pt.x >= rc.r - f * 2 {
                    HTTOPRIGHT
                } else {
                    HTTOP
                } as LRESULT;
            }
        }
        if pt.y < win.res.m.strip_h {
            return match win.hits.at(pt.x, pt.y).map(|h| &h.action) {
                Some(Action::Maximize) => HTMAXBUTTON,
                Some(_) => HTCLIENT,
                None => HTCAPTION,
            } as LRESULT;
        }
        HTCLIENT as LRESULT
    }

    fn main_mouse_move(&mut self, wid: u32, hwnd: HWND, x: i32, y: i32, wparam: WPARAM) {
        let Some(win) = self.win_mut(wid) else { return };
        if !win.tracking {
            win.tracking = true;
            track(hwnd, TME_LEAVE);
        }
        // Tab dragging: move the tab into the slot under the pointer.
        let dragging = wparam & MK_LBUTTON != 0;
        if let (true, Some(drag)) = (dragging, win.drag.as_mut()) {
            // SAFETY: plain metric query.
            let threshold = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(4);
            if !drag.moving && (x - drag.x).abs() >= threshold {
                drag.moving = true;
            }
            if drag.moving {
                let id = drag.id;
                let rc = client_rect(hwnd);
                // SAFETY: plain window query.
                let maximized = unsafe { IsZoomed(hwnd) } != 0;
                let lay = tab_bar::layout(&win.res.m, rc.w(), win.tabs.len(), win.tabs.active_index(), win.private, maximized);
                if let (Some(to), Some(from)) = (tab_bar::drop_index(&lay, x), win.tabs.index_of(id)) {
                    if to != from {
                        win.tabs.move_tab(from, to);
                        self.invalidate_chrome(wid);
                        self.schedule_save();
                    }
                }
                return;
            }
        }
        let hover = win.hits.at(x, y).map(|h| h.action.clone());
        if win.ptr.hover != hover {
            win.ptr.hover = hover;
            self.invalidate_chrome(wid);
        }
    }

    /* ---------------- page window ---------------- */

    pub(crate) fn scroll_page(&mut self, wid: u32, wheel: i32) {
        let Some(win) = self.win_mut(wid) else { return };
        let view_h = client_rect(win.page).h();
        let max = (win.page_height - view_h).max(0);
        let step = win.res.m.scale(48);
        let new = (win.scroll + wheel * step * 3 / 120).clamp(0, max);
        if new != win.scroll {
            win.scroll = new;
            self.layout_page(wid);
            self.invalidate_page(wid);
        }
    }

    pub(crate) fn page_message(&mut self, wid: u32, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        self.win(wid)?;
        match msg {
            WM_PAINT => {
                self.paint_page(wid);
                Some(0)
            }
            WM_SIZE => {
                self.layout_page(wid);
                self.invalidate_page(wid);
                None
            }
            WM_MOUSEMOVE => {
                let (x, y) = (lo(lparam), hi(lparam));
                let win = self.win_mut(wid)?;
                if !win.page_tracking {
                    win.page_tracking = true;
                    track(hwnd, TME_LEAVE);
                }
                let hover = win.page_hits.at(x, y).map(|h| h.action.clone());
                if win.page_ptr.hover != hover {
                    win.page_ptr.hover = hover;
                    self.invalidate_page(wid);
                }
                Some(0)
            }
            WM_MOUSELEAVE => {
                let win = self.win_mut(wid)?;
                win.page_tracking = false;
                if win.page_ptr.hover.take().is_some() {
                    self.invalidate_page(wid);
                }
                Some(0)
            }
            WM_SETCURSOR => {
                if self.win(wid)?.page_ptr.hover == Some(Action::FocusStartSearch) && (lparam & 0xffff) as u32 == HTCLIENT {
                    // The search field's frame around its EDIT control.
                    // SAFETY: system cursor.
                    unsafe { SetCursor(LoadCursorW(null_mut(), IDC_IBEAM)) };
                    return Some(1);
                }
                let link = matches!(
                    self.win(wid)?.page_ptr.hover,
                    Some(Action::Go(_) | Action::RestoreSession | Action::SetSearchEngine(_))
                );
                if link && (lparam & 0xffff) as u32 == HTCLIENT {
                    // SAFETY: system cursor.
                    unsafe { SetCursor(LoadCursorW(null_mut(), IDC_HAND)) };
                    return Some(1);
                }
                None
            }
            WM_LBUTTONDOWN => {
                let action = self.win(wid)?.page_hits.at(lo(lparam), hi(lparam)).map(|h| h.action.clone());
                self.deactivate_gecko(wid);
                if let Some(t) = self.win_mut(wid)?.tabs.active_mut() {
                    t.focus = Focus::Content;
                }
                // SAFETY: focus and capture on our own window.
                unsafe {
                    SetFocus(hwnd);
                    SetCapture(hwnd);
                }
                self.win_mut(wid)?.page_ptr.pressed = action;
                self.invalidate_page(wid);
                Some(0)
            }
            WM_LBUTTONUP => {
                // SAFETY: releasing our capture.
                unsafe { ReleaseCapture() };
                let hit = self.win(wid)?.page_hits.at(lo(lparam), hi(lparam)).map(|h| h.action.clone());
                let pressed = self.win_mut(wid)?.page_ptr.pressed.take();
                self.invalidate_page(wid);
                if let (Some(p), Some(h)) = (pressed, hit) {
                    if p == h {
                        let ctrl = wparam & MK_CONTROL != 0;
                        match p {
                            Action::Go(url) if ctrl => self.open_url_in_new_tab(wid, &url, false),
                            other => self.perform(wid, other),
                        }
                    }
                }
                Some(0)
            }
            WM_MBUTTONUP => {
                let hit = self.win(wid)?.page_hits.at(lo(lparam), hi(lparam)).map(|h| h.action.clone());
                if let Some(Action::Go(url)) = hit {
                    self.open_url_in_new_tab(wid, &url, false);
                }
                Some(0)
            }
            WM_MOUSEWHEEL => {
                self.scroll_page(wid, -((wparam >> 16) as i16 as i32));
                Some(0)
            }
            WM_KEYDOWN => {
                let view = client_rect(hwnd).h();
                let line = 40 * 120 / self.win(wid)?.res.m.scale(48).max(1);
                let delta = match wparam as u16 {
                    VK_DOWN => line,
                    VK_UP => -line,
                    VK_NEXT | VK_SPACE => view * 120 / self.win(wid)?.res.m.scale(144).max(1),
                    VK_PRIOR => -(view * 120 / self.win(wid)?.res.m.scale(144).max(1)),
                    VK_HOME => -1_000_000,
                    VK_END => 1_000_000,
                    _ => return None,
                };
                self.scroll_page(wid, delta);
                Some(0)
            }
            WM_COMMAND => {
                let id = wparam & 0xffff;
                if ((wparam >> 16) & 0xffff) as u32 == EN_CHANGE {
                    self.edit_changed(wid, id);
                }
                Some(0)
            }
            WM_APP_EDIT => {
                self.edit_event(wid, wparam >> 8, wparam & 0xff, lparam);
                Some(0)
            }
            WM_APP_DEFER => {
                match wparam {
                    DEFER_LAYOUT => self.layout_page(wid),
                    _ => self.invalidate_page(wid),
                }
                Some(0)
            }
            _ => None,
        }
    }

    /* ---------------- popup window ---------------- */

    pub(crate) fn popup_message(&mut self, hwnd: HWND, msg: u32, _wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if self.popup.as_ref().is_none_or(|p| p.hwnd != hwnd) {
            return None;
        }
        if msg != WM_PAINT && msg != WM_MOUSEMOVE && msg != WM_SETCURSOR && msg != WM_NCHITTEST {
            super::trace!("popup msg {msg:#x} w={_wparam:#x} l={lparam:#x}");
        }
        match msg {
            WM_PAINT => {
                let p = self.popup.as_ref()?;
                let res = self.win(p.window)?.res.clone();
                // SAFETY: standard WM_PAINT with a temporary back buffer.
                unsafe {
                    let mut ps: windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT = std::mem::zeroed();
                    let hdc = windows_sys::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
                    let mut back = crate::ui::gdi::BackBuffer::default();
                    let dc = back.prepare(hdc, p.width, p.height);
                    p.paint(dc, &res.m, &res.fonts);
                    back.present(hdc, crate::ui::Rect::new(0, 0, p.width, p.height));
                    windows_sys::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
                }
                Some(0)
            }
            WM_MOUSEMOVE => {
                let (x, y) = (lo(lparam), hi(lparam));
                let p = self.popup.as_mut()?;
                let item = p.item_at(x, y);
                if item.is_some() && item != p.selected {
                    p.selected = item;
                    // SAFETY: our popup.
                    unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                }
                Some(0)
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                let (x, y) = (lo(lparam), hi(lparam));
                let p = self.popup.as_ref()?;
                if !(0..p.width).contains(&x) || !(0..p.height).contains(&y) {
                    self.close_popup();
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = (lo(lparam), hi(lparam));
                let p = self.popup.as_ref()?;
                let inside = (0..p.width).contains(&x) && (0..p.height).contains(&y);
                if !inside {
                    return Some(0);
                }
                let wid = p.window;
                let action = p.item_at(x, y).and_then(|i| p.action_at(i));
                if let Some(a) = action {
                    self.close_popup();
                    self.perform(wid, a);
                }
                Some(0)
            }
            super::WM_APP_DEFER => {
                // SAFETY: our popup.
                unsafe { InvalidateRect(hwnd, std::ptr::null(), 0) };
                Some(0)
            }
            WM_CAPTURECHANGED => {
                let p = self.popup.as_ref()?;
                if p.kind != PopupKind::Suggestions && lparam as HWND != hwnd {
                    self.close_popup();
                }
                Some(0)
            }
            _ => None,
        }
    }

    /* ---------------- edit controls ---------------- */

    fn edit_changed(&mut self, wid: u32, id: usize) {
        let Some(win) = self.win_mut(wid) else { return };
        match id {
            ID_ADDRESS => {
                // SAFETY: plain focus query; only user edits count.
                if unsafe { GetFocus() } != win.address {
                    return;
                }
                let text = address_bar::text(win.address);
                if let Some(t) = win.tabs.active_mut() {
                    t.typed = Some(text);
                }
                self.update_suggestions(wid);
            }
            ID_FIND => self.find_step(wid, FindAction::Find),
            ID_START_SEARCH => {
                // SAFETY: plain focus query; only user edits count.
                if unsafe { GetFocus() } == win.start_edit {
                    self.update_start_suggestions(wid);
                }
            }
            ID_HISTORY_SEARCH => {
                win.scroll = 0;
                self.load_page_data(wid);
            }
            _ => {}
        }
    }

    fn edit_event(&mut self, wid: u32, id: usize, code: usize, mods: isize) {
        use address_bar::*;
        match (id, code) {
            (ID_ADDRESS, CODE_ENTER) => {
                let selected = self
                    .popup
                    .as_ref()
                    .filter(|p| p.window == wid && p.kind == PopupKind::Suggestions)
                    .and_then(|p| p.selected.and_then(|i| p.action_at(i)));
                let text = self.win(wid).map(|w| address_bar::text(w.address)).unwrap_or_default();
                self.close_popup();
                if let Some(a) = selected {
                    return self.perform(wid, a);
                }
                let text = if mods & MOD_CTRL != 0 && mods & MOD_ALT == 0 {
                    super::actions::complete_dot_com(&text).unwrap_or(text)
                } else {
                    text
                };
                if mods & MOD_ALT != 0 {
                    if let Some(t) = self.win_mut(wid).and_then(|w| w.tabs.active_mut()) {
                        t.typed = None;
                    }
                    self.refresh_address(wid);
                    self.open_url_in_new_tab(wid, &text, true);
                } else {
                    self.navigate_input(wid, &text);
                }
            }
            (ID_ADDRESS, CODE_ESCAPE) => {
                if self.popup_is(wid, PopupKind::Suggestions) {
                    return self.close_popup();
                }
                let typed = self.win(wid).and_then(|w| w.active_tab()).is_some_and(|t| t.typed.is_some());
                if typed {
                    if let Some(t) = self.win_mut(wid).and_then(|w| w.tabs.active_mut()) {
                        t.typed = None;
                    }
                    self.refresh_address(wid);
                    if let Some(w) = self.win(wid) {
                        address_bar::select_all(w.address);
                    }
                } else {
                    let native = self.win(wid).and_then(|w| w.active_tab()).is_none_or(|t| t.is_native());
                    if !native {
                        self.focus_content(wid);
                    }
                }
            }
            (ID_ADDRESS, CODE_UP | CODE_DOWN) => {
                if self.popup_is(wid, PopupKind::Suggestions) {
                    self.popup_move(if code == CODE_UP { -1 } else { 1 });
                } else if code == CODE_DOWN {
                    self.update_suggestions(wid);
                }
            }
            (ID_ADDRESS, CODE_FOCUS) => {
                // Focus came to the address field (click or keyboard): Gecko
                // must stop treating its window as active.
                self.deactivate_gecko(wid);
                let focused = self.win(wid).is_some_and(|w| unsafe { GetFocus() } == w.address);
                if focused {
                    if let Some(t) = self.win_mut(wid).and_then(|w| w.tabs.active_mut()) {
                        t.focus = Focus::Address;
                    }
                }
                self.sync_address_focus(wid);
            }
            (ID_ADDRESS, CODE_BLUR) => {
                if self.popup_is(wid, PopupKind::Suggestions) {
                    self.close_popup();
                }
                if let Some(win) = self.win_mut(wid) {
                    // SAFETY: plain focus queries.
                    let f = unsafe { GetFocus() };
                    if !win.gecko.is_null() && (f == win.gecko || unsafe { IsChild(win.gecko, f) } != 0) {
                        if let Some(t) = win.tabs.active_mut() {
                            t.focus = Focus::Content;
                        }
                    }
                }
                self.sync_address_focus(wid);
            }
            (ID_ADDRESS, CODE_TAB) => self.focus_content(wid),
            (ID_START_SEARCH, CODE_ENTER) => {
                let selected = self
                    .popup
                    .as_ref()
                    .filter(|p| p.window == wid && p.kind == PopupKind::Suggestions)
                    .and_then(|p| p.selected.and_then(|i| p.action_at(i)));
                let Some(edit) = self.win(wid).map(|w| w.start_edit) else { return };
                let text = address_bar::text(edit);
                self.close_popup();
                address_bar::set_text(edit, "");
                if let Some(a) = selected {
                    return self.perform(wid, a);
                }
                let text = if mods & MOD_CTRL != 0 && mods & MOD_ALT == 0 {
                    super::actions::complete_dot_com(&text).unwrap_or(text)
                } else {
                    text
                };
                if mods & MOD_ALT != 0 {
                    self.open_url_in_new_tab(wid, &text, true);
                } else {
                    self.navigate_input(wid, &text);
                }
            }
            (ID_START_SEARCH, CODE_ESCAPE) => {
                if self.popup_is(wid, PopupKind::Suggestions) {
                    return self.close_popup();
                }
                if let Some(w) = self.win(wid) {
                    address_bar::set_text(w.start_edit, "");
                }
            }
            (ID_START_SEARCH, CODE_UP | CODE_DOWN) => {
                if self.popup_is(wid, PopupKind::Suggestions) {
                    self.popup_move(if code == CODE_UP { -1 } else { 1 });
                } else if code == CODE_DOWN {
                    self.update_start_suggestions(wid);
                }
            }
            (ID_START_SEARCH, CODE_FOCUS) => {
                self.deactivate_gecko(wid);
                if let Some(t) = self.win_mut(wid).and_then(|w| w.tabs.active_mut()) {
                    t.focus = Focus::Content;
                }
                self.invalidate_page(wid);
            }
            (ID_START_SEARCH, CODE_BLUR) => {
                if self.popup_is(wid, PopupKind::Suggestions) {
                    self.close_popup();
                }
                self.invalidate_page(wid);
            }
            (ID_FIND, CODE_ENTER) => {
                self.find_step(wid, if mods & MOD_SHIFT != 0 { FindAction::Prev } else { FindAction::Next })
            }
            (ID_FIND, CODE_ESCAPE) => self.close_find(wid),
            (ID_FIND, CODE_FOCUS) => self.deactivate_gecko(wid),
            (ID_HISTORY_SEARCH, CODE_ESCAPE) => {
                if let Some(w) = self.win(wid) {
                    address_bar::set_text(w.history_edit, "");
                }
                self.load_page_data(wid);
            }
            (ID_ENGINE_NAME | ID_ENGINE_URL, CODE_ENTER) => self.perform(wid, Action::AddEngine),
            (ID_HISTORY_SEARCH | ID_ENGINE_NAME | ID_ENGINE_URL, CODE_FOCUS) => {
                if let Some(t) = self.win_mut(wid).and_then(|w| w.tabs.active_mut()) {
                    t.focus = Focus::Content;
                }
            }
            _ => {}
        }
    }
}

fn track(hwnd: HWND, flags: TRACKMOUSEEVENT_FLAGS) {
    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: flags, hwndTrack: hwnd, dwHoverTime: 0 };
    // SAFETY: correctly sized struct for our own window.
    unsafe { TrackMouseEvent(&mut t) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_shortcuts() {
        assert_eq!(shortcut_for(b'T' as u16, true, false, false, false), Some("new_tab"));
        assert_eq!(shortcut_for(b'W' as u16, true, false, false, true), Some("close_tab"));
        assert_eq!(shortcut_for(VK_TAB, true, false, false, false), Some("next_tab"));
        assert_eq!(shortcut_for(VK_TAB, true, true, false, false), Some("prev_tab"));
        for n in 1..=8u16 {
            assert_eq!(shortcut_for(0x30 + n, true, false, false, false), Some(format!("select_tab_{n}").leak() as &str));
        }
        assert_eq!(shortcut_for(b'9' as u16, true, false, false, false), Some("select_tab_last"));
        assert_eq!(shortcut_for(b'L' as u16, true, false, false, false), Some("focus_address"));
        // Editing keys inside text fields are not taken over.
        assert_eq!(shortcut_for(b'A' as u16, true, false, false, true), None);
        assert_eq!(shortcut_for(b'C' as u16, true, false, false, true), None);
        assert_eq!(shortcut_for(VK_ESCAPE, false, false, false, true), None);
        assert_eq!(shortcut_for(VK_ESCAPE, false, false, false, false), Some("stop"));
    }
}
