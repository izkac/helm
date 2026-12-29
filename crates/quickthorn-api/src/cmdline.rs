//! Command Dock wire values. The workspace owns runs and their limits.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ApiError, PaneSide, TabId, VPathRepr};

/// Optional dock settings in the existing settings update command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineSettingsUpdate {
    /// Show the command dock in the main view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_dock: Option<bool>,
    /// Shell program path or name. An empty value restores automatic resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// External terminal executable path or name. An empty value restores automatic resolution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
}

pub const MAX_CMDLINE_RUNS: usize = 5;
pub const MAX_CMDLINE_OUTPUT_LINES: u32 = 1_000;
pub const MAX_CMDLINE_OUTPUT_BYTES: usize = 64 * 1024;
pub const MAX_CMDLINE_HISTORY_ENTRIES: u32 = 500;
pub const MAX_CMDLINE_COMPLETION_CANDIDATES: usize = 20;

/// Opaque identity minted by the workspace and never reused in that workspace.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct CmdlineRunId(u64);

impl CmdlineRunId {
    pub fn new(id: u64) -> Self {
        Self(id)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CmdlineSubmitOutcome {
    RunStarted { run: CmdlineRunId },
    Navigated { path: VPathRepr },
    PaletteHandoff { query: String },
    Empty,
}

/// Successful external-terminal launch. Neither outcome creates a captured run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmdlineTerminalOutcome {
    CommandPassed,
    /// The terminal opened in the pane folder, but the launcher could not pass the line.
    OpenedWithoutCommand,
}

/// Wire mirror of the platform shell grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmdlineShellGrammar {
    PowerShell,
    Cmd,
    Posix,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CmdlineShellState {
    /// Program is display text for the resolved executable.
    Resolved {
        program: String,
        grammar: CmdlineShellGrammar,
    },
    /// Shell resolution failed. The pane prompt is still available.
    Unavailable { error: ApiError },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmdlineLineMode {
    Empty,
    Navigate,
    Palette,
    Shell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmdlineInsertSource {
    Name,
    Path,
    Directory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmdlineInsertProblem {
    NoCursor,
    ParentRow,
    NonUnicodePath,
    CmdLineBreak,
}

/// State for the addressed pane's active tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineDockState {
    pub tab: TabId,
    pub folder_display: String,
    pub is_local: bool,
    pub shell: CmdlineShellState,
    /// Classification of the supplied draft, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<CmdlineLineMode>,
    /// The most recent retained run from this tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_run: Option<CmdlineRunSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CmdlineRunState {
    Running,
    Exited { code: i32 },
    FailedToStart { error: ApiError },
    Stopped,
}

/// Run metadata captured independently of later pane navigation. Output is
/// fetched through the separate output window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineRunSummary {
    pub run: CmdlineRunId,
    pub generation: u64,
    pub pane: PaneSide,
    pub tab: TabId,
    pub line: String,
    pub cwd: VPathRepr,
    pub started_at_unix_ms: u64,
    pub state: CmdlineRunState,
    /// Number of retained lines, including any provisional lines.
    pub output_lines: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineRunsSnapshot {
    /// Newest submitted first, at most five retained runs.
    #[schemars(length(max = 5))]
    pub runs: Vec<CmdlineRunSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmdlineOutputStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineOutputLine {
    pub stream: CmdlineOutputStream,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineOutputWindow {
    pub run: CmdlineRunId,
    pub generation: u64,
    /// Absolute zero-based index of the first returned line, or the end of
    /// the retained output for a request beyond it.
    pub offset: u64,
    /// Absolute index of the first retained line. This advances as completed
    /// lines are evicted.
    pub first_retained_offset: u64,
    /// Exclusive absolute end of completed output. At or after this index,
    /// lines can change or move until the process completes them.
    pub completed_until: u64,
    /// Number of retained lines before applying the requested window.
    pub total: u32,
    /// Earlier lines or a prefix of a retained line have been discarded.
    pub dropped_earlier: bool,
    /// At most 1,000 lines and 64 KiB of UTF-8 text.
    #[schemars(length(max = 1000))]
    pub lines: Vec<CmdlineOutputLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineHistoryEntry {
    pub line: String,
    pub cwd: VPathRepr,
    pub last_exit_code: Option<i32>,
    pub last_run_at_unix_ms: u64,
    pub use_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CmdlineHistoryWarning {
    MalformedStore,
    /// History storage failed. Recent changes may be available only in this session.
    StoreUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineHistoryWindow {
    /// Ranked by whether the entry ran in the pane's folder, then by recency.
    #[schemars(length(max = 500))]
    pub entries: Vec<CmdlineHistoryEntry>,
    pub warning: Option<CmdlineHistoryWarning>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineCompletionCandidate {
    /// Replacement text, shell-quoted for pane entries.
    pub text: String,
    /// Display text before quoting.
    pub label: String,
    pub is_directory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CmdlineCompletionWindow {
    /// Half-open UTF-8 byte range in the queried draft that a candidate replaces.
    pub replace_start: u32,
    pub replace_end: u32,
    #[schemars(length(max = 20))]
    pub candidates: Vec<CmdlineCompletionCandidate>,
}
