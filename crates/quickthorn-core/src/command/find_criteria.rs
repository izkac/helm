//! The shared typed find criteria model (workspace-find-redesign 6.1).
//!
//! [`FindStartArgs`] is the wire form: the original `find.start` arguments
//! plus the expanded criteria, every new field optional. [`FindStartArgs::criteria`]
//! turns it into one resolved [`FindCriteria`] — legacy arguments mapped,
//! contradictions refused, limits and values checked — which is what
//! `find.start` ([`crate::Workspace::start_find`], the only production
//! caller) walks with and what the submitted summary
//! ([`quickthorn_api::FindQueryInfo`]) reports.
//!
//! # Legacy argument mapping
//!
//! | legacy argument           | maps to                                   | contradicted by |
//! | ------------------------- | ----------------------------------------- | --------------- |
//! | `root: p`                 | `scope: custom`, `roots: [{path: p}]`     | `roots`; a `scope` other than `custom` |
//! | `match_case: true`        | default of `name_match_case` **and** `content_match_case` | either set to `false` |
//! | `regex: true`             | `name_mode: regex`                        | any other `name_mode` |
//! | `whole_words: true`       | `content_whole_word: true`                | `content_whole_word: false` |
//! | `modified_within_days: n` | `modified: {kind: within, amount: n, unit: days}` | any other `modified` |
//! | `target`, `size_min`, `size_max`, `max_depth`, `name`, `content` | unchanged — they are the model's entry-kind, inclusive size bounds, depth and texts | — |
//!
//! A legacy flag left `false` / omitted never contradicts anything (it
//! cannot be told from "not sent"); agreeing duplicates are accepted. With
//! every new field omitted a request means exactly what it meant before —
//! with one deliberate tightening: unknown argument keys are now refused.
//!
//! # Limits
//!
//! Checked before any matcher is compiled or walk started (the JSON value is
//! already parsed by the time a handler runs, so "before allocation" means
//! before anything *find* allocates):
//! [`quickthorn_api::FIND_MAX_ROOTS`] roots of at most
//! [`quickthorn_api::FIND_ROOT_PATH_MAX_BYTES`] bytes;
//! [`quickthorn_api::FIND_MAX_EXCLUDE_PATTERNS`] patterns per exclusion list, each
//! at most [`quickthorn_api::FIND_EXCLUDE_PATTERN_MAX_BYTES`] bytes;
//! [`quickthorn_api::FIND_MAX_EXTENSION_GROUPS`] extension groups, ids at most
//! [`quickthorn_api::FIND_EXTENSION_GROUP_ID_MAX_BYTES`] bytes; a date-range zone
//! name at most [`quickthorn_api::FIND_TIMEZONE_MAX_BYTES`] bytes; an age amount
//! 1 ..= [`quickthorn_api::FIND_AGE_MAX_AMOUNT`]. `name`, `content` and the legacy
//! `root` keep their previous (unbounded) input; their summary copies are
//! bounded by [`quickthorn_api::FIND_QUERY_TEXT_MAX_BYTES`] as before.
//!
//! Every criterion of the model is applied by the find engine; a criterion
//! is only ever refused for its value (malformed, over a limit, or
//! contradicting another argument), never ignored.
//!
//! # Roots
//!
//! A custom root is an absolute path without `.` / `..` segments (refused on
//! `roots[i].path`), so one folder cannot pass as two roots. Overlap and
//! repetition are resolved by the walk under the provider's name rule — see
//! [`crate::find::FindQuery::roots`].
//!
//! # Negative content
//!
//! `content_mode: not_contains` negates the literal content text (under the
//! same case and whole-word rules as `contains`; a regex is never negated,
//! so the regex line-piece limit cannot produce a negative hit). A file is
//! a hit only after a complete read of valid UTF-8 text without a match;
//! unreadable, invalid UTF-8, binary and over-limit
//! ([`quickthorn_api::FIND_CONTENT_SCAN_LIMIT_BYTES`]) files are skipped and
//! counted in [`quickthorn_api::FindCoverage`] — see the find engine's
//! `scan_file`.
//!
//! # Matching (6.4)
//!
//! Name modes, the `relative_path` target and their Unicode rules are
//! documented on `crate::name_filter::FindNameMatcher` and
//! [`crate::find::FindFilters`]; content regex semantics (line by line,
//! span limit, simple case folding, whole word) on the find content
//! matcher. `name_match_case` and `content_match_case` are independent; the
//! legacy `match_case` is the default of both. A name regex that does not
//! compile is a field error on `name`, a content regex one on `content`.
//!
//! # Types and dates (6.5)
//!
//! `extension_groups` name groups of the versioned table
//! [`crate::find::extension_group_table`] (unknown id → field error on
//! `extension_groups[i]`). `modified` ages and calendar ranges resolve once
//! at submission against the workspace's wall clock and local zone — see
//! the `crate::find` date module docs ([`crate::find::resolve_modified`]):
//! `timezone` is `local` or this machine's zone identifier (recorded in the
//! submitted query); ranges take whole local days, never 24-hour ones.
//! `size_min` / `size_max` are inclusive; `size_min > size_max` is not
//! refused (legacy: it simply matches nothing). An entry without a
//! modified time is skipped and counted, never matched.
//!
//! # Exclusions and hidden entries
//!
//! `exclude_files` / `exclude_folders` hold basename patterns, one name each
//! (validated here: no separator, no `;`, not blank). Each is a wildcard over
//! the WHOLE basename — `*` any run, `?` one character, everything else
//! literal; no substring match — under the name query's case rule
//! (`name_match_case`; insensitive folds like the name matcher). Folder
//! patterns apply to folders and links to folders, which are then neither
//! hits nor listed (pruned before listing); file patterns to every other
//! entry, which is then never a hit nor read. `hidden: exclude` leaves out
//! what the listing engine marks hidden (`Metadata::is_hidden`: the hidden
//! attribute on Windows, a leading dot on Unix/SFTP) — a hidden folder is not
//! listed either. Roots are always searched. Nothing is excluded by default;
//! [`quickthorn_api::FIND_COMMON_PROJECT_EXCLUDED_FOLDERS`] is the opt-in preset a
//! frontend fills in visibly.

use quickthorn_api::{
    FindAgeUnit, FindContentMode, FindCriteriaProblem, FindHidden, FindModified, FindNameMode,
    FindNameTarget, FindQueryInfo, FindQueryRoot, FindQueryTarget, FindQueryText, FindRoot,
    FindScope, RemoteRouteIdentity, FIND_AGE_MAX_AMOUNT, FIND_ARCHIVE_DEPTH_DEFAULT,
    FIND_ARCHIVE_DEPTH_MAX, FIND_EXCLUDE_PATTERN_MAX_BYTES, FIND_EXTENSION_GROUP_ID_MAX_BYTES,
    FIND_MAX_EXCLUDE_PATTERNS, FIND_MAX_EXTENSION_GROUPS, FIND_MAX_ROOTS,
    FIND_QUERY_TEXT_MAX_BYTES, FIND_ROOT_PATH_MAX_BYTES, FIND_TIMEZONE_MAX_BYTES,
};
use quickthorn_vfs::VPath;

use super::args::{FindStartArgs, FindTargetArg};
use crate::error::{CoreError, Result};

/// The resolved, validated find criteria — one value per criterion, legacy
/// arguments already mapped (see the module docs). Scope is not resolved to
/// folders here: that needs the workspace, and happens once at submission
/// (`Workspace::start_find`): the active pane's folder; both panes' folders
/// (active first); the folders selected in the active pane (by name, a typed
/// `missing` refusal when none is); or `roots` as given. Overlapping and
/// repeated folders are the walk's to resolve — see
/// [`crate::find::FindQuery::roots`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindCriteria {
    /// Skip entries ignored by Git in local worktrees.
    pub skip_git_ignored: bool,
    /// Search method override supplied with the criteria.
    pub index: Option<quickthorn_api::FindIndexMode>,
    /// Where to search.
    pub scope: FindScope,
    /// `custom` folders as submitted (empty for pane scopes).
    pub roots: Vec<FindRoot>,
    /// True when `roots` came from the legacy `root` argument, whose path
    /// keeps its old refusal ([`CoreError::Path`]) instead of a field error.
    pub legacy_root: bool,
    /// Name pattern text.
    pub name: String,
    /// How name parts match.
    pub name_mode: FindNameMode,
    /// What the name pattern matches.
    pub name_target: FindNameTarget,
    /// Case-sensitive name matching.
    pub name_match_case: bool,
    /// Content text; `None` = no content criterion.
    pub content: Option<String>,
    /// How the content text matches.
    pub content_mode: FindContentMode,
    /// Case-sensitive content matching.
    pub content_match_case: bool,
    /// Whole-word content matching.
    pub content_whole_word: bool,
    /// Entry kind.
    pub target: FindQueryTarget,
    /// Extension group ids.
    pub extension_groups: Vec<String>,
    /// The extensions those groups hold (lowercase, union) — resolved from
    /// the table ([`crate::find::extension_group_table`]); an unknown id is
    /// refused on `extension_groups[i]`.
    pub extensions: Vec<String>,
    /// Inclusive minimum size in bytes.
    pub size_min: Option<u64>,
    /// Inclusive maximum size in bytes.
    pub size_max: Option<u64>,
    /// Modified-date criterion.
    pub modified: Option<FindModified>,
    /// Hidden-entry handling.
    pub hidden: FindHidden,
    /// Walk depth cap (`0` = root entries only, `None` = unlimited).
    pub max_depth: Option<u32>,
    /// File basename exclusion patterns.
    pub exclude_files: Vec<String>,
    /// Folder basename exclusion patterns.
    pub exclude_folders: Vec<String>,
    /// Whether Find inspects allowlisted archives.
    pub search_archives: bool,
    /// Maximum archive nesting depth (`1..=FIND_ARCHIVE_DEPTH_MAX`).
    pub max_archive_depth: u8,
}

fn refuse(
    field: impl Into<String>,
    problem: FindCriteriaProblem,
    reason: impl Into<String>,
) -> CoreError {
    CoreError::InvalidFindCriteria {
        field: field.into(),
        problem,
        reason: reason.into(),
    }
}

fn contradicts(field: &str, with: &str) -> CoreError {
    refuse(
        field,
        FindCriteriaProblem::Contradicts {
            with: with.to_owned(),
        },
        format!("`{field}` disagrees with `{with}`"),
    )
}

fn too_many(field: &str, max: usize) -> CoreError {
    refuse(
        field,
        FindCriteriaProblem::TooMany { max: bound(max) },
        format!("at most {max} entries"),
    )
}

fn too_long(field: &str, max_bytes: usize) -> CoreError {
    refuse(
        field,
        FindCriteriaProblem::TooLong {
            max_bytes: bound(max_bytes),
        },
        format!("at most {max_bytes} bytes"),
    )
}

fn invalid(field: &str, reason: impl Into<String>) -> CoreError {
    refuse(field, FindCriteriaProblem::InvalidValue, reason)
}

fn missing(field: &str, reason: impl Into<String>) -> CoreError {
    refuse(field, FindCriteriaProblem::Missing, reason)
}

fn bound(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

impl FindStartArgs {
    /// Map legacy arguments, refuse contradictions, and check every limit
    /// and value — the resolved [`FindCriteria`], or a typed
    /// [`CoreError::InvalidFindCriteria`] naming the field. Pure: nothing is
    /// started or touched.
    pub fn criteria(&self) -> Result<FindCriteria> {
        // --- scope / roots -------------------------------------------------
        if self.root.is_some() && self.roots.is_some() {
            return Err(contradicts("roots", "root"));
        }
        if self.root.is_some() && self.scope.is_some_and(|scope| scope != FindScope::Custom) {
            return Err(contradicts("scope", "root"));
        }
        if self.roots.is_some() && self.scope.is_some_and(|scope| scope != FindScope::Custom) {
            return Err(contradicts("roots", "scope"));
        }
        let (roots, legacy_root) = match (&self.root, &self.roots) {
            (Some(root), _) => (
                vec![FindRoot {
                    path: root.clone(),
                    remote: None,
                }],
                true,
            ),
            (None, Some(roots)) => {
                check_roots(roots)?;
                (roots.clone(), false)
            }
            (None, None) => (Vec::new(), false),
        };
        let scope = self
            .scope
            .unwrap_or(if roots.is_empty() && self.roots.is_none() {
                FindScope::CurrentPane
            } else {
                FindScope::Custom
            });
        if scope == FindScope::Custom && roots.is_empty() {
            return Err(missing("roots", "a custom scope needs at least one root"));
        }

        // --- name ----------------------------------------------------------
        if self.regex
            && self
                .name_mode
                .is_some_and(|mode| mode != FindNameMode::Regex)
        {
            return Err(contradicts("name_mode", "regex"));
        }
        let name_mode = self.name_mode.unwrap_or(if self.regex {
            FindNameMode::Regex
        } else {
            FindNameMode::Text
        });
        if self.match_case && self.name_match_case == Some(false) {
            return Err(contradicts("name_match_case", "match_case"));
        }
        let name_match_case = self.name_match_case.unwrap_or(self.match_case);

        // --- content -------------------------------------------------------
        if self.match_case && self.content_match_case == Some(false) {
            return Err(contradicts("content_match_case", "match_case"));
        }
        if self.whole_words && self.content_whole_word == Some(false) {
            return Err(contradicts("content_whole_word", "whole_words"));
        }
        let content = self.content.clone().filter(|content| !content.is_empty());
        let content_mode = self.content_mode.unwrap_or_default();
        if content.is_none()
            && (content_mode != FindContentMode::Contains
                || self.content_match_case == Some(true)
                || self.content_whole_word == Some(true))
        {
            return Err(missing(
                "content",
                "content options need content text to match",
            ));
        }
        let content_match_case = self.content_match_case.unwrap_or(self.match_case);
        let content_whole_word = self.content_whole_word.unwrap_or(self.whole_words);

        // --- lists ---------------------------------------------------------
        check_extension_groups(&self.extension_groups)?;
        let extensions = crate::find::extensions_of(&self.extension_groups)?;
        check_exclusions("exclude_files", &self.exclude_files)?;
        check_exclusions("exclude_folders", &self.exclude_folders)?;

        // --- modified ------------------------------------------------------
        if let Some(modified) = &self.modified {
            check_modified(modified)?;
        }
        let legacy_age = self.modified_within_days.map(|days| FindModified::Within {
            amount: days,
            unit: FindAgeUnit::Days,
        });
        if let (Some(modified), Some(legacy)) = (&self.modified, &legacy_age) {
            if modified != legacy {
                return Err(contradicts("modified", "modified_within_days"));
            }
        }
        let modified = self.modified.clone().or(legacy_age);

        // --- archives ------------------------------------------------------
        let max_archive_depth = match self.max_archive_depth {
            Some(depth) if !(1..=FIND_ARCHIVE_DEPTH_MAX).contains(&depth) => {
                return Err(invalid(
                    "max_archive_depth",
                    format!("archive depth must be between 1 and {FIND_ARCHIVE_DEPTH_MAX}"),
                ));
            }
            Some(depth) => depth,
            None => FIND_ARCHIVE_DEPTH_DEFAULT,
        };

        Ok(FindCriteria {
            skip_git_ignored: self.skip_git_ignored,
            index: self.index,
            scope,
            roots,
            legacy_root,
            name: self.name.clone(),
            name_mode,
            name_target: self.name_target.unwrap_or_default(),
            name_match_case,
            content,
            content_mode,
            content_match_case,
            content_whole_word,
            target: match self.target {
                None | Some(FindTargetArg::All) => FindQueryTarget::All,
                Some(FindTargetArg::Files) => FindQueryTarget::Files,
                Some(FindTargetArg::Dirs) => FindQueryTarget::Dirs,
            },
            extension_groups: self.extension_groups.clone(),
            extensions,
            size_min: self.size_min,
            size_max: self.size_max,
            modified,
            hidden: self.hidden.unwrap_or_default(),
            max_depth: self.max_depth,
            exclude_files: self.exclude_files.clone(),
            exclude_folders: self.exclude_folders.clone(),
            search_archives: self.search_archives,
            max_archive_depth,
        })
    }
}

fn check_roots(roots: &[FindRoot]) -> Result<()> {
    if roots.is_empty() {
        return Err(missing("roots", "name at least one root"));
    }
    if roots.len() > FIND_MAX_ROOTS {
        return Err(too_many("roots", FIND_MAX_ROOTS));
    }
    for (index, root) in roots.iter().enumerate() {
        let field = format!("roots[{index}].path");
        if root.path.len() > FIND_ROOT_PATH_MAX_BYTES {
            return Err(too_long(&field, FIND_ROOT_PATH_MAX_BYTES));
        }
        if root.path.is_empty() {
            return Err(invalid(&field, "a root needs a path"));
        }
        let path = VPath::parse(&root.path).map_err(|err| invalid(&field, err.to_string()))?;
        // `.` / `..` would let one folder pass as two roots (`/w` and
        // `/w/app/..`) and be walked twice.
        if path
            .segments()
            .iter()
            .any(|name| name.as_os_str() == "." || name.as_os_str() == "..")
        {
            return Err(invalid(&field, "a root path cannot contain `.` or `..`"));
        }
    }
    Ok(())
}

fn check_extension_groups(groups: &[String]) -> Result<()> {
    if groups.len() > FIND_MAX_EXTENSION_GROUPS {
        return Err(too_many("extension_groups", FIND_MAX_EXTENSION_GROUPS));
    }
    for (index, id) in groups.iter().enumerate() {
        let field = format!("extension_groups[{index}]");
        if id.len() > FIND_EXTENSION_GROUP_ID_MAX_BYTES {
            return Err(too_long(&field, FIND_EXTENSION_GROUP_ID_MAX_BYTES));
        }
        let well_formed = !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !well_formed {
            return Err(invalid(&field, "group ids are non-empty [a-z0-9_-]"));
        }
    }
    Ok(())
}

/// Basename wildcard patterns: one name each, so no separators, no list
/// delimiter and not blank.
fn check_exclusions(field: &str, patterns: &[String]) -> Result<()> {
    if patterns.len() > FIND_MAX_EXCLUDE_PATTERNS {
        return Err(too_many(field, FIND_MAX_EXCLUDE_PATTERNS));
    }
    for (index, pattern) in patterns.iter().enumerate() {
        let entry = format!("{field}[{index}]");
        if pattern.len() > FIND_EXCLUDE_PATTERN_MAX_BYTES {
            return Err(too_long(&entry, FIND_EXCLUDE_PATTERN_MAX_BYTES));
        }
        if pattern.trim().is_empty() {
            return Err(invalid(&entry, "a pattern cannot be blank"));
        }
        if pattern.contains(['/', '\\', ';', '\0']) {
            return Err(invalid(
                &entry,
                "one basename pattern per entry: no path separator or `;`",
            ));
        }
    }
    Ok(())
}

fn check_modified(modified: &FindModified) -> Result<()> {
    match modified {
        FindModified::Within { amount, .. } | FindModified::OlderThan { amount, .. } => {
            if !(1..=FIND_AGE_MAX_AMOUNT).contains(amount) {
                return Err(invalid(
                    "modified.amount",
                    format!("an age is 1 to {FIND_AGE_MAX_AMOUNT}"),
                ));
            }
        }
        FindModified::Range { from, to, timezone } => {
            if from.is_none() && to.is_none() {
                return Err(missing("modified.from", "a range needs `from` or `to`"));
            }
            let from_day = from
                .as_deref()
                .map(|day| {
                    crate::find::calendar_day(day)
                        .ok_or_else(|| invalid("modified.from", "not a YYYY-MM-DD date"))
                })
                .transpose()?;
            let to_day = to
                .as_deref()
                .map(|day| {
                    crate::find::calendar_day(day)
                        .ok_or_else(|| invalid("modified.to", "not a YYYY-MM-DD date"))
                })
                .transpose()?;
            if let (Some(from_day), Some(to_day)) = (from_day, to_day) {
                if to_day < from_day {
                    return Err(invalid("modified.to", "`to` is before `from`"));
                }
            }
            if timezone.len() > FIND_TIMEZONE_MAX_BYTES {
                return Err(too_long("modified.timezone", FIND_TIMEZONE_MAX_BYTES));
            }
            // `local` or whatever this machine names its zone — an IANA
            // name (`Europe/Ljubljana`), a Windows key name (`Pacific
            // Standard Time (Mexico)`), a POSIX `TZ` rule
            // (`CET-1CEST,M3.5.0,M10.5.0/3`) — taken verbatim so a recorded
            // query always reopens; resolution then refuses any zone but the
            // local one. Only blank and control characters are malformed.
            let well_formed =
                !timezone.trim().is_empty() && !timezone.chars().any(char::is_control);
            if !well_formed {
                return Err(invalid(
                    "modified.timezone",
                    "`local`, or this machine's time-zone name",
                ));
            }
        }
    }
    Ok(())
}

impl FindStartArgs {
    /// [`Self::criteria`] plus what a saved search must also hold: the
    /// `name` and `content` texts at most [`FIND_QUERY_TEXT_MAX_BYTES`]
    /// each (a saved record is bounded — never cut, since a cut pattern is a
    /// different search), and name / content regular expressions that
    /// compile, so a saved search can never fail on submission for a
    /// reason that was already knowable. The one validation both saving
    /// (`find.saved.save`) and reading `saved-searches.json` use.
    pub fn saved_criteria(&self) -> Result<FindCriteria> {
        let criteria = self.criteria()?;
        if criteria.legacy_root {
            // Saved as `roots`, so held to the `roots` rules now rather
            // than refused by `find.start` when the draft is submitted.
            check_roots(&criteria.roots)?;
        }
        if criteria.name.len() > FIND_QUERY_TEXT_MAX_BYTES {
            return Err(too_long("name", FIND_QUERY_TEXT_MAX_BYTES));
        }
        if criteria
            .content
            .as_ref()
            .is_some_and(|content| content.len() > FIND_QUERY_TEXT_MAX_BYTES)
        {
            return Err(too_long("content", FIND_QUERY_TEXT_MAX_BYTES));
        }
        crate::name_filter::FindNameMatcher::with_mode(
            &criteria.name,
            criteria.name_match_case,
            criteria.name_mode,
        )?;
        if let (Some(content), FindContentMode::Regex) = (&criteria.content, criteria.content_mode)
        {
            crate::find::ContentMatcher::regex(
                content,
                crate::find::ContentMatchOptions {
                    case_sensitive: criteria.content_match_case,
                    whole_words: criteria.content_whole_word,
                },
            )?;
        }
        Ok(criteria)
    }
}

impl FindCriteria {
    /// These criteria in canonical form ([`quickthorn_api::FindCriteriaDraft`]):
    /// every value explicit, a legacy `root` as `scope: custom` with that
    /// root, `roots` only for a custom scope, and — with no content text —
    /// the content options reset (`contains`, both flags off), since a
    /// legacy `match_case` / `whole_words` sets them without meaning
    /// anything for content and `find.start` refuses content options sent
    /// without content. Resubmitting the draft to `find.start` resolves to
    /// criteria that search exactly like these.
    pub fn draft(&self) -> quickthorn_api::FindCriteriaDraft {
        let has_content = self.content.is_some();
        quickthorn_api::FindCriteriaDraft {
            skip_git_ignored: self.skip_git_ignored,
            index: self.index,
            scope: self.scope,
            roots: if self.scope == FindScope::Custom {
                self.roots.clone()
            } else {
                Vec::new()
            },
            name: self.name.clone(),
            name_mode: self.name_mode,
            name_target: self.name_target,
            name_match_case: self.name_match_case,
            content: self.content.clone(),
            content_mode: if has_content {
                self.content_mode
            } else {
                FindContentMode::Contains
            },
            content_match_case: has_content && self.content_match_case,
            content_whole_word: has_content && self.content_whole_word,
            target: self.target,
            extension_groups: self.extension_groups.clone(),
            size_min: self.size_min,
            size_max: self.size_max,
            modified: self.modified.clone(),
            hidden: self.hidden,
            max_depth: self.max_depth,
            exclude_files: self.exclude_files.clone(),
            exclude_folders: self.exclude_folders.clone(),
            search_archives: self.search_archives,
            max_archive_depth: self.max_archive_depth,
        }
    }

    /// Bounded summary of these criteria as the walk uses them, with the
    /// folders the scope resolved to at submission (path + remote identity).
    /// Kept next to the model so a new criterion extends both together.
    pub fn submitted_summary(
        &self,
        roots: &[(VPath, Option<RemoteRouteIdentity>)],
    ) -> FindQueryInfo {
        let first = roots
            .first()
            .map(|(path, _)| path.display())
            .unwrap_or_default();
        FindQueryInfo {
            skip_git_ignored: self.skip_git_ignored,
            index: quickthorn_api::FindIndexMode::Off,
            root: FindQueryText::bounded(&first),
            name: FindQueryText::bounded(&self.name),
            content: self.content.as_deref().map(FindQueryText::bounded),
            match_case: self.name_match_case,
            regex: self.name_mode == FindNameMode::Regex,
            whole_words: self.content_whole_word,
            target: self.target,
            size_min: self.size_min,
            size_max: self.size_max,
            modified_within_days: match self.modified {
                Some(FindModified::Within {
                    amount,
                    unit: FindAgeUnit::Days,
                }) => Some(amount),
                _ => None,
            },
            max_depth: self.max_depth,
            scope: self.scope,
            roots: roots
                .iter()
                .map(|(path, remote)| FindQueryRoot {
                    source: quickthorn_api::FindSource::Walk,
                    fallback_reason: None,
                    path: FindQueryText::bounded(&path.display()),
                    remote: remote.clone(),
                })
                .collect(),
            name_mode: self.name_mode,
            name_target: self.name_target,
            name_match_case: self.name_match_case,
            content_mode: self.content_mode,
            content_match_case: self.content_match_case,
            content_whole_word: self.content_whole_word,
            extension_groups: self.extension_groups.clone(),
            modified: self.modified.clone(),
            hidden: self.hidden,
            exclude_files: self.exclude_files.clone(),
            exclude_folders: self.exclude_folders.clone(),
            search_archives: self.search_archives,
            max_archive_depth: self.max_archive_depth,
        }
    }
}
