//! Validated favorite identities; presentation never substitutes for an exact path.
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use quickthorn_api::{
    FavoriteGroup, FavoritePathSegment, FavoritePlace, FavoritePlaceTarget, FavoriteRecord,
    FavoriteTarget, FavoriteViewPreset, PairSide,
};
use quickthorn_vfs::{VPath, VfsName};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::dynamic_targets::{parse_dynamic_template, ParsedTemplate, TemplateScope};

pub const MAX_FAVORITES: usize = 10_000;
pub const MAX_FAVORITE_GROUPS: usize = 256;
pub const MAX_FAVORITE_NAME_BYTES: usize = 256;
pub const MAX_FAVORITE_ALIAS_BYTES: usize = 64;
pub const MAX_FAVORITE_TARGET_BYTES: usize = 64 * 1024;
pub const MAX_FAVORITES_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FavoriteError {
    #[error("favorites file `{path}` is invalid: {reason}")]
    Syntax { path: String, reason: String },
    #[error("favorites file version {found} is unsupported; this build reads versions up to {supported}")]
    UnsupportedVersion { found: u64, supported: u32 },
    #[error("favorites store I/O at `{path}`: {reason}")]
    Io { path: String, reason: String },
    #[error("Another Quickthorn process is writing favorites. Retry in a moment.")]
    Busy,
    #[error("Favorites changed since this editor loaded them. Reload before saving.")]
    Conflict,
    #[error("{field} exceeds its limit of {max}")]
    Limit { field: String, max: u64 },
    #[error("{field}: {reason}")]
    Validation { field: String, reason: String },
    #[error("Favorite or group `{id}` no longer exists")]
    NotFound { id: String },
    #[error("More than one favorite is named `{name}`; select its stable ID")]
    Ambiguous { name: String },
    #[error("Dynamic favorite target: {error:?}")]
    DynamicTarget {
        error: Box<quickthorn_api::DynamicTargetError>,
    },
}

impl FavoriteError {
    pub(crate) fn with_record_id(mut self, id: &str) -> Self {
        if let Self::DynamicTarget { error } = &mut self {
            match error.as_mut() {
                quickthorn_api::DynamicTargetError::InvalidTemplate { record_id, .. }
                | quickthorn_api::DynamicTargetError::LocalOnlyToken { record_id, .. } => {
                    *record_id = Some(id.into());
                }
                quickthorn_api::DynamicTargetError::UndefinedVariable { .. }
                | quickthorn_api::DynamicTargetError::EmptyVariable { .. }
                | quickthorn_api::DynamicTargetError::EnvironmentValueTooLong { .. }
                | quickthorn_api::DynamicTargetError::UnavailableKnownFolder { .. }
                | quickthorn_api::DynamicTargetError::LocalDateUnavailable
                | quickthorn_api::DynamicTargetError::InvalidResolvedPath { .. }
                | quickthorn_api::DynamicTargetError::NeedsResolution { .. }
                | quickthorn_api::DynamicTargetError::NoMatch { .. }
                | quickthorn_api::DynamicTargetError::TooManyEntries { .. }
                | quickthorn_api::DynamicTargetError::UnsupportedLocation { .. }
                | quickthorn_api::DynamicTargetError::NoRepository { .. }
                | quickthorn_api::DynamicTargetError::NoCurrentFolder
                | quickthorn_api::DynamicTargetError::Cancelled
                | quickthorn_api::DynamicTargetError::ResolutionExpired { .. }
                | quickthorn_api::DynamicTargetError::MissingFolder { .. } => {}
            }
        }
        self
    }
}

pub(crate) fn invalid(field: &str, reason: impl Into<String>) -> FavoriteError {
    FavoriteError::Validation {
        field: field.into(),
        reason: reason.into(),
    }
}

pub(crate) fn limit(field: &str, max: usize) -> FavoriteError {
    FavoriteError::Limit {
        field: field.into(),
        max: max as u64,
    }
}

/// Store revision includes validated content, so a manual edit that leaves the
/// numeric revision unchanged still invalidates an open editor's token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FavoriteSnapshot {
    pub(crate) version: u32,
    pub(crate) revision: u64,
    #[serde(default)]
    pub(crate) group: Vec<FavoriteGroup>,
    #[serde(default)]
    pub(crate) favorite: Vec<FavoriteRecord>,
    /// Validated syntax only; no environment values or resolved paths.
    #[serde(skip)]
    pub(crate) parsed_templates: HashMap<FavoriteTarget, ParsedTemplate>,
}

impl Default for FavoriteSnapshot {
    fn default() -> Self {
        Self {
            version: 2,
            revision: 0,
            group: Vec::new(),
            favorite: Vec::new(),
            parsed_templates: HashMap::new(),
        }
    }
}

impl FavoriteSnapshot {
    pub(crate) fn new() -> Self {
        Self::default()
    }
    pub fn entries(&self) -> &[FavoriteRecord] {
        &self.favorite
    }
    pub fn groups(&self) -> &[FavoriteGroup] {
        &self.group
    }
    /// Cached syntax for an exact stored target, available after a validated load
    /// or mutation. Looking up syntax never resolves the target.
    pub fn parsed_template(&self, target: &FavoriteTarget) -> Option<&ParsedTemplate> {
        self.parsed_templates.get(target)
    }
    pub fn revision(&self) -> String {
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        // Typed values, rather than original whitespace/comments, define a change.
        for group in &self.group {
            group.id.hash(&mut hash);
            group.name.hash(&mut hash);
        }
        for record in &self.favorite {
            record.id.hash(&mut hash);
            record.name.hash(&mut hash);
            // A folder without a preset hashes exactly as before pairs existed.
            match &record.place {
                FavoritePlace::Folder(folder) => {
                    folder.target.hash(&mut hash);
                    if let Some(view) = &folder.view {
                        view.hash(&mut hash);
                    }
                }
                FavoritePlace::Pair { left, right } => {
                    "pair".hash(&mut hash);
                    left.hash(&mut hash);
                    right.hash(&mut hash);
                }
            }
            record.group_id.hash(&mut hash);
            record.alias.hash(&mut hash);
            record.quick_key.hash(&mut hash);
        }
        format!("{}:{:016x}", self.revision, hash.finish())
    }

    pub fn get_id(&self, id: &str) -> Option<&FavoriteRecord> {
        self.favorite.iter().find(|record| record.id == id)
    }

    pub fn get_name(&self, name: &str) -> Result<&FavoriteRecord, FavoriteError> {
        let mut matches = self.favorite.iter().filter(|record| record.name == name);
        let first = matches
            .next()
            .ok_or_else(|| FavoriteError::NotFound { id: name.into() })?;
        if matches.next().is_some() {
            return Err(FavoriteError::Ambiguous { name: name.into() });
        }
        Ok(first)
    }

    pub(crate) fn validate(&mut self) -> Result<(), FavoriteError> {
        if !(2..=crate::hotlist_store::SCHEMA_VERSION).contains(&self.version) {
            return Err(FavoriteError::UnsupportedVersion {
                found: self.version.into(),
                supported: crate::hotlist_store::SCHEMA_VERSION,
            });
        }
        if self.favorite.len() > MAX_FAVORITES {
            return Err(limit("favorites", MAX_FAVORITES));
        }
        if self.group.len() > MAX_FAVORITE_GROUPS {
            return Err(limit("groups", MAX_FAVORITE_GROUPS));
        }
        let mut group_ids = HashSet::new();
        let mut group_names = HashSet::new();
        for group in &self.group {
            validate_id(&group.id)?;
            validate_name("group", &group.name, MAX_FAVORITE_NAME_BYTES)?;
            if !group_ids.insert(group.id.as_str()) {
                return Err(invalid("group_id", "Duplicate group ID"));
            }
            if !group_names.insert(group.name.to_lowercase()) {
                return Err(invalid("group", "This group name is already assigned"));
            }
        }
        let mut parsed_templates = HashMap::new();
        let mut ids = HashSet::new();
        let mut aliases = HashSet::new();
        let mut slots = HashSet::new();
        for record in &self.favorite {
            validate_id(&record.id)?;
            validate_name("name", &record.name, MAX_FAVORITE_NAME_BYTES)?;
            validate_place_cached(&record.place, Some(&mut parsed_templates))
                .map_err(|error| error.with_record_id(&record.id))?;
            if !ids.insert(record.id.as_str()) {
                return Err(invalid("id", "Duplicate favorite ID"));
            }
            if record
                .group_id
                .as_deref()
                .is_some_and(|id| !group_ids.contains(id))
            {
                return Err(invalid("group_id", "The selected group no longer exists"));
            }
            if let Some(alias) = &record.alias {
                validate_name("alias", alias, MAX_FAVORITE_ALIAS_BYTES)?;
                if !aliases.insert(crate::alias_key(alias)) {
                    return Err(invalid("alias", "This alias is already assigned"));
                }
            }
            if let Some(slot) = record.quick_key {
                if !(1..=9).contains(&slot) {
                    return Err(invalid("quick_key", "Choose a slot from 1 to 9"));
                }
                if !slots.insert(slot) {
                    return Err(invalid("quick_key", "This quick key is already assigned"));
                }
            }
        }
        self.parsed_templates = parsed_templates;
        Ok(())
    }
}

/// Bound on a preset's quick-filter pattern, in UTF-8 bytes.
pub const MAX_FAVORITE_FILTER_BYTES: usize = 256;

/// Full content rules for one record's place, shared by Add, Edit, the
/// workspace's pre-checks and document loading. A single folder reports
/// problems under `target` and `view`; a pair names the offending side
/// (`left`, then `right`) for every problem with it, so a caller can point at
/// the field. The document version is not checked here; see
/// [`FavoriteSnapshot::required_version`].
pub(crate) fn validate_place(place: &FavoritePlace) -> Result<(), FavoriteError> {
    validate_place_cached(place, None)
}

fn validate_place_cached(
    place: &FavoritePlace,
    mut cache: Option<&mut HashMap<FavoriteTarget, ParsedTemplate>>,
) -> Result<(), FavoriteError> {
    match place {
        FavoritePlace::Folder(folder) => {
            validate_target_cached(&folder.target, cache)?;
            validate_view(folder.view.as_ref(), "view")
        }
        FavoritePlace::Pair { left, right } => {
            validate_side("left", left, cache.as_deref_mut())?;
            validate_side("right", right, cache)
        }
    }
}

fn validate_side(
    side: &str,
    place: &FavoritePlaceTarget,
    cache: Option<&mut HashMap<FavoriteTarget, ParsedTemplate>>,
) -> Result<(), FavoriteError> {
    if matches!(place.target, FavoriteTarget::UnresolvedLegacy { .. }) {
        return Err(invalid(
            side,
            "Choose a durable local folder or saved connection; unresolved targets are retained only by migration",
        ));
    }
    validate_target_cached(&place.target, cache).map_err(|error| match error {
        FavoriteError::Validation { reason, .. } => invalid(side, reason),
        FavoriteError::Limit { max, .. } => FavoriteError::Limit {
            field: side.into(),
            max,
        },
        other => other,
    })?;
    validate_view(place.view.as_ref(), side)
}

/// Sort key and direction, the show/hide switch and the landing are enums that
/// cannot hold an invalid value; only the filter has content rules.
fn validate_view(view: Option<&FavoriteViewPreset>, field: &str) -> Result<(), FavoriteError> {
    let Some(filter) = view.and_then(|view| view.filter.as_deref()) else {
        return Ok(());
    };
    if filter.is_empty() || filter.len() > MAX_FAVORITE_FILTER_BYTES {
        return Err(invalid(
            field,
            format!("A preset filter is 1 to {MAX_FAVORITE_FILTER_BYTES} bytes"),
        ));
    }
    if filter.chars().any(char::is_control) {
        return Err(invalid(
            field,
            "A preset filter cannot contain control characters",
        ));
    }
    Ok(())
}

/// A preset with no fields means no preset, so it is never stored.
pub(crate) fn normalize_place(place: &mut FavoritePlace) {
    let (first, second) = match place {
        FavoritePlace::Folder(folder) => (folder, None),
        FavoritePlace::Pair { left, right } => (left, Some(right)),
    };
    for target in std::iter::once(first).chain(second) {
        if target.view.as_ref() == Some(&FavoriteViewPreset::default()) {
            target.view = None;
        }
    }
}

impl FavoriteSnapshot {
    pub(crate) fn has_dynamic_targets(&self) -> bool {
        self.favorite.iter().any(|record| {
            record.place.targets().any(|place| {
                matches!(
                    place.target,
                    FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. }
                )
            })
        })
    }

    /// True when any record is a pair or any target carries a view preset:
    /// content schema v2 cannot represent.
    pub(crate) fn has_places(&self) -> bool {
        self.favorite.iter().any(|record| {
            matches!(record.place, FavoritePlace::Pair { .. })
                || record.place.targets().any(|target| target.view.is_some())
        })
    }

    /// The lowest document version that can hold this content: 4 for dynamic
    /// targets, 3 for pairs/presets, otherwise 2. Every write uses this version.
    pub(crate) fn required_version(&self) -> u32 {
        if self.has_dynamic_targets() {
            4
        } else if self.has_places() {
            3
        } else {
            2
        }
    }
}

pub(crate) fn validate_id(id: &str) -> Result<(), FavoriteError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(invalid(
            "id",
            "Choose a nonempty opaque record ID (at most 128 bytes)",
        ));
    }
    Ok(())
}

fn validate_name(field: &str, value: &str, max: usize) -> Result<(), FavoriteError> {
    if value.len() > max {
        return Err(limit(field, max));
    }
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return Err(invalid(
            field,
            "Enter a nonempty name without control characters",
        ));
    }
    Ok(())
}

/// Exact local VPath components, including unpaired UTF-16 / non-UTF-8 bytes.
pub fn favorite_local_target(path: &VPath) -> FavoriteTarget {
    let segments = path
        .segments()
        .iter()
        .map(|name| match name.as_os_str().to_str() {
            Some(value) => FavoritePathSegment::Text {
                value: value.into(),
            },
            None => {
                let (encoding, hex) = quickthorn_platform::native_names::encode(name.as_os_str());
                FavoritePathSegment::Native {
                    encoding: encoding.into(),
                    hex,
                }
            }
        })
        .collect();
    FavoriteTarget::Local { segments }
}

pub fn favorite_local_path(target: &FavoriteTarget) -> Result<VPath, FavoriteError> {
    let FavoriteTarget::Local { segments } = target else {
        return Err(invalid("target", "This favorite is not a local folder"));
    };
    let mut names = Vec::with_capacity(segments.len());
    for segment in segments {
        let name = match segment {
            FavoritePathSegment::Text { value } => std::ffi::OsString::from(value),
            FavoritePathSegment::Native { encoding, hex } => {
                quickthorn_platform::native_names::decode(encoding, hex)
                    .map_err(|reason| invalid("target", reason))?
            }
        };
        let mut components = std::path::Path::new(&name).components();
        let component_is_exact = matches!(components.next(), Some(std::path::Component::Normal(component)) if component == name)
            && components.next().is_none();
        if !component_is_exact || name.to_string_lossy().contains('\0') {
            return Err(invalid(
                "target",
                "Folder components cannot contain separators, NUL, '.' or '..'",
            ));
        }
        names.push(VfsName::from(name));
    }
    Ok(VPath::from_segments(names))
}

pub(crate) fn validate_target(target: &FavoriteTarget) -> Result<(), FavoriteError> {
    validate_target_cached(target, None)
}

fn validate_target_cached(
    target: &FavoriteTarget,
    cache: Option<&mut HashMap<FavoriteTarget, ParsedTemplate>>,
) -> Result<(), FavoriteError> {
    // Template bounds carry a record and byte offset at the store boundary,
    // even when the text also exceeds the general target bound.
    let parsed = parse_target_template(target)?;
    let size = serde_json::to_vec(target)
        .map_err(|error| invalid("target", error.to_string()))?
        .len();
    if size > MAX_FAVORITE_TARGET_BYTES {
        return Err(limit("target", MAX_FAVORITE_TARGET_BYTES));
    }
    match target {
        FavoriteTarget::Local { .. } => {
            favorite_local_path(target)?;
        }
        FavoriteTarget::SavedConnection {
            connection_id,
            relative_path,
        } => {
            validate_id(connection_id)?;
            if relative_path.starts_with('/')
                || relative_path.contains(['\\', '\0'])
                || relative_path.chars().any(char::is_control)
                || (!relative_path.is_empty()
                    && relative_path
                        .split('/')
                        .any(|part| part.is_empty() || part == "." || part == ".."))
            {
                return Err(invalid(
                    "target",
                    "Use a connection-relative folder without traversal",
                ));
            }
        }
        FavoriteTarget::UnresolvedLegacy { path, reason } => {
            if path.is_empty() || reason.is_empty() {
                return Err(invalid(
                    "target",
                    "Keep the original path and its repair reason",
                ));
            }
        }
        FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. } => {
            if let Some(parsed) = parsed {
                if let Some(cache) = cache {
                    cache.insert(target.clone(), parsed);
                }
            }
        }
    }
    Ok(())
}

fn parse_target_template(target: &FavoriteTarget) -> Result<Option<ParsedTemplate>, FavoriteError> {
    let (template, scope) = match target {
        FavoriteTarget::Template { template } => (template, TemplateScope::Local),
        FavoriteTarget::RemoteTemplate {
            connection_id,
            template,
        } => {
            validate_id(connection_id)?;
            (template, TemplateScope::Remote)
        }
        _ => return Ok(None),
    };
    parse_dynamic_template(template, scope)
        .map(Some)
        .map_err(|error| FavoriteError::DynamicTarget {
            error: Box::new(error),
        })
}

/// Pick-only target of a record: a folder's target, or the named side of a
/// pair without its view preset. `side` on a folder, or a pair without one,
/// is a typed refusal.
pub(crate) fn pick_only_target(
    record: &FavoriteRecord,
    side: Option<PairSide>,
) -> Result<FavoriteTarget, crate::CoreError> {
    match (&record.place, side) {
        (FavoritePlace::Folder(folder), None) => Ok(folder.target.clone()),
        (FavoritePlace::Folder(_), Some(_)) => {
            Err(invalid("side", "Only a pair favorite has a left and right side").into())
        }
        (FavoritePlace::Pair { left, .. }, Some(PairSide::Left)) => Ok(left.target.clone()),
        (FavoritePlace::Pair { right, .. }, Some(PairSide::Right)) => Ok(right.target.clone()),
        (FavoritePlace::Pair { left, right }, None) => Err(crate::CoreError::PairSideRequired {
            id: record.id.clone(),
            left: favorite_target_display(&left.target),
            right: favorite_target_display(&right.target),
        }),
    }
}

pub fn favorite_target_display(target: &FavoriteTarget) -> String {
    match target {
        FavoriteTarget::Local { .. } => favorite_local_path(target).map_or_else(
            |_| "Native path unavailable on this OS".into(),
            |path| path.display(),
        ),
        FavoriteTarget::SavedConnection {
            connection_id,
            relative_path,
        } => format!("connection:{connection_id}/{relative_path}"),
        FavoriteTarget::UnresolvedLegacy { path, .. } => path.clone(),
        FavoriteTarget::Template { template } => template.clone(),
        FavoriteTarget::RemoteTemplate {
            connection_id,
            template,
        } => {
            format!("connection:{connection_id}/{template}")
        }
    }
}

#[cfg(test)]
mod place_tests {
    use super::*;

    fn local(name: &str) -> FavoriteTarget {
        favorite_local_target(&VPath::parse(&format!("/{name}")).expect("path"))
    }

    fn pair() -> FavoriteRecord {
        FavoriteRecord {
            place: FavoritePlace::Pair {
                left: quickthorn_api::FavoritePlaceTarget {
                    target: local("left"),
                    view: Some(quickthorn_api::FavoriteViewPreset {
                        filter: Some("x".into()),
                        ..Default::default()
                    }),
                },
                right: local("right").into(),
            },
            ..FavoriteRecord::folder("pair", "Pair", local("unused"))
        }
    }

    #[test]
    fn pick_only_names_one_side_of_a_pair_and_refuses_sides_elsewhere() {
        let folder = FavoriteRecord::folder("folder", "Folder", local("folder"));
        assert_eq!(
            pick_only_target(&folder, None).expect("folder"),
            local("folder")
        );
        assert!(matches!(
            pick_only_target(&folder, Some(PairSide::Left)),
            Err(crate::CoreError::Favorite(FavoriteError::Validation { ref field, .. })) if field == "side"
        ));

        let pair = pair();
        // The side's target without its preset.
        assert_eq!(
            pick_only_target(&pair, Some(PairSide::Left)).expect("left"),
            local("left")
        );
        assert_eq!(
            pick_only_target(&pair, Some(PairSide::Right)).expect("right"),
            local("right")
        );
        match pick_only_target(&pair, None) {
            Err(crate::CoreError::PairSideRequired { id, left, right }) => {
                assert_eq!(id, "pair");
                assert_eq!(left, favorite_target_display(&local("left")));
                assert_eq!(right, favorite_target_display(&local("right")));
            }
            other => panic!("expected PairSideRequired, got {other:?}"),
        }
    }

    /// The published v2 file is byte-identical to the layout written before
    /// records could hold a pair: same keys, order and tables.
    #[test]
    fn version_two_toml_bytes_are_unchanged_for_folder_records() {
        #[derive(Serialize)]
        struct PrePairRecord<'a> {
            id: &'a str,
            name: &'a str,
            target: &'a FavoriteTarget,
            #[serde(skip_serializing_if = "Option::is_none")]
            group_id: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            alias: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            quick_key: Option<u8>,
        }
        #[derive(Serialize)]
        struct PrePairDocument<'a> {
            version: u32,
            revision: u64,
            group: &'a [FavoriteGroup],
            favorite: Vec<PrePairRecord<'a>>,
        }
        let mut snapshot = FavoriteSnapshot::new();
        snapshot.revision = 7;
        snapshot.group.push(FavoriteGroup {
            id: "group-work".into(),
            name: "Work".into(),
        });
        snapshot.favorite.push(FavoriteRecord {
            group_id: Some("group-work".into()),
            alias: Some("proj".into()),
            quick_key: Some(1),
            ..FavoriteRecord::folder("favorite-projects", "Projects", local("projects"))
        });
        snapshot.favorite.push(FavoriteRecord::folder(
            "favorite-reports",
            "Reports",
            FavoriteTarget::SavedConnection {
                connection_id: "conn-b".into(),
                relative_path: "reports".into(),
            },
        ));
        let old = PrePairDocument {
            version: snapshot.version,
            revision: snapshot.revision,
            group: &snapshot.group,
            favorite: snapshot
                .favorite
                .iter()
                .map(|record| PrePairRecord {
                    id: &record.id,
                    name: &record.name,
                    target: record.folder_target().expect("folder"),
                    group_id: record.group_id.as_deref(),
                    alias: record.alias.as_deref(),
                    quick_key: record.quick_key,
                })
                .collect(),
        };
        let written = toml::to_string_pretty(&snapshot).expect("new");
        assert_eq!(written, toml::to_string_pretty(&old).expect("old"));
        assert_eq!(
            toml::from_str::<FavoriteSnapshot>(&written).expect("read"),
            snapshot
        );
    }

    #[test]
    fn pairs_and_presets_require_version_three_and_the_revision_covers_them() {
        let mut snapshot = FavoriteSnapshot::new();
        snapshot
            .favorite
            .push(FavoriteRecord::folder("a", "A", local("a")));
        snapshot.validate().expect("a plain folder is valid");
        assert!(!snapshot.has_places());
        assert_eq!(snapshot.required_version(), 2);
        let plain = snapshot.revision();

        let mut preset = snapshot.clone();
        if let FavoritePlace::Folder(folder) = &mut preset.favorite[0].place {
            folder.view = Some(quickthorn_api::FavoriteViewPreset {
                landing: Some(quickthorn_api::FavoriteLanding::NewestFile),
                ..Default::default()
            });
        }
        assert!(preset.has_places());
        assert_ne!(preset.revision(), plain, "a preset edit changes the token");
        preset.validate().expect("a valid preset is valid content");
        assert_eq!(preset.required_version(), 3);

        let mut paired = snapshot.clone();
        paired.favorite.push(pair());
        assert!(paired.has_places());
        paired.validate().expect("a valid pair is valid content");
        assert_eq!(paired.required_version(), 3);
    }

    #[test]
    fn place_validation_names_the_pair_side_and_applies_the_filter_bounds() {
        let field_of = |place: &FavoritePlace| match validate_place(place) {
            Err(FavoriteError::Validation { field, .. } | FavoriteError::Limit { field, .. }) => {
                Some(field)
            }
            Err(other) => panic!("unexpected {other:?}"),
            Ok(()) => None,
        };
        let filtered = |filter: &str| quickthorn_api::FavoritePlaceTarget {
            target: local("a"),
            view: Some(quickthorn_api::FavoriteViewPreset {
                filter: Some(filter.into()),
                ..Default::default()
            }),
        };
        let pair_of = |left, right| FavoritePlace::Pair { left, right };

        // 1 and 256 bytes pass; 0 and 257 do not; neither do control characters.
        for ok in ["x", &"x".repeat(MAX_FAVORITE_FILTER_BYTES)] {
            assert_eq!(field_of(&FavoritePlace::Folder(filtered(ok))), None);
        }
        for bad in [
            "",
            &"x".repeat(MAX_FAVORITE_FILTER_BYTES + 1),
            "a\nb",
            "a\u{7}b",
            "a\u{85}b",
        ] {
            assert_eq!(
                field_of(&FavoritePlace::Folder(filtered(bad))).as_deref(),
                Some("view"),
                "{bad:?}"
            );
            assert_eq!(
                field_of(&pair_of(local("b").into(), filtered(bad))).as_deref(),
                Some("right")
            );
            assert_eq!(
                field_of(&pair_of(filtered(bad), local("b").into())).as_deref(),
                Some("left")
            );
        }
        // The same target on both sides is allowed.
        assert_eq!(
            field_of(&pair_of(local("a").into(), local("a").into())),
            None
        );
    }

    #[test]
    fn an_empty_preset_normalizes_to_none_and_other_presets_are_kept() {
        let empty = Some(quickthorn_api::FavoriteViewPreset::default());
        let kept = Some(quickthorn_api::FavoriteViewPreset {
            hidden: Some(quickthorn_api::FavoriteHiddenEntries::Hide),
            ..Default::default()
        });
        let mut place = FavoritePlace::Pair {
            left: quickthorn_api::FavoritePlaceTarget {
                target: local("a"),
                view: empty.clone(),
            },
            right: quickthorn_api::FavoritePlaceTarget {
                target: local("b"),
                view: kept.clone(),
            },
        };
        normalize_place(&mut place);
        let FavoritePlace::Pair { left, right } = &place else {
            panic!("pair");
        };
        assert_eq!(left.view, None);
        assert_eq!(right.view, kept);
        let mut folder = FavoritePlace::Folder(quickthorn_api::FavoritePlaceTarget {
            target: local("a"),
            view: empty,
        });
        normalize_place(&mut folder);
        assert_eq!(folder, FavoritePlace::Folder(local("a").into()));
    }
}
