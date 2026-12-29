//! Folder-suggestion wire types. Additive on API v2; no version constant.
//!
//! Visit values and scores are decimal text rounded to 0.01. [`QueryResult`]
//! is [`Eq`], so the wire does not carry a binary float.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::FavoriteTarget;

/// Why the suggestions observation is empty or partial.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FolderSuggestionsStatus {
    // Empty struct variants, not units: serde's internally tagged form only
    // rejects unknown fields on variants that have a field list.
    Enabled {},
    DisabledBySetting {},
    InactiveNewerVersion {},
    /// The corrupt file could not be backed up, so this process stays inactive.
    InactiveBackupFailed {},
    RecoveredFromCorruption {
        backup: String,
    },
    /// This workspace has no suggestions store attached.
    ///
    /// Distinct from a failed backup and from the setting being off. A
    /// headless or test workspace can answer the query without a store.
    NotAttached {},
}

/// A visit value or score printed to two decimals, for example `"12.43"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct SuggestionDecimal(pub String);

/// One suggestion row. `target` is the typed local destination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderSuggestionRecord {
    pub id: String,
    pub target: FavoriteTarget,
    pub display_path: String,
    pub visits: SuggestionDecimal,
    pub last_visit: String,
    pub score: SuggestionDecimal,
}

/// One page of folder suggestions, plus why the page looks the way it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FolderSuggestionsWindow {
    pub records: Vec<FolderSuggestionRecord>,
    pub total: u64,
    pub more: bool,
    pub epoch: u64,
    pub status: FolderSuggestionsStatus,
}

/// `folders.forget_suggestion` arguments. `path` is the local folder identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ForgetSuggestionArgs {
    pub path: FavoriteTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<bool>,
}

/// `folders.clear_suggestions` takes an empty object, not null.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClearSuggestionsArgs {}

/// What Forget did. An unknown folder is not an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ForgetSuggestionOutcome {
    Forgotten,
    NotPresent,
    ForgottenAndExcluded,
    /// Exclusion saved and live matches hidden; disk removal awaits a retry.
    ForgottenAndExcludedPurgePending,
}

/// How many records Clear removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClearSuggestionsOutcome {
    pub removed: u64,
}

/// Turning suggestions off deletes the files, or names whatever remains.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SuggestionSettingsTransition {
    // Empty struct so an unknown field next to `kind` is refused.
    Deleted {},
    Remaining { paths: Vec<String> },
}

/// Whether an exclusion purge finished in the same command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionPurgeOutcome {
    Completed,
    Pending,
}

/// Argument and outcome types kept on the public schema before commands return them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FolderSuggestionContracts {
    pub forget_args: ForgetSuggestionArgs,
    pub clear_args: ClearSuggestionsArgs,
    pub forget_outcome: ForgetSuggestionOutcome,
    pub clear_outcome: ClearSuggestionsOutcome,
    pub settings_transition: SuggestionSettingsTransition,
    pub exclusion_purge: ExclusionPurgeOutcome,
    pub observation: FolderSuggestionsWindow,
}
