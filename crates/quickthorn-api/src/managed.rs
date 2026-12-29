//! Shared requests, reports and cleanup plans for managed folders.

use std::collections::BTreeMap;
use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedRootMode {
    Observe,
    Allocate,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedRootLayout {
    #[default]
    Flat,
    ByKind,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedReportQuery {
    pub root: Option<String>,
}

pub const MANAGED_WINDOW_LIMIT: usize = 256;

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedFolderGroup {
    Reclaimable,
    Active,
    Blocked,
    Worktrees,
    Caches,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedReportSort {
    Name,
    Size,
    Age,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct ManagedReportView {
    pub sort: ManagedReportSort,
    pub descending: bool,
    pub filter: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSizeSummary {
    pub bytes: u64,
    pub unknown: usize,
    pub largest: u64,
    pub largest_three: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct ManagedReportSummary {
    pub matching: ManagedSizeSummary,
    pub reclaimable: ManagedSizeSummary,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedReportWindow {
    pub pending: bool,
    pub total: usize,
    pub offset: usize,
    pub counts: BTreeMap<ManagedFolderGroup, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<ManagedReportSummary>,
    pub rows: Vec<ManagedReportRow>,
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedReportRow {
    pub root: String,
    pub group: ManagedFolderGroup,
    pub folder: ManagedFolderReport,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedPathArgs {
    pub path: String,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedConfirmArgs {
    pub plan_id: String,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum ManagedPlanWindow {
    Idle,
    Pending,
    #[serde(rename_all = "camelCase")]
    Ready {
        plan_id: String,
        expires: String,
        quarantine_count: usize,
        keep_count: usize,
        report_only_count: usize,
        bytes: u64,
        total: usize,
        offset: usize,
        rows: Vec<ManagedPlannedFolder>,
    },
    Failed {
        error: crate::ApiError,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum ManagedMutation {
    Idle,
    Pending,
    #[serde(rename_all = "camelCase")]
    Applied {
        quarantined_count: usize,
        quarantined_bytes: u64,
        skipped_count: usize,
        skips: Vec<ManagedAppliedFolder>,
        not_attempted: u64,
        stop_reason: Option<String>,
        latest_receipt: Option<PathBuf>,
    },
    Restored {
        job: Option<crate::JobId>,
        report: ManagedRestoreReport,
    },
    Failed {
        error: crate::ApiError,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedQuarantineWindow {
    pub pending: bool,
    pub total: usize,
    pub offset: usize,
    pub rows: Vec<ManagedQuarantineRow>,
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedQuarantineRow {
    pub receipt: PathBuf,
    pub original: PathBuf,
    pub quarantined_at: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedLocationDraft {
    pub id: String,
    pub mode: ManagedRootMode,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<ManagedRootLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_quarantine: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_purge: Option<bool>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_configure_tools: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSettingsSnapshot {
    pub descriptions: Vec<ManagedSettingDescription>,
    pub values: Vec<ManagedSettingValue>,
    pub tools: Vec<ManagedProfileInfo>,
    #[serde(default)]
    pub kinds: Vec<ManagedLocationKind>,
    #[serde(default)]
    pub schedule: ManagedScheduleState,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedLocationKind {
    pub id: String,
    pub label: String,
    pub example: String,
    pub retain_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_quarantine: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_purge: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSettingDescription {
    pub id: String,
    pub label: String,
    pub description: String,
    pub allowed_values: String,
    pub default: String,
    pub risk_note: Option<String>,
    pub synonyms: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedSettingValue {
    /// Editable key or a detail such as `root.<id>.id`.
    pub key: String,
    /// Id of the shared description record.
    pub description_id: String,
    pub value: serde_json::Value,
    #[serde(
        default,
        deserialize_with = "present_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_value: Option<serde_json::Value>,
    pub source: ManagedSettingSource,
    /// Only present for a location's keep time. The effective source can be inherited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_location_override: Option<bool>,
}

fn present_default<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ManagedSettingSource {
    Default,
    User { path: PathBuf },
    Machine { path: PathBuf },
    Project { path: PathBuf },
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedConfigChange {
    pub dry_run: bool,
    pub files: Vec<ManagedConfigFileChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consequence: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub missing_locations: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedConfigFileChange {
    pub file: String,
    pub before: Option<serde_json::Value>,
    pub after: serde_json::Value,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedPlanQuery {
    pub root: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedApplyCommand {
    pub plan: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedApplyReport {
    pub plan_id: String,
    pub queue: Option<String>,
    pub quarantined_bytes: u64,
    pub freed_bytes: u64,
    pub folders: Vec<ManagedAppliedFolder>,
    /// Why the command stopped before attempting the rest of the selected folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub not_attempted: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery: Vec<ManagedRecoveryEntry>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedAppliedFolder {
    pub path: String,
    #[serde(flatten)]
    pub outcome: ManagedApplyOutcome,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(
    tag = "status",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ManagedApplyOutcome {
    Quarantined {
        destination: String,
        receipt: String,
        job: crate::JobId,
        bytes: u64,
    },
    Skipped {
        reasons: Vec<String>,
    },
    Failed {
        #[serde(flatten)]
        failure: ManagedApplyFailure,
    },
}

#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedApplyFailure {
    pub reason: String,
    pub job: Option<crate::JobId>,
    pub destination: Option<String>,
    pub staging: Option<String>,
    pub pending_receipt: Option<String>,
    pub receipt: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedRestoreCommand {
    pub receipt: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedRestoreReport {
    pub restored: PathBuf,
    pub receipt_remaining: Option<PathBuf>,
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery: Vec<ManagedRecoveryEntry>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedPurgeMode {
    Preview,
    Delete,
    Trash,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedPurgeCommand {
    pub root: Option<String>,
    pub mode: ManagedPurgeMode,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedPurgeReport {
    pub mode: ManagedPurgeMode,
    pub eligible_bytes: u64,
    pub freed_bytes: u64,
    pub trashed_bytes: u64,
    pub folders: Vec<ManagedPurgeFolder>,
    pub issues: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery: Vec<ManagedRecoveryEntry>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedPurgeStatus {
    Eligible,
    Skipped,
    Deleted,
    Trashed,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedPurgeFolder {
    pub receipt: PathBuf,
    pub folder: Option<PathBuf>,
    pub status: ManagedPurgeStatus,
    pub bytes: u64,
    pub reason: Option<String>,
    pub recovery: Option<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedPlan {
    pub schema: String,
    pub created: String,
    pub expires: String,
    pub platform: String,
    pub config_revision: String,
    pub folders: Vec<ManagedPlannedFolder>,
    /// Digest of the plan contents. Older read-only plans lack this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedPlannedFolder {
    pub path: String,
    pub identity: Option<ManagedPlanIdentity>,
    pub root: String,
    pub kind: Option<String>,
    pub verdict: ManagedVerdict,
    pub reasons: Vec<String>,
    pub bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_reason: Option<String>,
    pub checks: BTreeMap<ManagedCheck, ManagedCheckStatus>,
}

/// Native identity as stored in a cleanup plan. The volume and object keys
/// are lowercase hexadecimal strings.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedPlanIdentity {
    pub platform: ManagedPlanIdentityPlatform,
    pub volume: String,
    pub object: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_seconds: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_nanos: Option<u32>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedPlanIdentityPlatform {
    Windows,
    MacOs,
    Linux,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedVerdict {
    Keep,
    Quarantine,
    ReportOnly,
}

#[derive(
    Clone, Copy, Debug, Deserialize, Eq, JsonSchema, Ord, PartialEq, PartialOrd, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ManagedCheck {
    Confinement,
    Pins,
    Lease,
    InUse,
    OpenFiles,
    Git,
    NeverTouch,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedCheckStatus {
    Passed,
    Failed,
    BestEffort,
    AtApply,
    CouldNotRun,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(
    tag = "action",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ManagedFolderCommand {
    New {
        kind: String,
        why: String,
        root: Option<String>,
        name: Option<String>,
    },
    Pin {
        path: String,
    },
    Unpin {
        path: String,
    },
    Adopt {
        path: String,
        kind: String,
        why: Option<String>,
        #[serde(default)]
        replace: bool,
    },
    Env {
        shell: ManagedSessionShell,
        repo: Option<String>,
        producer: Option<String>,
        pid: Option<u32>,
    },
    Close {
        session: String,
    },
}

/// What `managed wiring` does.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedWiringAction {
    #[default]
    Status,
    Repair,
    Remove,
}

/// A `managed wiring` request. `only` limits repair/remove to item ids
/// (`user-env`, `system-temp`, `shell-hook` or `shell-hook:<shell>`,
/// `claude-hook`, `folders`).
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedWiringRequest {
    pub action: ManagedWiringAction,
    #[serde(default)]
    pub dry_run: bool,
    /// Turn the system-wide temp folder on or off; `None` keeps the current choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_temp: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub only: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedWiringState {
    Ok,
    Missing,
    Stale,
    Conflict,
    Unsupported,
    Off,
}

/// One user-environment variable as Quickthorn wants it and as programs see it.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedWiringVar {
    pub name: String,
    pub expected: Option<String>,
    /// Stored in the user environment (what newly started programs inherit).
    pub persisted: Option<String>,
    /// Seen by the process that produced this report.
    pub current: Option<String>,
    /// Seen by a freshly started shell, when the check could run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedWiringItem {
    pub id: String,
    pub label: String,
    /// The state after this action; on a dry run, the state it would have.
    pub state: ManagedWiringState,
    /// The state before a repair or remove (absent for status).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<ManagedWiringState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
    /// Repair or remove changed this item (or would, on a dry run).
    #[serde(default)]
    pub changed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vars: Vec<ManagedWiringVar>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedWiringReport {
    pub action: ManagedWiringAction,
    pub dry_run: bool,
    pub items: Vec<ManagedWiringItem>,
    pub system_temp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_path: Option<String>,
    /// How the fresh-environment check ran, or why it could not.
    pub probe: String,
    /// Programs started before the user environment changed must be restarted.
    pub restart_needed: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedSessionShell {
    Pwsh,
    Bash,
    Zsh,
    Fish,
    Cmd,
    Json,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct ManagedSessionEnv {
    pub session: String,
    pub path: String,
    pub env: BTreeMap<String, String>,
    pub skipped: Vec<SkippedManagedProfile>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct SkippedManagedProfile {
    pub profile: String,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedShellHookShell {
    Pwsh,
    /// Windows PowerShell 5.1 (`powershell.exe`).
    Powershell,
    Bash,
    Zsh,
    Fish,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedShellHookAction {
    Print,
    Install,
    Remove,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedAdvisoryTool {
    pub id: String,
    pub description: String,
    pub folders: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedShellHookReport {
    pub shell: ManagedShellHookShell,
    pub action: ManagedShellHookAction,
    pub profile_path: String,
    pub installed: bool,
    pub changed: bool,
    pub dry_run: bool,
    pub snippet: String,
    pub advisory_only_tools: Vec<ManagedAdvisoryTool>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedProfileInfo {
    pub id: String,
    pub description: String,
    pub source: ManagedProfileSource,
    pub active: bool,
    pub detected: bool,
    pub advisory_folders: Vec<ManagedProfileFolderLabel>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ManagedProfileSource {
    Bundled,
    User,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct ManagedProfileFolderLabel {
    pub path: String,
    pub kind: String,
    pub exists: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(
    tag = "action",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum ManagedConfigEdit {
    AddLocation {
        draft: ManagedLocationDraft,
    },
    AddRoot {
        id: String,
        mode: ManagedRootMode,
        path: Option<String>,
    },
    RemoveRoot {
        id: String,
    },
    /// Dry run returns missingLocations. Supply that exact map to confirm.
    RemoveMissing {
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        reviewed: BTreeMap<String, String>,
    },
    Set {
        setting: String,
        value: String,
    },
    Reset {
        setting: String,
    },
    AddKind {
        id: String,
        retain_days: Option<u32>,
    },
    RemoveKind {
        id: String,
    },
    SetProfile {
        id: String,
        active: bool,
    },
}

impl ManagedConfigEdit {
    pub fn affects_retention(&self) -> bool {
        let setting = match self {
            Self::Set { setting, .. } | Self::Reset { setting } => setting,
            _ => return false,
        };
        let mut parts = setting.split('.');
        matches!(
            (parts.next(), parts.next(), parts.next(), parts.next()),
            (Some("policy"), Some("max_retain_days"), None, None)
                | (
                    Some("root"),
                    Some(_),
                    Some("retain_days" | "kind" | "kinds"),
                    None
                )
                | (Some("kind"), Some(_), Some("retain_days"), None)
        )
    }
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedReport {
    pub roots: Vec<ManagedRootReport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery: Vec<ManagedRecoveryEntry>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedRecoveryReport {
    pub entries: Vec<ManagedRecoveryEntry>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedRecoveryStatus {
    Pending,
    Returned,
    Quarantined,
    NeedsAttention,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedRecoveryEntry {
    pub root: String,
    pub receipt: Option<PathBuf>,
    pub status: ManagedRecoveryStatus,
    pub location: Option<PathBuf>,
    pub original: Option<PathBuf>,
    pub destination: Option<PathBuf>,
    pub staging: Option<PathBuf>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedRootReport {
    pub id: String,
    pub mode: ManagedRootMode,
    pub path: Option<String>,
    pub dormant: bool,
    pub folders: Vec<ManagedFolderReport>,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedFolderReport {
    pub path: String,
    pub size: ManagedSize,
    pub kind: Option<String>,
    pub age_seconds: Option<u64>,
    pub created: Option<String>,
    pub retain_until: Option<String>,
    pub producer: Option<String>,
    pub session: Option<String>,
    pub ended: Option<String>,
    pub reason: Option<String>,
    pub state: ManagedLeaseState,
    pub pins: Vec<ManagedPin>,
    pub reasons: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum ManagedSize {
    Known { bytes: u64 },
    Pending,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedLeaseState {
    Unclassified,
    Bound,
    Unbound,
    Invalid,
    PathMismatch,
    Link,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ManagedPin {
    User,
    KeepFile,
    Producer,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedIntakeAction {
    Move,
    MoveAndLink,
    WatchInPlace,
    Skip,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedScanRequest {
    pub roots: Vec<String>,
    #[serde(default)]
    pub include_scratch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_entries: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_root: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedScanCandidate {
    pub path: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_root: Option<String>,
    pub recommended_action: ManagedIntakeAction,
    pub reason: String,
    pub same_volume: bool,
    #[serde(default)]
    pub cross_volume_warning: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedScanReport {
    pub version: u32,
    pub roots: Vec<String>,
    pub candidates: Vec<ManagedScanCandidate>,
    pub total_bytes: u64,
    /// The sum above covers only entries whose measurement completed.
    #[serde(default)]
    pub pending_count: usize,
    #[serde(default)]
    pub total_complete: bool,
    pub visited_entries: u64,
    pub incomplete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incomplete_reason: Option<String>,
    pub skipped_managed_roots: u64,
    pub skipped_protected: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedIntakeChoice {
    pub path: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_root: Option<String>,
    pub action: ManagedIntakeAction,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedIntakePlan {
    pub version: u32,
    pub generated_at: String,
    pub items: Vec<ManagedIntakeChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedIntakeItemStatus {
    Moved,
    MovedAndLinked,
    WatchedInPlace,
    Skipped,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedIntakeItemOutcome {
    pub path: String,
    pub action: ManagedIntakeAction,
    pub status: ManagedIntakeItemStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_root_id: Option<String>,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedIntakeReport {
    pub plan_id: String,
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<crate::JobId>,
    pub moved_bytes: u64,
    pub items: Vec<ManagedIntakeItemOutcome>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedScheduleState {
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedLastReport {
    pub schema: String,
    pub generated_at: String,
    pub ready_to_quarantine_count: usize,
    pub ready_to_quarantine_bytes: u64,
    pub quarantined_count: usize,
    pub quarantined_bytes: u64,
    pub purged_count: usize,
    pub purged_bytes: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_sessions_skipped: Vec<ManagedOpenSessionSkipped>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub low_free_space: Vec<ManagedLowSpaceWarning>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<ManagedScheduledRootSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedOpenSessionSkipped {
    pub root: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedLowSpaceWarning {
    pub root: String,
    pub path: String,
    pub free_bytes: u64,
    pub threshold_bytes: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedScheduledRootSummary {
    pub id: String,
    pub ready_to_quarantine_count: usize,
    pub ready_to_quarantine_bytes: u64,
    pub quarantined_count: usize,
    pub quarantined_bytes: u64,
    pub purged_count: usize,
    pub purged_bytes: u64,
    pub auto_quarantine: bool,
    pub auto_purge: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_free_space_bytes: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_plan_and_mutation_schema_names_match_serialized_fields() {
        fn check<T: JsonSchema + Serialize>(value: T, state: &str, fields: &[&str]) {
            let encoded = serde_json::to_value(value).unwrap();
            assert_eq!(encoded["state"], state);
            let schema = serde_json::to_value(schemars::schema_for!(T)).unwrap();
            let variant = schema["oneOf"]
                .as_array()
                .unwrap()
                .iter()
                .find(|variant| variant["properties"]["state"]["enum"][0] == state)
                .unwrap();
            let properties = variant["properties"].as_object().unwrap();
            for field in fields {
                assert!(
                    encoded.get(field).is_some(),
                    "missing wire field {state}.{field}"
                );
            }
            let encoded = encoded.as_object().unwrap();
            assert_eq!(
                encoded.keys().collect::<Vec<_>>(),
                properties.keys().collect::<Vec<_>>()
            );
        }

        check(
            ManagedPlanWindow::Ready {
                plan_id: "digest".into(),
                expires: "2030-01-01T00:00:00Z".into(),
                quarantine_count: 2,
                keep_count: 3,
                report_only_count: 4,
                bytes: 42,
                total: 9,
                offset: 0,
                rows: vec![],
            },
            "ready",
            &["planId", "quarantineCount", "keepCount", "reportOnlyCount"],
        );
        check(
            ManagedMutation::Applied {
                quarantined_count: 2,
                quarantined_bytes: 42,
                skipped_count: 1,
                skips: vec![],
                not_attempted: 3,
                stop_reason: Some("permission refused".into()),
                latest_receipt: Some("receipt.json".into()),
            },
            "applied",
            &[
                "quarantinedCount",
                "quarantinedBytes",
                "skippedCount",
                "notAttempted",
                "stopReason",
                "latestReceipt",
            ],
        );
    }

    #[test]
    fn managed_setting_default_round_trip_preserves_absent_and_unset() {
        let absent = serde_json::json!({
            "key": "sessions.root",
            "descriptionId": "sessions.root",
            "value": "scratch",
            "source": {"kind": "default"}
        });
        let mut unset = absent.clone();
        unset["defaultValue"] = serde_json::Value::Null;
        for value in [absent, unset] {
            let setting: ManagedSettingValue = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(setting).unwrap(), value);
        }
    }

    #[test]
    fn adopt_replacement_defaults_to_false_and_round_trips() {
        let legacy = r#"{"action":"adopt","path":"/managed/repro","kind":"scratch"}"#;
        let command = serde_json::from_str::<ManagedFolderCommand>(legacy).unwrap();
        assert!(matches!(
            command,
            ManagedFolderCommand::Adopt { replace: false, .. }
        ));
        let replacement = ManagedFolderCommand::Adopt {
            path: "/managed/repro".into(),
            kind: "scratch".into(),
            why: None,
            replace: true,
        };
        let encoded = serde_json::to_string(&replacement).unwrap();
        assert_eq!(
            serde_json::from_str::<ManagedFolderCommand>(&encoded).unwrap(),
            replacement
        );
    }

    #[test]
    fn managed_folders_contract() {
        let report = ManagedReport {
            recovery: Vec::new(),
            roots: vec![ManagedRootReport {
                id: "scratch".into(),
                mode: ManagedRootMode::Allocate,
                path: Some("/managed".into()),
                dormant: false,
                reasons: Vec::new(),
                folders: vec![ManagedFolderReport {
                    path: "/managed/repro".into(),
                    kind: Some("scratch".into()),
                    size: ManagedSize::Pending,
                    age_seconds: Some(0),
                    created: Some("2026-12-03T08:00:00+00:00".into()),
                    retain_until: None,
                    producer: Some("runner".into()),
                    session: Some("abcd1234".into()),
                    ended: Some("2026-12-03T08:30:00Z".into()),
                    reason: Some("Parser repro".into()),
                    pins: vec![ManagedPin::Producer],
                    state: ManagedLeaseState::Unbound,
                    reasons: vec!["unbound".into()],
                }],
            }],
        };
        let request = ManagedReportQuery {
            root: Some("scratch".into()),
        };
        let command = ManagedFolderCommand::New {
            kind: "scratch".into(),
            why: "Parser repro".into(),
            root: Some("scratch".into()),
            name: Some("repro".into()),
        };
        let plan = ManagedPlan {
            schema: "quickthorn.plan/v1".into(),
            created: "2026-12-03T08:30:00Z".into(),
            expires: "2026-12-03T09:30:00Z".into(),
            platform: "linux".into(),
            config_revision: "a".repeat(64),
            integrity: Some("b".repeat(64)),
            folders: vec![ManagedPlannedFolder {
                path: "/managed/repro".into(),
                identity: Some(ManagedPlanIdentity {
                    platform: ManagedPlanIdentityPlatform::Linux,
                    volume: "0100000000000000".into(),
                    object: "0200000000000000".into(),
                    guard_seconds: Some(1_764_751_800),
                    guard_nanos: Some(0),
                }),
                root: "scratch".into(),
                kind: Some("scratch".into()),
                verdict: ManagedVerdict::Quarantine,
                reasons: vec!["The keep period has ended.".into()],
                bytes: Some(1024),
                bytes_reason: None,
                checks: BTreeMap::from([
                    (ManagedCheck::Confinement, ManagedCheckStatus::Passed),
                    (ManagedCheck::Pins, ManagedCheckStatus::Passed),
                    (ManagedCheck::Lease, ManagedCheckStatus::Passed),
                    (ManagedCheck::InUse, ManagedCheckStatus::BestEffort),
                    (ManagedCheck::OpenFiles, ManagedCheckStatus::BestEffort),
                    (ManagedCheck::Git, ManagedCheckStatus::Passed),
                    (ManagedCheck::NeverTouch, ManagedCheckStatus::Passed),
                ]),
            }],
        };
        let json = serde_json::json!({
            "report": report,
            "query": request,
            "command": command,
            "sessionEnvCommand": ManagedFolderCommand::Env {
                shell: ManagedSessionShell::Json,
                repo: Some("/work/first".into()),
                producer: Some("runner".into()),
                pid: Some(84),
            },
            "sessionCloseCommand": ManagedFolderCommand::Close { session: "abcd1234".into() },
            "sessionEnvSchema": schemars::schema_for!(ManagedSessionEnv),
            "profileInfoSchema": schemars::schema_for!(ManagedProfileInfo),
            "reportSchema": schemars::schema_for!(ManagedReport),
            "querySchema": schemars::schema_for!(ManagedReportQuery),
            "commandSchema": schemars::schema_for!(ManagedFolderCommand),
            "configEditSchema": schemars::schema_for!(ManagedConfigEdit),
            "plan": plan,
            "planCheckSchema": schemars::schema_for!(ManagedCheck),
            "planQuery": ManagedPlanQuery { root: Some("scratch".into()) },
            "planQuerySchema": schemars::schema_for!(ManagedPlanQuery),
            "planSchema": schemars::schema_for!(ManagedPlan),
            "applyCommandSchema": schemars::schema_for!(ManagedApplyCommand),
            "applyReportSchema": schemars::schema_for!(ManagedApplyReport),
            "restoreCommandSchema": schemars::schema_for!(ManagedRestoreCommand),
            "restoreReportSchema": schemars::schema_for!(ManagedRestoreReport),
            "purgeCommandSchema": schemars::schema_for!(ManagedPurgeCommand),
            "purgeReportSchema": schemars::schema_for!(ManagedPurgeReport),
            "recoveryReportSchema": schemars::schema_for!(ManagedRecoveryReport),
        });
        insta::assert_snapshot!(
            "managed_folders_contract",
            serde_json::to_string_pretty(&json).unwrap()
        );
    }
}
