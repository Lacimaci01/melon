//! Built-in pages drawn natively in the page window: new tab (logo, search
//! field and the "Restore Previous Session" button), history, bookmarks,
//! downloads and the crashed-tab page. Each painter records its hits and returns the full
//! content height for scrolling.

use windows_sys::Win32::Graphics::Gdi::HDC;

use super::gdi::{self, Align, Fonts, Logo, Rect};
use super::theme::{Metrics, glyph, pal};
use super::{Action, Hits, Pointer};
use crate::browser::bookmarks::Bookmark;
use crate::browser::downloads::{Download, DownloadState};
use crate::browser::engine::DownloadAction;
use crate::browser::history::HistoryEntry;
use crate::browser::navigation::host_of;
use crate::performance::format_bytes;
use crate::platform::windows::local_time;

pub struct PageCtx<'a> {
    pub dc: HDC,
    pub m: &'a Metrics,
    pub fonts: &'a Fonts,
    pub width: i32,
    pub height: i32,
    pub scroll: i32,
    pub ptr: &'a Pointer,
    pub hits: &'a mut Hits,
}

/// A download as shown in the list. `record.engine_id` is set while the
/// engine knows the download (this run).
#[derive(Clone, Debug)]
pub struct DownloadItem {
    /// Stable key for actions within this run.
    pub key: u64,
    pub record: Download,
}

/// The centered content column.
pub fn column(m: &Metrics, width: i32) -> (i32, i32) {
    let max = m.scale(880);
    let margin = m.scale(28);
    let w = (width - 2 * margin).min(max).max(m.scale(200));
    let l = (width - w) / 2;
    (l, l + w)
}

pub fn header_top(m: &Metrics) -> i32 {
    m.scale(28)
}

/// A flat text button; returns its rect.
pub fn button(ctx: &mut PageCtx, r: Rect, label: &str, action: Action, primary: bool) -> Rect {
    let base = if primary { pal().selected } else { pal().button };
    let bg = if ctx.ptr.is_pressed(&action) {
        pal().pressed
    } else if ctx.ptr.is_hover(&action) {
        pal().button_hover
    } else {
        base
    };
    gdi::fill(ctx.dc, r, bg);
    if primary {
        gdi::frame(ctx.dc, r, pal().field_focus);
    }
    let fg = if primary && bg == base { pal().selected_text } else { pal().text };
    gdi::text(ctx.dc, r, label, ctx.fonts.ui, fg, Align::Center);
    ctx.hits.add(r, action);
    r
}

pub fn button_width(ctx: &PageCtx, label: &str) -> i32 {
    gdi::text_width(ctx.dc, label, ctx.fonts.ui) + ctx.m.scale(32)
}

pub(crate) fn icon_button(ctx: &mut PageCtx, r: Rect, g: char, action: Action) {
    if let Some(bg) = ctx.ptr.button_bg(&action) {
        gdi::fill(ctx.dc, r, bg);
    }
    gdi::glyph(ctx.dc, r, g, ctx.fonts.icon, pal().text_dim);
    ctx.hits.add(r, action);
}

/// Page title with optional right-aligned buttons; returns the y below it.
pub(crate) fn title_row(ctx: &mut PageCtx, title: &str, buttons: &[(&str, Action)]) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let y = header_top(m) - ctx.scroll;
    let h = m.scale(40);
    gdi::text(ctx.dc, Rect::new(l, y, r, y + h), title, ctx.fonts.title, pal().text, Align::Left);
    let mut x = r;
    for (label, action) in buttons.iter().rev() {
        let w = button_width(ctx, label);
        let br = Rect::new(x - w, y + (h - m.scale(30)) / 2, x, y + (h + m.scale(30)) / 2);
        button(ctx, br, label, action.clone(), false);
        x = br.l - m.scale(8);
    }
    y + h + m.scale(16)
}

pub(crate) fn empty_note(ctx: &mut PageCtx, y: i32, text: &str) -> i32 {
    let (l, r) = column(ctx.m, ctx.width);
    gdi::text(ctx.dc, Rect::new(l, y, r, y + ctx.m.scale(40)), text, ctx.fonts.ui, pal().text_dim, Align::Left);
    y + ctx.m.scale(40)
}

pub(crate) fn row_hover(ctx: &PageCtx, actions: &[&Action]) -> bool {
    actions.iter().any(|a| ctx.ptr.is_hover(a))
}

/* ---------------- new tab ---------------- */

/// Size of the logo on the new tab page, in 96-DPI pixels. The logo is a
/// square icon frame; the watermelon fills its width.
pub const LOGO_SIZE: i32 = 112;

/// Geometry of the new tab page's logo and search field (page coordinates).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartLayout {
    pub logo: Rect,
    /// The drawn field; the EDIT control sits inside it at `edit`.
    pub field: Rect,
    pub glyph: Rect,
    pub edit: Rect,
    /// Where the content below the search field starts.
    pub below: i32,
}

/// `edit_h` is the EDIT control's height for the UI font.
pub fn start_layout(m: &Metrics, width: i32, height: i32, scroll: i32, edit_h: i32) -> StartLayout {
    let top = (height / 6).max(m.scale(32)) - scroll;
    let size = m.scale(LOGO_SIZE);
    let logo = Rect::xywh((width - size) / 2, top, size, size);
    let (l, r) = column(m, width);
    let w = (r - l).min(m.scale(600));
    let h = m.scale(44);
    let field = Rect::xywh((width - w) / 2, logo.b + m.scale(16), w, h);
    let glyph = Rect::xywh(field.l + m.scale(12), field.t, m.scale(24), h);
    let edit_t = field.t + (h - edit_h) / 2;
    let edit = Rect::new(glyph.r + m.scale(6), edit_t, (field.r - m.scale(14)).max(glyph.r + m.scale(46)), edit_t + edit_h);
    StartLayout { logo, field, glyph, edit, below: field.b + m.scale(40) }
}

pub struct NewTabView<'a> {
    /// Tab count of the previous session, when it can be restored.
    pub restore: Option<usize>,
    pub bookmarks: &'a [Bookmark],
    pub private: bool,
    pub logo: Option<&'a Logo>,
    /// Some(focused) when the search field is shown.
    pub search: Option<bool>,
    pub edit_h: i32,
}

pub fn paint_new_tab(ctx: &mut PageCtx, v: &NewTabView) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let lay = start_layout(m, ctx.width, ctx.height, ctx.scroll, v.edit_h);
    if let Some(logo) = v.logo {
        logo.draw(ctx.dc, lay.logo.l, lay.logo.t);
    }
    if let Some(focused) = v.search {
        gdi::fill(ctx.dc, lay.field, pal().field);
        gdi::frame(ctx.dc, lay.field, if focused { pal().field_focus } else { pal().field_border });
        gdi::glyph(ctx.dc, lay.glyph, glyph::SEARCH, ctx.fonts.icon, pal().text_faint);
        ctx.hits.add(lay.field, Action::FocusStartSearch);
    }
    let mut y = lay.below;

    if v.private {
        let h = m.scale(36);
        gdi::text(ctx.dc, Rect::new(l, y, r, y + h), "Private window", ctx.fonts.title, pal().text, Align::Center);
        y += h + m.scale(8);
        let t = "Pages you open in this window are not saved to history, and their cookies and site data are deleted when the window closes. Downloads and bookmarks you create are kept.";
        let used = gdi::paragraph(ctx.dc, Rect::new(l + m.scale(60), y, r - m.scale(60), y + m.scale(120)), t, ctx.fonts.ui, pal().text_dim);
        return y + used + ctx.scroll + m.scale(40);
    }

    if let Some(n) = v.restore {
        let label = if n == 1 {
            "Restore Previous Session (1 tab)".to_owned()
        } else {
            format!("Restore Previous Session ({n} tabs)")
        };
        let w = button_width(ctx, &label) + m.scale(24);
        let h = m.scale(40);
        let br = Rect::xywh((ctx.width - w) / 2, y, w, h);
        button(ctx, br, &label, Action::RestoreSession, true);
        y += h + m.scale(40);
    }

    if !v.bookmarks.is_empty() {
        gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(24)), "Bookmarks", ctx.fonts.ui_bold, pal().text_dim, Align::Left);
        y += m.scale(32);
        let cols = ((r - l) / m.scale(200)).clamp(1, 4);
        let gap = m.scale(10);
        let tile_w = (r - l - gap * (cols - 1)) / cols;
        let tile_h = m.scale(56);
        for (i, b) in v.bookmarks.iter().enumerate() {
            let c = i as i32 % cols;
            let row = i as i32 / cols;
            let tr = Rect::xywh(l + c * (tile_w + gap), y + row * (tile_h + gap), tile_w, tile_h);
            let action = Action::Go(b.url.clone());
            gdi::fill(ctx.dc, tr, if ctx.ptr.is_hover(&action) { pal().card_hover } else { pal().card });
            let inner = tr.inset(m.scale(12), m.scale(8));
            let title = if b.title.trim().is_empty() { b.url.as_str() } else { b.title.as_str() };
            gdi::text(ctx.dc, Rect::new(inner.l, inner.t, inner.r, inner.t + inner.h() / 2), title, ctx.fonts.ui, pal().text, Align::Left);
            let host = host_of(&b.url).unwrap_or(&b.url);
            gdi::text(ctx.dc, Rect::new(inner.l, inner.t + inner.h() / 2, inner.r, inner.b), host, ctx.fonts.small, pal().text_faint, Align::Left);
            ctx.hits.add(tr, action);
        }
        let rows = (v.bookmarks.len() as i32 + cols - 1) / cols;
        y += rows * (tile_h + gap);
    }
    y + ctx.scroll + m.scale(32)
}

/* ---------------- history ---------------- */

/// Where the history search field goes (page coordinates).
pub fn history_search_rect(m: &Metrics, width: i32, scroll: i32, edit_h: i32) -> Rect {
    let (l, _) = column(m, width);
    let y = header_top(m) + m.scale(40) + m.scale(16) - scroll;
    let field_h = m.field_h;
    Rect::new(l + m.scale(36), y + (field_h - edit_h) / 2, l + m.scale(380), y + (field_h + edit_h) / 2)
}

fn day_label(ms: i64) -> String {
    match local_time(ms) {
        Some(t) => format!("{:04}-{:02}-{:02}", t.year, t.month, t.day),
        None => String::new(),
    }
}

fn time_label(ms: i64) -> String {
    match local_time(ms) {
        Some(t) => format!("{:02}:{:02}", t.hour, t.minute),
        None => String::new(),
    }
}

pub fn paint_history(ctx: &mut PageCtx, entries: &[HistoryEntry], query: &str, truncated: bool, enabled: bool) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let mut y = title_row(ctx, "History", &[("Clear history", Action::HistoryClear)]);

    // Search field frame; the EDIT control sits inside it.
    let field = Rect::new(l, y, l + m.scale(388), y + m.field_h);
    gdi::fill(ctx.dc, field, pal().field);
    gdi::frame(ctx.dc, field, pal().field_border);
    gdi::glyph(ctx.dc, Rect::xywh(l + m.scale(8), y, m.scale(20), m.field_h), glyph::SEARCH, ctx.fonts.icon, pal().text_faint);
    y += m.field_h + m.scale(16);

    if !enabled {
        gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(28)), "History is turned off in Settings.", ctx.fonts.small, pal().warning, Align::Left);
        y += m.scale(32);
    }
    if entries.is_empty() {
        let note = if query.is_empty() { "No history yet." } else { "No pages match your search." };
        return empty_note(ctx, y, note) + ctx.scroll;
    }

    let row_h = m.scale(36);
    let mut last_day = String::new();
    for e in entries {
        let day = day_label(e.last_visit);
        if day != last_day {
            y += m.scale(8);
            gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(28)), &day, ctx.fonts.ui_bold, pal().text_dim, Align::Left);
            y += m.scale(28);
            last_day = day;
        }
        if y + row_h < 0 || y > ctx.height {
            y += row_h;
            continue;
        }
        let rr = Rect::new(l, y, r, y + row_h);
        let go = Action::Go(e.url.clone());
        let del = Action::HistoryDelete(e.id);
        if row_hover(ctx, &[&go, &del]) {
            gdi::fill(ctx.dc, rr, pal().card);
        }
        ctx.hits.add(rr, go);
        let t = Rect::new(rr.l + m.scale(10), rr.t, rr.l + m.scale(60), rr.b);
        gdi::text(ctx.dc, t, &time_label(e.last_visit), ctx.fonts.small, pal().text_faint, Align::Left);
        let title = if e.title.trim().is_empty() { e.url.as_str() } else { e.title.as_str() };
        let mid = rr.l + (rr.w() * 11) / 20;
        gdi::text(ctx.dc, Rect::new(t.r, rr.t, mid - m.scale(12), rr.b), title, ctx.fonts.ui, pal().text, Align::Left);
        gdi::text(ctx.dc, Rect::new(mid, rr.t, rr.r - m.scale(40), rr.b), &e.url, ctx.fonts.small, pal().text_dim, Align::Left);
        let dr = Rect::xywh(rr.r - m.scale(34), rr.t + (row_h - m.scale(28)) / 2, m.scale(28), m.scale(28));
        icon_button(ctx, dr, glyph::DELETE, del);
        y += row_h;
    }
    if truncated {
        y += m.scale(8);
        gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(28)), "Showing the most recent pages. Search to find older ones.", ctx.fonts.small, pal().text_faint, Align::Left);
        y += m.scale(28);
    }
    y + ctx.scroll + m.scale(24)
}

/* ---------------- bookmarks ---------------- */

pub fn paint_bookmarks(ctx: &mut PageCtx, bookmarks: &[Bookmark]) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let mut y = title_row(ctx, "Bookmarks", &[]);
    if bookmarks.is_empty() {
        return empty_note(ctx, y, "No bookmarks yet. Click the star in the address field to bookmark a page.") + ctx.scroll;
    }
    let row_h = m.scale(40);
    for b in bookmarks {
        if y + row_h >= 0 && y <= ctx.height {
            let rr = Rect::new(l, y, r, y + row_h);
            let go = Action::Go(b.url.clone());
            let del = Action::BookmarkRemove(b.id);
            if row_hover(ctx, &[&go, &del]) {
                gdi::fill(ctx.dc, rr, pal().card);
            }
            ctx.hits.add(rr, go);
            gdi::glyph(ctx.dc, Rect::xywh(rr.l + m.scale(8), rr.t, m.scale(20), row_h), glyph::STAR, ctx.fonts.icon, pal().text_faint);
            let title = if b.title.trim().is_empty() { b.url.as_str() } else { b.title.as_str() };
            let mid = rr.l + (rr.w() * 11) / 20;
            gdi::text(ctx.dc, Rect::new(rr.l + m.scale(40), rr.t, mid - m.scale(12), rr.b), title, ctx.fonts.ui, pal().text, Align::Left);
            gdi::text(ctx.dc, Rect::new(mid, rr.t, rr.r - m.scale(40), rr.b), &b.url, ctx.fonts.small, pal().text_dim, Align::Left);
            let dr = Rect::xywh(rr.r - m.scale(34), rr.t + (row_h - m.scale(28)) / 2, m.scale(28), m.scale(28));
            icon_button(ctx, dr, glyph::DELETE, del);
        }
        y += row_h;
    }
    y + ctx.scroll + m.scale(24)
}

/* ---------------- downloads ---------------- */

fn status_line(d: &Download) -> String {
    let size = |n: i64| format_bytes(n.max(0) as u64);
    match d.state {
        DownloadState::Downloading => {
            if d.total > 0 {
                format!("{} of {}", size(d.received), size(d.total))
            } else {
                size(d.received)
            }
        }
        DownloadState::Paused => format!("Paused, {} of {}", size(d.received), if d.total > 0 { size(d.total) } else { "?".into() }),
        DownloadState::Done => format!("Completed, {}", size(d.total.max(d.received))),
        DownloadState::Canceled => "Canceled".into(),
        DownloadState::Failed => {
            if d.error.is_empty() {
                "Failed".into()
            } else {
                format!("Failed: {}", d.error)
            }
        }
    }
}

pub fn paint_downloads(ctx: &mut PageCtx, items: &[DownloadItem]) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let mut y = title_row(ctx, "Downloads", &[("Clear finished", Action::DownloadsClear)]);
    if items.is_empty() {
        return empty_note(ctx, y, "No downloads.") + ctx.scroll;
    }
    let row_h = m.scale(60);
    for it in items {
        let d = &it.record;
        if y + row_h >= 0 && y <= ctx.height {
            let rr = Rect::new(l, y, r, y + row_h - m.scale(6));
            gdi::fill(ctx.dc, rr, pal().card);
            let live = d.engine_id.is_some();
            let mut buttons: Vec<(char, DownloadAction)> = Vec::new();
            match d.state {
                DownloadState::Downloading if live => {
                    buttons.push((glyph::PAUSE, DownloadAction::Pause));
                    buttons.push((glyph::CANCEL, DownloadAction::Cancel));
                }
                DownloadState::Paused if live => {
                    buttons.push((glyph::PLAY, DownloadAction::Resume));
                    buttons.push((glyph::CANCEL, DownloadAction::Cancel));
                }
                DownloadState::Done => {
                    buttons.push((glyph::PAGE, DownloadAction::Open));
                    buttons.push((glyph::FOLDER, DownloadAction::Show));
                    buttons.push((glyph::DELETE, DownloadAction::Remove));
                }
                DownloadState::Failed | DownloadState::Canceled if live => {
                    buttons.push((glyph::REFRESH, DownloadAction::Retry));
                    buttons.push((glyph::DELETE, DownloadAction::Remove));
                }
                _ => buttons.push((glyph::DELETE, DownloadAction::Remove)),
            }
            let bsz = m.scale(30);
            let mut bx = rr.r - m.scale(10);
            for (g, a) in buttons.iter().rev() {
                let br = Rect::xywh(bx - bsz, rr.t + (rr.h() - bsz) / 2, bsz, bsz);
                icon_button(ctx, br, *g, Action::Download(it.key, *a));
                bx = br.l - m.scale(4);
            }
            let text_l = rr.l + m.scale(14);
            let text_r = bx - m.scale(12);
            let half = rr.t + rr.h() / 2;
            let name = d.file_name();
            let name = if name.is_empty() { d.url.as_str() } else { name };
            gdi::text(ctx.dc, Rect::new(text_l, rr.t + m.scale(4), text_r, half), name, ctx.fonts.ui, pal().text, Align::Left);
            let status_color = if d.state == DownloadState::Failed { pal().error } else { pal().text_dim };
            let mut status = status_line(d);
            if let Some(host) = host_of(&d.url) {
                status = format!("{status}  ·  {host}");
            }
            gdi::text(ctx.dc, Rect::new(text_l, half, text_r, rr.b - m.scale(6)), &status, ctx.fonts.small, status_color, Align::Left);
            if matches!(d.state, DownloadState::Downloading | DownloadState::Paused) {
                if let Some(p) = d.progress() {
                    let bar = Rect::new(text_l, rr.b - m.scale(4), text_r, rr.b - m.scale(2));
                    gdi::fill(ctx.dc, bar, pal().divider);
                    let w = (bar.w() as f32 * p.clamp(0.0, 1.0)) as i32;
                    gdi::fill(ctx.dc, Rect::new(bar.l, bar.t, bar.l + w, bar.b), pal().progress);
                }
            }
        }
        y += row_h;
    }
    y + ctx.scroll + m.scale(24)
}

/* ---------------- crashed tab ---------------- */

pub fn paint_crashed(ctx: &mut PageCtx, url: &str) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let mut y = ctx.height / 4;
    // The icon font: the text fonts have no glyph at this code point.
    gdi::glyph(ctx.dc, Rect::new(l, y, r, y + m.scale(40)), glyph::WARNING, ctx.fonts.icon, pal().warning);
    y += m.scale(48);
    gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(36)), "This tab crashed", ctx.fonts.title, pal().text, Align::Center);
    y += m.scale(40);
    gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(24)), url, ctx.fonts.small, pal().text_dim, Align::Center);
    y += m.scale(40);
    let label = "Reload tab";
    let w = button_width(ctx, label);
    button(ctx, Rect::xywh((ctx.width - w) / 2, y, w, m.scale(34)), label, Action::ReloadCrashed, true);
    y + m.scale(60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_page_logo_above_a_centered_field() {
        for dpi in [96, 144, 192] {
            let m = Metrics::new(dpi);
            let edit_h = m.scale(18);
            let lay = start_layout(&m, m.scale(1200), m.scale(800), 0, edit_h);
            assert_eq!(lay.logo.w(), m.scale(LOGO_SIZE));
            assert!(lay.logo.b < lay.field.t && lay.field.b < lay.below);
            // Centered (within rounding) and capped in width.
            assert!((lay.field.l - (m.scale(1200) - lay.field.r)).abs() <= 1);
            assert!((lay.logo.l - (m.scale(1200) - lay.logo.r)).abs() <= 1);
            assert_eq!(lay.field.w(), m.scale(600));
            // The EDIT control sits inside the field, right of the glyph.
            assert!(lay.edit.l > lay.glyph.r && lay.edit.r < lay.field.r);
            assert!(lay.edit.t > lay.field.t && lay.edit.b < lay.field.b);
        }
        // Scrolling moves everything up; a narrow page keeps a usable field.
        let m = Metrics::new(96);
        let a = start_layout(&m, 1200, 800, 0, 18);
        let b = start_layout(&m, 1200, 800, 50, 18);
        assert_eq!(b.field.t, a.field.t - 50);
        let narrow = start_layout(&m, 300, 400, 0, 18);
        assert!(narrow.edit.w() >= 40);
    }

    #[test]
    fn column_is_centered_and_bounded() {
        let m = Metrics::new(96);
        let (l, r) = column(&m, 2000);
        assert_eq!(r - l, 880);
        assert_eq!(l, (2000 - 880) / 2);
        let (l, r) = column(&m, 500);
        assert_eq!((l, r), (28, 472));
    }

    #[test]
    fn download_status_text() {
        let mut d = crate::browser::downloads::new_record(1, "https://x.test/a.zip", r"C:\d\a.zip", false);
        d.received = 1024;
        d.total = 4096;
        assert!(status_line(&d).contains("of"));
        d.state = DownloadState::Failed;
        d.error = "Network error".into();
        assert_eq!(status_line(&d), "Failed: Network error");
    }
}
