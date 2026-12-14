//! Colors and DPI-scaled metrics. One dark theme: black, charcoal and grey,
//! flat fills, no gradients, shadows or animation.

/// COLORREF from RGB (0x00BBGGRR).
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// One complete set of UI colors (COLORREFs). The current palette is
/// per UI thread; [`pal`] reads it and [`set_palette`] replaces it when the
/// theme or accent color changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    /// Tab strip / title area.
    pub strip: u32,
    /// Toolbar and the selected tab, which visually belong together.
    pub toolbar: u32,
    pub tab_hover: u32,
    pub field: u32,
    pub field_border: u32,
    /// Focused fields, checked boxes and primary buttons: the accent color.
    pub field_focus: u32,
    pub divider: u32,
    pub text: u32,
    pub text_dim: u32,
    pub text_faint: u32,
    pub hover: u32,
    pub pressed: u32,
    /// Fill of checked boxes, selected radio buttons and primary buttons.
    pub selected: u32,
    /// Text and marks drawn on `selected`.
    pub selected_text: u32,
    /// The keyboard/hover item in menus and lists (neutral, never the accent).
    pub highlight: u32,
    pub close_hover: u32,
    pub progress: u32,
    pub page: u32,
    pub card: u32,
    pub card_hover: u32,
    pub button: u32,
    pub button_hover: u32,
    pub popup: u32,
    pub popup_border: u32,
    pub notice: u32,
    pub warning: u32,
    pub error: u32,
    pub private_strip: u32,
    pub private_toolbar: u32,
    /// The accent color itself, as chosen in Settings.
    pub accent: u32,
}

/// Accent colors offered in Settings: (id, name, color). "graphite" keeps the
/// neutral grey look Melon started with.
pub const ACCENTS: &[(&str, &str, u32)] = &[
    ("graphite", "Graphite", rgb(0x6a, 0x6a, 0x72)),
    ("melon", "Melon red", rgb(0xd9, 0x3f, 0x4c)),
    ("rind", "Rind green", rgb(0x2f, 0x9a, 0x4a)),
    ("blue", "Blue", rgb(0x3a, 0x78, 0xd0)),
    ("teal", "Teal", rgb(0x1f, 0x93, 0x8c)),
    ("purple", "Purple", rgb(0x86, 0x5c, 0xc8)),
    ("orange", "Orange", rgb(0xd2, 0x6e, 0x2c)),
    ("pink", "Pink", rgb(0xc8, 0x4f, 0x86)),
];

pub const DEFAULT_ACCENT: &str = "graphite";

/// The accent color for an id from [`ACCENTS`] (unknown ids: the default).
pub fn accent_color(id: &str) -> u32 {
    ACCENTS.iter().find(|a| a.0 == id).unwrap_or(&ACCENTS[0]).2
}

fn channels(c: u32) -> (u32, u32, u32) {
    (c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff)
}

/// `a` moved toward `b` by `t`/255.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let (ar, ag, ab) = channels(a);
    let (br, bg, bb) = channels(b);
    let m = |x: u32, y: u32| ((x * (255 - t) + y * t + 127) / 255) as u8;
    rgb(m(ar, br), m(ag, bg), m(ab, bb))
}

/// Relative luminance (sRGB, 0..1), for picking text on a colored fill.
pub fn luminance(c: u32) -> f32 {
    let (r, g, b) = channels(c);
    let lin = |v: u32| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

/// White marks and text on `fill` when they reach 3:1 contrast (WCAG's
/// minimum for UI components), otherwise near-black.
pub fn text_on(fill: u32) -> u32 {
    // Contrast with white is 1.05 / (L + 0.05).
    let l = luminance(fill);
    if 1.05 / (l + 0.05) >= 3.0 { rgb(0xff, 0xff, 0xff) } else { rgb(0x10, 0x10, 0x12) }
}

impl Palette {
    /// Dark theme: black, charcoal and grey, flat fills.
    pub fn dark(accent_id: &str) -> Self {
        let mut p = Self {
            dark: true,
            strip: rgb(0x17, 0x17, 0x19),
            toolbar: rgb(0x26, 0x26, 0x29),
            tab_hover: rgb(0x1f, 0x1f, 0x22),
            field: rgb(0x16, 0x16, 0x18),
            field_border: rgb(0x38, 0x38, 0x3c),
            field_focus: rgb(0x6a, 0x6a, 0x72),
            divider: rgb(0x33, 0x33, 0x37),
            text: rgb(0xe8, 0xe8, 0xea),
            text_dim: rgb(0xa0, 0xa0, 0xa6),
            text_faint: rgb(0x62, 0x62, 0x68),
            hover: rgb(0x34, 0x34, 0x38),
            pressed: rgb(0x40, 0x40, 0x45),
            selected: rgb(0x3c, 0x3c, 0x42),
            selected_text: rgb(0xe8, 0xe8, 0xea),
            highlight: rgb(0x3c, 0x3c, 0x42),
            close_hover: rgb(0xc4, 0x2b, 0x1c),
            progress: rgb(0x9a, 0x9a, 0xa2),
            page: rgb(0x1b, 0x1b, 0x1d),
            card: rgb(0x24, 0x24, 0x27),
            card_hover: rgb(0x2e, 0x2e, 0x32),
            button: rgb(0x33, 0x33, 0x37),
            button_hover: rgb(0x40, 0x40, 0x45),
            popup: rgb(0x22, 0x22, 0x25),
            popup_border: rgb(0x44, 0x44, 0x49),
            notice: rgb(0x2e, 0x2b, 0x24),
            warning: rgb(0xd8, 0xa6, 0x57),
            error: rgb(0xe0, 0x6c, 0x6c),
            private_strip: rgb(0x1d, 0x17, 0x24),
            private_toolbar: rgb(0x2a, 0x23, 0x31),
            accent: accent_color(DEFAULT_ACCENT),
        };
        p.apply_accent(accent_id);
        p
    }

    /// Light theme: white page, light grey surfaces, dark text.
    pub fn light(accent_id: &str) -> Self {
        let mut p = Self {
            dark: false,
            strip: rgb(0xe6, 0xe6, 0xea),
            toolbar: rgb(0xf7, 0xf7, 0xf9),
            tab_hover: rgb(0xdc, 0xdc, 0xe1),
            field: rgb(0xff, 0xff, 0xff),
            field_border: rgb(0xc8, 0xc8, 0xcf),
            field_focus: rgb(0x6a, 0x6a, 0x72),
            divider: rgb(0xd8, 0xd8, 0xde),
            text: rgb(0x1c, 0x1c, 0x1f),
            text_dim: rgb(0x55, 0x55, 0x5c),
            text_faint: rgb(0x8a, 0x8a, 0x92),
            hover: rgb(0xe3, 0xe3, 0xe8),
            pressed: rgb(0xd4, 0xd4, 0xda),
            selected: rgb(0xd2, 0xd2, 0xd8),
            selected_text: rgb(0x1c, 0x1c, 0x1f),
            highlight: rgb(0xdc, 0xdc, 0xe2),
            close_hover: rgb(0xc4, 0x2b, 0x1c),
            progress: rgb(0x6a, 0x6a, 0x72),
            page: rgb(0xff, 0xff, 0xff),
            card: rgb(0xf2, 0xf2, 0xf5),
            card_hover: rgb(0xe8, 0xe8, 0xec),
            button: rgb(0xe8, 0xe8, 0xec),
            button_hover: rgb(0xdc, 0xdc, 0xe1),
            popup: rgb(0xff, 0xff, 0xff),
            popup_border: rgb(0xc8, 0xc8, 0xcf),
            notice: rgb(0xfb, 0xf1, 0xd9),
            warning: rgb(0x8a, 0x5a, 0x00),
            error: rgb(0xb3, 0x26, 0x26),
            private_strip: rgb(0xe4, 0xdc, 0xee),
            private_toolbar: rgb(0xf2, 0xed, 0xf8),
            accent: accent_color(DEFAULT_ACCENT),
        };
        p.apply_accent(accent_id);
        p
    }

    pub fn new(dark: bool, accent_id: &str) -> Self {
        if dark { Self::dark(accent_id) } else { Self::light(accent_id) }
    }

    /// Graphite keeps the neutral greys; any other accent colors focus
    /// rings, checked boxes, primary buttons and the load progress bar.
    fn apply_accent(&mut self, id: &str) {
        let accent = accent_color(id);
        self.accent = accent;
        if accent == accent_color(DEFAULT_ACCENT) {
            return;
        }
        self.field_focus = accent;
        self.selected = accent;
        self.selected_text = text_on(accent);
        self.progress = accent;
    }
}

/// The theme choice in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
    /// Follows the Windows app theme (Settings > Personalization > Colors).
    System,
    /// Light by day, dark by night, at the times set in Settings.
    Auto,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 4] = [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System, ThemeMode::Auto];

    pub fn id(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
            Self::Auto => "auto",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::System => "System (follow Windows)",
            Self::Auto => "Automatic (by time of day)",
        }
    }
}

pub const MINUTES_PER_DAY: u16 = 24 * 60;

/// Whether the automatic schedule is dark at `now` (minutes after local
/// midnight): light from `light_at` until `dark_at`, dark the rest of the
/// day. Either may be the earlier one; equal times mean always dark.
pub fn auto_is_dark(now: u16, light_at: u16, dark_at: u16) -> bool {
    let (now, light_at, dark_at) = (now % MINUTES_PER_DAY, light_at % MINUTES_PER_DAY, dark_at % MINUTES_PER_DAY);
    if light_at == dark_at {
        return true;
    }
    let light = if light_at < dark_at { now >= light_at && now < dark_at } else { now >= light_at || now < dark_at };
    !light
}

/// Minutes from `now` until the automatic schedule next switches (1..=1440).
pub fn minutes_to_next_switch(now: u16, light_at: u16, dark_at: u16) -> u16 {
    let until = |t: u16| {
        let d = (t % MINUTES_PER_DAY + MINUTES_PER_DAY - now % MINUTES_PER_DAY) % MINUTES_PER_DAY;
        if d == 0 { MINUTES_PER_DAY } else { d }
    };
    until(light_at).min(until(dark_at))
}

/// Whether the UI is dark for a mode. `system_dark` is the Windows app theme
/// (None when it cannot be read: dark, Melon's original look).
pub fn resolve_dark(mode: ThemeMode, system_dark: Option<bool>, now: u16, light_at: u16, dark_at: u16) -> bool {
    match mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => system_dark.unwrap_or(true),
        ThemeMode::Auto => auto_is_dark(now, light_at, dark_at),
    }
}

/// "07:30" for 450.
pub fn format_minutes(m: u16) -> String {
    let m = m % MINUTES_PER_DAY;
    format!("{:02}:{:02}", m / 60, m % 60)
}

thread_local! {
    static CURRENT: std::cell::Cell<Palette> = std::cell::Cell::new(Palette::dark(DEFAULT_ACCENT));
}

/// The current palette of this (UI) thread.
pub fn pal() -> Palette {
    CURRENT.with(|c| c.get())
}

pub fn set_palette(p: Palette) {
    CURRENT.with(|c| c.set(p));
}

/// Segoe Fluent Icons / Segoe MDL2 Assets code points (same in both fonts).
pub mod glyph {
    pub const BACK: char = '\u{E72B}';
    pub const FORWARD: char = '\u{E72A}';
    pub const REFRESH: char = '\u{E72C}';
    pub const CANCEL: char = '\u{E711}';
    pub const ADD: char = '\u{E710}';
    pub const MENU: char = '\u{E700}';
    pub const CHEVRON_DOWN: char = '\u{E70D}';
    pub const LOCK: char = '\u{E72E}';
    pub const WARNING: char = '\u{E7BA}';
    pub const STAR: char = '\u{E734}';
    pub const STAR_FILLED: char = '\u{E735}';
    pub const SEARCH: char = '\u{E721}';
    pub const GLOBE: char = '\u{E774}';
    pub const PAGE: char = '\u{E7C3}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const HISTORY: char = '\u{E81C}';
    pub const SETTINGS: char = '\u{E713}';
    pub const DELETE: char = '\u{E74D}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const PLAY: char = '\u{E768}';
    pub const PAUSE: char = '\u{E769}';
    pub const SYNC: char = '\u{E895}';
    pub const MINIMIZE: char = '\u{E921}';
    pub const MAXIMIZE: char = '\u{E922}';
    pub const RESTORE: char = '\u{E923}';
    pub const CLOSE: char = '\u{E8BB}';
    pub const UP: char = '\u{E70E}';
    pub const CHECK: char = '\u{E73E}';
    pub const REMOVE: char = '\u{E738}';
    pub const INFO: char = '\u{E946}';
    pub const FLAG: char = '\u{E7C1}';
    pub const DIAGNOSTIC: char = '\u{E9D9}';
    pub const PROCESSES: char = '\u{E9D2}';
    pub const LINK: char = '\u{E71B}';
    pub const COPY: char = '\u{E8C8}';
}

/// Sizes in device pixels for one DPI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub dpi: u32,
    pub strip_h: i32,
    pub toolbar_h: i32,
    pub progress_h: i32,
    pub caption_button_w: i32,
    pub tab_max_w: i32,
    pub tab_min_w: i32,
    pub tab_pinned_w: i32,
    pub tab_gap: i32,
    pub button: i32,
    pub field_h: i32,
    pub engine_w: i32,
    pub icon: i32,
    pub pad: i32,
    pub notice_h: i32,
    pub findbar_h: i32,
    pub row_h: i32,
    pub font_ui: i32,
    pub font_small: i32,
    pub font_title: i32,
    pub font_icon: i32,
    pub font_icon_small: i32,
}

impl Metrics {
    pub fn new(dpi: u32) -> Self {
        let dpi = dpi.clamp(48, 960);
        let s = |v: i32| (v * dpi as i32 + 48) / 96;
        Self {
            dpi,
            strip_h: s(36),
            toolbar_h: s(40),
            progress_h: s(2).max(1),
            caption_button_w: s(46),
            tab_max_w: s(236),
            tab_min_w: s(48),
            tab_pinned_w: s(36),
            tab_gap: s(1).max(1),
            button: s(32),
            field_h: s(30),
            engine_w: s(118),
            icon: s(16),
            pad: s(8),
            notice_h: s(32),
            findbar_h: s(38),
            row_h: s(44),
            font_ui: s(13),
            font_small: s(12),
            font_title: s(22),
            font_icon: s(13),
            font_icon_small: s(10),
        }
    }

    pub fn scale(&self, v: i32) -> i32 {
        (v * self.dpi as i32 + 48) / 96
    }

    /// Height of the browser chrome above the content area.
    pub fn chrome_h(&self) -> i32 {
        self.strip_h + self.toolbar_h
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colorref_layout() {
        assert_eq!(rgb(0x12, 0x34, 0x56), 0x0056_3412);
    }

    #[test]
    fn graphite_dark_is_the_original_look_and_accents_stay_readable() {
        let p = Palette::dark(DEFAULT_ACCENT);
        assert_eq!(p.field_focus, rgb(0x6a, 0x6a, 0x72));
        assert_eq!(p.selected, rgb(0x3c, 0x3c, 0x42));
        assert_eq!(p.page, rgb(0x1b, 0x1b, 0x1d));
        let unknown = Palette::dark("no-such-accent");
        assert_eq!(unknown, p);
        for (id, _, c) in ACCENTS {
            for dark in [true, false] {
                let p = Palette::new(dark, id);
                assert_eq!(p.accent, *c);
                // Marks on the accent fill reach at least 3:1 contrast.
                let (a, b) = (luminance(p.selected) + 0.05, luminance(p.selected_text) + 0.05);
                assert!(a.max(b) / a.min(b) >= 3.0, "{id} dark={dark}");
            }
        }
        // Light: dark text on white.
        let l = Palette::light(DEFAULT_ACCENT);
        assert!(!l.dark && luminance(l.page) > 0.9 && luminance(l.text) < 0.05);
        assert_eq!(mix(rgb(0, 0, 0), rgb(255, 255, 255), 255), rgb(255, 255, 255));
        assert_eq!(text_on(rgb(255, 255, 255)), rgb(0x10, 0x10, 0x12));
        // Every accent but graphite carries white marks.
        for (id, _, c) in &ACCENTS[1..] {
            assert_eq!(text_on(*c), rgb(0xff, 0xff, 0xff), "{id}");
        }
    }

    #[test]
    fn theme_modes_and_the_automatic_schedule() {
        for m in ThemeMode::ALL {
            assert_eq!(ThemeMode::parse(m.id()), Some(m));
        }
        assert_eq!(ThemeMode::parse("sepia"), None);
        // Light 07:00-19:00.
        let (l, d) = (7 * 60, 19 * 60);
        assert!(auto_is_dark(6 * 60 + 59, l, d));
        assert!(!auto_is_dark(7 * 60, l, d));
        assert!(!auto_is_dark(18 * 60 + 59, l, d));
        assert!(auto_is_dark(19 * 60, l, d));
        // Light window across midnight (night shift): light 22:00-06:00.
        assert!(!auto_is_dark(23 * 60, 22 * 60, 6 * 60));
        assert!(!auto_is_dark(60, 22 * 60, 6 * 60));
        assert!(auto_is_dark(12 * 60, 22 * 60, 6 * 60));
        assert!(auto_is_dark(600, 480, 480));
        assert_eq!(minutes_to_next_switch(6 * 60, l, d), 60);
        assert_eq!(minutes_to_next_switch(7 * 60, l, d), 12 * 60);
        assert_eq!(minutes_to_next_switch(20 * 60, l, d), 11 * 60);
        assert_eq!(minutes_to_next_switch(5, 5, 5), MINUTES_PER_DAY);
        assert!(!resolve_dark(ThemeMode::Light, Some(true), 0, l, d));
        assert!(resolve_dark(ThemeMode::Dark, Some(false), 0, l, d));
        assert!(!resolve_dark(ThemeMode::System, Some(false), 0, l, d));
        assert!(resolve_dark(ThemeMode::System, None, 0, l, d));
        assert!(!resolve_dark(ThemeMode::Auto, None, 12 * 60, l, d));
        assert_eq!(format_minutes(450), "07:30");
        assert_eq!(format_minutes(1440 + 5), "00:05");
    }

    #[test]
    fn metrics_scale() {
        let m = Metrics::new(96);
        assert_eq!(m.strip_h, 36);
        let m2 = Metrics::new(192);
        assert_eq!(m2.strip_h, 72);
        assert_eq!(m2.scale(1), 2);
        let m15 = Metrics::new(144);
        assert_eq!(m15.toolbar_h, 60);
    }
}
