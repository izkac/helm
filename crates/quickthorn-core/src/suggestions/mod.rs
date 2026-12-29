//! Folder suggestions: file contract, decay, locked writes, and visit eligibility.
//!
//! Constants and the v1 file shape live here. The process lock is the shared
//! helper in [`crate::store_lock`]. The workspace attaches a writer and learns
//! a visit only after a folder listing completes.

mod day;
mod eligibility;
pub mod evaluate;
mod exclude;
mod gate;
mod options;
mod rank;
mod roots;
mod schedule;
mod store;
mod trace;
mod writer;

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use day::{FixedUtcDay, SystemUtcDaySource, UtcDaySource};
pub(crate) use eligibility::classify_visit;
pub use exclude::{compile_exclusions, compile_exclusions_with_case, ExclusionMatcher};
pub use gate::{parse_gate, recorded_gate, GateError, GateRecord, GateVerdict};
pub use options::{
    apply_suggestion_settings_transition, fixed_default_suggestions_probe,
    production_suggestions_probe, FixedSuggestionsProbe, SettingsSuggestionsProbe,
    SuggestionsAttachDiagnostic, SuggestionsAttachOptions,
};
pub(crate) use rank::format_visits;
pub use rank::{
    admit_visit, cmp_rank, prune_expired, record_visit, round_visits, score, AdmitOutcome,
    UpdatedVisit, VisitRecord,
};
pub(crate) use roots::CompiledRoots;
pub use roots::{exclusion_case_folds, SuggestionRoots};
pub use schedule::{SuggestionTimings, WriteSchedule};
pub use store::{
    encoded_path_len, new_instance_id, open_store, read_store, write_store, CorruptReason,
    OpenedStore, ReadStore, StoreSnapshot, StoreStatus, StoreWriteError,
};
pub(crate) use trace::{format_trace_day, TraceLog, VisitOrigin};
pub use trace::{trace_path_from_env, trace_path_from_value, TraceLimits, TraceSink};
pub(crate) use writer::ensure_exclusion_room;
pub use writer::{
    exclusion_pattern, normalize_exclusion_separators, ForgetReport, PollAction, PollReport,
    SuggestionSettingsProbe, SuggestionStoreError, SuggestionWriter, TransitionReport, WriteReport,
    WriterParts,
};

/// Compiled default of `navigation.folder_suggestions`.
///
/// Task 6.1 reads this when it adds the settings field. It is true only when
/// [`recorded_gate`]'s verdict is `pass`.
pub const DEFAULT_FOLDER_SUGGESTIONS: bool = false;
/// Days in the decay half-life `H`.
pub const HALF_LIFE_DAYS: u32 = 7;
/// Records scoring below this are dropped on write and load.
pub const SCORE_FLOOR: f64 = 0.05;
/// Most folder records a store keeps.
pub const RECORD_CAP: usize = 500;
/// A suggestions file larger than this is corrupt. 4 MiB.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Encoded local paths longer than this are never recorded.
pub const MAX_ENCODED_PATH_BYTES: usize = 4_096;
/// Most user exclusion patterns.
pub const MAX_EXCLUSION_PATTERNS: usize = 64;
/// Most UTF-8 bytes in one exclusion pattern.
pub const MAX_PATTERN_BYTES: usize = 512;
/// Tick frontends pass as [`SuggestionsAttachOptions::background_tick`].
///
/// CLI task 8.1, desktop task 9.1, and TUI task 10.1. One second is inside
/// the 5 s debounce and the 30 s force and re-check deadlines. The thread
/// sleeps until the writer’s next wake, and never longer than this.
pub const SUGGESTIONS_BACKGROUND_TICK: Duration = Duration::from_secs(1);
/// A write waits this long after the last unwritten change.
pub const WRITE_DEBOUNCE: Duration = Duration::from_secs(5);
/// A write is forced this long after the first unwritten change.
pub const WRITE_FORCE_AFTER: Duration = Duration::from_secs(30);
/// Idle processes re-check the setting and the file on this interval.
pub const RECHECK_INTERVAL: Duration = Duration::from_secs(30);
/// How long a suggestions write waits for the store lock.
///
/// Favorites keep their own 500 ms wait. The suggestions lock is 2 s
/// (Decision 7, task 1.1 ruling 3).
pub const LOCK_WAIT: Duration = Duration::from_secs(2);
/// Default page size for the suggestions observation.
pub const DEFAULT_OBSERVATION_WINDOW: u32 = 50;
/// Largest page the suggestions observation accepts.
pub const MAX_OBSERVATION_WINDOW: u32 = 200;
/// Suggested rows in an empty All view.
pub const EMPTY_VIEW_SECTION_SIZE: usize = 5;
/// A visit value never grows past this.
pub const VISIT_SATURATION: u32 = 10_000;
/// Visit values are written rounded to this step.
pub const VISIT_ROUNDING: f64 = 0.01;
/// Schema version this build writes.
pub const SCHEMA_VERSION: u32 = 1;
/// Suggestions file name in the platform data directory.
pub const FILE_NAME: &str = "folder-suggestions.toml";
/// The one retained backup of a corrupt suggestions file.
pub const CORRUPT_FILE_NAME: &str = "folder-suggestions.corrupt.toml";
/// Sibling lock file. It is not `hotlist.toml.lock`.
pub const LOCK_FILE_NAME: &str = "folder-suggestions.toml.lock";
/// Desktop and TUI override: a complete path to the suggestions file.
pub const ENV_FILE: &str = "QUICKTHORN_FOLDER_SUGGESTIONS_FILE";
/// Shared frontend resolution: a complete environment override, otherwise
/// `data_dir()/folder-suggestions.toml`. Explicit caller flags take precedence.
pub fn default_path() -> Result<std::path::PathBuf, SuggestionStoreError> {
    if let Some(path) = std::env::var_os(ENV_FILE).filter(|path| !path.is_empty()) {
        return Ok(path.into());
    }
    quickthorn_platform::paths::data_dir()
        .map(|directory| directory.join(FILE_NAME))
        .map_err(|error| SuggestionStoreError::Io {
            path: "<platform data dir>".into(),
            message: error.to_string(),
        })
}
/// Why suggestion commands are unavailable until a store is attached.
pub const STORE_INACTIVE_REASON: &str = "folder suggestions store is inactive";
/// Why suggestion commands are unavailable when the setting turns them off.
pub const SUGGESTIONS_OFF_REASON: &str = "suggestions are turned off";

/// A v1 suggestions file: identity, epoch, and folder records.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionDocument {
    pub version: u32,
    pub instance: String,
    pub epoch: u64,
    #[serde(default)]
    pub folder: Vec<SuggestionFolder>,
}

/// One learned folder. No timestamps finer than a day, and no other fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionFolder {
    pub path: SuggestionPath,
    pub visits: f64,
    pub last_visit: SuggestionDay,
}

/// The stored path is a local favorite identity: `Text` or `Native` segments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SuggestionPath {
    Local {
        segments: Vec<quickthorn_api::FavoritePathSegment>,
    },
}

/// A UTC calendar day, stored as a TOML local date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "toml::value::Datetime", into = "toml::value::Datetime")]
pub struct SuggestionDay {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

impl TryFrom<toml::value::Datetime> for SuggestionDay {
    type Error = &'static str;

    fn try_from(value: toml::value::Datetime) -> Result<Self, Self::Error> {
        if value.time.is_some() || value.offset.is_some() {
            return Err("last_visit must be a TOML local date");
        }
        let Some(date) = value.date else {
            return Err("last_visit must be a TOML local date");
        };
        Ok(Self {
            year: date.year,
            month: date.month,
            day: date.day,
        })
    }
}

impl From<SuggestionDay> for toml::value::Datetime {
    fn from(day: SuggestionDay) -> Self {
        Self {
            date: Some(toml::value::Date {
                year: day.year,
                month: day.month,
                day: day.day,
            }),
            time: None,
            offset: None,
        }
    }
}
