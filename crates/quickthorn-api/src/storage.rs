//! Typed requests shared by the Developer Storage clients.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageDrive {
    pub volume: String,
    pub reserve: u64,
    pub folders: Vec<PathBuf>,
    #[serde(default)]
    pub free: Option<u64>,
    #[serde(default)]
    pub reserved: u64,
    #[serde(default)]
    pub shortfall: u64,
    #[serde(default)]
    pub sampled_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum StorageAction {
    #[default]
    Status,
    Configure,
    Scan,
    Clean,
    Check,
    Repair,
    Disable,
    Cancel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct StorageRequest {
    pub action: StorageAction,
    pub watch: Vec<PathBuf>,
    pub keep_free: String,
    pub goals: Vec<String>,
    pub forget: Vec<PathBuf>,
    pub excluded_tools: Option<Vec<String>>,
    pub protect_folders: Option<Vec<PathBuf>>,
    pub home: Option<PathBuf>,
    pub routes: Option<Vec<String>>,
    pub restore: Vec<String>,
    pub cleanup_tools: Option<Vec<String>>,
    pub manual: bool,
    pub automatic: bool,
    pub dry_run: bool,
    pub yes: bool,
    pub plan: Option<String>,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageItem {
    pub path: PathBuf,
    pub kind: String,
    pub bytes: Option<u64>,
    pub eligible: bool,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageProgress {
    pub path: PathBuf,
    pub removed: u64,
    pub active: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageReport {
    #[serde(default)]
    pub preferences: StoragePreferences,
    #[serde(default)]
    pub inventory: StorageInventory,
    #[serde(default)]
    pub tools: Vec<StorageTool>,
    #[serde(default)]
    pub overrides: Vec<String>,
    #[serde(default)]
    pub suggested_home: Option<PathBuf>,
    #[serde(default)]
    pub in_progress: bool,
    #[serde(default)]
    pub progress: Option<StorageProgress>,
    #[serde(default)]
    pub scheduled_requested: bool,
    pub enabled: bool,
    pub scheduled: bool,
    pub automatic: bool,
    pub drives: Vec<StorageDrive>,
    pub health: String,
    pub last_check: Option<i64>,
    pub last_recovered: Option<u64>,
    pub items: Vec<StorageItem>,
    pub total: usize,
    pub pending_count: usize,
    pub measured: u64,
    pub estimated: u64,
    pub incomplete: bool,
    pub removed: u64,
    pub recovered: u64,
    pub plan: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct StoragePreferences {
    pub excluded_tools: Vec<String>,
    pub protect_folders: Vec<PathBuf>,
    pub routes: Vec<String>,
    pub home: Option<PathBuf>,
    pub cleanup_tools: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct StorageTool {
    pub id: String,
    pub name: String,
    pub installed: bool,
    pub selected: bool,
    pub evidence: Vec<PathBuf>,
    pub capability: String,
    pub routed: bool,
    pub path: Option<PathBuf>,
    pub can_route: bool,
    pub cleanup: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct StorageInventory {
    pub state: String,
    pub visited: u64,
    pub blocked: Vec<String>,
    pub completed_at: Option<i64>,
}
