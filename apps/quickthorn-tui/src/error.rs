//! Errors the TUI shell reports.

use thiserror::Error;

/// A failure that belongs to the shell rather than to the core.
#[derive(Debug, Error)]
pub enum ShellError {
    /// The shell could not open its workspace. Fatal: there is nothing to render.
    #[error("cannot start: {0}")]
    Startup(String),
}
