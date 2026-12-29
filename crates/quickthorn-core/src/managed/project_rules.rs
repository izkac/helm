//! Protection-only project rules loaded from `.quickthorn/managed.toml`.
//!
//! Reuses `project-places` discovery and confinement rules: nearest file walking
//! upward (bounded), 64 KiB cap, expanded TOML nesting guard, repo-relative
//! literal paths without `..`, absolute paths, or links, and whole-file
//! rejection on any disallowed/unknown key or retention shortening.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use quickthorn_api::{
    ManagedFolderReport, ManagedLeaseState, PROJECT_PLACES_MAX_DIAGNOSTICS,
    PROJECT_PLACES_MAX_ENTRIES, PROJECT_PLACES_MAX_FILE_BYTES, PROJECT_PLACES_MAX_LABEL_BYTES,
};
use quickthorn_platform::fs_no_follow;
use serde::Deserialize;

use crate::project_discovery::PROJECT_DISCOVERY_MAX_FOLDERS;
use crate::project_places::{expanded_nesting_exceeds, safe_message, target_reason};

use super::config::{Config, EffectiveRoot};
use super::lease;
use super::report::NoteFacts;

pub(super) const FILE_NAME: &str = "managed.toml";
const QUICKTHORN_DIR: &str = ".quickthorn";
const VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProjectRulesDocument {
    pub version: u32,
    pub profiles: Vec<String>,
    pub never_touch: Vec<String>,
    pub retention: BTreeMap<String, u32>,
    pub folder: Vec<ProjectFolderRule>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProjectFolderRule {
    pub path: String,
    pub kind: Option<String>,
    pub retain_days: Option<u32>,
    pub never_touch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ProjectRulesDiscovery {
    None,
    Accepted {
        project_root: PathBuf,
        file: PathBuf,
        document: ProjectRulesDocument,
    },
    Rejected {
        project_root: PathBuf,
        file: PathBuf,
        diagnostics: Vec<String>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawProjectRules {
    version: u32,
    #[serde(default)]
    profiles: Vec<String>,
    #[serde(default)]
    never_touch: Vec<String>,
    #[serde(default)]
    retention: BTreeMap<String, u32>,
    #[serde(default)]
    folder: Vec<RawFolderRule>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFolderRule {
    path: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    retain_days: Option<u32>,
    #[serde(default)]
    never_touch: bool,
}

#[derive(Clone)]
enum DirProbe {
    Continue,
    Stop,
    Result(ProjectRulesDiscovery),
}

#[derive(Default)]
pub(super) struct ProjectRulesCache {
    by_dir: HashMap<PathBuf, DirProbe>,
}

impl ProjectRulesCache {
    pub(super) fn discover(
        &mut self,
        folder: &Path,
        config: &Config,
        root: Option<&EffectiveRoot>,
    ) -> ProjectRulesDiscovery {
        let mut current = folder;
        for _ in 0..PROJECT_DISCOVERY_MAX_FOLDERS {
            if is_excluded_root(current) {
                break;
            }
            let probe = if let Some(cached) = self.by_dir.get(current) {
                cached.clone()
            } else {
                let probed = probe_directory(current, config, root);
                self.by_dir.insert(current.to_path_buf(), probed.clone());
                probed
            };
            match probe {
                DirProbe::Continue => {
                    let Some(parent) = current.parent() else {
                        break;
                    };
                    current = parent;
                }
                DirProbe::Stop => break,
                DirProbe::Result(discovery) => return discovery,
            }
        }
        ProjectRulesDiscovery::None
    }
}

fn push_diag(diagnostics: &mut Vec<String>, parts: &[&str]) {
    if diagnostics.len() < PROJECT_PLACES_MAX_DIAGNOSTICS {
        diagnostics.push(safe_message(parts));
    }
}

fn valid_profile_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= PROJECT_PLACES_MAX_LABEL_BYTES
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn dedup_path_key(path: &str) -> String {
    #[cfg(windows)]
    {
        path.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

fn check_retention_not_shorter(
    kind: &str,
    requested_days: u32,
    config: &Config,
    root: Option<&EffectiveRoot>,
    diagnostics: &mut Vec<String>,
) {
    if requested_days == 0 {
        push_diag(
            diagnostics,
            &["Retention for type ", kind, " must be at least 1 day"],
        );
        return;
    }
    match config.keep_days(root, kind) {
        None => push_diag(
            diagnostics,
            &["Unknown folder type in project rules: ", kind],
        ),
        Some(None) => push_diag(
            diagnostics,
            &[
                "Project rules cannot set finite retention for type ",
                kind,
                " because user settings keep it without age-based expiry",
            ],
        ),
        Some(Some(user_days)) if requested_days < user_days => push_diag(
            diagnostics,
            &[
                "Project rules cannot shorten retention for type ",
                kind,
                " below the user's ",
                &user_days.to_string(),
                " day(s)",
            ],
        ),
        Some(Some(_)) => {}
    }
}

pub(super) fn parse_project_rules(
    bytes: &[u8],
    config: &Config,
    root: Option<&EffectiveRoot>,
) -> Result<ProjectRulesDocument, Vec<String>> {
    if bytes.len() > PROJECT_PLACES_MAX_FILE_BYTES {
        return Err(vec![safe_message(&[
            "Project rules file exceeds the 64 KiB size limit",
        ])]);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| vec![safe_message(&["Project rules file is not valid UTF-8"])])?;
    if expanded_nesting_exceeds(text) {
        return Err(vec![safe_message(&[
            "Project rules file exceeds the maximum TOML nesting depth",
        ])]);
    }
    let raw: RawProjectRules = toml::from_str(text).map_err(|error| {
        vec![safe_message(&[
            "Invalid or disallowed key in project rules: ",
            error.message(),
        ])]
    })?;

    let mut diagnostics = Vec::new();
    if raw.version != VERSION {
        push_diag(
            &mut diagnostics,
            &[
                "Unsupported project rules version ",
                &raw.version.to_string(),
                " (expected 1)",
            ],
        );
    }

    if raw.profiles.len() > PROJECT_PLACES_MAX_ENTRIES {
        push_diag(&mut diagnostics, &["Too many profile recommendations"]);
    }
    let mut seen_profiles = HashSet::new();
    for profile in &raw.profiles {
        if !valid_profile_id(profile) {
            push_diag(&mut diagnostics, &["Invalid profile name: ", profile]);
        } else if !seen_profiles.insert(profile.as_str()) {
            push_diag(&mut diagnostics, &["Duplicate profile name: ", profile]);
        }
    }

    if raw.never_touch.len() > PROJECT_PLACES_MAX_ENTRIES {
        push_diag(&mut diagnostics, &["Too many never_touch entries"]);
    }
    let mut seen_never_touch = HashSet::new();
    for path in &raw.never_touch {
        if let Some(reason) = target_reason(path) {
            push_diag(&mut diagnostics, &["Invalid never_touch path: ", reason]);
        } else if !seen_never_touch.insert(dedup_path_key(path)) {
            push_diag(&mut diagnostics, &["Duplicate never_touch path: ", path]);
        }
    }

    if raw.retention.len() > PROJECT_PLACES_MAX_ENTRIES {
        push_diag(&mut diagnostics, &["Too many retention entries"]);
    }
    for (kind, &days) in &raw.retention {
        check_retention_not_shorter(kind, days, config, root, &mut diagnostics);
    }

    if raw.folder.len() > PROJECT_PLACES_MAX_ENTRIES {
        push_diag(&mut diagnostics, &["Too many folder rule entries"]);
    }
    let mut seen_folders = HashSet::new();
    let mut folders = Vec::with_capacity(raw.folder.len());
    for entry in raw.folder {
        if let Some(reason) = target_reason(&entry.path) {
            push_diag(&mut diagnostics, &["Invalid folder path: ", reason]);
        } else if !seen_folders.insert(dedup_path_key(&entry.path)) {
            push_diag(&mut diagnostics, &["Duplicate folder path: ", &entry.path]);
        }
        if let Some(kind) = entry.kind.as_deref() {
            if config.keep_days(root, kind).is_none() {
                push_diag(
                    &mut diagnostics,
                    &["Unknown folder type in folder rule: ", kind],
                );
            }
        }
        if let Some(days) = entry.retain_days {
            if let Some(kind) = entry.kind.as_deref() {
                check_retention_not_shorter(kind, days, config, root, &mut diagnostics);
            } else if days == 0 {
                push_diag(
                    &mut diagnostics,
                    &["Folder retention must be at least 1 day"],
                );
            } else if let Some(root_days) = root.and_then(|r| r.retain_days) {
                if days < root_days {
                    push_diag(
                        &mut diagnostics,
                        &[
                            "Project rules cannot shorten retention below the root's ",
                            &root_days.to_string(),
                            " day(s)",
                        ],
                    );
                }
            }
        }
        if entry.kind.is_none() && entry.retain_days.is_none() && !entry.never_touch {
            push_diag(
                &mut diagnostics,
                &[
                    "Folder rule for ",
                    &entry.path,
                    " must set kind, retain_days, or never_touch",
                ],
            );
        }
        folders.push(ProjectFolderRule {
            path: entry.path,
            kind: entry.kind,
            retain_days: entry.retain_days,
            never_touch: entry.never_touch,
        });
    }

    if diagnostics.is_empty() {
        Ok(ProjectRulesDocument {
            version: raw.version,
            profiles: raw.profiles,
            never_touch: raw.never_touch,
            retention: raw.retention,
            folder: folders,
        })
    } else {
        Err(diagnostics)
    }
}

fn is_excluded_root(path: &Path) -> bool {
    path.parent().is_none()
}

fn check_target_no_links(project_root: &Path, target: &str) -> Result<(), String> {
    if target == "." {
        return Ok(());
    }
    let mut cursor = project_root.to_path_buf();
    for segment in target.split('/') {
        cursor.push(segment);
        match fs_no_follow::metadata(&cursor) {
            Ok((_, true)) => {
                return Err(safe_message(&[
                    "Target path ",
                    target,
                    " traverses or names a link, which is not allowed",
                ]));
            }
            Ok((_, false)) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(safe_message(&[
                    "Could not verify confinement of target path ",
                    target,
                    ": ",
                    &error.to_string(),
                ]));
            }
        }
    }
    Ok(())
}

fn probe_directory(current: &Path, config: &Config, root: Option<&EffectiveRoot>) -> DirProbe {
    match fs_no_follow::metadata(current) {
        Ok((meta, false)) if meta.is_dir() => {}
        _ => return DirProbe::Stop,
    }
    let quickthorn_dir = current.join(QUICKTHORN_DIR);
    match fs_no_follow::metadata(&quickthorn_dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => DirProbe::Continue,
        Err(error) => DirProbe::Result(ProjectRulesDiscovery::Rejected {
            project_root: current.to_path_buf(),
            file: quickthorn_dir.join(FILE_NAME),
            diagnostics: vec![safe_message(&[
                "Could not inspect .quickthorn directory: ",
                &error.to_string(),
            ])],
        }),
        Ok((_, true)) => DirProbe::Result(ProjectRulesDiscovery::Rejected {
            project_root: current.to_path_buf(),
            file: quickthorn_dir.join(FILE_NAME),
            diagnostics: vec![safe_message(&["Link is not allowed for .quickthorn"])],
        }),
        Ok((meta, false)) if !meta.is_dir() => DirProbe::Continue,
        Ok((_, false)) => {
            let file = quickthorn_dir.join(FILE_NAME);
            match fs_no_follow::metadata(&file) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => DirProbe::Continue,
                Err(error) => DirProbe::Result(ProjectRulesDiscovery::Rejected {
                    project_root: current.to_path_buf(),
                    file,
                    diagnostics: vec![safe_message(&[
                        "Could not inspect project rules file: ",
                        &error.to_string(),
                    ])],
                }),
                Ok((_, true)) => DirProbe::Result(ProjectRulesDiscovery::Rejected {
                    project_root: current.to_path_buf(),
                    file,
                    diagnostics: vec![safe_message(&[
                        "Link is not allowed for .quickthorn/managed.toml",
                    ])],
                }),
                Ok((meta, false)) if !meta.is_file() => {
                    DirProbe::Result(ProjectRulesDiscovery::Rejected {
                        project_root: current.to_path_buf(),
                        file,
                        diagnostics: vec![safe_message(&[
                            "Project rules file is not a regular file",
                        ])],
                    })
                }
                Ok((meta, false)) if meta.len() > PROJECT_PLACES_MAX_FILE_BYTES as u64 => {
                    DirProbe::Result(ProjectRulesDiscovery::Rejected {
                        project_root: current.to_path_buf(),
                        file,
                        diagnostics: vec![safe_message(&[
                            "Project rules file exceeds the 64 KiB size limit",
                        ])],
                    })
                }
                Ok((_, false)) => {
                    DirProbe::Result(load_and_verify_file(current, file, config, root))
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) fn discover_for_folder(
    folder: &Path,
    config: &Config,
    root: Option<&EffectiveRoot>,
) -> ProjectRulesDiscovery {
    ProjectRulesCache::default().discover(folder, config, root)
}

fn load_and_verify_file(
    project_root: &Path,
    file: PathBuf,
    config: &Config,
    root: Option<&EffectiveRoot>,
) -> ProjectRulesDiscovery {
    let opened = match fs_no_follow::open_regular_file(&file) {
        Ok(opened) => opened,
        Err(error) => {
            return ProjectRulesDiscovery::Rejected {
                project_root: project_root.to_path_buf(),
                file,
                diagnostics: vec![safe_message(&[
                    "Project rules file could not be opened without following links: ",
                    &error.to_string(),
                ])],
            };
        }
    };
    let mut bytes = Vec::new();
    if let Err(error) = opened
        .take((PROJECT_PLACES_MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
    {
        return ProjectRulesDiscovery::Rejected {
            project_root: project_root.to_path_buf(),
            file,
            diagnostics: vec![safe_message(&[
                "Could not read project rules file: ",
                &error.to_string(),
            ])],
        };
    }
    let document = match parse_project_rules(&bytes, config, root) {
        Ok(document) => document,
        Err(diagnostics) => {
            return ProjectRulesDiscovery::Rejected {
                project_root: project_root.to_path_buf(),
                file,
                diagnostics,
            };
        }
    };

    let mut link_diags = Vec::new();
    for target in &document.never_touch {
        if let Err(reason) = check_target_no_links(project_root, target) {
            push_diag(&mut link_diags, &[&reason]);
        }
    }
    for entry in &document.folder {
        if let Err(reason) = check_target_no_links(project_root, &entry.path) {
            push_diag(&mut link_diags, &[&reason]);
        }
    }
    if !link_diags.is_empty() {
        return ProjectRulesDiscovery::Rejected {
            project_root: project_root.to_path_buf(),
            file,
            diagnostics: link_diags,
        };
    }

    // Validate `[[folder]].retain_days` against the actual on-disk lease kind
    // for every declared folder up front so any shorter retention rejects the
    // entire `.quickthorn/managed.toml` uniformly across all folders in the root,
    // independent of scan order.
    let mut folder_retention_diags = Vec::new();
    for entry in &document.folder {
        let Some(days) = entry.retain_days else {
            continue;
        };
        let target_dir = if entry.path == "." {
            project_root.to_path_buf()
        } else {
            let mut path = project_root.to_path_buf();
            for segment in entry.path.split('/') {
                path.push(segment);
            }
            path
        };
        let lease_file = lease::path_in(&target_dir);
        if let Ok(Some(disk_lease)) = lease::read_disk(&lease_file) {
            check_retention_not_shorter(
                &disk_lease.kind,
                days,
                config,
                root,
                &mut folder_retention_diags,
            );
        }
    }
    if !folder_retention_diags.is_empty() {
        return ProjectRulesDiscovery::Rejected {
            project_root: project_root.to_path_buf(),
            file,
            diagnostics: folder_retention_diags,
        };
    }

    ProjectRulesDiscovery::Accepted {
        project_root: project_root.to_path_buf(),
        file,
        document,
    }
}

fn relative_posix(project_root: &Path, folder: &Path) -> Option<String> {
    let rel = folder.strip_prefix(project_root).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        Some(".".into())
    } else {
        Some(parts.join("/"))
    }
}

fn segment_eq(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn paths_equal(a: &str, b: &str) -> bool {
    if a == "." || b == "." {
        return a == b;
    }
    let mut ai = a.split('/');
    let mut bi = b.split('/');
    loop {
        match (ai.next(), bi.next()) {
            (Some(x), Some(y)) if segment_eq(x, y) => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn path_is_prefix(prefix: &str, path: &str) -> bool {
    if prefix == "." {
        return true;
    }
    if path == "." {
        return false;
    }
    let mut pi = prefix.split('/');
    let mut ti = path.split('/');
    for p in &mut pi {
        let Some(t) = ti.next() else {
            return false;
        };
        if !segment_eq(p, t) {
            return false;
        }
    }
    true
}

/// Returns true when protecting `target` protects `folder` (exact match,
/// `target` is an ancestor of `folder`, or `target` lives inside `folder`).
pub(super) fn paths_overlap(folder: &str, target: &str) -> bool {
    path_is_prefix(target, folder) || path_is_prefix(folder, target)
}

/// Discover and apply protection-only `.quickthorn/managed.toml` rules for one
/// folder inside a configured managed root.
pub(super) fn apply_to_folder(
    folder_path: &Path,
    folder: &mut ManagedFolderReport,
    facts: &mut NoteFacts,
    config: &Config,
    root: Option<&EffectiveRoot>,
    cache: &mut ProjectRulesCache,
) {
    if folder.state == ManagedLeaseState::Link {
        return;
    }
    match cache.discover(folder_path, config, root) {
        ProjectRulesDiscovery::None => {}
        ProjectRulesDiscovery::Rejected {
            file, diagnostics, ..
        } => {
            folder.reasons.push(format!(
                "Project rules in {} were rejected ({}). User policy applies.",
                file.display(),
                diagnostics.join("; ")
            ));
        }
        ProjectRulesDiscovery::Accepted {
            project_root,
            file,
            document,
        } => {
            let Some(rel) = relative_posix(&project_root, folder_path) else {
                return;
            };
            let matching_rule = document
                .folder
                .iter()
                .find(|entry| paths_equal(&rel, &entry.path));

            // Determine effective kind and validate any untyped `[[folder]].retain_days`
            // against user retention before applying ANY rule from the file.
            let effective_kind = folder
                .kind
                .as_deref()
                .or_else(|| matching_rule.and_then(|rule| rule.kind.as_deref()))
                .map(str::to_owned);

            if let Some(rule_days) = matching_rule.and_then(|rule| rule.retain_days) {
                if let Some(kind) = effective_kind.as_deref() {
                    let mut diags = Vec::new();
                    check_retention_not_shorter(kind, rule_days, config, root, &mut diags);
                    if !diags.is_empty() {
                        folder.reasons.push(format!(
                            "Project rules in {} were rejected ({}). User policy applies.",
                            file.display(),
                            diags.join("; ")
                        ));
                        return;
                    }
                }
            }

            let file_display = file.display().to_string();

            // 1. Folder kind label (only fills in when the folder has no lease kind).
            if let Some(label_kind) = matching_rule.and_then(|rule| rule.kind.as_deref()) {
                if folder.kind.is_none() {
                    folder.kind = Some(label_kind.to_owned());
                    folder.reasons.push(format!(
                        "Project rule from {file_display} labeled this folder as type {label_kind:?}."
                    ));
                }
            }

            // 2. Retention lengthening (clamped to user's `policy.max_retain_days`).
            if let (Some(kind), Some(retention)) = (effective_kind.as_deref(), facts.retention) {
                let kind_days = document.retention.get(kind).copied();
                let folder_days = matching_rule.and_then(|rule| rule.retain_days);
                let requested_days = match (kind_days, folder_days) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                };
                if let (Some(project_days), Some(Some(user_days))) =
                    (requested_days, config.keep_days(root, kind))
                {
                    if project_days > user_days {
                        let effective_days = project_days.min(config.max_retain_days);
                        if let Some((effective_until, _)) =
                            retention.resolve(effective_days, config.max_retain_days)
                        {
                            if folder.pins.is_empty() {
                                folder.retain_until = Some(effective_until.to_rfc3339());
                            }
                            folder.reasons.push(format!(
                                "Project rule from {file_display} lengthened retention to {effective_days} day(s)."
                            ));
                        }
                    }
                }
            }

            // 3. `never_touch` rules (top-level and folder-level).
            let mut matched_patterns: Vec<&str> = document
                .never_touch
                .iter()
                .map(String::as_str)
                .filter(|pattern| paths_overlap(&rel, pattern))
                .collect();
            for entry in &document.folder {
                if entry.never_touch
                    && paths_overlap(&rel, &entry.path)
                    && !matched_patterns
                        .iter()
                        .any(|existing| paths_equal(existing, &entry.path))
                {
                    matched_patterns.push(entry.path.as_str());
                }
            }
            for pattern in matched_patterns {
                facts.project_never_touch.push(format!(
                    "Protected by project never_touch rule {pattern:?} from {file_display}."
                ));
            }

            // 4. Profile recommendations.
            if !document.profiles.is_empty() {
                folder.reasons.push(format!(
                    "Project rule from {file_display} recommends profile(s): {}.",
                    document.profiles.join(", ")
                ));
            }
        }
    }
}
