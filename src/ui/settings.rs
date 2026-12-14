//! The settings page: appearance (theme, accent color), default and custom
//! search engines, privacy and startup options, data clearing and version
//! information.

use super::gdi::{self, Align, Rect};
use super::pages::{PageCtx, button, button_width, column, header_top};
use super::theme::{self, ACCENTS, Metrics, ThemeMode, glyph, pal};
use super::Action;
use crate::search::SearchEngines;

pub struct SettingsView<'a> {
    pub theme: ThemeMode,
    pub accent: &'a str,
    pub auto_light: u16,
    pub auto_dark: u16,
    /// What the Windows app theme is now (None: unknown).
    pub system_dark: Option<bool>,
    /// Whether the UI is dark now.
    pub dark_now: bool,
    pub engines: &'a SearchEngines,
    pub remember_history: bool,
    pub offer_restore: bool,
    pub add_error: &'a str,
    pub status: &'a str,
    pub about: &'a [String],
}

/// Vertical positions in page coordinates (before scrolling), shared by
/// painting and by the placement of the two EDIT controls.
#[derive(Clone, Copy, Debug)]
struct Positions {
    appearance_title: i32,
    theme_rows: i32,
    auto_times: i32,
    accent: i32,
    search_title: i32,
    engines: i32,
    add_title: i32,
    name_field: i32,
    url_field: i32,
    add_button: i32,
    privacy_title: i32,
    history_toggle: i32,
    clear_buttons: i32,
    status: i32,
    startup_title: i32,
    restore_toggle: i32,
    about_title: i32,
    about: i32,
}

fn positions(m: &Metrics, engine_count: usize) -> Positions {
    let s = |v| m.scale(v);
    let row = s(36);
    let section_gap = s(36);
    let title_h = s(32);
    let appearance_title = header_top(m) + s(40) + s(16);
    let theme_rows = appearance_title + title_h;
    let auto_times = theme_rows + row * ThemeMode::ALL.len() as i32 + s(4);
    let accent = auto_times + row + s(12);
    let search_title = accent + row + section_gap;
    let engines = search_title + title_h;
    let add_title = engines + row * engine_count as i32 + s(20);
    let name_field = add_title + s(28);
    let url_field = name_field + m.field_h + s(10);
    let add_button = url_field + m.field_h + s(12);
    let privacy_title = add_button + s(32) + s(28) + section_gap;
    let history_toggle = privacy_title + title_h;
    let clear_buttons = history_toggle + row + s(8);
    let status = clear_buttons + s(32) + s(6);
    let startup_title = status + s(28) + section_gap;
    let restore_toggle = startup_title + title_h;
    let about_title = restore_toggle + row + section_gap;
    let about = about_title + title_h;
    Positions {
        appearance_title,
        theme_rows,
        auto_times,
        accent,
        search_title,
        engines,
        add_title,
        name_field,
        url_field,
        add_button,
        privacy_title,
        history_toggle,
        clear_buttons,
        status,
        startup_title,
        restore_toggle,
        about_title,
        about,
    }
}

fn label_w(m: &Metrics) -> i32 {
    m.scale(130)
}

/// EDIT control rects for the custom engine name and URL template.
pub fn edit_rects(m: &Metrics, width: i32, scroll: i32, edit_h: i32, engine_count: usize) -> (Rect, Rect) {
    let p = positions(m, engine_count);
    let (l, r) = column(m, width);
    let fl = l + label_w(m);
    let fr = r.min(fl + m.scale(560));
    let inner = |y: i32| {
        let y = y - scroll;
        Rect::new(fl + m.scale(8), y + (m.field_h - edit_h) / 2, fr - m.scale(8), y + (m.field_h + edit_h) / 2)
    };
    (inner(p.name_field), inner(p.url_field))
}

fn section_title(ctx: &mut PageCtx, y: i32, title: &str) {
    let (l, r) = column(ctx.m, ctx.width);
    gdi::text(ctx.dc, Rect::new(l, y, r, y + ctx.m.scale(28)), title, ctx.fonts.ui_bold, pal().text, Align::Left);
}

fn radio(ctx: &mut PageCtx, y: i32, label: &str, detail: &str, on: bool, action: Action) {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let row = m.scale(36);
    let rr = Rect::new(l, y, r, y + row);
    if ctx.ptr.is_hover(&action) {
        gdi::fill(ctx.dc, rr, pal().card);
    }
    let dot = Rect::xywh(l + m.scale(8), y + (row - m.scale(18)) / 2, m.scale(18), m.scale(18));
    gdi::fill(ctx.dc, dot, if on { pal().selected } else { pal().field });
    gdi::frame(ctx.dc, dot, if on { pal().field_focus } else { pal().field_border });
    if on {
        gdi::fill(ctx.dc, dot.inset(m.scale(5), m.scale(5)), pal().selected_text);
    }
    let name_r = Rect::new(dot.r + m.scale(12), y, l + m.scale(300), y + row);
    gdi::text(ctx.dc, name_r, label, ctx.fonts.ui, pal().text, Align::Left);
    if !detail.is_empty() {
        gdi::text(ctx.dc, Rect::new(name_r.r, y, r, y + row), detail, ctx.fonts.small, pal().text_faint, Align::Left);
    }
    ctx.hits.add(rr, action);
}

/// Small square button with a glyph (the -/+ of the automatic times).
fn step_button(ctx: &mut PageCtx, r: Rect, g: char, action: Action, enabled: bool) {
    let bg = if !enabled {
        pal().card
    } else if ctx.ptr.is_pressed(&action) {
        pal().pressed
    } else if ctx.ptr.is_hover(&action) {
        pal().button_hover
    } else {
        pal().button
    };
    gdi::fill(ctx.dc, r, bg);
    gdi::glyph(ctx.dc, r, g, ctx.fonts.icon_small, if enabled { pal().text } else { pal().text_faint });
    if enabled {
        ctx.hits.add(r, action);
    }
}

fn paint_appearance(ctx: &mut PageCtx, v: &SettingsView, p: &Positions) {
    let m = ctx.m;
    let s = ctx.scroll;
    let (l, r) = column(m, ctx.width);
    let row = m.scale(36);
    section_title(ctx, p.appearance_title - s, "Appearance");
    for (i, mode) in ThemeMode::ALL.into_iter().enumerate() {
        let detail = match mode {
            ThemeMode::System => match v.system_dark {
                Some(true) => "Windows uses dark mode".to_owned(),
                Some(false) => "Windows uses light mode".to_owned(),
                None => "Windows' setting could not be read: dark".to_owned(),
            },
            ThemeMode::Auto if v.theme == ThemeMode::Auto => {
                format!("{} now", if v.dark_now { "Dark" } else { "Light" })
            }
            _ => String::new(),
        };
        let y = p.theme_rows - s + row * i as i32;
        radio(ctx, y, mode.label(), &detail, v.theme == mode, Action::SetTheme(mode));
    }

    // Automatic switching times, active in Automatic mode.
    let auto = v.theme == ThemeMode::Auto;
    let y = p.auto_times - s;
    let mut x = l + m.scale(38);
    let b = m.scale(26);
    let by = y + (row - b) / 2;
    for (dark, label, at) in [(false, "Light from", v.auto_light), (true, "Dark from", v.auto_dark)] {
        let lw = gdi::measure(label, ctx.fonts.ui) + m.scale(10);
        gdi::text(ctx.dc, Rect::xywh(x, y, lw, row), label, ctx.fonts.ui, if auto { pal().text_dim } else { pal().text_faint }, Align::Left);
        x += lw;
        step_button(ctx, Rect::xywh(x, by, b, b), glyph::REMOVE, Action::ShiftAutoTime { dark, minutes: -30 }, auto);
        x += b;
        let tw = m.scale(58);
        gdi::text(ctx.dc, Rect::xywh(x, y, tw, row), &theme::format_minutes(at), ctx.fonts.ui, if auto { pal().text } else { pal().text_faint }, Align::Center);
        x += tw;
        step_button(ctx, Rect::xywh(x, by, b, b), glyph::ADD, Action::ShiftAutoTime { dark, minutes: 30 }, auto);
        x += b + m.scale(28);
    }

    // Accent color swatches.
    let y = p.accent - s;
    let lw = label_w(m);
    gdi::text(ctx.dc, Rect::new(l + m.scale(8), y, l + lw, y + row), "Accent color", ctx.fonts.ui, pal().text, Align::Left);
    let sw = m.scale(24);
    let gap = m.scale(10);
    let mut x = l + lw;
    let mut name = "";
    for (id, label, color) in ACCENTS {
        let rr = Rect::xywh(x, y + (row - sw) / 2, sw, sw);
        let action = Action::SetAccent(id);
        let on = v.accent == *id;
        if on || ctx.ptr.is_hover(&action) {
            gdi::frame(ctx.dc, rr.inset(-m.scale(3), -m.scale(3)), if on { pal().text } else { pal().text_faint });
        }
        gdi::fill(ctx.dc, rr, *color);
        if on {
            gdi::glyph(ctx.dc, rr, glyph::CHECK, ctx.fonts.icon_small, theme::text_on(*color));
        }
        if on && name.is_empty() || ctx.ptr.is_hover(&action) {
            name = label;
        }
        ctx.hits.add(rr.inset(-m.scale(4), -m.scale(4)), action);
        x += sw + gap;
    }
    gdi::text(ctx.dc, Rect::new(x + m.scale(8), y, r, y + row), name, ctx.fonts.small, pal().text_dim, Align::Left);
}

fn toggle(ctx: &mut PageCtx, y: i32, label: &str, on: bool, action: Action) {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let rr = Rect::new(l, y, r, y + m.scale(36));
    if ctx.ptr.is_hover(&action) {
        gdi::fill(ctx.dc, rr, pal().card);
    }
    let bx = Rect::xywh(l + m.scale(8), y + (rr.h() - m.scale(18)) / 2, m.scale(18), m.scale(18));
    gdi::fill(ctx.dc, bx, if on { pal().selected } else { pal().field });
    gdi::frame(ctx.dc, bx, if on { pal().field_focus } else { pal().field_border });
    if on {
        gdi::glyph(ctx.dc, bx, glyph::CHECK, ctx.fonts.icon_small, pal().selected_text);
    }
    gdi::text(ctx.dc, Rect::new(bx.r + m.scale(12), rr.t, rr.r, rr.b), label, ctx.fonts.ui, pal().text, Align::Left);
    ctx.hits.add(rr, action);
}

pub fn paint(ctx: &mut PageCtx, v: &SettingsView) -> i32 {
    let m = ctx.m;
    let s = ctx.scroll;
    let (l, r) = column(m, ctx.width);
    let p = positions(m, v.engines.all().len());
    let ty = header_top(m) - s;
    gdi::text(ctx.dc, Rect::new(l, ty, r, ty + m.scale(40)), "Settings", ctx.fonts.title, pal().text, Align::Left);

    paint_appearance(ctx, v, &p);

    // Search engines.
    section_title(ctx, p.search_title - s, "Default search engine");
    let default_id = v.engines.default_engine().id.clone();
    let row = m.scale(36);
    for (i, e) in v.engines.all().iter().enumerate() {
        let y = p.engines - s + row * i as i32;
        let rr = Rect::new(l, y, r, y + row);
        let pick = Action::SetSearchEngine(e.id.clone());
        let remove = Action::RemoveEngine(e.id.clone());
        if ctx.ptr.is_hover(&pick) || ctx.ptr.is_hover(&remove) {
            gdi::fill(ctx.dc, rr, pal().card);
        }
        ctx.hits.add(rr, pick);
        let dot = Rect::xywh(l + m.scale(8), y + (row - m.scale(18)) / 2, m.scale(18), m.scale(18));
        let on = e.id == default_id;
        gdi::fill(ctx.dc, dot, if on { pal().selected } else { pal().field });
        gdi::frame(ctx.dc, dot, if on { pal().field_focus } else { pal().field_border });
        if on {
            gdi::fill(ctx.dc, dot.inset(m.scale(5), m.scale(5)), pal().selected_text);
        }
        let name_r = Rect::new(dot.r + m.scale(12), y, l + m.scale(260), y + row);
        gdi::text(ctx.dc, name_r, &e.name, ctx.fonts.ui, pal().text, Align::Left);
        let tpl_r = Rect::new(name_r.r, y, r - m.scale(44), y + row);
        gdi::text(ctx.dc, tpl_r, &e.template, ctx.fonts.small, pal().text_faint, Align::Left);
        if !e.builtin {
            let dr = Rect::xywh(r - m.scale(36), y + (row - m.scale(28)) / 2, m.scale(28), m.scale(28));
            if let Some(bg) = ctx.ptr.button_bg(&remove) {
                gdi::fill(ctx.dc, dr, bg);
            }
            gdi::glyph(ctx.dc, dr, glyph::DELETE, ctx.fonts.icon, pal().text_dim);
            ctx.hits.add(dr, remove);
        }
    }

    section_title(ctx, p.add_title - s, "Add a search engine");
    let fl = l + label_w(m);
    let fr = r.min(fl + m.scale(560));
    for (y, label) in [(p.name_field, "Name"), (p.url_field, "URL")] {
        let y = y - s;
        gdi::text(ctx.dc, Rect::new(l + m.scale(8), y, fl, y + m.field_h), label, ctx.fonts.ui, pal().text_dim, Align::Left);
        let f = Rect::new(fl, y, fr, y + m.field_h);
        gdi::fill(ctx.dc, f, pal().field);
        gdi::frame(ctx.dc, f, pal().field_border);
    }
    let by = p.add_button - s;
    let bw = button_width(ctx, "Add");
    button(ctx, Rect::xywh(fl, by, bw, m.scale(32)), "Add", Action::AddEngine, false);
    let note_r = Rect::new(fl + bw + m.scale(14), by, fr, by + m.scale(32));
    if v.add_error.is_empty() {
        gdi::text(ctx.dc, note_r, "Use {searchTerms} where the query goes. HTTPS only.", ctx.fonts.small, pal().text_faint, Align::Left);
    } else {
        gdi::text(ctx.dc, note_r, v.add_error, ctx.fonts.small, pal().error, Align::Left);
    }

    // Privacy.
    section_title(ctx, p.privacy_title - s, "Privacy");
    toggle(ctx, p.history_toggle - s, "Save browsing history", v.remember_history, Action::ToggleRememberHistory);
    let mut x = l;
    let cy = p.clear_buttons - s;
    for (label, action) in [
        ("Clear history", Action::ClearHistory),
        ("Clear cookies and site data", Action::ClearCookies),
        ("Clear cache", Action::ClearCache),
    ] {
        let w = button_width(ctx, label);
        button(ctx, Rect::xywh(x, cy, w, m.scale(32)), label, action, false);
        x += w + m.scale(8);
    }
    if !v.status.is_empty() {
        let sy = p.status - s;
        gdi::text(ctx.dc, Rect::new(l, sy, r, sy + m.scale(28)), v.status, ctx.fonts.small, pal().text_dim, Align::Left);
    }

    // Startup.
    section_title(ctx, p.startup_title - s, "Startup");
    toggle(ctx, p.restore_toggle - s, "Offer to restore the previous session on the new tab page", v.offer_restore, Action::ToggleOfferRestore);

    // About.
    section_title(ctx, p.about_title - s, "About");
    let mut y = p.about - s;
    for line in v.about {
        gdi::text(ctx.dc, Rect::new(l + m.scale(8), y, r, y + m.scale(24)), line, ctx.fonts.small, pal().text_dim, Align::Left);
        y += m.scale(24);
    }
    y + s + m.scale(32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_do_not_overlap_and_edits_follow_scroll() {
        let m = Metrics::new(96);
        let p = positions(&m, 7);
        let ys = [
            p.appearance_title,
            p.theme_rows,
            p.auto_times,
            p.accent,
            p.search_title,
            p.engines,
            p.add_title,
            p.name_field,
            p.url_field,
            p.add_button,
            p.privacy_title,
            p.history_toggle,
            p.clear_buttons,
            p.status,
            p.startup_title,
            p.restore_toggle,
            p.about_title,
            p.about,
        ];
        assert!(ys.windows(2).all(|w| w[0] < w[1]));
        let (a, b) = edit_rects(&m, 1200, 0, 20, 7);
        let (a2, _) = edit_rects(&m, 1200, 100, 20, 7);
        assert!(a.b <= b.t);
        assert_eq!(a.t - a2.t, 100);
    }
}
