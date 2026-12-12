//! The toolbar: back, forward, reload/stop, the search engine selector joined
//! to the address field, and the new tab, downloads and menu buttons.

use windows_sys::Win32::Graphics::Gdi::HDC;

use super::gdi::{self, Align, Fonts, Rect};
use super::theme::{Metrics, color, glyph};
use super::{Action, Hits, Pointer};
use crate::browser::tabs::Security;

pub struct ToolbarView<'a> {
    pub can_back: bool,
    pub can_forward: bool,
    pub loading: bool,
    pub progress: f32,
    pub security: Security,
    /// A built-in page (no security state, no bookmark star).
    pub native: bool,
    pub bookmarked: bool,
    pub engine_name: &'a str,
    pub engine_menu_open: bool,
    pub address_focused: bool,
    pub zoom: f32,
    /// None: no downloads this session. Some(true): one is running.
    pub downloads: Option<bool>,
    pub private: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolbarLayout {
    pub bar: Rect,
    pub back: Rect,
    pub forward: Rect,
    pub reload: Rect,
    pub field: Rect,
    pub engine: Rect,
    pub security: Rect,
    pub edit: Rect,
    pub zoom: Rect,
    pub star: Rect,
    pub downloads: Rect,
    pub new_tab: Rect,
    pub menu: Rect,
}

/// `edit_h` is the address EDIT control's height for the current font.
pub fn layout(m: &Metrics, width: i32, edit_h: i32, show_downloads: bool, zoomed: bool) -> ToolbarLayout {
    let top = m.strip_h;
    let bar = Rect::new(0, top, width, top + m.toolbar_h);
    let b = m.button;
    let y = top + (m.toolbar_h - b) / 2;
    let back = Rect::xywh(m.scale(6), y, b, b);
    let forward = Rect::xywh(back.r + m.scale(2), y, b, b);
    let reload = Rect::xywh(forward.r + m.scale(2), y, b, b);

    let menu = Rect::xywh(width - m.scale(6) - b, y, b, b);
    let new_tab = Rect::xywh(menu.l - m.scale(2) - b, y, b, b);
    let downloads = if show_downloads { Rect::xywh(new_tab.l - m.scale(2) - b, y, b, b) } else { Rect::default() };
    let right_edge = if show_downloads { downloads.l } else { new_tab.l };

    let fy = top + (m.toolbar_h - m.field_h) / 2;
    let field = Rect::new(reload.r + m.scale(8), fy, (right_edge - m.scale(8)).max(reload.r + m.scale(120)), fy + m.field_h);
    let engine = Rect::new(field.l + 1, field.t + 1, field.l + 1 + m.engine_w, field.b - 1);
    let security = Rect::xywh(engine.r + m.scale(8), field.t + (m.field_h - m.icon) / 2, m.icon, m.icon);
    let star_w = m.scale(28);
    let star = Rect::new(field.r - 1 - star_w, field.t + 1, field.r - 1, field.b - 1);
    let zoom = if zoomed { Rect::new(star.l - m.scale(48), field.t + 1, star.l, field.b - 1) } else { Rect::new(star.l, field.t, star.l, field.b) };
    let edit_l = security.r + m.scale(8);
    let edit_r = (zoom.l - m.scale(4)).max(edit_l + m.scale(40));
    let edit_t = field.t + (m.field_h - edit_h) / 2;
    let edit = Rect::new(edit_l, edit_t, edit_r, edit_t + edit_h);
    ToolbarLayout { bar, back, forward, reload, field, engine, security, edit, zoom, star, downloads, new_tab, menu }
}

fn button(dc: HDC, fonts: &Fonts, r: Rect, g: char, action: Action, enabled: bool, ptr: &Pointer, hits: &mut Hits) {
    if enabled {
        if let Some(bg) = ptr.button_bg(&action) {
            gdi::fill(dc, r, bg);
        }
    }
    let c = if enabled { color::TEXT } else { color::TEXT_FAINT };
    gdi::glyph(dc, r, g, fonts.icon, c);
    hits.add(r, if enabled { action } else { Action::Inert });
}

pub fn paint(dc: HDC, m: &Metrics, fonts: &Fonts, lay: &ToolbarLayout, view: &ToolbarView, ptr: &Pointer, hits: &mut Hits) {
    let bg = if view.private { color::PRIVATE_TOOLBAR } else { color::TOOLBAR };
    gdi::fill(dc, lay.bar, bg);
    gdi::fill(dc, Rect::new(lay.bar.l, lay.bar.b - 1, lay.bar.r, lay.bar.b), color::DIVIDER);

    button(dc, fonts, lay.back, glyph::BACK, Action::Back, view.can_back, ptr, hits);
    button(dc, fonts, lay.forward, glyph::FORWARD, Action::Forward, view.can_forward, ptr, hits);
    if view.loading {
        button(dc, fonts, lay.reload, glyph::CANCEL, Action::Stop, true, ptr, hits);
    } else {
        button(dc, fonts, lay.reload, glyph::REFRESH, Action::Reload, !view.native, ptr, hits);
    }

    // Address field with the engine selector at its left edge.
    let f = lay.field;
    gdi::fill(dc, f, color::FIELD);
    gdi::frame(dc, f, if view.address_focused { color::FIELD_FOCUS } else { color::FIELD_BORDER });
    hits.add(f, Action::FocusAddress);

    let e = lay.engine;
    if view.engine_menu_open {
        gdi::fill(dc, e, color::PRESSED);
    } else if let Some(bgc) = ptr.button_bg(&Action::EngineMenu) {
        gdi::fill(dc, e, bgc);
    }
    let chevron_w = m.scale(16);
    let name_r = Rect::new(e.l + m.scale(10), e.t, e.r - chevron_w - m.scale(4), e.b);
    gdi::text(dc, name_r, view.engine_name, fonts.small, color::TEXT, Align::Left);
    gdi::glyph(dc, Rect::new(e.r - chevron_w - m.scale(6), e.t, e.r - m.scale(6), e.b), glyph::CHEVRON_DOWN, fonts.icon_small, color::TEXT_DIM);
    gdi::fill(dc, Rect::new(e.r, e.t + m.scale(5), e.r + 1, e.b - m.scale(5)), color::FIELD_BORDER);
    hits.add(e, Action::EngineMenu);

    let (g, c) = if view.native {
        (glyph::SEARCH, color::TEXT_FAINT)
    } else {
        match view.security {
            Security::Secure => (glyph::LOCK, color::TEXT_DIM),
            Security::Insecure | Security::Broken => (glyph::WARNING, color::WARNING),
            Security::None => (glyph::GLOBE, color::TEXT_FAINT),
        }
    };
    gdi::glyph(dc, lay.security, g, fonts.icon, c);

    if view.zoom != 1.0 && lay.zoom.w() > 0 {
        if let Some(bgc) = ptr.button_bg(&Action::ZoomReset) {
            gdi::fill(dc, lay.zoom, bgc);
        }
        let pct = format!("{}%", (view.zoom * 100.0).round() as i32);
        gdi::text(dc, lay.zoom, &pct, fonts.small, color::TEXT_DIM, Align::Center);
        hits.add(lay.zoom, Action::ZoomReset);
    }

    if !view.native {
        if let Some(bgc) = ptr.button_bg(&Action::ToggleBookmark) {
            gdi::fill(dc, lay.star, bgc);
        }
        let (g, c) = if view.bookmarked { (glyph::STAR_FILLED, color::TEXT) } else { (glyph::STAR, color::TEXT_DIM) };
        gdi::glyph(dc, lay.star, g, fonts.icon, c);
        hits.add(lay.star, Action::ToggleBookmark);
    }

    if let Some(active) = view.downloads {
        button(dc, fonts, lay.downloads, glyph::DOWNLOAD, Action::ShowDownloads, true, ptr, hits);
        if active {
            let d = lay.downloads;
            let w = m.scale(12);
            gdi::fill(dc, Rect::xywh(d.l + (d.w() - w) / 2, d.b - m.scale(5), w, m.scale(2).max(1)), color::PROGRESS);
        }
    }
    button(dc, fonts, lay.new_tab, glyph::ADD, Action::NewTab, true, ptr, hits);
    button(dc, fonts, lay.menu, glyph::MENU, Action::AppMenu, true, ptr, hits);

    if view.loading && !view.native {
        let p = view.progress.clamp(0.05, 1.0);
        let w = ((lay.bar.w() as f32) * p) as i32;
        gdi::fill(dc, Rect::new(lay.bar.l, lay.bar.b - m.progress_h, lay.bar.l + w, lay.bar.b), color::PROGRESS);
    }
}

/// The strip of the toolbar the progress line occupies (for small repaints).
pub fn progress_rect(m: &Metrics, lay: &ToolbarLayout) -> Rect {
    Rect::new(lay.bar.l, lay.bar.b - m.progress_h.max(1) - 1, lay.bar.r, lay.bar.b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_selector_sits_directly_left_of_the_address_text() {
        let m = Metrics::new(96);
        let l = layout(&m, 1280, 20, false, false);
        assert_eq!(l.engine.l, l.field.l + 1);
        assert!(l.engine.r < l.security.l && l.security.r < l.edit.l);
        assert!(l.edit.r <= l.star.l);
        assert!(l.field.r < l.new_tab.l && l.new_tab.r < l.menu.l);
        assert!(l.reload.r < l.field.l);
        let with_dl = layout(&m, 1280, 20, true, true);
        assert!(with_dl.downloads.r <= with_dl.new_tab.l);
        assert!(with_dl.field.r < with_dl.downloads.l);
        assert!(with_dl.zoom.w() > 0 && with_dl.edit.r <= with_dl.zoom.l);
    }

    #[test]
    fn narrow_window_keeps_a_usable_field() {
        let m = Metrics::new(96);
        let l = layout(&m, 360, 20, true, false);
        assert!(l.edit.w() >= 40);
    }
}
