//! Startup timeline and memory figures. Collection is cheap (a few
//! `Instant` reads); memory is sampled only when asked for (settings page,
//! benchmark mode), never on a timer.

use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    /// Main window created and shown.
    WindowShown,
    /// First WM_PAINT of the browser chrome completed.
    FirstPaint,
    /// Engine host connected and authenticated.
    EngineConnected,
    /// First page finished loading in any tab.
    FirstPageLoaded,
}

impl Mark {
    pub fn name(self) -> &'static str {
        match self {
            Self::WindowShown => "window_shown",
            Self::FirstPaint => "first_paint",
            Self::EngineConnected => "engine_connected",
            Self::FirstPageLoaded => "first_page_loaded",
        }
    }
}

#[derive(Debug)]
pub struct Timeline {
    start: Instant,
    marks: Vec<(Mark, Duration)>,
}

impl Timeline {
    pub fn new(start: Instant) -> Self {
        Self { start, marks: Vec::with_capacity(4) }
    }

    /// Records the first occurrence of `mark` only.
    pub fn mark(&mut self, mark: Mark) {
        if !self.marks.iter().any(|(m, _)| *m == mark) {
            self.marks.push((mark, self.start.elapsed()));
        }
    }

    pub fn get(&self, mark: Mark) -> Option<Duration> {
        self.marks.iter().find(|(m, _)| *m == mark).map(|(_, d)| *d)
    }

    pub fn marks(&self) -> &[(Mark, Duration)] {
        &self.marks
    }

    /// When the process started.
    pub fn started(&self) -> Instant {
        self.start
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryUsage {
    pub working_set: u64,
    pub private_bytes: u64,
    pub processes: u32,
}

impl std::ops::Add for MemoryUsage {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self {
            working_set: self.working_set + o.working_set,
            private_bytes: self.private_bytes + o.private_bytes,
            processes: self.processes + o.processes,
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (MIB * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_record_once() {
        let mut t = Timeline::new(Instant::now());
        t.mark(Mark::WindowShown);
        let first = t.get(Mark::WindowShown).unwrap();
        std::thread::sleep(Duration::from_millis(2));
        t.mark(Mark::WindowShown);
        assert_eq!(t.get(Mark::WindowShown), Some(first));
        assert_eq!(t.marks().len(), 1);
        assert_eq!(t.get(Mark::FirstPaint), None);
    }

    #[test]
    fn byte_formatting() {
        assert_eq!(format_bytes(512), "1 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024 + 512 * 1024), "5.5 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
        let sum = MemoryUsage { working_set: 1, private_bytes: 2, processes: 1 } + MemoryUsage { working_set: 3, private_bytes: 4, processes: 2 };
        assert_eq!(sum, MemoryUsage { working_set: 4, private_bytes: 6, processes: 3 });
    }
}
