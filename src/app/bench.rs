//! Benchmark mode (`melon --bench`). Drives the real browser through a fixed
//! script and writes a JSON report:
//!
//! 1. startup: process start to window shown, first paint, engine connected
//!    and the first page loaded; memory once that page has settled;
//! 2. navigation: load each page in turn in one tab, timing navigate to
//!    load stop;
//! 3. tabs: open more tabs (timing each open to load stop), memory with all
//!    of them live, then switch through them, timing Melon's own work and
//!    the round trip until Gecko's window refreshed with the new tab;
//! 4. session restore: restore the tabs as a saved session (only the active
//!    tab loads), timing the restore and the active tab's load, then memory;
//! 5. shutdown: how long the engine takes to exit.
//!
//! Every wait has a timeout; a timeout is recorded in `errors` and the script
//! goes on, so a report is always written.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, PostMessageW, SetTimer, WM_CLOSE};

use super::{App, TIMER_BENCH};
use crate::browser::engine::{Command, Event};
use crate::browser::tabs::TabId;
use crate::performance::MemoryUsage;
use crate::platform::windows::{current_process_memory, process_tree_memory};

const TICK_MS: u32 = 50;
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug)]
pub struct BenchConfig {
    /// Pages to load; the first one is the startup page.
    pub pages: Vec<String>,
    /// Tabs open during the tab-switching phase.
    pub tabs: usize,
    /// Rounds of navigation and tab switching.
    pub rounds: usize,
    /// Where the JSON report goes; defaults to `<data dir>\bench-report.json`.
    pub out: Option<PathBuf>,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self { pages: Vec::new(), tabs: 8, rounds: 3, out: None }
    }
}

/// What the script waits for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wait {
    /// Load stop in this tab after its location changed.
    Load { id: TabId, located: bool },
    /// The engine's answer to this ping.
    Pong(u64),
    /// Nothing; continue once this time has passed.
    Until(Instant),
    /// The script is over.
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Startup,
    StartupSettle,
    Navigate(usize),
    OpenTab(usize),
    TabsSettle,
    Switch(usize),
    Restore,
    RestoreSettle,
    Done,
}

pub struct Bench {
    cfg: BenchConfig,
    phase: Phase,
    wait: Wait,
    step_started: Instant,
    /// Melon-side duration of the current switch step.
    switch_ui: Duration,
    seq: u64,
    window: u32,
    navigation_ms: Vec<f64>,
    tab_open_ms: Vec<f64>,
    switch_ui_us: Vec<f64>,
    switch_engine_ms: Vec<f64>,
    restore_ui_ms: Option<f64>,
    restore_load_ms: Option<f64>,
    memory: Vec<(String, MemoryUsage, MemoryUsage)>,
    errors: Vec<String>,
    startup: Vec<(&'static str, f64)>,
    gecko: String,
    pub shutdown_ms: Option<f64>,
    out: PathBuf,
}

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e6).round() / 1e3
}

/// Count, median, mean, min, max and 95th percentile of `v`.
pub fn summary(v: &[f64]) -> Value {
    if v.is_empty() {
        return json!({ "count": 0 });
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let pick = |q: f64| s[((s.len() - 1) as f64 * q).round() as usize];
    let mean = s.iter().sum::<f64>() / s.len() as f64;
    let r = |x: f64| (x * 1000.0).round() / 1000.0;
    json!({
        "count": s.len(),
        "median": r(pick(0.5)),
        "mean": r(mean),
        "min": r(s[0]),
        "p95": r(pick(0.95)),
        "max": r(s[s.len() - 1]),
    })
}

fn memory_json(m: MemoryUsage) -> Value {
    json!({ "working_set": m.working_set, "private_bytes": m.private_bytes, "processes": m.processes })
}

impl Bench {
    pub fn new(cfg: BenchConfig) -> Self {
        Self {
            out: cfg.out.clone().unwrap_or_default(),
            cfg,
            phase: Phase::Startup,
            wait: Wait::Until(Instant::now() + STEP_TIMEOUT),
            step_started: Instant::now(),
            switch_ui: Duration::ZERO,
            seq: 0,
            window: 1,
            navigation_ms: Vec::new(),
            tab_open_ms: Vec::new(),
            switch_ui_us: Vec::new(),
            switch_engine_ms: Vec::new(),
            restore_ui_ms: None,
            restore_load_ms: None,
            memory: Vec::new(),
            errors: Vec::new(),
            startup: Vec::new(),
            gecko: String::new(),
            shutdown_ms: None,
        }
    }

    /// Notes an engine event. True when the current wait is over.
    fn observe(&mut self, ev: &Event) -> bool {
        match (&mut self.wait, ev) {
            (Wait::Load { id, located }, Event::Location { id: e, url, .. }) if id == e && url != "about:blank" => {
                *located = true;
                false
            }
            (Wait::Load { id, located: true }, Event::State { id: e, loading: false, .. }) => id == e,
            (Wait::Load { id, .. }, Event::NavError { id: e, url, reason }) if id == e => {
                self.errors.push(format!("navigation to {url} failed: {reason}"));
                true
            }
            (Wait::Load { id, .. }, Event::Crashed { id: e }) if id == e => {
                self.errors.push(format!("tab {id} crashed"));
                true
            }
            (Wait::Pong(seq), Event::Pong { seq: s }) => seq == s,
            _ => false,
        }
    }

    pub fn write_report(&self) {
        let memory: Vec<Value> = self
            .memory
            .iter()
            .map(|(label, total, ui)| json!({ "label": label, "total": memory_json(*total), "melon_exe": memory_json(*ui) }))
            .collect();
        let startup: serde_json::Map<String, Value> = self.startup.iter().map(|(k, v)| ((*k).to_owned(), json!(v))).collect();
        let report = json!({
            "melon": env!("CARGO_PKG_VERSION"),
            "gecko": self.gecko,
            "config": {
                "pages": self.cfg.pages,
                "tabs": self.cfg.tabs,
                "rounds": self.cfg.rounds,
            },
            "startup_ms": startup,
            "navigation_ms": summary(&self.navigation_ms),
            "tab_open_ms": summary(&self.tab_open_ms),
            "tab_switch_ui_us": summary(&self.switch_ui_us),
            "tab_switch_engine_ms": summary(&self.switch_engine_ms),
            "session_restore": {
                "ui_ms": self.restore_ui_ms,
                "active_tab_loaded_ms": self.restore_load_ms,
            },
            "memory": memory,
            "shutdown_ms": self.shutdown_ms,
            "errors": self.errors,
        });
        let text = serde_json::to_string_pretty(&report).unwrap_or_default();
        if let Some(dir) = self.out.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&self.out, text);
    }
}

impl App {
    pub(crate) fn bench_started(&mut self) {
        let Some(b) = self.bench.as_mut() else { return };
        if b.out.as_os_str().is_empty() {
            b.out = self.paths.data_dir.join("bench-report.json");
        }
        let Some(win) = self.windows.first() else { return };
        b.window = win.id;
        b.step_started = Instant::now();
        match win.tabs.active_id().filter(|_| !b.cfg.pages.is_empty()) {
            Some(id) => b.wait = Wait::Load { id, located: false },
            None => {
                b.errors.push("no startup page given".into());
                b.phase = Phase::Done;
                b.wait = Wait::Until(Instant::now());
            }
        }
        // SAFETY: timer on our message window.
        unsafe { SetTimer(self.msg_hwnd, TIMER_BENCH, TICK_MS, None) };
    }

    /// Called first for every engine event.
    pub(crate) fn bench_event(&mut self, ev: &Event) -> bool {
        self.bench.as_mut().is_some_and(|b| b.observe(ev))
    }

    pub(crate) fn bench_tick(&mut self) {
        let Some(b) = self.bench.as_mut() else { return };
        let now = Instant::now();
        match b.wait {
            Wait::Until(t) if now >= t => self.bench_step(),
            Wait::Load { .. } | Wait::Pong(_) if now.duration_since(b.step_started) > STEP_TIMEOUT => {
                b.errors.push(format!("{:?}: timed out after {} s", b.phase, STEP_TIMEOUT.as_secs()));
                self.bench_step();
            }
            _ => {}
        }
    }

    fn sample_memory(&mut self, label: &str) {
        // SAFETY: no preconditions.
        let pid = unsafe { GetCurrentProcessId() };
        let total = process_tree_memory(pid);
        let ui = current_process_memory();
        if let Some(b) = self.bench.as_mut() {
            b.memory.push((label.to_owned(), total, ui));
        }
    }

    /// The current wait is over: record it and start the next step.
    pub(crate) fn bench_step(&mut self) {
        let Some(b) = self.bench.as_mut() else { return };
        let elapsed = b.step_started.elapsed();
        let wid = b.window;
        let pages = b.cfg.pages.clone();
        let (tabs, rounds) = (b.cfg.tabs.max(2), b.cfg.rounds.max(1));
        let phase = b.phase;
        let next_page = |i: usize| pages[i % pages.len()].clone();
        match phase {
            Phase::Startup => {
                b.gecko = self.gecko_version.clone();
                b.startup = self.timeline.marks().iter().map(|(m, d)| (m.name(), ms(*d))).collect();
                b.phase = Phase::StartupSettle;
                b.wait = Wait::Until(Instant::now() + SETTLE);
            }
            Phase::StartupSettle => {
                self.sample_memory("startup, 1 tab");
                self.bench_begin(Phase::Navigate(0));
                let url = next_page(1);
                self.navigate_input(wid, &url);
                self.bench_bind_load();
            }
            Phase::Navigate(i) => {
                b.navigation_ms.push(ms(elapsed));
                if i + 1 < rounds * pages.len().max(1) {
                    self.bench_begin(Phase::Navigate(i + 1));
                    self.navigate_input(wid, &next_page(i + 2));
                } else {
                    self.bench_begin(Phase::OpenTab(1));
                    self.open_url_in_new_tab(wid, &next_page(1), true);
                }
                self.bench_bind_load();
            }
            Phase::OpenTab(i) => {
                b.tab_open_ms.push(ms(elapsed));
                if i + 1 < tabs {
                    self.bench_begin(Phase::OpenTab(i + 1));
                    self.open_url_in_new_tab(wid, &next_page(i + 1), true);
                    self.bench_bind_load();
                } else {
                    b.phase = Phase::TabsSettle;
                    b.wait = Wait::Until(Instant::now() + SETTLE);
                }
            }
            Phase::TabsSettle => {
                self.sample_memory(&format!("{tabs} tabs loaded"));
                self.bench_switch(0);
            }
            Phase::Switch(i) => {
                b.switch_ui_us.push((b.switch_ui.as_secs_f64() * 1e6).round());
                b.switch_engine_ms.push(ms(elapsed));
                if i + 1 < rounds * tabs {
                    self.bench_switch(i + 1);
                } else {
                    self.bench_restore();
                }
            }
            Phase::Restore => {
                b.restore_load_ms = Some(ms(elapsed));
                b.phase = Phase::RestoreSettle;
                b.wait = Wait::Until(Instant::now() + SETTLE);
            }
            Phase::RestoreSettle => {
                self.sample_memory(&format!("{tabs} tabs restored, 1 loaded"));
                if let Some(b) = self.bench.as_mut() {
                    b.phase = Phase::Done;
                    b.wait = Wait::Until(Instant::now());
                }
            }
            Phase::Done => {
                b.wait = Wait::Finished;
                // SAFETY: stopping our timer and closing our windows.
                unsafe { KillTimer(self.msg_hwnd, TIMER_BENCH) };
                for w in &self.windows {
                    unsafe { PostMessageW(w.hwnd, WM_CLOSE, 0, 0) };
                }
            }
        }
    }

    /// Starts a step that waits for the active tab to load. The caller then
    /// starts the navigation.
    fn bench_begin(&mut self, phase: Phase) {
        let Some(b) = self.bench.as_mut() else { return };
        b.phase = phase;
        b.step_started = Instant::now();
        // The tab id is filled in once the navigation has created or picked
        // its tab; see bench_bind_load.
        b.wait = Wait::Load { id: 0, located: false };
    }

    fn bench_switch(&mut self, i: usize) {
        let Some(win) = self.windows.iter().find(|w| Some(w.id) == self.bench.as_ref().map(|b| b.window)) else { return };
        let wid = win.id;
        let n = win.tabs.len();
        let next = win.tabs.at((win.tabs.active_index() + 1) % n.max(1)).map(|t| t.id);
        let Some(next) = next else { return };
        let t0 = Instant::now();
        self.activate_tab(wid, next);
        let ui = t0.elapsed();
        let Some(b) = self.bench.as_mut() else { return };
        b.seq += 1;
        let seq = b.seq;
        b.phase = Phase::Switch(i);
        b.step_started = t0;
        b.switch_ui = ui;
        b.wait = Wait::Pong(seq);
        self.send(Command::Ping { window: wid, seq });
    }

    fn bench_restore(&mut self) {
        let Some(wid) = self.bench.as_ref().map(|b| b.window) else { return };
        let Some(win) = self.win(wid) else { return };
        let saved = win.session(None);
        let old: Vec<TabId> = win.tabs.iter().map(|t| t.id).collect();
        self.new_tab(wid);
        for id in old {
            self.close_tab(wid, id, true);
        }
        self.previous_session = Some(saved);
        let t0 = Instant::now();
        self.restore_session(wid);
        let ui = t0.elapsed();
        let active = self.win(wid).and_then(|w| w.tabs.active_id()).unwrap_or(0);
        if let Some(b) = self.bench.as_mut() {
            b.restore_ui_ms = Some(ms(ui));
            b.phase = Phase::Restore;
            b.step_started = t0;
            b.wait = Wait::Load { id: active, located: false };
        }
    }

    /// After a bench navigation started: wait for the tab it loads in.
    pub(crate) fn bench_bind_load(&mut self) {
        let Some(b) = self.bench.as_ref() else { return };
        if !matches!(b.wait, Wait::Load { id: 0, .. }) {
            return;
        }
        let wid = b.window;
        let active = self.win(wid).and_then(|w| w.tabs.active_id()).unwrap_or(0);
        if let Some(b) = self.bench.as_mut() {
            b.wait = Wait::Load { id: active, located: false };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_statistics() {
        let s = summary(&[5.0, 1.0, 3.0, 2.0, 4.0]);
        assert_eq!(s["count"], 5);
        assert_eq!(s["median"], 3.0);
        assert_eq!(s["min"], 1.0);
        assert_eq!(s["max"], 5.0);
        assert_eq!(s["mean"], 3.0);
        assert_eq!(summary(&[])["count"], 0);
    }

    #[test]
    fn waits_end_on_the_right_events() {
        let mut b = Bench::new(BenchConfig::default());
        b.wait = Wait::Load { id: 7, located: false };
        let state = |id, loading| Event::State { id, loading, back: None, forward: None, url: None };
        // Load stop before the location changed is the old page's.
        assert!(!b.observe(&state(7, false)));
        let loc = |id, url: &str| Event::Location {
            id,
            url: url.into(),
            back: false,
            forward: false,
            error: false,
            same_document: false,
        };
        assert!(!b.observe(&loc(7, "about:blank")));
        assert!(!b.observe(&loc(8, "file:///a.html")));
        assert!(!b.observe(&loc(7, "file:///a.html")));
        assert!(!b.observe(&state(8, false)));
        assert!(!b.observe(&state(7, true)));
        assert!(b.observe(&state(7, false)));

        b.wait = Wait::Pong(3);
        assert!(!b.observe(&Event::Pong { seq: 2 }));
        assert!(b.observe(&Event::Pong { seq: 3 }));
    }
}
