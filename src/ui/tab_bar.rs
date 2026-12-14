//! The tab strip in the title bar area: the tabs, the new tab button right
//! after them, and the caption buttons.

use std::collections::HashMap;

use windows_sys::Win32::Graphics::Gdi::HDC;

use super::gdi::{self, Align, Fonts, Image, Rect};
use super::theme::{Metrics, glyph, pal};
use super::{Action, Hits, Pointer};
use crate::browser::tabs::{EngineState, Tab, TabId, TabList};
use crate::search::InternalPage;

pub struct StripView<'a> {
    pub tabs: &'a TabList,
    pub icons: &'a HashMap<TabId, Image>,
    pub private: bool,
    pub maximized: bool,
    pub active_window: bool,
}

/// Geometry of the strip for a client width.
pub struct StripLayout {
    pub tabs: Vec<Rect>,
    /// Tabs are clipped at this x (they scroll when they overflow).
    pub tabs_r: i32,
    /// Directly after the last tab, or at the end of the tab area when the
    /// tabs fill it.
    pub new_tab: Rect,
    pub caption: [Rect; 3],
    pub private_label: Rect,
}

pub fn layout(m: &Metrics, width: i32, count: usize, active: usize, private: bool, maximized: bool) -> StripLayout {
    let cb = m.caption_button_w;
    let close = Rect::new(width - cb, 0, width, m.strip_h);
    let max = Rect::new(close.l - cb, 0, close.l, m.strip_h);
    let min = Rect::new(max.l - cb, 0, max.l, m.strip_h);
    let label_w = if private { m.scale(64) } else { 0 };
    let private_label = Rect::new(min.l - label_w - m.pad, 0, min.l - m.pad, m.strip_h);
    let top = if maximized { m.scale(4) } else { m.scale(7) };
    let left = m.pad;
    // Keep a strip of empty caption to grab the window by, and room for the
    // new tab button after the tabs.
    let right = (private_label.l - m.scale(48)).max(left);
    let plus = m.scale(28);
    let gap = m.scale(4);
    let area = (right - left - plus - gap).max(0);
    let mut rects = Vec::with_capacity(count);
    if count > 0 && area > 0 {
        let n = count as i32;
        let w = (area / n).clamp(m.scale(28).min(m.tab_min_w), m.tab_max_w);
        let total = w * n;
        // Scroll so the active tab stays visible when tabs overflow.
        let mut offset = 0;
        if total > area {
            let active_r = (active as i32 + 1) * w;
            offset = (active_r - area).clamp(0, total - area);
        }
        for i in 0..n {
            let l = left + i * w - offset;
            rects.push(Rect::new(l, top, l + w, m.strip_h));
        }
    }
    let tabs_r = left + area;
    let after = rects.last().map_or(left, |r| r.r.min(tabs_r));
    let new_tab = Rect::xywh(after + gap, top + (m.strip_h - top - plus) / 2, plus, plus);
    StripLayout { tabs: rects, tabs_r, new_tab, caption: [min, max, close], private_label }
}

fn page_glyph(tab: &Tab) -> Option<char> {
    match tab.internal_page() {
        Some(_) if tab.pending_url.is_some() => None,
        Some(InternalPage::NewTab) => None,
        Some(InternalPage::History) => Some(glyph::HISTORY),
        Some(InternalPage::Bookmarks) => Some(glyph::STAR),
        Some(InternalPage::Downloads) => Some(glyph::DOWNLOAD),
        Some(InternalPage::Settings) => Some(glyph::SETTINGS),
        Some(InternalPage::About) => Some(glyph::INFO),
        Some(InternalPage::Diagnostics) => Some(glyph::DIAGNOSTIC),
        Some(InternalPage::Flags) => Some(glyph::FLAG),
        Some(InternalPage::Processes) => Some(glyph::PROCESSES),
        None => None,
    }
}

pub fn paint(dc: HDC, m: &Metrics, fonts: &Fonts, width: i32, view: &StripView, ptr: &Pointer, hits: &mut Hits) {
    let strip_bg = if view.private { pal().private_strip } else { pal().strip };
    let toolbar_bg = if view.private { pal().private_toolbar } else { pal().toolbar };
    gdi::fill(dc, Rect::new(0, 0, width, m.strip_h), strip_bg);

    let tabs = view.tabs.tabs();
    let active = view.tabs.active_index();
    let lay = layout(m, width, tabs.len(), active, view.private, view.maximized);
    let clip_r = lay.tabs_r;
    let text_color = if view.active_window { pal().text } else { pal().text_dim };

    for (i, (tab, r)) in tabs.iter().zip(&lay.tabs).enumerate() {
        if r.r <= m.pad || r.l >= clip_r {
            continue;
        }
        let r = r.intersect(&Rect::new(m.pad, 0, clip_r, m.strip_h));
        let is_active = i == active;
        let select = Action::SelectTab(tab.id);
        let close = Action::CloseTab(tab.id);
        let hovered = ptr.is_hover(&select) || ptr.is_hover(&close);
        if is_active {
            gdi::fill(dc, r, toolbar_bg);
        } else if hovered {
            gdi::fill(dc, r.inset(0, 0), pal().tab_hover);
        } else {
            let next_highlighted = tabs.get(i + 1).is_some_and(|t| {
                i + 1 == active
                    || ptr.is_hover(&Action::SelectTab(t.id))
                    || ptr.is_hover(&Action::CloseTab(t.id))
            });
            if i + 1 < tabs.len() && !next_highlighted {
                let h = m.scale(8);
                gdi::fill(dc, Rect::new(r.r - 1, r.t + h, r.r, r.b - h), pal().divider);
            }
        }
        hits.add(r, select);

        let narrow = r.w() < m.scale(72);
        let show_close = is_active || (!narrow && (hovered || r.w() >= m.scale(132)));
        let close_size = m.scale(20);
        let close_r = Rect::xywh(r.r - close_size - m.scale(6), r.t + (r.h() - close_size) / 2, close_size, close_size);

        let icon_x = if narrow && !show_close { r.l + (r.w() - m.icon) / 2 } else { r.l + m.scale(10) };
        let icon_r = Rect::xywh(icon_x, r.t + (r.h() - m.icon) / 2, m.icon, m.icon);
        let dim = if is_active { pal().text } else { pal().text_dim };
        let has_icon = !(narrow && show_close);
        if has_icon {
            if tab.engine == EngineState::Crashed {
                gdi::glyph(dc, icon_r, glyph::WARNING, fonts.icon, pal().warning);
            } else if tab.loading {
                gdi::glyph(dc, icon_r, glyph::SYNC, fonts.icon, dim);
            } else if let Some(img) = view.icons.get(&tab.id) {
                img.draw(dc, icon_r.l, icon_r.t);
            } else if let Some(g) = page_glyph(tab) {
                gdi::glyph(dc, icon_r, g, fonts.icon, dim);
            } else if !tab.url.is_empty() || tab.pending_url.is_some() {
                gdi::glyph(dc, icon_r, glyph::GLOBE, fonts.icon, pal().text_faint);
            }
        }

        if !narrow {
            let text_l = if has_icon { icon_r.r + m.scale(8) } else { r.l + m.scale(10) };
            let text_r = if show_close { close_r.l - m.scale(4) } else { r.r - m.scale(8) };
            let title = tab.display_title();
            let title = if title.is_empty() { "New Tab" } else { title };
            let c = if is_active { text_color } else { pal().text_dim };
            gdi::text(dc, Rect::new(text_l, r.t, text_r, r.b), title, fonts.small, c, Align::Left);
        }

        if show_close {
            let close_r = if narrow { r.center(close_size, close_size) } else { close_r };
            if let Some(bg) = ptr.button_bg(&close) {
                gdi::fill(dc, close_r, bg);
            }
            gdi::glyph(dc, close_r, glyph::CANCEL, fonts.icon_small, dim);
            hits.add(close_r, close);
        }
    }

    if view.private {
        gdi::text(dc, lay.private_label, "Private", fonts.small, pal().text_dim, Align::Right);
    }

    let glyph_color = if view.active_window { pal().text } else { pal().text_faint };
    if let Some(bg) = ptr.button_bg(&Action::NewTab) {
        gdi::fill(dc, lay.new_tab, bg);
    }
    gdi::glyph(dc, lay.new_tab, glyph::ADD, fonts.icon_small, glyph_color);
    hits.add(lay.new_tab, Action::NewTab);

    let [min, max, close] = lay.caption;
    for (r, action, g) in [
        (min, Action::Minimize, glyph::MINIMIZE),
        (max, Action::Maximize, if view.maximized { glyph::RESTORE } else { glyph::MAXIMIZE }),
        (close, Action::CloseWindow, glyph::CLOSE),
    ] {
        let mut c = glyph_color;
        if action == Action::CloseWindow && (ptr.is_hover(&action) || ptr.is_pressed(&action)) {
            gdi::fill(dc, r, pal().close_hover);
            c = 0x00ff_ffff;
        } else if let Some(bg) = ptr.button_bg(&action) {
            gdi::fill(dc, r, bg);
        }
        gdi::glyph(dc, r, g, fonts.icon_small, c);
        hits.add(r, action);
    }
}

/// The tab index a dragged tab should move to when the pointer is at `x`.
pub fn drop_index(lay: &StripLayout, x: i32) -> Option<usize> {
    lay.tabs.iter().position(|r| x >= r.l && x < r.r).or_else(|| {
        let last = lay.tabs.last()?;
        (x >= last.r).then(|| lay.tabs.len() - 1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_fill_and_clamp() {
        let m = Metrics::new(96);
        let one = layout(&m, 1200, 1, 0, false, false);
        assert_eq!(one.tabs[0].w(), m.tab_max_w);
        let many = layout(&m, 1200, 40, 39, false, false);
        let w = many.tabs[0].w();
        assert!(w >= 28);
        // The active (last) tab is scrolled into view.
        let last = many.tabs[39];
        assert!(last.r <= many.private_label.l);
        assert!(last.l >= m.pad);
        assert_eq!(many.caption[2].r, 1200);
    }

    #[test]
    fn new_tab_button_follows_the_last_tab() {
        let m = Metrics::new(96);
        // Few tabs: right after the last one, inside the strip.
        let few = layout(&m, 1200, 2, 0, false, false);
        let last = few.tabs[1];
        assert!(few.new_tab.l > last.r && few.new_tab.l - last.r <= m.scale(8));
        assert!(few.new_tab.t >= last.t && few.new_tab.b <= m.strip_h);
        // No tabs: at the start of the strip.
        let none = layout(&m, 1200, 0, 0, false, false);
        assert!(none.new_tab.l >= m.pad && none.new_tab.l <= m.pad + m.scale(8));
        // Overflowing tabs: pinned at the end of the tab area, left of the
        // empty caption strip and the caption buttons.
        let many = layout(&m, 1200, 40, 5, false, false);
        assert!(many.new_tab.l >= many.tabs_r);
        assert!(many.new_tab.r + m.scale(48) <= many.caption[0].l);
        // Private windows keep it left of the "Private" label.
        let private = layout(&m, 1200, 40, 5, true, false);
        assert!(private.new_tab.r < private.private_label.l);
    }

    #[test]
    fn drop_targets() {
        let m = Metrics::new(96);
        let lay = layout(&m, 1200, 3, 0, false, false);
        let mid = |i: usize| lay.tabs[i].l + lay.tabs[i].w() / 2;
        assert_eq!(drop_index(&lay, mid(0)), Some(0));
        assert_eq!(drop_index(&lay, mid(2)), Some(2));
        assert_eq!(drop_index(&lay, 1100), Some(2));
        assert_eq!(drop_index(&lay, 0), None);
    }
}
