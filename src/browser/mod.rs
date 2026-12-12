//! Browser model: tabs, navigation, session, history, bookmarks, downloads,
//! and the Gecko engine connection.

pub mod bookmarks;
pub mod downloads;
pub mod engine;
#[cfg(windows)]
pub mod engine_process;
pub mod history;
pub mod navigation;
pub mod session;
pub mod tabs;
