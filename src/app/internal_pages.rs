//! Data behind melon://about, melon://diagnostics, melon://flags and
//! melon://processes: engine preferences, the Gecko process list with CPU
//! use, and the diagnostics report.

use std::collections::HashMap;
use std::time::Instant;

use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};

use super::{App, Link, TIMER_PROCS};
use crate::browser::engine::{Command, PrefValue, ProcEntry};
use crate::browser::tabs::TabId;
use crate::config::{FLAGS, flag};
use crate::performance::format_bytes;
use crate::platform::windows::{
    current_process_cpu_ns, current_process_memory, process_tree_memory, set_clipboard_text, system_prefers_dark,
    windows_version,
};
use crate::search::InternalPage;
use crate::ui::internal::{FlagRow, ProcRow, Section, sections_text};
use crate::ui::theme::{self, ACCENTS};

/// How often melon://processes refreshes while it is shown.
const PROCS_INTERVAL_MS: u32 = 2000;

/// Gecko process types whose process the page offers to end (web content);
/// the engine checks the same list again before it acts.
const KILLABLE: &[&str] = &["web", "webIsolated", "webServiceWorker", "withCoopCoep", "file"];

/// The last process sample and what CPU use is computed from.
#[derive(Default)]
pub(crate) struct ProcState {
    pub entries: Vec<ProcEntry>,
    /// CPU percent per pid, from the last two samples.
    pub cpu: HashMap<u32, f32>,
    prev: HashMap<u32, u64>,
    prev_at: Option<Instant>,
    self_prev: Option<u64>,
    pub self_cpu: Option<f32>,
    pub received: bool,
}

fn cpu_percent(delta_ns: u64, wall_ns: u128, cpus: usize) -> f32 {
    if wall_ns == 0 || cpus == 0 {
        return 0.0;
    }
    (delta_ns as f64 / wall_ns as f64 / cpus as f64 * 100.0).clamp(0.0, 100.0) as f32
}

/// A readable name for a Gecko process type.
fn process_kind_label(kind: &str) -> &'static str {
    match kind {
        "browser" => "Gecko main process",
        "web" | "webIsolated" | "withCoopCoep" => "Web content",
        "webServiceWorker" => "Service worker",
        "file" => "Local files",
        "extension" => "Extensions",
        "privilegedabout" | "privilegedmozilla" => "Privileged pages",
        "gpu" => "GPU process",
        "socket" => "Network process",
        "rdd" => "Media decoder",
        "utility" => "Utility process",
        "gmpPlugin" => "Media plugin",
        "preallocated" => "Spare content process",
        "forkServer" => "Fork server",
        "inference" => "Inference",
        "vr" => "VR process",
        _ => "Gecko process",
    }
}

fn format_duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h} h {m} min") } else if m > 0 { format!("{m} min {s} s") } else { format!("{s} s") }
}

impl App {
    fn page_shown(&self, page: InternalPage) -> bool {
        self.windows
            .iter()
            .any(|w| w.active_tab().filter(|t| t.is_native()).and_then(|t| t.internal_page()) == Some(page))
    }

    /// Asks the engine for what a page shows; called when the page appears.
    pub(crate) fn request_page_data(&mut self, page: InternalPage) {
        if !matches!(self.link, Link::Connected) {
            return;
        }
        match page {
            InternalPage::Flags => {
                let names = FLAGS.iter().map(|f| f.pref.to_owned()).collect();
                self.send(Command::GetPrefs { names });
            }
            InternalPage::Processes => {
                self.send(Command::ProcInfo);
                // SAFETY: timer on our own message window.
                unsafe { SetTimer(self.msg_hwnd, TIMER_PROCS, PROCS_INTERVAL_MS, None) };
            }
            _ => {}
        }
    }

    pub(crate) fn procs_tick(&mut self) {
        if self.page_shown(InternalPage::Processes) && matches!(self.link, Link::Connected) {
            self.send(Command::ProcInfo);
        } else {
            // SAFETY: killing our own timer.
            unsafe { KillTimer(self.msg_hwnd, TIMER_PROCS) };
            self.procs = ProcState::default();
        }
    }

    pub(crate) fn on_prefs(&mut self, values: Vec<(String, Option<PrefValue>)>) {
        for (name, value) in values {
            self.flag_values.insert(name, value);
        }
        self.invalidate_pages_showing(InternalPage::Flags);
    }

    pub(crate) fn on_proc_info(&mut self, processes: Vec<ProcEntry>) {
        let now = Instant::now();
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        let st = &mut self.procs;
        let self_ns = current_process_cpu_ns();
        st.cpu.clear();
        st.self_cpu = None;
        if let Some(at) = st.prev_at {
            let wall = now.duration_since(at).as_nanos();
            for p in &processes {
                if let Some(prev) = st.prev.get(&p.pid) {
                    st.cpu.insert(p.pid, cpu_percent(p.cpu_ns.saturating_sub(*prev), wall, cpus));
                }
            }
            st.self_cpu = st.self_prev.map(|prev| cpu_percent(self_ns.saturating_sub(prev), wall, cpus));
        }
        st.prev = processes.iter().map(|p| (p.pid, p.cpu_ns)).collect();
        st.prev_at = Some(now);
        st.self_prev = Some(self_ns);
        st.entries = processes;
        st.received = true;
        self.invalidate_pages_showing(InternalPage::Processes);
    }

    pub(crate) fn kill_engine_process(&mut self, pid: u32) {
        let allowed = self.procs.entries.iter().any(|p| p.pid == pid && KILLABLE.contains(&p.kind.as_str()));
        if allowed {
            self.send(Command::KillProcess { pid });
        }
    }

    /// melon://flags: `id` "" resets every flag.
    pub(crate) fn set_flag(&mut self, id: &str, value: Option<bool>) {
        let changed: Vec<&'static crate::config::Flag> = if id.is_empty() {
            FLAGS.iter().collect()
        } else {
            flag(id).into_iter().collect()
        };
        let mut set = Vec::new();
        let mut clear = Vec::new();
        for f in changed {
            match value {
                Some(on) if !id.is_empty() => {
                    self.settings.flags.insert(f.id.to_owned(), on);
                    set.push((f.pref.to_owned(), f.pref_value(on)));
                }
                _ => {
                    self.settings.flags.remove(f.id);
                    clear.push(f.pref.to_owned());
                }
            }
        }
        let _ = self.settings.save(&self.db);
        self.send(Command::SetPrefs { prefs: set, clear });
        self.request_page_data(InternalPage::Flags);
        self.invalidate_pages_showing(InternalPage::Flags);
    }

    pub(crate) fn flag_rows(&self) -> Vec<FlagRow> {
        FLAGS
            .iter()
            .map(|f| FlagRow {
                flag: f,
                choice: self.settings.flags.get(f.id).copied(),
                engine: match self.flag_values.get(f.pref) {
                    Some(Some(v)) => f.engine_is_on(v),
                    _ => None,
                },
            })
            .collect()
    }

    /// Rows for melon://processes and the line above the table.
    pub(crate) fn proc_rows(&self) -> (Vec<ProcRow>, String) {
        let mut titles: HashMap<TabId, String> = HashMap::new();
        for w in &self.windows {
            for t in w.tabs.iter() {
                let title = if t.title.trim().is_empty() { t.url.clone() } else { t.title.clone() };
                titles.insert(t.id, title);
            }
        }
        let me = current_process_memory();
        let mut rows = vec![ProcRow {
            name: "Melon".to_owned(),
            detail: "Browser window, tabs and settings (melon.exe)".to_owned(),
            pid: std::process::id(),
            memory: me.private_bytes,
            cpu: self.procs.self_cpu,
            killable: false,
            child: false,
        }];
        let mut total = me.private_bytes;
        for (i, p) in self.procs.entries.iter().enumerate() {
            let kind = process_kind_label(&p.kind);
            let tab_titles: Vec<&str> = p.tabs.iter().filter_map(|id| titles.get(id).map(String::as_str)).collect();
            let detail = if !tab_titles.is_empty() {
                let n = tab_titles.len();
                let first = tab_titles[..n.min(3)].join(", ");
                if n > 3 { format!("{first} and {} more", n - 3) } else { first }
            } else if !p.origin.is_empty() {
                p.origin.clone()
            } else {
                p.kind.clone()
            };
            let name = if tab_titles.is_empty() {
                kind.to_owned()
            } else {
                format!("{kind}: {} tab{}", tab_titles.len(), if tab_titles.len() == 1 { "" } else { "s" })
            };
            total += p.memory;
            rows.push(ProcRow {
                name,
                detail,
                pid: p.pid,
                memory: p.memory,
                cpu: self.procs.cpu.get(&p.pid).copied(),
                killable: KILLABLE.contains(&p.kind.as_str()),
                child: i > 0,
            });
        }
        let note = match &self.link {
            Link::Connected if self.procs.received => format!(
                "{} processes, {} in total. Refreshes every 2 seconds. Ending a web content process stops the tabs in it.",
                rows.len(),
                format_bytes(total)
            ),
            Link::Connected => "Asking the engine for its processes\u{2026}".to_owned(),
            Link::Starting => "The engine is starting.".to_owned(),
            Link::Failed(_) => "The engine is not running.".to_owned(),
        };
        (rows, note)
    }

    fn engine_state_text(&self) -> String {
        match &self.link {
            Link::Starting => "starting".to_owned(),
            Link::Connected => "running".to_owned(),
            Link::Failed(r) => format!("stopped: {r}"),
        }
    }

    /// The engine line on melon://about.
    pub(crate) fn engine_summary(&self) -> String {
        if self.gecko_version.is_empty() {
            format!("Gecko ({})", self.engine_state_text())
        } else {
            format!("Gecko {}", self.gecko_version)
        }
    }

    pub(crate) fn about_sections(&self) -> Vec<Section> {
        vec![
            Section::new("This copy")
                .row("Melon", env!("CARGO_PKG_VERSION"))
                .row("Web engine", self.engine_summary())
                .row("Operating system", windows_version())
                .row("Program folder", self.paths.engine_dir.parent().map(|p| p.display().to_string()).unwrap_or_default())
                .row("Gecko runtime", self.paths.gecko_dir.display().to_string())
                .row("Your data", self.paths.data_dir.display().to_string()),
        ]
    }

    pub(crate) fn diagnostics_sections(&self) -> Vec<Section> {
        let me = current_process_memory();
        let uptime = self.timeline.started().elapsed().as_secs();
        let windows = self.windows.len();
        let private = self.windows.iter().filter(|w| w.private).count();
        let tabs: usize = self.windows.iter().map(|w| w.tabs.len()).sum();
        let mut app = Section::new("Melon")
            .row("Version", format!("{} ({})", env!("CARGO_PKG_VERSION"), if cfg!(debug_assertions) { "debug build" } else { "release build" }))
            .row("Process ID", std::process::id().to_string())
            .row("Running for", format_duration(uptime))
            .row("Memory", format!("{} private, {} working set", format_bytes(me.private_bytes), format_bytes(me.working_set)))
            .row("Windows", format!("{windows} ({private} private)"))
            .row("Tabs", tabs.to_string());
        for (mark, at) in self.timeline.marks() {
            app = app.row(&format!("Startup: {}", mark.name()), format!("{} ms", at.as_millis()));
        }

        let mut engine = Section::new("Engine")
            .row("State", self.engine_state_text())
            .row("Gecko", if self.gecko_version.is_empty() { "unknown".to_owned() } else { self.gecko_version.clone() });
        if self.engine_pid != 0 && matches!(self.link, Link::Connected) {
            let m = process_tree_memory(self.engine_pid);
            engine = engine
                .row("Main process ID", self.gecko_pid.to_string())
                .row("Launcher process ID", self.engine_pid.to_string())
                .row("Memory", format!("{} private in {} processes", format_bytes(m.private_bytes), m.processes));
        }
        engine = engine
            .row("Runtime", self.paths.gecko_dir.display().to_string())
            .row("Engine host", self.paths.engine_dir.display().to_string())
            .row("Profile", self.paths.engine_profile.display().to_string());

        let dpi = self.windows.first().map(|w| w.res.m.dpi).unwrap_or(96);
        let system = Section::new("System")
            .row("Windows", windows_version())
            .row(
                "App mode",
                match system_prefers_dark() {
                    Some(true) => "dark",
                    Some(false) => "light",
                    None => "unknown",
                },
            )
            .row("Display", format!("{dpi} DPI ({}% scale)", dpi * 100 / 96))
            .row("Logical processors", std::thread::available_parallelism().map_or(0, |n| n.get()).to_string());

        let s = &self.settings;
        let accent = ACCENTS.iter().find(|a| a.0 == s.accent).map_or(s.accent.as_str(), |a| a.1);
        let flags: Vec<String> =
            s.flags.iter().map(|(id, on)| format!("{id}={}", if *on { "on" } else { "off" })).collect();
        let settings = Section::new("Settings")
            .row("Theme", format!("{} (now {})", s.theme.label(), if theme::pal().dark { "dark" } else { "light" }))
            .row("Accent color", accent)
            .row("Search engine", self.engines.default_engine().name.clone())
            .row("Save history", if s.remember_history { "yes" } else { "no" })
            .row("Offer session restore", if s.offer_restore { "yes" } else { "no" })
            .row("Experimental features", if flags.is_empty() { "none changed".to_owned() } else { flags.join(", ") });

        let db_size = std::fs::metadata(&self.paths.database).map(|m| format_bytes(m.len())).unwrap_or_else(|_| "?".into());
        let storage = Section::new("Storage")
            .row("Data folder", self.paths.data_dir.display().to_string())
            .row("Database", format!("{} ({db_size})", self.paths.database.display()))
            .row("Downloads in list", self.downloads.len().to_string());

        vec![app, engine, system, settings, storage]
    }

    pub(crate) fn copy_diagnostics(&mut self, wid: u32) {
        let text = sections_text("Melon diagnostics", &self.diagnostics_sections());
        let owner = self.win(wid).map_or(self.msg_hwnd, |w| w.hwnd);
        self.diag_status = if set_clipboard_text(owner, &text) {
            "Copied to the clipboard.".to_owned()
        } else {
            "Could not copy to the clipboard.".to_owned()
        };
        self.invalidate_pages_showing(InternalPage::Diagnostics);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_percent_is_of_the_whole_machine() {
        // One second of CPU in one second of wall time on 4 cores: 25%.
        assert_eq!(cpu_percent(1_000_000_000, 1_000_000_000, 4), 25.0);
        assert_eq!(cpu_percent(5, 0, 4), 0.0);
        assert_eq!(cpu_percent(u64::MAX, 1, 1), 100.0);
    }

    #[test]
    fn names_and_durations() {
        assert_eq!(process_kind_label("webIsolated"), "Web content");
        assert_eq!(process_kind_label("socket"), "Network process");
        assert_eq!(process_kind_label("something-new"), "Gecko process");
        assert_eq!(format_duration(59), "59 s");
        assert_eq!(format_duration(61), "1 min 1 s");
        assert_eq!(format_duration(3720), "1 h 2 min");
    }
}
