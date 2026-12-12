//! Colors and DPI-scaled metrics. One dark theme: black, charcoal and grey,
//! flat fills, no gradients, shadows or animation.

/// COLORREF from RGB (0x00BBGGRR).
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

pub mod color {
    use super::rgb;

    /// Tab strip / title area.
    pub const STRIP: u32 = rgb(0x17, 0x17, 0x19);
    /// Toolbar and the selected tab, which visually belong together.
    pub const TOOLBAR: u32 = rgb(0x26, 0x26, 0x29);
    pub const TAB_HOVER: u32 = rgb(0x1f, 0x1f, 0x22);
    pub const FIELD: u32 = rgb(0x16, 0x16, 0x18);
    pub const FIELD_BORDER: u32 = rgb(0x38, 0x38, 0x3c);
    pub const FIELD_FOCUS: u32 = rgb(0x6a, 0x6a, 0x72);
    pub const DIVIDER: u32 = rgb(0x33, 0x33, 0x37);
    pub const TEXT: u32 = rgb(0xe8, 0xe8, 0xea);
    pub const TEXT_DIM: u32 = rgb(0xa0, 0xa0, 0xa6);
    pub const TEXT_FAINT: u32 = rgb(0x62, 0x62, 0x68);
    pub const HOVER: u32 = rgb(0x34, 0x34, 0x38);
    pub const PRESSED: u32 = rgb(0x40, 0x40, 0x45);
    pub const SELECTED: u32 = rgb(0x3c, 0x3c, 0x42);
    pub const CLOSE_HOVER: u32 = rgb(0xc4, 0x2b, 0x1c);
    pub const PROGRESS: u32 = rgb(0x9a, 0x9a, 0xa2);
    pub const PAGE: u32 = rgb(0x1b, 0x1b, 0x1d);
    pub const CARD: u32 = rgb(0x24, 0x24, 0x27);
    pub const CARD_HOVER: u32 = rgb(0x2e, 0x2e, 0x32);
    pub const BUTTON: u32 = rgb(0x33, 0x33, 0x37);
    pub const BUTTON_HOVER: u32 = rgb(0x40, 0x40, 0x45);
    pub const POPUP: u32 = rgb(0x22, 0x22, 0x25);
    pub const POPUP_BORDER: u32 = rgb(0x44, 0x44, 0x49);
    pub const NOTICE: u32 = rgb(0x2e, 0x2b, 0x24);
    pub const WARNING: u32 = rgb(0xd8, 0xa6, 0x57);
    pub const ERROR: u32 = rgb(0xe0, 0x6c, 0x6c);
    pub const PRIVATE_STRIP: u32 = rgb(0x1d, 0x17, 0x24);
    pub const PRIVATE_TOOLBAR: u32 = rgb(0x2a, 0x23, 0x31);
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
