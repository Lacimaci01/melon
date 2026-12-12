//! Melon browser library: everything except the process entry point, so the
//! same code is exercised by unit tests and benchmarks.

#[cfg(windows)]
pub mod app;
pub mod browser;
pub mod config;
pub mod performance;
pub mod platform;
pub mod search;
pub mod storage;
#[cfg(windows)]
pub mod ui;
