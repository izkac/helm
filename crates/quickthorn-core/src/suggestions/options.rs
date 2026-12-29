//! What a workspace needs to attach the suggestions store.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::clock::Clock;
use crate::settings::SettingsStore;

use super::day::UtcDaySource;
use super::roots::SuggestionRoots;
use super::schedule::SuggestionTimings;
use super::trace::TraceSink;
use super::writer::SuggestionSettingsProbe;
use super::DEFAULT_FOLDER_SUGGESTIONS;

/// Fixed settings for tests and headless defaults; ignores `settings.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedSuggestionsProbe {
    effective: bool,
    network: bool,
    removable: bool,
}

impl FixedSuggestionsProbe {
    pub fn new(effective: bool, network: bool, removable: bool) -> Self {
        Self {
            effective,
            network,
            removable,
        }
    }
}

impl SuggestionSettingsProbe for FixedSuggestionsProbe {
    fn suggestions_effective(&self) -> Result<bool, super::SuggestionStoreError> {
        Ok(self.effective)
    }

    fn include_network(&self) -> bool {
        self.network
    }

    fn include_removable(&self) -> bool {
        self.removable
    }
}

/// Fixed compiled defaults for tests and headless callers without settings.
/// This ignores `settings.toml`; frontends use [`production_suggestions_probe`].
pub fn fixed_default_suggestions_probe(record_recent_folders: bool) -> FixedSuggestionsProbe {
    FixedSuggestionsProbe::new(
        record_recent_folders && DEFAULT_FOLDER_SUGGESTIONS,
        false,
        false,
    )
}

/// Settings-backed probe for CLI, desktop and TUI store attachment.
pub fn production_suggestions_probe(settings: SettingsStore) -> SettingsSuggestionsProbe {
    SettingsSuggestionsProbe::new(settings.path(), DEFAULT_FOLDER_SUGGESTIONS)
}

/// Reads suggestion settings from `settings.toml`.
///
/// [`SuggestionSettingsProbe::suggestions_effective`] re-reads the file. That
/// runs on the write path, which already does file I/O. [`Self::include_network`]
/// and [`Self::include_removable`] return the in-memory cache. The cache is
/// filled by that re-read and by [`SuggestionSettingsProbe::cache_include_flags`]
/// when the workspace saves settings, so a visit does not open the file.
pub struct SettingsSuggestionsProbe {
    path: PathBuf,
    default_folder_suggestions: bool,
    network: AtomicBool,
    removable: AtomicBool,
    loads: AtomicU64,
    exclusions: Mutex<SettingsExclusions>,
}

struct SettingsExclusions {
    home: String,
    matcher: Arc<Mutex<super::ExclusionMatcher>>,
}

impl SettingsSuggestionsProbe {
    /// `default_folder_suggestions` is used only when the key is absent.
    /// Production passes [`DEFAULT_FOLDER_SUGGESTIONS`].
    pub fn new(path: impl Into<PathBuf>, default_folder_suggestions: bool) -> Self {
        Self {
            path: path.into(),
            default_folder_suggestions,
            network: AtomicBool::new(false),
            removable: AtomicBool::new(false),
            loads: AtomicU64::new(0),
            exclusions: Mutex::new(SettingsExclusions {
                home: exclusion_home(),
                matcher: Arc::new(Mutex::new(super::ExclusionMatcher::none())),
            }),
        }
    }
}

impl SuggestionSettingsProbe for SettingsSuggestionsProbe {
    fn suggestions_effective(&self) -> Result<bool, super::SuggestionStoreError> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        let settings = SettingsStore::at(self.path.as_path())
            .load()
            .map_err(|error| super::SuggestionStoreError::Io {
                path: self.path.display().to_string(),
                message: error.to_string(),
            })?;
        {
            let cache = self
                .exclusions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let refs: Vec<_> = settings
                .navigation
                .suggestion_exclusions
                .iter()
                .map(String::as_str)
                .collect();
            let matcher = super::compile_exclusions(&refs, &cache.home)?;
            *cache.matcher.lock().unwrap_or_else(PoisonError::into_inner) = matcher;
        }
        self.network.store(
            settings.navigation.suggest_network_folders,
            Ordering::SeqCst,
        );
        self.removable.store(
            settings.navigation.suggest_removable_folders,
            Ordering::SeqCst,
        );
        Ok(settings
            .navigation
            .suggestions_effective(self.default_folder_suggestions))
    }

    fn include_network(&self) -> bool {
        self.network.load(Ordering::SeqCst)
    }

    fn include_removable(&self) -> bool {
        self.removable.load(Ordering::SeqCst)
    }

    fn cache_include_flags(&self, network: bool, removable: bool) {
        self.network.store(network, Ordering::SeqCst);
        self.removable.store(removable, Ordering::SeqCst);
    }

    fn exclusion_matcher(&self) -> Option<super::ExclusionMatcher> {
        let cache = self
            .exclusions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let matcher = cache
            .matcher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        Some(matcher)
    }

    fn set_exclusion_context(&self, home: String, matcher: Arc<Mutex<super::ExclusionMatcher>>) {
        *self
            .exclusions
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = SettingsExclusions { home, matcher };
    }

    fn settings_load_count(&self) -> u64 {
        self.loads.load(Ordering::SeqCst)
    }

    fn record_recent_folders(&self) -> bool {
        // ponytail: an unreadable settings file keeps the in-process switch in charge.
        SettingsStore::at(self.path.as_path())
            .load()
            .map_or(true, |settings| settings.navigation.record_recent_folders)
    }
}

/// Settings transition with no workspace. Task 8.1's `settings set` calls this
/// so a standalone save deletes or purges the same way dispatch does.
///
/// `suggestions_path` is the suggestions file, not `settings.toml`.
pub fn apply_suggestion_settings_transition(
    suggestions_path: &Path,
    old: &crate::NavigationSettings,
    new: &crate::NavigationSettings,
) -> Result<super::TransitionReport, super::SuggestionStoreError> {
    let old_effective = old.suggestions_effective(DEFAULT_FOLDER_SUGGESTIONS);
    let new_effective = new.suggestions_effective(DEFAULT_FOLDER_SUGGESTIONS);
    let home = exclusion_home();
    // Disable follows a successful settings save. Open with the new off state
    // so lock/I/O failures become Remaining paths instead of aborting the report.
    // Enable still opens with the old off state and must succeed before saving.
    let probe = FixedSuggestionsProbe::new(old_effective && new_effective, false, false);
    let opened = super::SuggestionWriter::open(
        suggestions_path.to_path_buf(),
        probe,
        super::WriterParts {
            clock: Arc::new(crate::SystemClock),
            day: Arc::new(super::SystemUtcDaySource),
            park: Arc::new(std::thread::sleep),
        },
    );
    let mut writer = match opened {
        Ok(writer) => writer,
        // Suggestions stay on and the settings are already saved: a store that
        // cannot be opened now (busy lock, I/O) leaves added exclusions as a
        // pending purge. Every later attach re-applies the saved exclusions,
        // hiding and purging the matches. A failed enable still refuses before
        // its save (`Workspace::update_settings` runs it first).
        Err(super::SuggestionStoreError::LockBusy | super::SuggestionStoreError::Io { .. })
            if old_effective && new_effective =>
        {
            let added = new
                .suggestion_exclusions
                .iter()
                .any(|pattern| !old.suggestion_exclusions.contains(pattern));
            return Ok(super::TransitionReport {
                disabled: None,
                purge: added.then_some(quickthorn_api::ExclusionPurgeOutcome::Pending),
                fresh: false,
            });
        }
        Err(error) => return Err(error),
    };
    let refs: Vec<&str> = new
        .suggestion_exclusions
        .iter()
        .map(String::as_str)
        .collect();
    let matcher = super::compile_exclusions(&refs, &home)?;
    writer.apply_settings_transition(
        old_effective,
        new_effective,
        &old.suggestion_exclusions,
        &new.suggestion_exclusions,
        move |candidate| matcher.matches_suggestion(candidate),
    )
}

fn exclusion_home() -> String {
    let home = SuggestionRoots::from_process().home;
    let text = home.to_string_lossy();
    if text.is_empty() {
        "/".to_owned()
    } else {
        text.into_owned()
    }
}

/// A non-fatal startup failure. The workspace remains `NotAttached` and retries
/// at the next process start; every frontend can display the same typed reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestionsAttachDiagnostic {
    pub path: PathBuf,
    pub reason: super::SuggestionStoreError,
}

/// Store path plus the injected clock, calendar, roots, and optional trace.
pub struct SuggestionsAttachOptions<P> {
    pub probe: P,
    pub day: Arc<dyn UtcDaySource>,
    pub clock: Arc<dyn Clock>,
    pub trace: Option<TraceSink>,
    pub roots: SuggestionRoots,
    /// How often the workspace thread wakes. `None` starts no thread, which
    /// is what tests use so they can drive `poll_folder_work` and flush by
    /// hand. Every frontend passes [`super::SUGGESTIONS_BACKGROUND_TICK`]:
    /// CLI task 8.1, desktop task 9.1, and TUI task 10.1.
    pub background_tick: Option<Duration>,
    /// Debounce, force-after, and re-check. Production uses
    /// [`SuggestionTimings::default`].
    pub timings: SuggestionTimings,
}
