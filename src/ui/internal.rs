//! Melon's own information pages: melon://about, melon://diagnostics,
//! melon://flags and melon://processes. Like the other built-in pages they
//! are drawn natively; each painter records its hits and returns the
//! content height for scrolling.

use super::gdi::{self, Align, Logo, Rect};
use super::pages::{PageCtx, button, button_width, column, header_top, row_hover, title_row};
use super::theme::{glyph, pal};
use super::Action;
use crate::config::Flag;
use crate::performance::format_bytes;
use crate::search::InternalPage;

/// Melon's source code and issue tracker.
pub const GITHUB_URL: &str = "https://github.com/Lacimaci01/melon";
pub const ISSUES_URL: &str = "https://github.com/Lacimaci01/melon/issues";

/// A titled group of label/value rows (About, Diagnostics).
pub struct Section {
    pub title: String,
    pub rows: Vec<(String, String)>,
}

impl Section {
    pub fn new(title: &str) -> Self {
        Self { title: title.to_owned(), rows: Vec::new() }
    }

    pub fn row(mut self, label: &str, value: impl Into<String>) -> Self {
        self.rows.push((label.to_owned(), value.into()));
        self
    }
}

/// Plain-text form of the sections (the copied diagnostics report).
pub fn sections_text(heading: &str, sections: &[Section]) -> String {
    let mut out = format!("{heading}\r\n");
    for s in sections {
        out.push_str(&format!("\r\n[{}]\r\n", s.title));
        for (label, value) in &s.rows {
            out.push_str(&format!("{label}: {value}\r\n"));
        }
    }
    out
}

fn paint_sections(ctx: &mut PageCtx, mut y: i32, sections: &[Section]) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let label_w = m.scale(200);
    let row = m.scale(28);
    for s in sections {
        gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(32)), &s.title, ctx.fonts.ui_bold, pal().text, Align::Left);
        y += m.scale(34);
        for (i, (label, value)) in s.rows.iter().enumerate() {
            if y + row >= 0 && y <= ctx.height {
                let rr = Rect::new(l, y, r, y + row);
                if i % 2 == 0 {
                    gdi::fill(ctx.dc, rr, pal().card);
                }
                gdi::text(ctx.dc, Rect::new(l + m.scale(10), y, l + label_w, y + row), label, ctx.fonts.small, pal().text_dim, Align::Left);
                gdi::text(ctx.dc, Rect::new(l + label_w, y, r - m.scale(10), y + row), value, ctx.fonts.small, pal().text, Align::Left);
            }
            y += row;
        }
        y += m.scale(24);
    }
    y
}

/// A link-style row: glyph, label and the address it opens.
fn link_row(ctx: &mut PageCtx, y: i32, g: char, label: &str, detail: &str, action: Action) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let h = m.scale(40);
    let rr = Rect::new(l, y, r, y + h);
    if row_hover(ctx, &[&action]) {
        gdi::fill(ctx.dc, rr, pal().card);
    }
    gdi::glyph(ctx.dc, Rect::xywh(l + m.scale(8), y, m.scale(20), h), g, ctx.fonts.icon, pal().text_dim);
    let mid = l + m.scale(260);
    gdi::text(ctx.dc, Rect::new(l + m.scale(40), y, mid, y + h), label, ctx.fonts.ui, pal().text, Align::Left);
    gdi::text(ctx.dc, Rect::new(mid, y, r - m.scale(10), y + h), detail, ctx.fonts.small, pal().text_dim, Align::Left);
    ctx.hits.add(rr, action);
    y + h
}

/* ---------------- melon://about ---------------- */

pub struct AboutView<'a> {
    pub logo: Option<&'a Logo>,
    pub version: &'a str,
    /// "Gecko 153.9.0", or the engine's state when not connected.
    pub engine: &'a str,
    pub sections: &'a [Section],
}

pub fn paint_about(ctx: &mut PageCtx, v: &AboutView) -> i32 {
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let mut y = header_top(m) - ctx.scroll;
    // The new tab page's logo, at the size it was loaded (no rescaling).
    let logo_h = v.logo.map_or(m.scale(72), |lg| lg.size);
    let text_l = if let Some(lg) = v.logo {
        lg.draw(ctx.dc, l, y);
        l + lg.size + m.scale(20)
    } else {
        l
    };
    let ty = y + (logo_h - m.scale(68)) / 2;
    gdi::text(ctx.dc, Rect::new(text_l, ty, r, ty + m.scale(40)), "Melon", ctx.fonts.title, pal().text, Align::Left);
    let line = format!("Version {} (64-bit) \u{00b7} {}", v.version, v.engine);
    gdi::text(ctx.dc, Rect::new(text_l, ty + m.scale(42), r, ty + m.scale(66)), &line, ctx.fonts.ui, pal().text_dim, Align::Left);
    y += logo_h + m.scale(20);

    let blurb = "A fast, minimal web browser for Windows, built in Rust on Mozilla's Gecko engine.";
    gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(28)), blurb, ctx.fonts.ui, pal().text, Align::Left);
    y += m.scale(40);

    y = link_row(ctx, y, glyph::LINK, "Source code on GitHub", "github.com/Lacimaci01/melon", Action::GoNewTab(GITHUB_URL.to_owned()));
    y = link_row(ctx, y, glyph::WARNING, "Report a problem", "github.com/Lacimaci01/melon/issues", Action::GoNewTab(ISSUES_URL.to_owned()));
    for page in [InternalPage::Diagnostics, InternalPage::Processes, InternalPage::Flags] {
        let g = match page {
            InternalPage::Diagnostics => glyph::DIAGNOSTIC,
            InternalPage::Processes => glyph::PROCESSES,
            _ => glyph::FLAG,
        };
        y = link_row(ctx, y, g, page.title(), page.url(), Action::OpenPage(page));
    }
    y += m.scale(24);
    y = paint_sections(ctx, y, v.sections);
    let legal = "Melon is free software under the GNU GPL v3. Gecko is \u{00a9} Mozilla and contributors, under the Mozilla Public License 2.0.";
    gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(24)), legal, ctx.fonts.small, pal().text_faint, Align::Left);
    y + m.scale(24) + ctx.scroll + m.scale(24)
}

/* ---------------- melon://diagnostics ---------------- */

pub fn paint_diagnostics(ctx: &mut PageCtx, sections: &[Section], status: &str) -> i32 {
    let mut y = title_row(ctx, "Diagnostics", &[("Copy report", Action::CopyDiagnostics)]);
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let note = if status.is_empty() {
        "A snapshot of Melon's state for bug reports. It contains file paths but no browsing data."
    } else {
        status
    };
    gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(24)), note, ctx.fonts.small, pal().text_dim, Align::Left);
    y += m.scale(40);
    paint_sections(ctx, y, sections) + ctx.scroll
}

/* ---------------- melon://flags ---------------- */

pub struct FlagRow {
    pub flag: &'static Flag,
    /// The choice in Melon's settings (None: engine default).
    pub choice: Option<bool>,
    /// What the engine reports now: Some(on), or None when unknown.
    pub engine: Option<bool>,
}

/// Segmented Default / On / Off control; returns its left edge.
fn choice_control(ctx: &mut PageCtx, right: i32, y: i32, id: &'static str, choice: Option<bool>) -> i32 {
    let m = ctx.m;
    let h = m.scale(30);
    let options = [("Default", None), ("On", Some(true)), ("Off", Some(false))];
    let widths: Vec<i32> = options.iter().map(|(label, _)| button_width(ctx, label).max(m.scale(56))).collect();
    let total: i32 = widths.iter().sum();
    let mut x = right - total;
    let left = x;
    for ((label, value), w) in options.iter().zip(widths) {
        let r = Rect::xywh(x, y, w, h);
        let action = Action::SetFlag(id, *value);
        let on = choice == *value;
        let bg = if on {
            pal().selected
        } else if ctx.ptr.is_pressed(&action) {
            pal().pressed
        } else if ctx.ptr.is_hover(&action) {
            pal().button_hover
        } else {
            pal().button
        };
        gdi::fill(ctx.dc, r, bg);
        gdi::text(ctx.dc, r, label, ctx.fonts.small, if on { pal().selected_text } else { pal().text }, Align::Center);
        ctx.hits.add(r, action);
        x += w;
    }
    gdi::frame(ctx.dc, Rect::new(left, y, right, y + h), pal().field_border);
    left
}

pub fn paint_flags(ctx: &mut PageCtx, rows: &[FlagRow], connected: bool) -> i32 {
    let mut y = title_row(ctx, "Experimental features", &[("Reset all", Action::SetFlag("", None))]);
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    let warn = "These switch Gecko features on or off. They can break websites or slow Melon down. \"Default\" keeps the engine's own setting.";
    gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(24)), warn, ctx.fonts.small, pal().warning, Align::Left);
    y += m.scale(40);
    let row_h = m.scale(84);
    for row in rows {
        let f = row.flag;
        let rr = Rect::new(l, y, r, y + row_h - m.scale(8));
        gdi::fill(ctx.dc, rr, pal().card);
        let control_l = choice_control(ctx, rr.r - m.scale(14), rr.t + (rr.h() - m.scale(30)) / 2, f.id, row.choice);
        let tl = rr.l + m.scale(14);
        let tr = control_l - m.scale(16);
        gdi::text(ctx.dc, Rect::new(tl, rr.t + m.scale(8), tr, rr.t + m.scale(30)), f.title, ctx.fonts.ui_bold, pal().text, Align::Left);
        gdi::text(ctx.dc, Rect::new(tl, rr.t + m.scale(30), tr, rr.t + m.scale(50)), f.description, ctx.fonts.small, pal().text_dim, Align::Left);
        let state = match (connected, row.engine) {
            (false, _) => "engine not connected".to_owned(),
            (true, Some(on)) => format!("now {}", if on { "on" } else { "off" }),
            (true, None) => "now: other value".to_owned(),
        };
        let mut meta = format!("{} \u{00b7} {state}", f.pref);
        if f.restart {
            meta.push_str(" \u{00b7} takes effect the next time Melon starts");
        }
        gdi::text(ctx.dc, Rect::new(tl, rr.t + m.scale(50), tr, rr.t + m.scale(70)), &meta, ctx.fonts.small, pal().text_faint, Align::Left);
        y += row_h;
    }
    y + ctx.scroll + m.scale(16)
}

/* ---------------- melon://processes ---------------- */

pub struct ProcRow {
    pub name: String,
    pub detail: String,
    pub pid: u32,
    pub memory: u64,
    /// Percent of the whole machine's CPU since the previous sample.
    pub cpu: Option<f32>,
    pub killable: bool,
    /// Indented under the engine's main process.
    pub child: bool,
}

pub fn paint_processes(ctx: &mut PageCtx, rows: &[ProcRow], note: &str) -> i32 {
    let mut y = title_row(ctx, "Processes", &[]);
    let m = ctx.m;
    let (l, r) = column(m, ctx.width);
    gdi::text(ctx.dc, Rect::new(l, y, r, y + m.scale(24)), note, ctx.fonts.small, pal().text_dim, Align::Left);
    y += m.scale(36);

    // Columns: name+detail | PID | memory | CPU | action.
    let action_w = m.scale(110);
    let cpu_w = m.scale(70);
    let mem_w = m.scale(90);
    let pid_w = m.scale(70);
    let x_action = r - action_w;
    let x_cpu = x_action - cpu_w;
    let x_mem = x_cpu - mem_w;
    let x_pid = x_mem - pid_w;
    let head_h = m.scale(28);
    for (x0, x1, label, align) in [
        (l + m.scale(10), x_pid, "Process", Align::Left),
        (x_pid, x_mem - m.scale(10), "PID", Align::Right),
        (x_mem, x_cpu - m.scale(10), "Memory", Align::Right),
        (x_cpu, x_action - m.scale(10), "CPU", Align::Right),
    ] {
        gdi::text(ctx.dc, Rect::new(x0, y, x1, y + head_h), label, ctx.fonts.small, pal().text_faint, align);
    }
    y += head_h;
    gdi::fill(ctx.dc, Rect::new(l, y - 1, r, y), pal().divider);

    let row_h = m.scale(44);
    for p in rows {
        if y + row_h >= 0 && y <= ctx.height {
            let rr = Rect::new(l, y, r, y + row_h);
            let kill = Action::KillProcess(p.pid);
            if p.killable && row_hover(ctx, &[&kill]) {
                gdi::fill(ctx.dc, rr, pal().card);
            }
            let nl = l + m.scale(if p.child { 30 } else { 10 });
            gdi::text(ctx.dc, Rect::new(nl, y + m.scale(4), x_pid, y + m.scale(24)), &p.name, ctx.fonts.ui, pal().text, Align::Left);
            gdi::text(ctx.dc, Rect::new(nl, y + m.scale(24), x_pid, y + row_h - m.scale(2)), &p.detail, ctx.fonts.small, pal().text_dim, Align::Left);
            gdi::text(ctx.dc, Rect::new(x_pid, y, x_mem - m.scale(10), y + row_h), &p.pid.to_string(), ctx.fonts.small, pal().text_dim, Align::Right);
            gdi::text(ctx.dc, Rect::new(x_mem, y, x_cpu - m.scale(10), y + row_h), &format_bytes(p.memory), ctx.fonts.small, pal().text, Align::Right);
            let cpu = p.cpu.map_or_else(|| "\u{2013}".to_owned(), |c| format!("{c:.1}%"));
            gdi::text(ctx.dc, Rect::new(x_cpu, y, x_action - m.scale(10), y + row_h), &cpu, ctx.fonts.small, pal().text, Align::Right);
            if p.killable {
                let label = "End process";
                let bw = button_width(ctx, label).min(action_w);
                button(ctx, Rect::xywh(r - bw, y + (row_h - m.scale(28)) / 2, bw, m.scale(28)), label, kill, false);
            }
        }
        y += row_h;
        gdi::fill(ctx.dc, Rect::new(l, y - 1, r, y), pal().divider);
    }
    y + ctx.scroll + m.scale(24)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_text_has_every_row() {
        let s = vec![Section::new("App").row("Version", "0.1.0").row("PID", "42"), Section::new("Engine").row("State", "running")];
        let t = sections_text("Melon diagnostics", &s);
        assert!(t.starts_with("Melon diagnostics\r\n"));
        assert!(t.contains("[App]\r\nVersion: 0.1.0\r\nPID: 42\r\n"));
        assert!(t.contains("[Engine]\r\nState: running\r\n"));
    }

    #[test]
    fn github_links_point_at_the_repository() {
        assert!(GITHUB_URL.starts_with("https://github.com/"));
        assert!(ISSUES_URL.starts_with(GITHUB_URL));
    }
}
