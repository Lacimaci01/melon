//! Light / dark theme, accent color and the engine preferences that follow
//! them (and melon://flags).
//!
//! The UI palette is a per-thread value (`theme::pal`). `apply_theme`
//! resolves the mode in Settings (Light, Dark, System, Automatic) to light or
//! dark, swaps the palette when it changed, repaints every window and tells
//! the engine, which switches pages' `prefers-color-scheme` and its own
//! widgets (the `<select>` dropdown, form controls) with it.

use std::ptr::null;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{InvalidateRect, RDW_ALLCHILDREN, RDW_INVALIDATE, RedrawWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use super::{App, TIMER_THEME};
use crate::browser::engine::{Command, PrefValue};
use crate::config::FLAGS;
use crate::platform::windows::{local_minutes_now, system_prefers_dark};
use crate::ui::theme::{self, Palette, ThemeMode, pal};

/// Longest wait between checks of the automatic schedule. The timer is
/// re-armed for the exact switch time, but a clock change or sleep can skew
/// a long timer, so it never waits longer than this.
const MAX_THEME_TIMER_MS: u32 = 60 * 60 * 1000;

/// Preferences that carry the theme into the engine.
pub(crate) const PREF_THEME_DARK: &str = "melon.theme.dark";
const PREF_CONTENT_SCHEME: &str = "layout.css.prefers-color-scheme.content-override";
const PREF_SYSTEM_DARK: &str = "ui.systemUsesDarkTheme";
/// Off by default in this runtime: page form controls then use Gecko's
/// fixed stand-in blue and ignore `ui.accentcolor`.
const PREF_USE_ACCENT: &str = "widget.non-native-theme.use-theme-accent";
const PREF_ACCENT: &str = "ui.accentcolor";
const PREF_ACCENT_TEXT: &str = "ui.accentcolortext";

/// Window frame colors from the current palette (Windows 11 draws the
/// 1px border and the caption in them; Windows 10 ignores them).
pub(crate) fn apply_frame_colors(hwnd: HWND, private: bool) {
    let p = pal();
    // SAFETY: attribute values of the documented sizes.
    unsafe {
        let dark: i32 = i32::from(p.dark);
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, &dark as *const i32 as *const _, 4);
        let border: u32 = p.divider;
        DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR as u32, &border as *const u32 as *const _, 4);
        let caption: u32 = if private { p.private_strip } else { p.strip };
        DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR as u32, &caption as *const u32 as *const _, 4);
    }
}

fn hex(c: u32) -> String {
    format!("#{:02x}{:02x}{:02x}", c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff)
}

impl App {
    /// Whether the UI is dark now, for the mode in Settings.
    pub(crate) fn theme_is_dark(&self) -> bool {
        let s = &self.settings;
        let system = if s.theme == ThemeMode::System { system_prefers_dark() } else { None };
        theme::resolve_dark(s.theme, system, local_minutes_now(), s.auto_light, s.auto_dark)
    }

    /// Engine preferences for the current palette: (set, reset to default).
    fn theme_prefs(&self) -> (Vec<(String, PrefValue)>, Vec<String>) {
        let p = pal();
        let mut set = vec![
            (PREF_THEME_DARK.to_owned(), PrefValue::Bool(p.dark)),
            // 0 = dark, 1 = light (Gecko's ContentPrefersColorSchemeOverride).
            (PREF_CONTENT_SCHEME.to_owned(), PrefValue::Int(if p.dark { 0 } else { 1 })),
            (PREF_SYSTEM_DARK.to_owned(), PrefValue::Int(i32::from(p.dark))),
        ];
        let mut clear = Vec::new();
        if self.settings.accent == theme::DEFAULT_ACCENT {
            // Graphite: page form controls keep Gecko's own colors.
            clear.push(PREF_USE_ACCENT.to_owned());
            clear.push(PREF_ACCENT.to_owned());
            clear.push(PREF_ACCENT_TEXT.to_owned());
        } else {
            // The switch goes first so the color change repaints with it.
            set.push((PREF_USE_ACCENT.to_owned(), PrefValue::Bool(true)));
            set.push((PREF_ACCENT.to_owned(), PrefValue::Str(hex(p.accent))));
            set.push((PREF_ACCENT_TEXT.to_owned(), PrefValue::Str(hex(theme::text_on(p.accent)))));
        }
        (set, clear)
    }

    /// Engine preferences for melon://flags: (set, reset to default).
    pub(crate) fn flag_prefs(&self) -> (Vec<(String, PrefValue)>, Vec<String>) {
        let mut set = Vec::new();
        let mut clear = Vec::new();
        for f in FLAGS {
            match self.settings.flags.get(f.id) {
                Some(on) => set.push((f.pref.to_owned(), f.pref_value(*on))),
                None => clear.push(f.pref.to_owned()),
            }
        }
        (set, clear)
    }

    /// Everything user.js should start the engine with.
    pub(crate) fn startup_prefs(&self) -> Vec<(String, PrefValue)> {
        let mut all = self.theme_prefs().0;
        all.extend(self.flag_prefs().0);
        all
    }

    /// Sends the theme and flag preferences (after connecting, and when a
    /// setting changed).
    pub(crate) fn send_engine_prefs(&mut self) {
        let (mut set, mut clear) = self.theme_prefs();
        let (fs, fc) = self.flag_prefs();
        set.extend(fs);
        clear.extend(fc);
        self.send(Command::SetPrefs { prefs: set, clear });
    }

    /// Resolves the theme and, if the palette changed (or `force`), applies
    /// it everywhere. Also re-arms the automatic-mode timer.
    pub(crate) fn apply_theme(&mut self, force: bool) {
        let next = Palette::new(self.theme_is_dark(), &self.settings.accent);
        let changed = next != pal();
        if changed {
            theme::set_palette(next);
            super::reset_field_brush();
            self.repaint_everything();
        }
        if changed || force {
            self.send_engine_prefs();
        }
        self.arm_theme_timer();
    }

    fn repaint_everything(&mut self) {
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for wid in ids {
            let Some(w) = self.win(wid) else { continue };
            apply_frame_colors(w.hwnd, w.private);
            let edits = [w.address, w.find_edit, w.history_edit, w.engine_name_edit, w.engine_url_edit, w.start_edit];
            // SAFETY: valid windows; the EDIT controls repaint with the
            // new brush (WM_CTLCOLOREDIT).
            unsafe {
                InvalidateRect(w.hwnd, null(), 0);
                RedrawWindow(w.page, null(), std::ptr::null_mut(), RDW_INVALIDATE | RDW_ALLCHILDREN);
                for e in edits {
                    if !e.is_null() {
                        InvalidateRect(e, null(), 1);
                    }
                }
            }
        }
        if let Some(p) = &self.popup {
            // SAFETY: valid popup window.
            unsafe { InvalidateRect(p.hwnd, null(), 0) };
        }
    }

    /// The automatic theme switches at the next light/dark time; the timer
    /// runs only in that mode.
    fn arm_theme_timer(&mut self) {
        // SAFETY: timer on our own message window.
        unsafe {
            if self.settings.theme == ThemeMode::Auto {
                let s = &self.settings;
                let minutes = theme::minutes_to_next_switch(local_minutes_now(), s.auto_light, s.auto_dark);
                // A few seconds past the minute so the clock has turned.
                let ms = (u32::from(minutes) * 60_000).min(MAX_THEME_TIMER_MS) + 2_000;
                SetTimer(self.msg_hwnd, TIMER_THEME, ms, None);
            } else {
                KillTimer(self.msg_hwnd, TIMER_THEME);
            }
        }
    }

    /// WM_SETTINGCHANGE "ImmersiveColorSet" (the Windows app theme changed)
    /// and WM_TIMECHANGE.
    pub(crate) fn on_system_theme_change(&mut self) {
        if matches!(self.settings.theme, ThemeMode::System | ThemeMode::Auto) {
            self.apply_theme(false);
        }
    }

    pub(crate) fn save_appearance(&mut self) {
        let _ = self.settings.save(&self.db);
        self.apply_theme(true);
        let ids: Vec<u32> = self.windows.iter().map(|w| w.id).collect();
        for wid in ids {
            self.invalidate_page(wid);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_hex_is_rgb_order() {
        assert_eq!(hex(theme::rgb(0x1f, 0x93, 0x8c)), "#1f938c");
    }
}
