use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{ApiError, PaneSide, TabId, UnavailableCause, VPathRepr};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderTreeView {
    Shared,
    Side(PaneSide),
    Tab(TabId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderTreeNodeKind {
    Folder,
    Archive,
    Link,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderTreeLoadingPhase {
    Streaming,
    Slow,
    Stalled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderTreeUnavailableReason {
    MountRemoved,
    ProviderUnavailable { error: ApiError },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FolderTreeNodeState {
    NotLoaded,
    Loading { phase: FolderTreeLoadingPhase },
    Expanded,
    Collapsed,
    NoSubfolders,
    Truncated { omitted: usize },
    Failed { error: ApiError },
    Unavailable { reason: FolderTreeUnavailableReason },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderTreeRow {
    pub node_id: String,
    pub name: String,
    pub path: VPathRepr,
    pub depth: usize,
    pub kind: FolderTreeNodeKind,
    pub is_hidden: bool,
    pub is_expanded: bool,
    pub is_followed: bool,
    pub has_cursor: bool,
    pub state: FolderTreeNodeState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FolderTreeStatus {
    Folder,
    NoFolderTree,
    Unavailable { cause: UnavailableCause },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderTreeResult {
    pub status: FolderTreeStatus,
    pub root_label: String,
    /// Virtual route to the tree's root folder.
    pub root_path: VPathRepr,
    pub followed_pane: PaneSide,
    pub followed_tab: TabId,
    pub generation: u64,
    /// Total visible rows, including those outside the requested window.
    pub total: usize,
    pub cursor_index: Option<usize>,
    pub focused: bool,
    /// Queued and running node loads across the workspace's shared store.
    pub pending_loads: usize,
    #[schemars(length(max = 256))]
    pub rows: Vec<FolderTreeRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TreeNodeArgs {
    /// `shared`, `left`, `right` or `tab:ID`. Defaults to the focused view.
    pub view: Option<String>,
    /// Opaque id from a row in the addressed view.
    #[serde(alias = "node_id")]
    pub node: Option<String>,
    /// Absolute virtual path of a node in the addressed view.
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TreeCursorArgs {
    pub view: Option<String>,
    #[serde(rename = "move")]
    pub movement: TreeCursorMove,
    /// Number of visible rows to move for a page step.
    pub rows: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TreeCursorMove {
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Parent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TreeOpenArgs {
    #[serde(flatten)]
    pub node: TreeNodeArgs,
    #[serde(default)]
    pub target: TreeOpenTarget,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TreeOpenTarget {
    #[default]
    Default,
    Other,
}

/// Typed arguments dispatched through the corresponding `tree.*` command IDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderTreeCommandContracts {
    pub node: TreeNodeArgs,
    pub cursor: TreeCursorArgs,
    pub open: TreeOpenArgs,
}
