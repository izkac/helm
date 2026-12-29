use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ffi::{OsStr, OsString},
    sync::Arc,
};

use super::{
    note, sanitize_label, sensitive_environment_name as sensitive_reference,
    ImportConnectionDescriptor, ImportTarget, ParsedFavoritesSource, SafeImportText,
};
use crate::{
    DynamicResolutionRequest, FavoriteSnapshot, SavedConnection, TemplatePartKind, TemplateScope,
    TemplateToken,
};
use quickthorn_api::{
    ConnectionKind, DynamicTargetClass, DynamicTargetError, FavoritePlace, FavoritePlaceTarget,
    FavoriteTarget, FavoritesImportBound, FavoritesImportCandidate, FavoritesImportNote,
    FavoritesImportNoteKind as N, FavoritesImportOptionField, FavoritesImportOptions,
    FavoritesImportPlace, FavoritesImportSource, FavoritesImportStatus as Status,
    FavoritesImportUnsupportedReason as R, FavoritesInterchangeError,
};
use quickthorn_platform::environment::EnvironmentName;

/// Host facts are explicit so classification never needs a target provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportPlatform {
    Windows,
    Unix,
}

impl ImportPlatform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Unix
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedFavoritesSource {
    /// Prospective order only; selection/apply must omit groups with no chosen rows.
    pub groups: Vec<String>,
    pub candidates: Vec<ClassifiedFavoriteCandidate>,
    pub reports: Vec<FavoritesImportNote>,
}

/// Ambiguity sets are shared across rows; ordinary observations carry only counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedFavoriteCandidate {
    metadata: FavoritesImportCandidate,
    matching_connection_ids: Arc<[String]>,
}
impl ClassifiedFavoriteCandidate {
    /// Validated internal fields; use `observation()` for an ordinary wire row.
    pub(crate) fn metadata(&self) -> &FavoritesImportCandidate {
        &self.metadata
    }
    pub fn matching_connection_ids(&self) -> &[String] {
        &self.matching_connection_ids
    }
    pub fn observation(&self) -> FavoritesImportCandidate {
        self.metadata.clone()
    }
}

/// Views and all record metadata are deliberately outside destination identity.
#[derive(Hash, PartialEq, Eq)]
enum PlaceIdentity {
    Folder(FavoriteTarget),
    Pair(FavoriteTarget, FavoriteTarget),
}
impl PlaceIdentity {
    fn stored(place: &FavoritePlace) -> Self {
        match place {
            FavoritePlace::Folder(folder) => Self::Folder(folder.target.clone()),
            FavoritePlace::Pair { left, right } => {
                Self::Pair(left.target.clone(), right.target.clone())
            }
        }
    }
    fn imported(place: &FavoritesImportPlace) -> Self {
        match place {
            FavoritesImportPlace::Folder { target } => Self::Folder(target.target.clone()),
            FavoritesImportPlace::Pair { left, right } => {
                Self::Pair(left.target.clone(), right.target.clone())
            }
        }
    }
}

/// Pure shared classification; the preview owner supplies already captured facts.
pub fn classify_favorites_source(
    parsed: ParsedFavoritesSource,
    favorites: &FavoriteSnapshot,
    connections: &[SavedConnection],
    options: &FavoritesImportOptions,
    platform: ImportPlatform,
    resolution: &mut DynamicResolutionRequest,
) -> Result<ClassifiedFavoritesSource, FavoritesInterchangeError> {
    validate_import_variables(&options.variables)?;
    let connections = ConnectionIndex::new(connections);
    let mut overrides = OverrideIndex::new();
    for (name, value) in &options.variables {
        overrides
            .entry(EnvironmentName::new(name))
            .or_insert(value.as_str());
    }
    let mut digits = [0usize; 10];
    for entry in &parsed.entries {
        let unique: HashSet<_> = entry
            .accelerators
            .iter()
            .filter_map(|c| digit(*c))
            .collect();
        for slot in unique {
            digits[slot as usize] += 1;
        }
    }
    let mut groups = Vec::new();
    let mut group_names = HashMap::new();
    for name in favorites
        .groups()
        .iter()
        .map(|group| &group.name)
        .chain(parsed.groups.iter())
        .chain(
            parsed
                .entries
                .iter()
                .filter_map(|entry| entry.menus.first()),
        )
    {
        let key = crate::alias_key(name);
        if let std::collections::hash_map::Entry::Vacant(entry) = group_names.entry(key) {
            entry.insert(name.clone());
            groups.push(name.clone());
        }
    }
    let mut aliases: HashSet<_> = favorites
        .entries()
        .iter()
        .filter_map(|entry| entry.alias.as_deref())
        .map(crate::alias_key)
        .collect();
    let mut slots: HashSet<_> = favorites
        .entries()
        .iter()
        .filter_map(|entry| entry.quick_key)
        .collect();
    let mut candidates = Vec::with_capacity(parsed.entries.len());
    let mut saved = HashMap::with_capacity(favorites.entries().len());
    for record in favorites.entries() {
        saved
            .entry(PlaceIdentity::stored(&record.place))
            .or_insert(&record.id);
    }
    let labels: HashSet<_> = favorites
        .entries()
        .iter()
        .map(|r| r.name.as_str())
        .collect();
    let mut seen = HashSet::with_capacity(parsed.entries.len());
    for entry in parsed.entries {
        let (label, label_notes) = sanitize_label(
            &entry.label,
            "Imported folder",
            entry.menus.get(1..).unwrap_or_default(),
        );
        let mut candidate = FavoritesImportCandidate {
            id: entry.id,
            label,
            group: entry
                .menus
                .first()
                .and_then(|name| group_names.get(&crate::alias_key(name)))
                .cloned(),
            place: None,
            alias: None,
            quick_key: None,
            status: entry.status.unwrap_or(Status::New),
            notes: entry.notes,
            reason: entry.reason,
            selectable: false,
            selected: false,
            existing_favorite_id: None,
            matching_connection_count: 0,
        };
        candidate.notes.extend(label_notes);
        let mut matching_connection_ids = Arc::from([]);
        if entry.status.is_none() {
            let result = entry
                .primary
                .as_ref()
                .ok_or(Failure::Unsupported(R::InvalidTarget))
                .and_then(|primary| {
                    let left = classify_target(
                        primary,
                        parsed.source,
                        &connections,
                        &overrides,
                        platform,
                        resolution,
                        &mut candidate.notes,
                    )?;
                    match entry.secondary.as_ref() {
                        Some(secondary) => classify_target(
                            secondary,
                            parsed.source,
                            &connections,
                            &overrides,
                            platform,
                            resolution,
                            &mut candidate.notes,
                        )
                        .map(|right| FavoritesImportPlace::Pair { left, right }),
                        None => Ok(FavoritesImportPlace::Folder { target: left }),
                    }
                });
            match result {
                Ok(place) => {
                    if crate::favorites::validate_place(&FavoritePlace::from(place.clone())).is_ok()
                    {
                        candidate.place = Some(place);
                        candidate.selectable = true;
                    } else {
                        candidate.status = Status::Unsupported;
                        candidate.reason = Some(R::InvalidTarget);
                    }
                }
                Err(failure) => matching_connection_ids = failure.apply(&mut candidate),
            }
        }
        // Final identity status precedes assignment reservations: a skipped row
        // must never take an alias or explicit slot from a later new target.
        if let Some(place) = &candidate.place {
            let identity = PlaceIdentity::imported(place);
            if let Some(id) = saved.get(&identity) {
                candidate.status = Status::AlreadySaved;
                candidate.existing_favorite_id = Some((*id).clone());
                candidate.selectable = false;
            } else if !seen.insert(identity) {
                candidate.status = Status::DuplicateInSource;
                candidate.selectable = false;
            } else if labels.contains(candidate.label.as_str()) {
                candidate.notes.push(note(N::SharedLabel, None));
            }
        }
        if let Some(alias) = entry.alias {
            if alias.had_credentials() || crate::alias_token_reason(alias.as_str()).is_some() {
                candidate.notes.push(note(N::AliasInvalid, None));
            } else if aliases.contains(&crate::alias_key(alias.as_str())) {
                candidate.notes.push(note(N::AliasConflict, None));
            } else if candidate.selectable {
                aliases.insert(crate::alias_key(alias.as_str()));
                candidate.alias = Some(alias.into_string());
            }
        }
        let proposed = match entry.quick_key {
            Some(slot) if !(1..=9).contains(&slot) => {
                candidate.notes.push(note(N::QuickKeyInvalid, None));
                None
            }
            Some(slot) => Some(slot),
            None => {
                let unique: HashSet<_> = entry.accelerators.into_iter().filter_map(digit).collect();
                if unique.len() > 1 || unique.iter().any(|slot| digits[*slot as usize] > 1) {
                    candidate.notes.push(note(N::AcceleratorAmbiguous, None));
                    None
                } else {
                    unique.into_iter().next()
                }
            }
        };
        if let Some(slot) = proposed {
            if slots.contains(&slot) {
                candidate
                    .notes
                    .push(note(N::QuickKeyOccupied, Some(slot.to_string())));
            } else if candidate.selectable {
                slots.insert(slot);
                candidate.quick_key = Some(slot);
                if entry.quick_key.is_none() {
                    candidate
                        .notes
                        .push(note(N::AcceleratorMapped, Some(slot.to_string())));
                }
            }
        }
        candidate.selected =
            candidate.selectable && parsed.source != FavoritesImportSource::Explorer;
        candidate.notes.truncate(64);
        candidate.matching_connection_count = matching_connection_ids.len() as u64;
        candidates.push(ClassifiedFavoriteCandidate {
            metadata: candidate,
            matching_connection_ids,
        });
    }
    let used: HashSet<_> = candidates
        .iter()
        .map(|row| row.metadata())
        .filter(|row| row.selectable)
        .filter_map(|row| row.group.as_deref())
        .collect();
    groups.retain(|name| {
        favorites.groups().iter().any(|group| &group.name == name) || used.contains(name.as_str())
    });
    Ok(ClassifiedFavoritesSource {
        groups,
        candidates,
        reports: parsed.reports,
    })
}

fn digit(character: char) -> Option<u8> {
    if matches!(character, '1'..='9') {
        Some(character as u8 - b'0')
    } else {
        None
    }
}

/// Validate variable options before retaining/echoing Pending preview arguments.
/// Pure input checks only; encoding validation remains owned by the source reader.
pub fn validate_import_variables(
    variables: &BTreeMap<String, String>,
) -> Result<(), FavoritesInterchangeError> {
    if variables.len() > quickthorn_api::FAVORITES_IMPORT_MAX_VARIABLES {
        return Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::Variables,
            limit: quickthorn_api::FAVORITES_IMPORT_MAX_VARIABLES as u64,
        });
    }
    for (name, value) in variables {
        if name.len() > super::MAX_SOURCE_LINE_BYTES {
            return Err(FavoritesInterchangeError::LimitExceeded {
                bound: FavoritesImportBound::VariableBytes,
                limit: super::MAX_SOURCE_LINE_BYTES as u64,
            });
        }
        if value.len() > 4 * 1024 {
            return Err(FavoritesInterchangeError::LimitExceeded {
                bound: FavoritesImportBound::VariableBytes,
                limit: 4 * 1024,
            });
        }
        if name.is_empty()
            || name
                .chars()
                .any(|c| matches!(c, '/' | '\\' | '{' | '}' | '=' | '%') || c.is_control())
            || value.chars().any(char::is_control)
            || sensitive_reference(name)
            || SafeImportText::new(name).had_credentials()
            || SafeImportText::new(value).had_credentials()
        {
            return Err(FavoritesInterchangeError::InvalidOptions {
                field: FavoritesImportOptionField::Variables,
            });
        }
    }
    Ok(())
}

enum Failure {
    Unsupported(R),
    Remote,
    Ambiguous(Arc<[String]>),
    Variable(String),
}
impl Failure {
    fn apply(self, row: &mut FavoritesImportCandidate) -> Arc<[String]> {
        match self {
            Self::Unsupported(reason) => {
                row.status = Status::Unsupported;
                row.reason = Some(reason);
                if reason == R::Credentials {
                    row.label = "Imported folder".into();
                    row.group = None;
                    row.alias = None;
                    row.quick_key = None;
                    row.place = None;
                    // Earlier pair-side observations may repeat the same secret.
                    // Keep only safe numeric details and the typed note kinds.
                    for note in &mut row.notes {
                        if note
                            .detail
                            .as_deref()
                            .is_some_and(|detail| detail.parse::<u64>().is_err())
                        {
                            note.detail = None;
                        }
                    }
                }
            }
            Self::Remote => row.status = Status::RemoteWithoutConnection,
            Self::Ambiguous(ids) => {
                row.status = Status::AmbiguousConnection;
                return ids;
            }
            Self::Variable(name) => {
                row.status = Status::UnresolvedVariable;
                row.notes.push(observation(N::VariableUnresolved, &name));
            }
        }
        Arc::from([])
    }
}

#[allow(clippy::too_many_arguments)]
fn classify_target(
    target: &ImportTarget,
    source: FavoritesImportSource,
    connections: &ConnectionIndex<'_>,
    options: &OverrideIndex<'_>,
    platform: ImportPlatform,
    resolution: &mut DynamicResolutionRequest,
    notes: &mut Vec<FavoritesImportNote>,
) -> Result<FavoritePlaceTarget, Failure> {
    match target {
        ImportTarget::Native(path) => native_target(path.as_os_str(), platform),
        ImportTarget::Typed(place) => {
            let mut place = place.clone();
            match &place.target {
                FavoriteTarget::Template { template } => {
                    place.target = dynamic_target(
                        template, false, options, platform, None, resolution, notes,
                    )?;
                }
                FavoriteTarget::RemoteTemplate {
                    template,
                    connection_id,
                } => {
                    place.target = dynamic_target(
                        template,
                        false,
                        options,
                        platform,
                        Some(connection_id),
                        resolution,
                        notes,
                    )?;
                }
                FavoriteTarget::Local { .. } => {
                    crate::dynamic_resolution::validate_final_pick(&place.target)
                        .map_err(|_| Failure::Unsupported(R::InvalidTarget))?;
                }
                FavoriteTarget::UnresolvedLegacy { .. } => {
                    return Err(Failure::Unsupported(R::UnresolvedEntry))
                }
                FavoriteTarget::SavedConnection { .. } => {}
            }
            Ok(place)
        }
        ImportTarget::Remote {
            descriptor,
            relative_path,
            template,
            view,
        } => remote_target(
            descriptor,
            relative_path,
            template.as_deref(),
            view.clone(),
            source != FavoritesImportSource::Quickthorn,
            connections,
            options,
            resolution,
            notes,
        ),
        ImportTarget::Text(text) => {
            if text.had_credentials() {
                return Err(Failure::Unsupported(R::Credentials));
            }
            let text = text.as_str();
            if platform == ImportPlatform::Unix
                && text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                && text.as_bytes().get(1) == Some(&b':')
            {
                return Err(Failure::Unsupported(R::ForeignPlatform));
            }
            let native_variables = matches!(
                source,
                FavoritesImportSource::TotalCommander | FavoritesImportSource::DoubleCommander
            );
            if super::unc::is_unc_path(text) {
                if platform == ImportPlatform::Windows || !native_variables {
                    return unc_target(text, platform, connections, options, resolution, notes);
                }
                let (expanded, fixed) = expand_native_fixed(text, options, resolution)?;
                let expanded = expanded.to_str().ok_or(Failure::Unsupported(R::Encoding))?;
                fixed_observation(notes, &fixed, text, expanded);
                return unc_target(expanded, platform, connections, options, resolution, notes);
            }
            if let Some((scheme, _)) = text.split_once("://") {
                if scheme.eq_ignore_ascii_case("file") {
                    let parsed = super::gtk::parse_uri(text).map_err(Failure::Unsupported)?;
                    if matches!(parsed, ImportTarget::Text(_)) {
                        return unc_target(text, platform, connections, options, resolution, notes);
                    }
                    return classify_target(
                        &parsed,
                        FavoritesImportSource::Gtk,
                        connections,
                        options,
                        platform,
                        resolution,
                        notes,
                    );
                }
                let parsed = super::gtk::parse_uri(text).map_err(Failure::Unsupported)?;
                return classify_target(
                    &parsed,
                    FavoritesImportSource::Gtk,
                    connections,
                    options,
                    platform,
                    resolution,
                    notes,
                );
            }
            if native_variables && text.contains('%') {
                let (expanded, fixed) = expand_native_fixed(text, options, resolution)?;
                if super::unc::is_unc_native(&expanded) {
                    let expanded = expanded.to_str().ok_or(Failure::Unsupported(R::Encoding))?;
                    fixed_observation(notes, &fixed, text, expanded);
                    return unc_target(expanded, platform, connections, options, resolution, notes);
                }
                Ok(dynamic_target(text, true, options, platform, None, resolution, notes)?.into())
            } else {
                native_target(OsStr::new(text), platform)
            }
        }
    }
}

fn native_target(path: &OsStr, platform: ImportPlatform) -> Result<FavoritePlaceTarget, Failure> {
    if platform == ImportPlatform::Windows && super::unc::is_unc_native(path) {
        return Err(Failure::Unsupported(R::UncRoutingUnavailable));
    }
    if crate::explicit_paths::native_byte_len(path) > 32768 {
        return Err(Failure::Unsupported(R::InvalidTarget));
    }
    if let Some(text) = path.to_str() {
        let drive = text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && text.as_bytes().get(1) == Some(&b':');
        if (platform == ImportPlatform::Unix && drive)
            || (platform == ImportPlatform::Windows
                && text.starts_with('/')
                && !text.starts_with("//"))
        {
            return Err(Failure::Unsupported(R::ForeignPlatform));
        }
    }
    crate::explicit_paths::validate_native_fragment(path, true)
        .map_err(|_| Failure::Unsupported(R::InvalidTarget))?;
    let parsed = crate::explicit_paths::parse_explicit_native_path(path)
        .map_err(|_| Failure::Unsupported(R::RelativePath))?;
    Ok(crate::favorite_local_target(&parsed).into())
}

fn escape(value: &str) -> String {
    value.replace('{', "{{").replace('}', "}}")
}
type OverrideIndex<'a> = BTreeMap<EnvironmentName, &'a str>;

fn override_value<'a>(options: &OverrideIndex<'a>, name: &str) -> Option<&'a str> {
    options.get(&EnvironmentName::new(name)).copied()
}

/// Native percent references are converted independently of the importing host.
/// Canonical portable templates keep their tokens, applying the same fixed-env override rule.
fn dynamic_target(
    text: &str,
    native: bool,
    options: &OverrideIndex<'_>,
    platform: ImportPlatform,
    connection_id: Option<&str>,
    resolution: &mut DynamicResolutionRequest,
    notes: &mut Vec<FavoritesImportNote>,
) -> Result<FavoriteTarget, Failure> {
    if !native {
        if connection_id.is_some() {
            super::templates::remote_validation_template(text).map_err(Failure::Unsupported)?;
        } else {
            crate::parse_dynamic_template(text, TemplateScope::Local)
                .map_err(|_| Failure::Unsupported(R::InvalidTarget))?;
        }
    }
    let mut fragments = Vec::new();
    let mut cursor = 0;
    let mut dynamic = 0;
    let mut fixed = Vec::new();
    while cursor < text.len() {
        let tail = &text[cursor..];
        if native {
            if let Some(rest) = tail.strip_prefix('%') {
                if let Some(end) = rest.find('%') {
                    let name = &rest[..end];
                    if !name.is_empty() {
                        if name
                            .chars()
                            .any(|c| matches!(c, '/' | '\\' | '{' | '}' | '=') || c.is_control())
                        {
                            return Err(Failure::Unsupported(R::InvalidTarget));
                        }
                        if sensitive_reference(name) {
                            return Err(Failure::Unsupported(R::Credentials));
                        }
                        if let Some(value) = override_value(options, name) {
                            push_fragment(&mut fragments, OsString::from(value));
                            fixed.push(format!("Fixed override {name}"));
                        } else {
                            let token = format!("{{env:{name}}}");
                            if dynamic < crate::dynamic_targets::MAX_TEMPLATE_TOKENS
                                && crate::parse_dynamic_template(&token, TemplateScope::Local)
                                    .is_ok()
                            {
                                fragments.push(Fragment::Token(token));
                                dynamic += 1;
                            } else {
                                let value = environment_fragment(resolution, name)?;
                                push_fragment(&mut fragments, value);
                                fixed.push(format!(
                                    "Expanded unsupported environment reference {name}"
                                ));
                            }
                        }
                        cursor += end + 2;
                        continue;
                    }
                }
            }
        } else {
            if tail.starts_with("{{") || tail.starts_with("}}") {
                push_fragment(&mut fragments, OsString::from(&tail[..1]));
                cursor += 2;
                continue;
            }
            if tail.starts_with('{') {
                if let Some(end) = tail.find('}') {
                    let token = &tail[1..end];
                    if token.strip_prefix("env:").is_some_and(sensitive_reference) {
                        return Err(Failure::Unsupported(R::Credentials));
                    }
                    if let Some(value) = token
                        .strip_prefix("env:")
                        .and_then(|name| override_value(options, name))
                    {
                        push_fragment(&mut fragments, OsString::from(value));
                        fixed.push(format!("Fixed override {}", &token[4..]));
                    } else if let Some(name) = token
                        .strip_prefix("env:")
                        .filter(|_| connection_id.is_some())
                    {
                        push_fragment(&mut fragments, environment_fragment(resolution, name)?);
                        fixed.push(format!("Expanded unsupported environment reference {name}"));
                    } else {
                        fragments.push(Fragment::Token(tail[..=end].into()));
                        dynamic += 1;
                    }
                    cursor += end + 1;
                    continue;
                }
            }
        }
        let Some(character) = tail.chars().next() else {
            break;
        };
        push_fragment(&mut fragments, OsString::from(character.to_string()));
        cursor += character.len_utf8();
    }
    if dynamic == 0 && (native || !fixed.is_empty()) {
        let mut literal = OsString::new();
        for fragment in fragments {
            if let Fragment::Literal(value) = fragment {
                literal.push(value);
            }
        }
        fixed_observation(
            notes,
            &fixed,
            text,
            literal
                .to_str()
                .unwrap_or("Native path preserved losslessly"),
        );
        return literal_target(&literal, platform, connection_id);
    }
    // Keep the first grammar-supported native references dynamic (up to F6's
    // token limit). If the resulting whole template cannot represent native
    // encoding or its byte length, fix the remaining references once instead.
    let representable = fragments.iter().all(|fragment| match fragment {
        Fragment::Literal(value) => value.to_str().is_some(),
        Fragment::Token(_) => true,
    });
    let mut canonical = String::new();
    if representable {
        for fragment in &fragments {
            match fragment {
                Fragment::Literal(value) => canonical.push_str(&escape(
                    value.to_str().ok_or(Failure::Unsupported(R::Encoding))?,
                )),
                Fragment::Token(token) => canonical.push_str(token),
            }
        }
    }
    if native && (!representable || canonical.len() > crate::dynamic_targets::MAX_TEMPLATE_BYTES) {
        let literal = freeze_fragments(&fragments, resolution)?;
        let resolved = literal
            .to_str()
            .unwrap_or("Native path preserved losslessly");
        fixed_observation(notes, &fixed, text, resolved);
        notes.push(observation(N::VariableExpanded, &format!("Native target exceeds the F6 representation; remaining references fixed once; original: {}; resolved: {}", safe_excerpt(text, 320), safe_excerpt(resolved, 320))));
        return native_target(&literal, platform).map(|place| place.target);
    }
    fixed_observation(notes, &fixed, text, &canonical);
    let target = match connection_id {
        Some(connection_id) => FavoriteTarget::RemoteTemplate {
            connection_id: connection_id.into(),
            template: canonical,
        },
        None => FavoriteTarget::Template {
            template: canonical,
        },
    };
    observe_template(&target, resolution, notes)?;
    Ok(target)
}

fn literal_target(
    literal: &OsStr,
    platform: ImportPlatform,
    connection_id: Option<&str>,
) -> Result<FavoriteTarget, Failure> {
    match connection_id {
        Some(connection_id) => Ok(FavoriteTarget::SavedConnection {
            connection_id: connection_id.into(),
            relative_path: literal
                .to_str()
                .ok_or(Failure::Unsupported(R::Encoding))?
                .into(),
        }),
        None => native_target(literal, platform).map(|place| place.target),
    }
}

fn expand_native_fixed(
    text: &str,
    options: &OverrideIndex<'_>,
    resolution: &mut DynamicResolutionRequest,
) -> Result<(OsString, Vec<String>), Failure> {
    let mut output = OsString::new();
    let mut fixed = Vec::new();
    let mut cursor = 0;
    while cursor < text.len() {
        let tail = &text[cursor..];
        if let Some(rest) = tail.strip_prefix('%') {
            if let Some(end) = rest.find('%') {
                let name = &rest[..end];
                if !name.is_empty() && !name.contains(['/', '\\', '{', '}']) {
                    if name.contains('=') || name.chars().any(char::is_control) {
                        return Err(Failure::Unsupported(R::InvalidTarget));
                    }
                    if sensitive_reference(name) {
                        return Err(Failure::Unsupported(R::Credentials));
                    }
                    if let Some(value) = override_value(options, name) {
                        output.push(value);
                        fixed.push(format!("Fixed override {name}"));
                    } else {
                        output.push(environment_fragment(resolution, name)?);
                        fixed.push(format!("Expanded unsupported environment reference {name}"));
                    }
                    cursor += end + 2;
                    continue;
                }
            }
        }
        let Some(character) = tail.chars().next() else {
            break;
        };
        output.push(character.to_string());
        cursor += character.len_utf8();
    }
    Ok((output, fixed))
}

enum Fragment {
    Literal(OsString),
    Token(String),
}
fn push_fragment(fragments: &mut Vec<Fragment>, value: OsString) {
    if let Some(Fragment::Literal(previous)) = fragments.last_mut() {
        previous.push(value);
    } else {
        fragments.push(Fragment::Literal(value));
    }
}

fn freeze_fragments(
    fragments: &[Fragment],
    resolution: &mut DynamicResolutionRequest,
) -> Result<OsString, Failure> {
    let mut literal = OsString::new();
    for fragment in fragments {
        match fragment {
            Fragment::Literal(value) => literal.push(value),
            Fragment::Token(token) => {
                let name = token
                    .strip_prefix("{env:")
                    .and_then(|name| name.strip_suffix('}'))
                    .ok_or(Failure::Unsupported(R::InvalidTarget))?;
                literal.push(environment_fragment(resolution, name)?);
            }
        }
    }
    Ok(literal)
}

fn observe_template(
    target: &FavoriteTarget,
    resolution: &mut DynamicResolutionRequest,
    notes: &mut Vec<FavoritesImportNote>,
) -> Result<(), Failure> {
    let (template, scope) = match target {
        FavoriteTarget::Template { template } => (template, TemplateScope::Local),
        FavoriteTarget::RemoteTemplate { template, .. } => (template, TemplateScope::Remote),
        _ => return Ok(()),
    };
    let parsed = crate::parse_dynamic_template(template, scope)
        .map_err(|_| Failure::Unsupported(R::InvalidTarget))?;
    for part in parsed.segments().iter().flat_map(|segment| &segment.parts) {
        if let TemplatePartKind::Token(TemplateToken::Env(name)) = &part.kind {
            environment_fragment(resolution, name)?;
        }
    }
    if parsed.class() == DynamicTargetClass::FileSystem {
        // Freeze only lexical native inputs; repo/newest resolution requires provider I/O.
        resolution
            .prepare_inputs(&parsed)
            .map_err(resolution_failure)?;
        notes.push(observation(
            N::TemplatePreserved,
            "Template preserved; destination inspection is deferred until activation",
        ));
    } else {
        let resolved = resolution
            .resolve(target, &parsed)
            .map_err(resolution_failure)?;
        notes.push(observation(
            N::TemplatePreserved,
            &format!(
                "Dynamic template {template} → {}",
                crate::favorite_target_display(&resolved.destination.target)
            ),
        ));
    }
    Ok(())
}

fn resolution_failure(error: DynamicTargetError) -> Failure {
    match error {
        DynamicTargetError::UndefinedVariable { name }
        | DynamicTargetError::EmptyVariable { name } => Failure::Variable(name),
        _ => Failure::Unsupported(R::InvalidTarget),
    }
}

fn observation(kind: N, text: &str) -> FavoritesImportNote {
    let safe = SafeImportText::new(text).into_string();
    let mut end = safe.len().min(1024);
    while !safe.is_char_boundary(end) {
        end -= 1;
    }
    note(kind, Some(safe[..end].into()))
}

/// One bounded observation per side leaves room for alias/slot/action reasons.
fn fixed_observation(
    notes: &mut Vec<FavoritesImportNote>,
    fixed: &[String],
    original: &str,
    resolved: &str,
) {
    if fixed.is_empty() {
        return;
    }
    let origins = fixed
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(", ");
    notes.push(observation(
        N::VariableExpanded,
        &format!(
            "Fixed fragments ({} references): {}; original: {}; resolved: {}",
            fixed.len(),
            safe_excerpt(&origins, 160),
            safe_excerpt(original, 320),
            safe_excerpt(resolved, 320)
        ),
    ));
}

fn safe_excerpt(text: &str, limit: usize) -> String {
    let safe = SafeImportText::new(text).into_string();
    let mut end = safe.len().min(limit);
    while !safe.is_char_boundary(end) {
        end -= 1;
    }
    safe[..end].into()
}

fn environment_fragment(
    resolution: &mut DynamicResolutionRequest,
    name: &str,
) -> Result<OsString, Failure> {
    if sensitive_reference(name) {
        return Err(Failure::Unsupported(R::Credentials));
    }
    let value = resolution
        .environment_value(name)
        .map_err(resolution_failure)?;
    // Lossy text is exclusively a privacy screen; the exact native value is returned.
    if SafeImportText::new(&value.to_string_lossy()).had_credentials() {
        return Err(Failure::Unsupported(R::Credentials));
    }
    Ok(value)
}

#[allow(clippy::too_many_arguments)]
fn remote_target(
    descriptor: &ImportConnectionDescriptor,
    path: &str,
    template: Option<&str>,
    view: Option<quickthorn_api::FavoriteViewPreset>,
    absolute: bool,
    connections: &ConnectionIndex<'_>,
    options: &OverrideIndex<'_>,
    resolution: &mut DynamicResolutionRequest,
    notes: &mut Vec<FavoritesImportNote>,
) -> Result<FavoritePlaceTarget, Failure> {
    let Some(matches) = connections.0.get(&Endpoint {
        kind: match descriptor.kind {
            ConnectionKind::Sftp => crate::ConnectionKind::Sftp,
            ConnectionKind::Smb => crate::ConnectionKind::Smb,
            _ => return Err(Failure::Remote),
        },
        host: descriptor.host.to_ascii_lowercase(),
        port: descriptor.port,
        user: descriptor.user.clone(),
        share: descriptor.share.clone(),
    }) else {
        return Err(Failure::Remote);
    };
    let saved = match matches.saved.as_slice() {
        [saved] => saved,
        _ => return Err(Failure::Ambiguous(matches.ids.clone())),
    };
    let relative = if absolute && descriptor.kind == ConnectionKind::Sftp {
        let root = saved.remote_root.as_deref().unwrap_or("/");
        if !root.starts_with('/') || root.split('/').any(|part| matches!(part, "." | "..")) {
            return Err(Failure::Unsupported(R::InvalidTarget));
        }
        let root = root.trim_matches('/');
        if root.is_empty() {
            path
        } else if path == root {
            ""
        } else {
            path.strip_prefix(root)
                .and_then(|suffix| suffix.strip_prefix('/'))
                .ok_or(Failure::Unsupported(R::InvalidTarget))?
        }
    } else {
        path
    };
    let target = match template {
        Some(template) => dynamic_target(
            template,
            false,
            options,
            ImportPlatform::current(),
            Some(&saved.id),
            resolution,
            notes,
        )?,
        None => FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: relative.into(),
        },
    };
    Ok(FavoritePlaceTarget { target, view })
}

fn unc_target(
    text: &str,
    platform: ImportPlatform,
    connections: &ConnectionIndex<'_>,
    options: &OverrideIndex<'_>,
    resolution: &mut DynamicResolutionRequest,
    notes: &mut Vec<FavoritesImportNote>,
) -> Result<FavoritePlaceTarget, Failure> {
    if platform == ImportPlatform::Windows {
        return Err(Failure::Unsupported(R::UncRoutingUnavailable));
    }
    let parsed = super::unc::parse_unc_target(text).map_err(Failure::Unsupported)?;
    let ImportTarget::Remote {
        descriptor,
        relative_path,
        ..
    } = parsed
    else {
        return Err(Failure::Unsupported(R::InvalidTarget));
    };
    remote_target(
        &descriptor,
        &relative_path,
        None,
        None,
        true,
        connections,
        options,
        resolution,
        notes,
    )
}

#[derive(PartialEq, Eq, Hash)]
struct Endpoint {
    kind: crate::ConnectionKind,
    host: String,
    port: u16,
    user: String,
    share: Option<String>,
}
struct ConnectionMatches<'a> {
    saved: Vec<&'a SavedConnection>,
    ids: Arc<[String]>,
}
struct ConnectionIndex<'a>(HashMap<Endpoint, ConnectionMatches<'a>>);
impl<'a> ConnectionIndex<'a> {
    fn new(connections: &'a [SavedConnection]) -> Self {
        let mut grouped: HashMap<Endpoint, Vec<&SavedConnection>> = HashMap::new();
        for saved in connections {
            let endpoint = Endpoint {
                kind: saved.kind,
                host: saved.host.to_ascii_lowercase(),
                port: saved.effective_port(),
                user: saved.username.clone(),
                share: saved.share.clone(),
            };
            grouped.entry(endpoint).or_default().push(saved);
        }
        Self(
            grouped
                .into_iter()
                .map(|(endpoint, saved)| {
                    let ids = saved.iter().map(|saved| saved.id.clone()).collect();
                    (endpoint, ConnectionMatches { saved, ids })
                })
                .collect(),
        )
    }
}
