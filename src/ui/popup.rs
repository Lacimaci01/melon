//! Dark popup lists: the main menu, the search engine selector, context
//! menus and address bar suggestions. Data, geometry and painting live here;
//! the window procedure is in app.rs.

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, HDC, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};

use super::Action;
use super::gdi::{self, Align, Fonts, Rect};
use super::theme::{Metrics, color, glyph};

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub label: String,
    /// Right-aligned secondary text (shortcut, URL).
    pub detail: String,
    pub icon: Option<char>,
    /// None renders the item disabled.
    pub action: Option<Action>,
    pub checked: bool,
}

impl MenuItem {
    pub fn new(label: impl Into<String>, action: Action) -> Self {
        Self { label: label.into(), detail: String::new(), icon: None, action: Some(action), checked: false }
    }

    pub fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = d.into();
        self
    }

    pub fn icon(mut self, g: char) -> Self {
        self.icon = Some(g);
        self
    }

    pub fn checked(mut self, c: bool) -> Self {
        self.checked = c;
        self
    }

    pub fn enabled(mut self, e: bool) -> Self {
        if !e {
            self.action = None;
        }
        self
    }
}

#[derive(Clone, Debug)]
pub enum Entry {
    Item(MenuItem),
    Separator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupKind {
    /// Takes keyboard and mouse capture; any outside click closes it.
    Menu,
    /// Follows the address bar, which keeps the keyboard focus.
    Suggestions,
    EngineSelector,
}

pub struct Popup {
    pub hwnd: HWND,
    pub kind: PopupKind,
    /// Melon window id that owns the popup.
    pub window: u32,
    pub entries: Vec<Entry>,
    pub selected: Option<usize>,
    pub rects: Vec<Rect>,
    pub width: i32,
    pub height: i32,
    /// Two-column layout: label and detail share the row (suggestions).
    pub columns: bool,
}

pub fn row_h(m: &Metrics) -> i32 {
    m.scale(30)
}

fn sep_h(m: &Metrics) -> i32 {
    m.scale(9)
}

/// Computes item rectangles and the popup size.
pub fn measure(m: &Metrics, fonts: &Fonts, entries: &[Entry], min_w: i32, max_w: i32) -> (i32, i32, Vec<Rect>) {
    let pad = m.scale(4);
    let mut w = min_w;
    for e in entries {
        if let Entry::Item(it) = e {
            let lw = gdi::measure(&it.label, fonts.ui);
            let dw = if it.detail.is_empty() { 0 } else { gdi::measure(&it.detail, fonts.small) + m.scale(32) };
            w = w.max(m.scale(44) + lw + dw + m.scale(20));
        }
    }
    let w = w.min(max_w);
    let mut y = pad;
    let mut rects = Vec::with_capacity(entries.len());
    for e in entries {
        let h = match e {
            Entry::Item(_) => row_h(m),
            Entry::Separator => sep_h(m),
        };
        rects.push(Rect::new(pad, y, w - pad, y + h));
        y += h;
    }
    (w, y + pad, rects)
}

/// Screen position for a popup of `w`x`h` below `anchor` (screen coords),
/// flipped above or shifted to stay on the anchor's monitor.
pub fn place(anchor: Rect, w: i32, h: i32, align_right: bool) -> (i32, i32) {
    // SAFETY: plain monitor queries with a correctly sized struct.
    let work = unsafe {
        let mon = MonitorFromPoint(POINT { x: anchor.l, y: anchor.b }, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        Rect::from_win(&mi.rcWork)
    };
    let mut x = if align_right { anchor.r - w } else { anchor.l };
    let mut y = anchor.b;
    if y + h > work.b && anchor.t - h >= work.t {
        y = anchor.t - h;
    }
    y = y.min(work.b - h).max(work.t);
    x = x.min(work.r - w).max(work.l);
    (x, y)
}

impl Popup {
    pub fn item_at(&self, x: i32, y: i32) -> Option<usize> {
        self.rects
            .iter()
            .position(|r| r.contains(x, y))
            .filter(|&i| matches!(&self.entries[i], Entry::Item(it) if it.action.is_some()))
    }

    /// Moves the keyboard selection by `delta`, skipping separators and
    /// disabled items, wrapping around.
    pub fn move_selection(&mut self, delta: i32) {
        let n = self.entries.len() as i32;
        if n == 0 {
            return;
        }
        let mut i = match self.selected {
            Some(s) => s as i32,
            None if delta > 0 => -1,
            None => n,
        };
        for _ in 0..n {
            i = (i + delta).rem_euclid(n);
            if matches!(&self.entries[i as usize], Entry::Item(it) if it.action.is_some()) {
                self.selected = Some(i as usize);
                return;
            }
        }
    }

    pub fn action_at(&self, i: usize) -> Option<Action> {
        match self.entries.get(i)? {
            Entry::Item(it) => it.action.clone(),
            Entry::Separator => None,
        }
    }

    pub fn paint(&self, dc: HDC, m: &Metrics, fonts: &Fonts) {
        let all = Rect::new(0, 0, self.width, self.height);
        gdi::fill(dc, all, color::POPUP);
        gdi::frame(dc, all, color::POPUP_BORDER);
        for (i, (e, r)) in self.entries.iter().zip(&self.rects).enumerate() {
            match e {
                Entry::Separator => {
                    let y = r.t + r.h() / 2;
                    gdi::fill(dc, Rect::new(r.l + m.scale(8), y, r.r - m.scale(8), y + 1), color::DIVIDER);
                }
                Entry::Item(it) => {
                    let enabled = it.action.is_some();
                    if self.selected == Some(i) && enabled {
                        gdi::fill(dc, *r, color::SELECTED);
                    }
                    let icon_r = Rect::xywh(r.l + m.scale(10), r.t + (r.h() - m.icon) / 2, m.icon, m.icon);
                    let fg = if enabled { color::TEXT } else { color::TEXT_FAINT };
                    if it.checked {
                        gdi::glyph(dc, icon_r, glyph::CHECK, fonts.icon, fg);
                    } else if let Some(g) = it.icon {
                        gdi::glyph(dc, icon_r, g, fonts.icon, if enabled { color::TEXT_DIM } else { color::TEXT_FAINT });
                    }
                    let text_l = icon_r.r + m.scale(12);
                    let right = r.r - m.scale(12);
                    if self.columns && !it.detail.is_empty() {
                        let split = text_l + (right - text_l) * 11 / 20;
                        gdi::text(dc, Rect::new(text_l, r.t, split - m.scale(12), r.b), &it.label, fonts.ui, fg, Align::Left);
                        gdi::text(dc, Rect::new(split, r.t, right, r.b), &it.detail, fonts.small, color::TEXT_DIM, Align::Left);
                    } else {
                        let dw = if it.detail.is_empty() { 0 } else { gdi::measure(&it.detail, fonts.small) };
                        let label_r = Rect::new(text_l, r.t, right - dw - if dw > 0 { m.scale(24) } else { 0 }, r.b);
                        gdi::text(dc, label_r, &it.label, fonts.ui, fg, Align::Left);
                        if dw > 0 {
                            gdi::text(dc, Rect::new(right - dw, r.t, right, r.b), &it.detail, fonts.small, color::TEXT_FAINT, Align::Right);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popup(entries: Vec<Entry>) -> Popup {
        let n = entries.len();
        Popup {
            hwnd: std::ptr::null_mut(),
            kind: PopupKind::Menu,
            window: 1,
            entries,
            selected: None,
            rects: (0..n as i32).map(|i| Rect::xywh(0, i * 30, 200, 30)).collect(),
            width: 200,
            height: n as i32 * 30,
            columns: false,
        }
    }

    #[test]
    fn keyboard_selection_skips_separators_and_disabled() {
        let mut p = popup(vec![
            Entry::Item(MenuItem::new("New tab", Action::NewTab)),
            Entry::Separator,
            Entry::Item(MenuItem::new("Back", Action::Back).enabled(false)),
            Entry::Item(MenuItem::new("History", Action::NewTab)),
        ]);
        p.move_selection(1);
        assert_eq!(p.selected, Some(0));
        p.move_selection(1);
        assert_eq!(p.selected, Some(3));
        p.move_selection(1);
        assert_eq!(p.selected, Some(0));
        p.move_selection(-1);
        assert_eq!(p.selected, Some(3));
        assert_eq!(p.item_at(5, 65), None); // disabled row
        assert_eq!(p.item_at(5, 95), Some(3));
    }
}
