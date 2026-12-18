//! Desktop shell core logic for issues #123/#124 and the GPUI Kit console (#169).
//!
//! The crate is intentionally Windows-first: the GPUI window, the Win32 tray,
//! the named-mutex single instance, the gateway process supervision and the ACL
//! hardening of the saved settings live behind `#[cfg(windows)]`, while the read
//! seams and the state machines stay platform independent so `cargo test` can
//! exercise them.

pub mod access_info;
pub mod account;
pub mod app;
pub mod capture;
pub mod clipboard;
pub mod config;
pub mod config_migration;
pub mod dwm;
pub mod gateway;
pub mod instance;
pub mod launch_at_login;
pub(crate) mod local_http;
pub mod log_history;
pub mod login_rounds;
pub mod logs;
pub mod logstream;
pub mod maintenance;
pub mod models;
pub mod overview;
pub mod port_audit;
pub mod recent_issues;
pub mod retention;
pub mod shell;
pub mod tail;
pub mod tray;
pub mod um_service;
pub mod updates;
pub mod usage;
pub mod window_icon;
