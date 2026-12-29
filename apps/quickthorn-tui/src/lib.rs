//! Quickthorn's TUI shell: ratatui over the headless core.
//!
//! Owns one [`Workspace`](quickthorn_core::Workspace), opens against a caller-supplied
//! root, and attaches one operation engine with the same queue-dir policy as desktop.
//! The TUI currently lists mounted and saved Locations only: it does not start
//! continuous LAN discovery or render the workspace discovery cache. The
//! desktop is the continuous consumer; `quickthorn-cli discover` is one-shot.

mod app;
mod chord;
#[allow(dead_code)]
mod connections;
pub mod connections_file;
mod edit_sessions;
#[cfg(test)]
mod edit_sessions_tests;
mod error;
mod favorite_observations;
mod favorites;
#[cfg(test)]
mod find_archive_tests;
mod find_controls;
pub mod hotlist_file;
pub mod keymap_file;
mod layout;
mod locations;
mod mode;
#[allow(dead_code)]
mod palette;
mod places;
mod presentation;
mod queue;
pub mod queue_dir;
pub mod saved_searches_file;
// Pure search pieces are wired into the input/draw loop in later work groups.
mod help;
mod history_filter;
mod history_groups;
mod managed_settings;
#[cfg(test)]
mod pane_item_activation_failure;
#[allow(dead_code)]
mod search;
mod settings;
pub mod settings_file;
mod state;
pub mod suggestions_file;
#[cfg(test)]
mod test_support;
mod theme;
mod transfer;
// Pure viewer pieces are wired into the input/draw loop in the next work groups.
#[allow(dead_code)]
mod viewer;
mod viewer_document;
mod window;

pub use app::{App, FeedOutcome};
pub use error::ShellError;
pub use mode::UiMode;
pub use state::ShellState;
