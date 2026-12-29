//! Version 1 of managed.toml and managed.local.toml. The examples beside
//! Cargo.toml document the portable settings and this machine's path map.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use quickthorn_api::{ManagedConfigEdit, ManagedRootLayout, ManagedRootMode};
use quickthorn_platform::fs_no_follow::{self, OpenError};
use quickthorn_vfs::VPath;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use super::{profiles, ManagedError};

pub const PORTABLE: &str = "managed.toml";
pub const LOCAL: &str = "managed.local.toml";
pub(super) const VERSION: u32 = 1;
pub(super) const CONFIG_LIMIT: usize = 256 * 1024;
pub(super) const DEFAULT_MAX_DAYS: u32 = 90;

pub(super) const BUILTIN: [(&str, Option<u32>); 5] = [
    ("tmp", Some(1)),
    ("scratch", Some(7)),
    ("worktree", Some(14)),
    ("evidence", Some(30)),
    ("cache", None),
];

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Documents {
    pub portable: Portable,
    pub local: Local,
}

impl Default for Documents {
    fn default() -> Self {
        Self {
            portable: Portable {
                version: VERSION,
                policy: Policy::default(),
                root: Vec::new(),
                kind: Vec::new(),
                pin: Vec::new(),
                profiles: Vec::new(),
                sessions: SessionRoots::default(),
            },
            local: Local {
                version: VERSION,
                paths: BTreeMap::new(),
                policy: LocalPolicy::default(),
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Portable {
    version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    #[serde(default, skip_serializing_if = "SessionRoots::is_empty")]
    pub sessions: SessionRoots,
    #[serde(default)]
    pub policy: Policy,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub root: Vec<Root>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kind: Vec<Kind>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pin: Vec<Pin>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRoots {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caches: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scratch: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_env: bool,
}

impl SessionRoots {
    fn is_empty(&self) -> bool {
        self.root.is_none() && self.caches.is_none() && self.scratch.is_none() && !self.auto_env
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveSessions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caches: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scratch: Option<String>,
    pub auto_env: bool,
}

impl From<&SessionRoots> for EffectiveSessions {
    fn from(value: &SessionRoots) -> Self {
        Self {
            root: value.root.clone(),
            caches: value.caches.clone(),
            scratch: value.scratch.clone(),
            auto_env: value.auto_env,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Local {
    version: u32,
    #[serde(default)]
    pub paths: BTreeMap<String, PathBuf>,
    #[serde(default, skip_serializing_if = "LocalPolicy::is_empty")]
    pub policy: LocalPolicy,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub max_retain_days: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub never_touch: Vec<String>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            max_retain_days: DEFAULT_MAX_DAYS,
            never_touch: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocalPolicy {
    #[serde(default)]
    pub never_touch: Vec<String>,
}

impl LocalPolicy {
    fn is_empty(&self) -> bool {
        self.never_touch.is_empty()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Root {
    pub id: String,
    pub mode: ManagedRootMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<ManagedRootLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quarantine_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_quarantine: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_purge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_free_space_bytes: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Kind {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retain_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_quarantine: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_purge: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveKindPolicy {
    pub retain_days: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_quarantine: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_purge: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveAutoPrune {
    pub auto_quarantine: bool,
    pub auto_purge: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveRoot {
    pub id: String,
    pub mode: ManagedRootMode,
    pub path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kinds: Option<Vec<String>>,
    pub layout: ManagedRootLayout,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retain_days: Option<u32>,
    pub quarantine_days: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_quarantine: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_purge: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_free_space_bytes: Option<u64>,
}

impl EffectiveRoot {
    pub fn accepts_kind(&self, kind: &str) -> bool {
        if let Some(single) = self.kind.as_deref() {
            return single == kind;
        }
        if let Some(list) = self.kinds.as_deref() {
            return list.iter().any(|entry| entry == "all" || entry == kind);
        }
        true
    }

    pub fn is_bucket_name(&self, name: &str, known_kinds: &BTreeMap<String, Option<u32>>) -> bool {
        self.layout == ManagedRootLayout::ByKind
            && known_kinds.contains_key(name)
            && self.accepts_kind(name)
    }

    pub fn allocation_dir(&self, kind: &str) -> Option<PathBuf> {
        let root = self.path.as_deref()?;
        if !self.accepts_kind(kind) {
            return None;
        }
        match self.layout {
            ManagedRootLayout::Flat => Some(root.to_path_buf()),
            ManagedRootLayout::ByKind => Some(root.join(kind)),
        }
    }

    pub(super) fn matches_original_path(
        &self,
        candidate: &Path,
        known_kinds: &BTreeMap<String, Option<u32>>,
    ) -> bool {
        let Some(root) = self.path.as_deref() else {
            return false;
        };
        let Some(name) = candidate.file_name() else {
            return false;
        };
        if name.eq_ignore_ascii_case(super::quarantine_store::QUARANTINE_DIRECTORY) {
            return false;
        }
        if candidate.as_os_str() == root.join(name).as_os_str() {
            return !name
                .to_str()
                .is_some_and(|text| self.is_bucket_name(text, known_kinds));
        }
        if self.layout == ManagedRootLayout::ByKind {
            if let Some(bucket) = candidate
                .parent()
                .and_then(Path::file_name)
                .and_then(std::ffi::OsStr::to_str)
                .filter(|bucket| self.is_bucket_name(bucket, known_kinds))
            {
                return candidate.as_os_str() == root.join(bucket).join(name).as_os_str();
            }
        }
        false
    }

    pub(super) fn relative_child(
        &self,
        candidate: &Path,
        known_kinds: &BTreeMap<String, Option<u32>>,
    ) -> Option<VPath> {
        let root = self.path.as_deref()?;
        let name = candidate.file_name()?;
        if name.eq_ignore_ascii_case(super::quarantine_store::QUARANTINE_DIRECTORY) {
            return None;
        }
        if candidate.as_os_str() == root.join(name).as_os_str() {
            if name
                .to_str()
                .is_some_and(|text| self.is_bucket_name(text, known_kinds))
            {
                return None;
            }
            return Some(VPath::from_segments(vec![name.into()]));
        }
        if self.layout == ManagedRootLayout::ByKind {
            let bucket = candidate
                .parent()
                .and_then(Path::file_name)
                .and_then(std::ffi::OsStr::to_str)
                .filter(|bucket| self.is_bucket_name(bucket, known_kinds))?;
            let bucket_path = root.join(bucket);
            if candidate.as_os_str() != bucket_path.join(name).as_os_str() {
                return None;
            }
            let (meta, link) = fs_no_follow::metadata(&bucket_path).ok()?;
            if link || !meta.is_dir() {
                return None;
            }
            return Some(VPath::from_segments(vec![bucket.into(), name.into()]));
        }
        None
    }

    pub(super) fn contains_child_path(
        &self,
        canonical_candidate: &Path,
        known_kinds: &BTreeMap<String, Option<u32>>,
    ) -> bool {
        self.matches_original_path(canonical_candidate, known_kinds)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub roots: Vec<EffectiveRoot>,
    pub kinds: BTreeMap<String, Option<u32>>,
    pub kind_policies: BTreeMap<String, EffectiveKindPolicy>,
    pub max_retain_days: u32,
    pub never_touch: Vec<String>,
    pub profiles: Vec<String>,
    pub sessions: EffectiveSessions,
    #[serde(skip)]
    pub(super) profile_catalog: BTreeMap<String, profiles::Profile>,
}

impl Config {
    /// An unknown type has no policy. A known type such as Cache can have no expiry.
    pub(super) fn keep_days(
        &self,
        root: Option<&EffectiveRoot>,
        kind: &str,
    ) -> Option<Option<u32>> {
        let shared = *self.kinds.get(kind)?;
        if shared.is_none() {
            return Some(None);
        }
        let local = root
            .filter(|root| (root.kind.is_some() || root.kinds.is_some()) && root.accepts_kind(kind))
            .and_then(|root| root.retain_days);
        Some(local.or(shared))
    }

    /// Resolve effective opt-in auto-pruning policy for a kind inside an optional root.
    /// Root override wins over kind default; both default to false; non-expiring kinds
    /// such as cache never auto-prune.
    pub fn auto_prune(&self, root: Option<&EffectiveRoot>, kind: &str) -> EffectiveAutoPrune {
        if !matches!(self.keep_days(root, kind), Some(Some(_))) {
            return EffectiveAutoPrune::default();
        }
        let kind_policy = self.kind_policies.get(kind).copied().unwrap_or_default();
        let auto_quarantine = root
            .and_then(|root| root.auto_quarantine)
            .or(kind_policy.auto_quarantine)
            .unwrap_or(false);
        let auto_purge = root
            .and_then(|root| root.auto_purge)
            .or(kind_policy.auto_purge)
            .unwrap_or(false);
        EffectiveAutoPrune {
            auto_quarantine,
            auto_purge,
        }
    }
}

impl Documents {
    pub fn load(dir: &Path) -> Result<Self, ManagedError> {
        Self::read(dir).and_then(|(documents, _, _)| {
            documents.validate(dir)?;
            Ok(documents)
        })
    }

    pub(super) fn read(dir: &Path) -> Result<RawDocuments, ManagedError> {
        let defaults = Self::default();
        let portable_path = dir.join(PORTABLE);
        let local_path = dir.join(LOCAL);
        let portable = read_config(&portable_path)?;
        let local = read_config(&local_path)?;
        let docs = Self {
            portable: parse(&portable_path, portable.as_deref(), defaults.portable)?,
            local: parse(&local_path, local.as_deref(), defaults.local)?,
        };
        Ok((docs, portable, local))
    }

    pub fn validate(&self, dir: &Path) -> Result<Config, ManagedError> {
        let portable = dir.join(PORTABLE);
        let local = dir.join(LOCAL);
        for (file, version) in [
            (&portable, self.portable.version),
            (&local, self.local.version),
        ] {
            if version != VERSION {
                return Err(invalid(
                    file,
                    "version",
                    format!("version {version} is unsupported"),
                    "use version 1",
                ));
            }
        }
        let max_days = self.portable.policy.max_retain_days;
        if max_days == 0 {
            return Err(invalid(
                &portable,
                "policy.max_retain_days",
                "retention limit is zero",
                "enter a positive whole number of days",
            ));
        }
        let mut never_touch = Vec::new();
        let mut seen = BTreeSet::new();
        for (file, patterns) in [
            (&portable, &self.portable.policy.never_touch),
            (&local, &self.local.policy.never_touch),
        ] {
            for pattern in patterns {
                validate_never_touch(file, pattern)?;
                if seen.insert(pattern.to_lowercase()) {
                    never_touch.push(pattern.clone());
                }
            }
        }
        let mut kinds: BTreeMap<_, _> = BUILTIN
            .into_iter()
            .map(|(id, days)| (id.to_owned(), days))
            .collect();
        let mut kind_policies: BTreeMap<String, EffectiveKindPolicy> = BUILTIN
            .into_iter()
            .map(|(id, retain_days)| {
                (
                    id.to_owned(),
                    EffectiveKindPolicy {
                        retain_days,
                        auto_quarantine: None,
                        auto_purge: None,
                    },
                )
            })
            .collect();
        let mut kind_ids = BTreeSet::new();
        for kind in &self.portable.kind {
            check_id(&portable, "kind.id", &kind.id, &mut kind_ids)?;
            let builtin_days = BUILTIN
                .iter()
                .find(|(id, _)| *id == kind.id)
                .map(|(_, days)| *days);
            let resolved_days = if kind.id == "cache" {
                if kind.retain_days.is_some() {
                    return Err(invalid(
                        &portable,
                        "kind.retain_days",
                        format!("invalid lifetime for {:?}", kind.id),
                        "leave it out for cache and enter a number of days for other types",
                    ));
                }
                if kind.auto_quarantine == Some(true) || kind.auto_purge == Some(true) {
                    return Err(invalid(
                        &portable,
                        "kind.auto_quarantine",
                        "cache folders have no age-based expiry and cannot be auto-pruned",
                        "leave auto_quarantine and auto_purge off for cache",
                    ));
                }
                None
            } else if let Some(days) = kind.retain_days {
                Some(days)
            } else if let Some(Some(default_days)) =
                builtin_days.filter(|_| kind.auto_quarantine.is_some() || kind.auto_purge.is_some())
            {
                Some(default_days)
            } else {
                return Err(invalid(
                    &portable,
                    "kind.retain_days",
                    format!("invalid lifetime for {:?}", kind.id),
                    "leave it out for cache and enter a number of days for other types",
                ));
            };
            kinds.insert(kind.id.clone(), resolved_days);
            kind_policies.insert(
                kind.id.clone(),
                EffectiveKindPolicy {
                    retain_days: resolved_days,
                    auto_quarantine: kind.auto_quarantine,
                    auto_purge: kind.auto_purge,
                },
            );
        }
        for (id, days) in &kinds {
            if days.is_some_and(|days| days == 0 || days > max_days) {
                return Err(invalid(
                    &portable,
                    "kind.retain_days / policy.max_retain_days",
                    format!("the lifetime for {id:?} is outside 1 through {max_days} days"),
                    "adjust the type lifetime or increase the retention limit",
                ));
            }
        }
        let mut root_ids = BTreeSet::new();
        let mut roots: Vec<EffectiveRoot> = Vec::new();
        for root in &self.portable.root {
            check_id(&portable, "root.id", &root.id, &mut root_ids)?;
            if root.kind.is_some() && root.kinds.is_some() {
                return Err(invalid(
                    &portable,
                    &format!("root.{}.kinds", root.id),
                    "both kind and kinds are set on this location",
                    "use kinds for multiple or all types, or kind for a single type",
                ));
            }
            if let Some(kind) = &root.kind {
                if !kinds.contains_key(kind) {
                    return Err(invalid(
                        &portable,
                        &format!("root.{}.kind", root.id),
                        format!("unknown folder type {kind:?}"),
                        "choose a type listed in Managed Folders settings",
                    ));
                }
            }
            if let Some(list) = &root.kinds {
                let setting = format!("root.{}.kinds", root.id);
                if list.is_empty() {
                    return Err(invalid(
                        &portable,
                        &setting,
                        "kinds list is empty",
                        "enter one or more folder types or [\"all\"]",
                    ));
                }
                let mut seen_kinds = BTreeSet::new();
                let has_all = list.iter().any(|entry| entry == "all");
                if has_all && list.len() > 1 {
                    return Err(invalid(
                        &portable,
                        &setting,
                        "\"all\" cannot be combined with individual folder types",
                        "use [\"all\"] by itself or list specific folder types",
                    ));
                }
                for entry in list {
                    if !seen_kinds.insert(entry.as_str()) {
                        return Err(invalid(
                            &portable,
                            &setting,
                            format!("duplicate folder type {entry:?}"),
                            "list each folder type at most once",
                        ));
                    }
                    if entry != "all" && !kinds.contains_key(entry) {
                        return Err(invalid(
                            &portable,
                            &setting,
                            format!("unknown folder type {entry:?}"),
                            "choose types listed in Managed Folders settings or \"all\"",
                        ));
                    }
                }
            }
            let accepts_expiring_kind = match (&root.kind, &root.kinds) {
                (Some(kind), _) => kinds.get(kind).is_some_and(Option::is_some),
                (None, Some(list)) => list
                    .iter()
                    .any(|entry| entry == "all" || kinds.get(entry).is_some_and(Option::is_some)),
                (None, None) => false,
            };
            let only_non_expiring = match (&root.kind, &root.kinds) {
                (Some(kind), _) => kinds.get(kind).is_some_and(Option::is_none),
                (None, Some(list)) => !list
                    .iter()
                    .any(|entry| entry == "all" || kinds.get(entry).is_some_and(Option::is_some)),
                (None, None) => false,
            };
            if (root.auto_quarantine == Some(true) || root.auto_purge == Some(true))
                && only_non_expiring
            {
                return Err(invalid(
                    &portable,
                    &format!("root.{}.auto_quarantine", root.id),
                    "this location only accepts cache folders, which have no age-based expiry",
                    "leave auto_quarantine and auto_purge off for cache-only locations",
                ));
            }
            if let Some(days) = root.retain_days {
                let keep_setting = format!("root.{}.retain_days", root.id);
                if !accepts_expiring_kind {
                    return Err(invalid(
                        &portable,
                        &keep_setting,
                        "this folder type has no keep time",
                        "reset Keep for to the type default, or choose a type with a keep time",
                    ));
                }
                if days == 0 || days > max_days {
                    return Err(invalid(
                        &portable,
                        &keep_setting,
                        "the keep time is outside the allowed range",
                        format!("enter a whole number from 1 through {max_days} days"),
                    ));
                }
            }
            let layout = root.layout.unwrap_or_else(|| {
                let multi_kind = root
                    .kinds
                    .as_ref()
                    .is_some_and(|list| list.len() > 1 || list.iter().any(|entry| entry == "all"));
                if root.mode == ManagedRootMode::Allocate && multi_kind {
                    ManagedRootLayout::ByKind
                } else {
                    ManagedRootLayout::Flat
                }
            });
            let setting = format!("paths.{}", root.id);
            let path = self
                .local
                .paths
                .get(&root.id)
                // A mapped folder deleted since (a watched temp folder, an
                // unplugged drive) is dormant like an unmapped id; failing here
                // would block every action, including removing the location.
                .filter(|p| {
                    !(p.is_absolute()
                        && matches!(std::fs::symlink_metadata(p),
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound))
                })
                .map(|p| canonical_folder(p, &local, &setting))
                .transpose()?;
            if let Some(path) = &path {
                if path.parent().is_none() || super::is_volume_root(path) {
                    return Err(invalid(
                        &local,
                        &setting,
                        "a volume root cannot be managed",
                        "choose a folder inside the volume",
                    ));
                }
                for existing in &roots {
                    if existing
                        .path
                        .as_ref()
                        .is_some_and(|other| other.starts_with(path) || path.starts_with(other))
                    {
                        return Err(invalid(
                            &local,
                            &setting,
                            format!(
                                "managed locations {:?} and {:?} overlap",
                                root.id, existing.id
                            ),
                            "choose a folder outside the other managed location",
                        ));
                    }
                }
            }
            if root.auto_purge == Some(true) && root.quarantine_days.is_none() {
                return Err(invalid(
                    &portable,
                    &format!("root.{}.auto_purge", root.id),
                    "automatic deletion requires a quarantine keep period",
                    format!(
                        "set root.{}.quarantine_days first, or turn auto_purge off",
                        root.id
                    ),
                ));
            }
            if root.low_free_space_bytes == Some(0) {
                return Err(invalid(
                    &portable,
                    &format!("root.{}.low_free_space_bytes", root.id),
                    "low free space threshold is zero",
                    "enter a positive size such as 10G, 500M, or bytes, or unset",
                ));
            }
            roots.push(EffectiveRoot {
                id: root.id.clone(),
                mode: root.mode,
                path,
                kind: root.kind.clone(),
                kinds: root.kinds.clone(),
                layout,
                retain_days: root.retain_days,
                quarantine_days: root.quarantine_days,
                auto_quarantine: root.auto_quarantine,
                auto_purge: root.auto_purge,
                low_free_space_bytes: root.low_free_space_bytes,
            });
        }
        for id in self.local.paths.keys() {
            if !root_ids.contains(id.as_str()) {
                return Err(invalid(
                    &local,
                    &format!("paths.{id}"),
                    "the managed location has no matching id",
                    "add that id to managed.toml or remove this path",
                ));
            }
        }
        let mut pins = BTreeSet::new();
        for pin in &self.portable.pin {
            if !is_absolute_pin(&pin.path)
                || !pins.insert(&pin.path)
                || pin.identity.as_ref().is_some_and(String::is_empty)
            {
                return Err(invalid(
                    &portable,
                    "pin",
                    "a pin has a relative path, duplicate path or empty identity",
                    "use one pin per absolute folder path and omit unavailable identities",
                ));
            }
        }
        for (setting, id, required_kind) in [
            ("sessions.root", &self.portable.sessions.root, "tmp"),
            ("sessions.caches", &self.portable.sessions.caches, "cache"),
            (
                "sessions.scratch",
                &self.portable.sessions.scratch,
                "scratch",
            ),
        ] {
            let Some(id) = id else { continue };
            let root = roots
                .iter()
                .find(|root| root.id == *id)
                .ok_or_else(|| missing(&portable, setting, id))?;
            if setting == "sessions.root" && root.mode != ManagedRootMode::Allocate {
                return Err(invalid(
                    &portable, setting, format!("location {id:?} must use allocate mode"),
                    "choose an allocate location or change its mode with quickthorn-cli managed config set",
                ));
            }
            if !root.accepts_kind(required_kind) {
                return Err(invalid(
                    &portable,
                    setting,
                    format!("location {id:?} does not accept {required_kind:?} folders"),
                    format!(
                        "choose a location configured for {required_kind:?} or update root.{id}.kinds"
                    ),
                ));
            }
        }
        let profile_catalog = profiles::load(dir)?;
        let mut active = BTreeSet::new();
        for id in &self.portable.profiles {
            check_id(&portable, "profiles", id, &mut active)?;
            if !profile_catalog.contains_key(id) {
                return Err(invalid(
                    &portable,
                    "profiles",
                    format!("unknown tool profile {id:?}"),
                    "use quickthorn-cli managed profiles list to check profile ids",
                ));
            }
        }
        Ok(Config {
            roots,
            kinds,
            kind_policies,
            max_retain_days: max_days,
            never_touch,
            profiles: self.portable.profiles.clone(),
            sessions: EffectiveSessions::from(&self.portable.sessions),
            profile_catalog,
        })
    }

    // Validation marks a mapped root dormant only on NotFound. Require a
    // reachable parent as well so disconnected drives are never candidates.
    pub(super) fn missing_locations(
        &self,
        dir: &Path,
        config: &Config,
    ) -> BTreeMap<String, String> {
        let sessions = &config.sessions;
        let reserved = [&sessions.root, &sessions.caches, &sessions.scratch];
        config
            .roots
            .iter()
            .filter_map(|root| {
                if root.path.is_some() || reserved.iter().any(|id| id.as_ref() == Some(&root.id)) {
                    return None;
                }
                let path = self.local.paths.get(&root.id)?;
                canonical_folder(path.parent()?, &dir.join(LOCAL), &root.id).ok()?;
                Some((root.id.clone(), path.to_str()?.to_owned()))
            })
            .collect()
    }

    pub(super) fn edit(
        &mut self,
        dir: &Path,
        config: &Config,
        edit: ManagedConfigEdit,
    ) -> Result<(), ManagedError> {
        let portable = dir.join(PORTABLE);
        let local = dir.join(LOCAL);
        match edit {
            ManagedConfigEdit::AddLocation { draft } => {
                let path = canonical_folder(
                    Path::new(&draft.path),
                    &local,
                    &format!("paths.{}", draft.id),
                )?;
                if draft.auto_configure_tools && draft.mode != ManagedRootMode::Allocate {
                    return Err(invalid(
                        &portable,
                        "auto_configure_tools",
                        "automatic tool setup requires allocate mode",
                        "choose allocate mode or disable automatic tool setup",
                    ));
                }
                let is_multi_kind = draft
                    .kinds
                    .as_ref()
                    .is_some_and(|list| list.len() > 1 || list.iter().any(|entry| entry == "all"));
                let is_unified_all = draft.mode == ManagedRootMode::Allocate
                    && draft
                        .kinds
                        .as_ref()
                        .is_some_and(|list| list.iter().any(|entry| entry == "all"));
                let accepts_tmp = if let Some(list) = draft.kinds.as_deref() {
                    list.iter().any(|entry| entry == "all" || entry == "tmp")
                } else {
                    draft.kind.as_deref().is_none_or(|single| single == "tmp")
                };
                let accepts_cache = if let Some(list) = draft.kinds.as_deref() {
                    list.iter().any(|entry| entry == "all" || entry == "cache")
                } else {
                    draft.kind.as_deref().is_none_or(|single| single == "cache")
                };
                let accepts_scratch = if let Some(list) = draft.kinds.as_deref() {
                    list.iter()
                        .any(|entry| entry == "all" || entry == "scratch")
                } else {
                    draft
                        .kind
                        .as_deref()
                        .is_none_or(|single| single == "scratch")
                };
                let resolved_layout = draft.layout.or_else(|| {
                    (draft.mode == ManagedRootMode::Allocate && is_multi_kind)
                        .then_some(ManagedRootLayout::ByKind)
                });
                let root_id = draft.id.clone();
                let auto_configure = draft.auto_configure_tools;
                self.local.paths.insert(draft.id.clone(), path);
                self.portable.root.push(Root {
                    id: draft.id,
                    mode: draft.mode,
                    kind: if draft.kinds.is_some() {
                        None
                    } else {
                        draft.kind
                    },
                    kinds: draft.kinds,
                    layout: resolved_layout,
                    retain_days: draft.retain_days,
                    quarantine_days: None,
                    auto_quarantine: draft.auto_quarantine,
                    auto_purge: draft.auto_purge,
                    low_free_space_bytes: None,
                });
                if is_unified_all || auto_configure {
                    if self.portable.sessions.root.is_none() && accepts_tmp {
                        self.portable.sessions.root = Some(root_id.clone());
                    }
                    if self.portable.sessions.caches.is_none() && accepts_cache {
                        self.portable.sessions.caches = Some(root_id.clone());
                    }
                    if self.portable.sessions.scratch.is_none() && accepts_scratch {
                        self.portable.sessions.scratch = Some(root_id);
                    }
                    self.portable.sessions.auto_env = true;
                }
                if auto_configure {
                    for id in profiles::BUNDLED_IDS {
                        if config.profile_catalog.contains_key(id)
                            && !self.portable.profiles.iter().any(|existing| existing == id)
                        {
                            self.portable.profiles.push(id.to_owned());
                        }
                    }
                }
            }
            ManagedConfigEdit::AddRoot { id, mode, path } => {
                if let Some(path) = path {
                    let canonical =
                        canonical_folder(Path::new(&path), &local, &format!("paths.{id}"))?;
                    self.local.paths.insert(id.clone(), canonical);
                }
                self.portable.root.push(Root {
                    id,
                    mode,
                    kind: None,
                    kinds: None,
                    layout: None,
                    retain_days: None,
                    quarantine_days: None,
                    auto_quarantine: None,
                    auto_purge: None,
                    low_free_space_bytes: None,
                });
            }
            ManagedConfigEdit::RemoveMissing { reviewed } => {
                self.portable
                    .root
                    .retain(|root| !reviewed.contains_key(&root.id));
                self.local.paths.retain(|id, _| !reviewed.contains_key(id));
            }
            ManagedConfigEdit::RemoveRoot { id } => {
                let index = self
                    .portable
                    .root
                    .iter()
                    .position(|root| root.id == id)
                    .ok_or_else(|| missing(&portable, "root.id", &id))?;
                self.portable.root.remove(index);
                self.local.paths.remove(&id);
            }
            ManagedConfigEdit::AddKind { id, retain_days } => self.portable.kind.push(Kind {
                id,
                retain_days,
                auto_quarantine: None,
                auto_purge: None,
            }),
            ManagedConfigEdit::RemoveKind { id } => {
                let index = self
                    .portable
                    .kind
                    .iter()
                    .position(|kind| kind.id == id)
                    .ok_or_else(|| missing(&portable, "kind.id", &id))?;
                self.portable.kind.remove(index);
            }
            ManagedConfigEdit::SetProfile { id, active } => {
                if !config.profile_catalog.contains_key(&id) {
                    return Err(invalid(
                        &portable,
                        "profiles",
                        format!("unknown tool profile {id:?}"),
                        "run quickthorn-cli managed profiles list to check profile ids",
                    ));
                }
                if active {
                    if !self.portable.profiles.contains(&id) {
                        self.portable.profiles.push(id);
                    }
                } else {
                    self.portable.profiles.retain(|entry| entry != &id);
                }
            }
            ManagedConfigEdit::Reset { setting } => {
                let parts: Vec<_> = setting.split('.').collect();
                let value = match parts.as_slice() {
                    ["policy", "max_retain_days"] => DEFAULT_MAX_DAYS.to_string(),
                    ["root", _, "mode"] => "observe".into(),
                    ["root", _, "quarantine_days" | "low_free_space_bytes"]
                    | ["root", _, "kind" | "kinds" | "layout" | "retain_days" | "auto_quarantine"
                    | "auto_purge"]
                    | ["paths", _]
                    | ["sessions", "root" | "caches" | "scratch"]
                    | ["kind", _, "auto_quarantine" | "auto_purge"] => "unset".into(),
                    ["sessions", "auto_env"] => "false".into(),
                    ["kind", id, "retain_days"]
                        if BUILTIN.iter().any(|(builtin, _)| builtin == id) =>
                    {
                        let builtin_days = BUILTIN
                            .iter()
                            .find(|(builtin, _)| builtin == id)
                            .and_then(|(_, days)| *days);
                        if let Some(existing) =
                            self.portable.kind.iter_mut().find(|kind| kind.id == *id)
                        {
                            existing.retain_days = builtin_days;
                            if existing.auto_quarantine.is_none() && existing.auto_purge.is_none() {
                                self.portable.kind.retain(|kind| kind.id != *id);
                            }
                        }
                        return Ok(());
                    }
                    ["profiles"] => {
                        self.portable.profiles.clear();
                        return Ok(());
                    }
                    ["policy", "never_touch"] => {
                        self.portable.policy.never_touch.clear();
                        return Ok(());
                    }
                    ["local", "policy", "never_touch"] => {
                        self.local.policy.never_touch.clear();
                        return Ok(());
                    }
                    _ => {
                        return Err(invalid(
                            &portable,
                            &setting,
                            "this setting has no default",
                            "choose a value or remove the entry",
                        ))
                    }
                };
                return self.edit(dir, config, ManagedConfigEdit::Set { setting, value });
            }
            ManagedConfigEdit::Set { setting, value } => {
                let parts: Vec<_> = setting.split('.').collect();
                match parts.as_slice() {
                    ["policy", "never_touch"] | ["local", "policy", "never_touch"] => {
                        let (patterns, file) = if parts[0] == "local" {
                            (&mut self.local.policy.never_touch, &local)
                        } else {
                            (&mut self.portable.policy.never_touch, &portable)
                        };
                        *patterns = serde_json::from_str(&value).map_err(|error| {
                            invalid(
                                file,
                                &setting,
                                format!("could not read the folder name patterns: {error}"),
                                "enter a JSON array containing one string per pattern",
                            )
                        })?;
                    }
                    ["policy", "max_retain_days"] => {
                        self.portable.policy.max_retain_days = days(&portable, &setting, &value)?
                    }
                    ["root", id, "mode"] => {
                        let root = self
                            .portable
                            .root
                            .iter_mut()
                            .find(|root| root.id == *id)
                            .ok_or_else(|| missing(&portable, &setting, id))?;
                        root.mode = match value.as_str() {
                            "allocate" => ManagedRootMode::Allocate,
                            "observe" => ManagedRootMode::Observe,
                            _ => {
                                return Err(invalid(
                                    &portable,
                                    &setting,
                                    "unknown managed location mode",
                                    "use observe or allocate",
                                ))
                            }
                        };
                    }
                    ["root", id, "quarantine_days"] => {
                        let root = self
                            .portable
                            .root
                            .iter_mut()
                            .find(|root| root.id == *id)
                            .ok_or_else(|| missing(&portable, &setting, id))?;
                        root.quarantine_days = if value == "unset" {
                            None
                        } else {
                            Some(value.parse().map_err(|_| {
                                invalid(
                                    &portable,
                                    &setting,
                                    "the quarantine duration is invalid",
                                    "enter a whole number of days including zero, or unset",
                                )
                            })?)
                        };
                    }
                    ["root", id, "low_free_space_bytes"] => {
                        let root = self
                            .portable
                            .root
                            .iter_mut()
                            .find(|root| root.id == *id)
                            .ok_or_else(|| missing(&portable, &setting, id))?;
                        root.low_free_space_bytes = if value.eq_ignore_ascii_case("unset") {
                            None
                        } else {
                            Some(parse_byte_threshold(&portable, &setting, &value)?)
                        };
                    }
                    ["root", id, field @ ("kind" | "retain_days")] => {
                        let root = self
                            .portable
                            .root
                            .iter_mut()
                            .find(|root| root.id == *id)
                            .ok_or_else(|| missing(&portable, &setting, id))?;
                        if *field == "kind" {
                            root.kind = (value != "unset").then_some(value);
                            if root.kind.is_some() {
                                root.kinds = None;
                            } else if root.kinds.is_none() {
                                root.retain_days = None;
                            }
                        } else {
                            root.retain_days = if value == "unset" {
                                None
                            } else {
                                Some(days(&portable, &setting, &value)?)
                            };
                        }
                    }
                    ["root", id, "kinds"] => {
                        let root = self
                            .portable
                            .root
                            .iter_mut()
                            .find(|root| root.id == *id)
                            .ok_or_else(|| missing(&portable, &setting, id))?;
                        if value == "unset" {
                            root.kinds = None;
                            if root.kind.is_none() {
                                root.retain_days = None;
                            }
                        } else if value == "all" {
                            root.kind = None;
                            root.kinds = Some(vec!["all".into()]);
                        } else {
                            let parsed: Vec<String> =
                                serde_json::from_str(&value).map_err(|error| {
                                    invalid(
                                        &portable,
                                        &setting,
                                        format!("could not read folder types: {error}"),
                                        "enter a JSON array of type ids (for example [\"tmp\",\"cache\"]), \"all\", or \"unset\"",
                                    )
                                })?;
                            root.kind = None;
                            root.kinds = Some(parsed);
                        }
                    }
                    ["root", id, "layout"] => {
                        let root = self
                            .portable
                            .root
                            .iter_mut()
                            .find(|root| root.id == *id)
                            .ok_or_else(|| missing(&portable, &setting, id))?;
                        root.layout = match value.as_str() {
                            "unset" => None,
                            "flat" => Some(ManagedRootLayout::Flat),
                            "by-kind" => Some(ManagedRootLayout::ByKind),
                            _ => {
                                return Err(invalid(
                                    &portable,
                                    &setting,
                                    "unknown managed location layout",
                                    "use flat, by-kind, or unset",
                                ))
                            }
                        };
                    }
                    ["root", id, field @ ("auto_quarantine" | "auto_purge")] => {
                        let root = self
                            .portable
                            .root
                            .iter_mut()
                            .find(|root| root.id == *id)
                            .ok_or_else(|| missing(&portable, &setting, id))?;
                        let parsed = optional_bool(&portable, &setting, &value)?;
                        if *field == "auto_quarantine" {
                            root.auto_quarantine = parsed;
                        } else {
                            root.auto_purge = parsed;
                        }
                    }
                    ["sessions", "auto_env"] => {
                        self.portable.sessions.auto_env = match value.as_str() {
                            "true" => true,
                            "false" => false,
                            _ => {
                                return Err(invalid(
                                    &portable,
                                    &setting,
                                    format!("{value:?} is not true or false"),
                                    "use true or false",
                                ))
                            }
                        };
                    }
                    ["sessions", key @ ("root" | "caches" | "scratch")] => {
                        let target = match *key {
                            "root" => &mut self.portable.sessions.root,
                            "caches" => &mut self.portable.sessions.caches,
                            _ => &mut self.portable.sessions.scratch,
                        };
                        *target = (value != "unset").then_some(value);
                    }
                    ["paths", id] => {
                        if !self.portable.root.iter().any(|root| root.id == *id) {
                            return Err(missing(&local, &setting, id));
                        }
                        if value == "unset" {
                            self.local.paths.remove(*id);
                        } else {
                            let path = canonical_folder(Path::new(&value), &local, &setting)?;
                            self.local.paths.insert((*id).to_owned(), path);
                        }
                    }
                    ["kind", id, "retain_days"] => {
                        if !BUILTIN.iter().any(|(builtin, _)| builtin == id)
                            && !self.portable.kind.iter().any(|kind| kind.id == *id)
                        {
                            return Err(missing(&portable, &setting, id));
                        }
                        let retain_days = if value == "none" {
                            None
                        } else {
                            Some(days(&portable, &setting, &value)?)
                        };
                        if let Some(existing) =
                            self.portable.kind.iter_mut().find(|kind| kind.id == *id)
                        {
                            existing.retain_days = retain_days;
                        } else {
                            self.portable.kind.push(Kind {
                                id: (*id).into(),
                                retain_days,
                                auto_quarantine: None,
                                auto_purge: None,
                            });
                        }
                    }
                    ["kind", id, field @ ("auto_quarantine" | "auto_purge")] => {
                        let builtin = BUILTIN.iter().find(|(builtin, _)| builtin == id);
                        if builtin.is_none()
                            && !self.portable.kind.iter().any(|kind| kind.id == *id)
                        {
                            return Err(missing(&portable, &setting, id));
                        }
                        let parsed = optional_bool(&portable, &setting, &value)?;
                        if let Some(existing) =
                            self.portable.kind.iter_mut().find(|kind| kind.id == *id)
                        {
                            if *field == "auto_quarantine" {
                                existing.auto_quarantine = parsed;
                            } else {
                                existing.auto_purge = parsed;
                            }
                            if let Some((_, default_days)) = builtin {
                                if existing.retain_days == *default_days
                                    && existing.auto_quarantine.is_none()
                                    && existing.auto_purge.is_none()
                                {
                                    self.portable.kind.retain(|kind| kind.id != *id);
                                }
                            }
                        } else if parsed.is_some() {
                            let default_days = builtin.and_then(|(_, days)| *days);
                            self.portable.kind.push(Kind {
                                id: (*id).into(),
                                retain_days: default_days,
                                auto_quarantine: (*field == "auto_quarantine")
                                    .then_some(parsed)
                                    .flatten(),
                                auto_purge: (*field == "auto_purge").then_some(parsed).flatten(),
                            });
                        }
                    }
                    _ => {
                        return Err(invalid(
                            &portable,
                            &setting,
                            "unknown setting",
                            "run quickthorn-cli managed describe --json for supported settings",
                        ))
                    }
                }
            }
        }
        Ok(())
    }
}

pub(super) fn validate_never_touch(file: &Path, pattern: &str) -> Result<(), ManagedError> {
    if pattern.trim().is_empty() || pattern.contains(['/', '\\']) {
        return Err(invalid(
            file,
            "policy.never_touch",
            format!("invalid folder name pattern {pattern:?}"),
            "enter a nonblank folder name pattern without path separators",
        ));
    }
    Ok(())
}

// Pins live in the portable file. A path from another operating system
// remains stored but can never match a folder on this machine.
fn is_absolute_pin(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    path.is_absolute()
        || text.starts_with('/')
        || text.starts_with(r"\\")
        || matches!(bytes, [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic())
}

pub(super) fn canonical_folder(
    path: &Path,
    file: &Path,
    setting: &str,
) -> Result<PathBuf, ManagedError> {
    let bad_path = |problem| {
        invalid(
            file,
            setting,
            problem,
            "choose an absolute path to an existing folder reached without links",
        )
    };
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(bad_path(format!(
            "{} is relative or contains '..'",
            path.display()
        )));
    }
    for ancestor in path
        .ancestors()
        .filter(|ancestor| ancestor.parent().is_some())
    {
        let (metadata, link) = fs_no_follow::metadata(ancestor).map_err(|error| {
            bad_path(format!("cannot inspect {} ({error})", ancestor.display()))
        })?;
        if link || !metadata.is_dir() {
            return Err(bad_path(format!(
                "{} is a link or is not a folder",
                ancestor.display()
            )));
        }
    }
    #[cfg(windows)]
    let canonical = dunce::canonicalize(path);
    #[cfg(not(windows))]
    let canonical = std::fs::canonicalize(path);
    canonical.map_err(|error| bad_path(format!("cannot resolve {} ({error})", path.display())))
}

pub(super) fn invalid(
    file: &Path,
    setting: &str,
    problem: impl Into<String>,
    fix: impl Into<String>,
) -> ManagedError {
    ManagedError::Setting {
        file: file.into(),
        setting: setting.into(),
        problem: problem.into(),
        fix: fix.into(),
    }
}

fn missing(file: &Path, setting: &str, id: &str) -> ManagedError {
    invalid(
        file,
        setting,
        format!("id {id:?} does not exist"),
        "run quickthorn-cli managed config show to check the ids",
    )
}

fn days(file: &Path, setting: &str, value: &str) -> Result<u32, ManagedError> {
    value.parse().map_err(|_| {
        invalid(
            file,
            setting,
            format!("{value:?} is not a number of days"),
            "enter a positive whole number",
        )
    })
}

fn optional_bool(file: &Path, setting: &str, value: &str) -> Result<Option<bool>, ManagedError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" => Ok(Some(true)),
        "false" | "off" | "no" => Ok(Some(false)),
        "unset" => Ok(None),
        _ => Err(invalid(
            file,
            setting,
            format!("{value:?} is not true, false, or unset"),
            "use true, false, or unset",
        )),
    }
}

fn parse_byte_threshold(file: &Path, setting: &str, value: &str) -> Result<u64, ManagedError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(invalid(
            file,
            setting,
            "low free space threshold is empty",
            "enter a positive size such as 10G, 500M, or bytes, or unset",
        ));
    }
    let split = trimmed
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(trimmed.len());
    let (digits, unit) = trimmed.split_at(split);
    let count: u64 = digits.parse().map_err(|_| {
        invalid(
            file,
            setting,
            format!("{value:?} is not a valid byte size"),
            "enter a positive whole number optionally followed by K, M, G, or T (or unset)",
        )
    })?;
    let multiplier: u64 = match unit.trim().to_ascii_uppercase().as_str() {
        "" | "B" => 1,
        "K" | "KB" | "KIB" => 1024,
        "M" | "MB" | "MIB" => 1024 * 1024,
        "G" | "GB" | "GIB" => 1024 * 1024 * 1024,
        "T" | "TB" | "TIB" => 1024 * 1024 * 1024 * 1024,
        _ => {
            return Err(invalid(
                file,
                setting,
                format!("unknown size unit in {value:?}"),
                "use bytes or a suffix like K, M, G, or T (for example 10G)",
            ))
        }
    };
    let bytes = count.checked_mul(multiplier).ok_or_else(|| {
        invalid(
            file,
            setting,
            format!("{value:?} is too large"),
            "enter a smaller threshold",
        )
    })?;
    if bytes == 0 {
        return Err(invalid(
            file,
            setting,
            "low free space threshold is zero",
            "enter a positive size such as 10G, 500M, or bytes, or unset",
        ));
    }
    Ok(bytes)
}
pub(super) fn check_id<'a>(
    file: &Path,
    setting: &str,
    id: &'a str,
    seen: &mut BTreeSet<&'a str>,
) -> Result<(), ManagedError> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        || !seen.insert(id)
    {
        return Err(invalid(
            file,
            setting,
            format!("{id:?} is invalid or duplicated"),
            "use a unique id of 1–64 ASCII letters, numbers, hyphens or underscores",
        ));
    }
    Ok(())
}

pub(super) type RawDocuments = (Documents, Option<Vec<u8>>, Option<Vec<u8>>);

pub(super) fn read_config(file: &Path) -> Result<Option<Vec<u8>>, ManagedError> {
    let handle = match fs_no_follow::open_regular_file(file) {
        Ok(handle) => handle,
        Err(OpenError::Io(error)) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(invalid(
                file,
                "configuration",
                error.to_string(),
                "use a readable regular file",
            ))
        }
    };
    let mut bytes = Vec::new();
    handle
        .take(CONFIG_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            invalid(
                file,
                "configuration",
                error.to_string(),
                "check file access and try again",
            )
        })?;
    if bytes.len() > CONFIG_LIMIT {
        return Err(invalid(
            file,
            "configuration",
            "file exceeds 256 KiB",
            "remove unused configuration entries",
        ));
    }
    Ok(Some(bytes))
}

fn parse<T: DeserializeOwned>(
    file: &Path,
    bytes: Option<&[u8]>,
    default: T,
) -> Result<T, ManagedError> {
    let Some(bytes) = bytes else {
        return Ok(default);
    };
    parse_toml(file, bytes)
}

pub(super) fn parse_toml<T: DeserializeOwned>(
    file: &Path,
    bytes: &[u8],
) -> Result<T, ManagedError> {
    let text = std::str::from_utf8(bytes).map_err(|error| {
        invalid(
            file,
            "configuration",
            error.to_string(),
            "save the file as UTF-8",
        )
    })?;
    toml::from_str(text).map_err(|error| {
        invalid(
            file,
            "configuration",
            error.to_string(),
            "correct the setting shown and run quickthorn-cli managed config validate",
        )
    })
}
