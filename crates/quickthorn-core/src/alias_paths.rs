//! Pure native-string alias grammar shared by workspace and one-shot clients.
use quickthorn_api::{AliasPathError, AliasPathInvalidReason};
use quickthorn_api::{FavoriteRecord, FavoriteTarget, ResolvedAliasPath};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
#[cfg(windows)]
type NativeUnit = u16;
#[cfg(unix)]
type NativeUnit = u8;

/// Favorites uniqueness, lookup and prefix matching use Unicode lowercase.
pub fn alias_key(value: &str) -> String {
    value.to_lowercase()
}

/// A parsed alias keeps native rest components; display text is never identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAliasPath {
    pub text: String,
    pub alias: String,
    pub rest: String,
    pub segments: Vec<OsString>,
    pub directory_intent: bool,
    pub bare: bool,
    pub has_separator: bool,
}

/// Token validity is deliberately separate from tolerant favorite-store loading.
pub fn alias_token_reason(token: &str) -> Option<AliasPathInvalidReason> {
    use AliasPathInvalidReason::*;
    if token.is_empty() {
        Some(Empty)
    } else if token.len() > 64 {
        Some(TooLong)
    } else if !cfg!(windows) && token.contains('\\') {
        Some(UnsupportedSeparator)
    } else if token.starts_with('@')
        || matches!(token, "." | "..")
        || token
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\'))
    {
        Some(ForbiddenCharacter)
    } else {
        None
    }
}

pub(crate) fn alias_token_observation(
    alias: Option<&str>,
) -> Option<quickthorn_api::AliasTokenObservation> {
    alias.map(|alias| {
        let reason = alias_token_reason(alias);
        quickthorn_api::AliasTokenObservation {
            usable: reason.is_none(),
            reason,
        }
    })
}

#[cfg(windows)]
fn native_units(value: &OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    value.encode_wide().collect()
}
#[cfg(windows)]
fn native_string(units: &[u16]) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(units)
}
#[cfg(unix)]
fn native_units(value: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    value.as_bytes().to_vec()
}
#[cfg(unix)]
fn native_string(units: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(units.to_vec())
}

/// `None` means ordinary input, including whitespace before `@`.
pub fn parse_alias_path(value: &OsStr) -> Option<Result<ParsedAliasPath, AliasPathError>> {
    let units = native_units(value);
    if units.first().copied().map(u32::from) != Some(u32::from(b'@')) {
        return None;
    }
    let separator = |unit: NativeUnit| {
        let unit = u32::from(unit);
        unit == u32::from(b'/') || (cfg!(windows) && unit == u32::from(b'\\'))
    };
    let cut = units[1..]
        .iter()
        .position(|unit| separator(*unit))
        .map(|i| i + 1)
        .unwrap_or(units.len());
    let text = value.to_string_lossy().into_owned();
    let invalid = |reason| AliasPathError::InvalidAliasPath {
        text: text.clone(),
        reason,
    };
    let token = native_string(&units[1..cut]);
    let Some(token) = token.to_str() else {
        return Some(Err(invalid(AliasPathInvalidReason::ForbiddenCharacter)));
    };
    if let Some(reason) = alias_token_reason(token) {
        return Some(Err(invalid(reason)));
    }
    let rest = if cut < units.len() {
        &units[cut + 1..]
    } else {
        &units[cut..]
    };
    let mut segments = Vec::new();
    let mut bare = true;
    for part in rest.split(|unit| separator(*unit)) {
        if part.is_empty() {
            continue;
        }
        bare = false;
        let part = native_string(part);
        if part == OsStr::new(".") {
            continue;
        }
        if part == OsStr::new("..") {
            if segments.pop().is_none() {
                return Some(Err(invalid(AliasPathInvalidReason::EscapesTarget)));
            }
        } else {
            segments.push(part);
        }
    }
    Some(Ok(ParsedAliasPath {
        alias: token.into(),
        rest: native_string(rest).to_string_lossy().into_owned(),
        directory_intent: units.last().copied().is_some_and(separator),
        has_separator: cut < units.len(),
        text,
        segments,
        bare,
    }))
}

/// Immutable addressable index, rebuilt only when a snapshot is published.
#[derive(Debug, Default)]
pub struct AliasIndex {
    keys: BTreeMap<String, usize>,
    labels: BTreeMap<String, Vec<usize>>,
    records: Vec<FavoriteRecord>,
    revision: String,
}

impl AliasIndex {
    pub fn new(snapshot: &crate::FavoriteSnapshot) -> Self {
        let records = snapshot.entries().to_vec();
        let mut keys = BTreeMap::new();
        let mut labels = BTreeMap::<String, Vec<usize>>::new();
        for (ordinal, record) in records.iter().enumerate() {
            labels
                .entry(alias_key(&record.name))
                .or_default()
                .push(ordinal);
            if let Some(alias) = record
                .alias
                .as_deref()
                .filter(|alias| alias_token_reason(alias).is_none())
            {
                keys.insert(alias_key(alias), ordinal);
            }
        }
        Self {
            keys,
            labels,
            records,
            revision: snapshot.revision(),
        }
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub(crate) fn record(&self, alias: &str) -> Option<&FavoriteRecord> {
        self.keys
            .get(&alias_key(alias))
            .map(|ordinal| &self.records[*ordinal])
    }

    /// Names only: no child enumeration and no store/provider dependency.
    pub fn completions(
        &self,
        text: &str,
        limit: u32,
    ) -> crate::Result<Option<quickthorn_api::AliasCompletionWindow>> {
        if !(1..=50).contains(&limit) {
            return Err(crate::favorites::limit("alias_window", 50).into());
        }
        let prefix = match parse_alias_path(OsStr::new(text)) {
            Some(Ok(parsed)) if !parsed.has_separator => parsed.alias,
            Some(Err(AliasPathError::InvalidAliasPath {
                reason: AliasPathInvalidReason::Empty,
                ..
            })) if text == "@" => String::new(),
            _ => return Ok(None),
        };
        if self.revision.is_empty() {
            return Err(crate::CoreError::AliasPath(Box::new(
                AliasPathError::AliasUnavailable {
                    text: text.into(),
                    cause: quickthorn_api::AliasUnavailableCause::NoValidRevision,
                    diagnostic: None,
                },
            )));
        }
        let key = alias_key(&prefix);
        let exact = self.keys.get(&key).copied();
        let ordinals = exact.into_iter().chain(
            self.prefix_ordinals(&key)
                .into_iter()
                .filter(|ordinal| Some(*ordinal) != exact),
        );
        let mut rows = Vec::with_capacity(limit as usize);
        let mut more = false;
        for ordinal in ordinals {
            if rows.len() == limit as usize {
                more = true;
                break;
            }
            let record = &self.records[ordinal];
            let alias = record.alias.clone().unwrap_or_default();
            let display = match &record.place {
                quickthorn_api::FavoritePlace::Folder(folder) => {
                    crate::favorite_target_display(&folder.target)
                }
                quickthorn_api::FavoritePlace::Pair { left, right } => format!(
                    "{} | {}",
                    crate::favorite_target_display(&left.target),
                    crate::favorite_target_display(&right.target)
                ),
            };
            rows.push(quickthorn_api::AliasCompletion {
                insert_text: format!("@{alias}/"),
                alias,
                favorite_id: record.id.clone(),
                label: record.name.clone(),
                display,
            });
        }
        Ok(Some(quickthorn_api::AliasCompletionWindow {
            rows,
            more,
            store_revision: self.revision.clone(),
        }))
    }

    /// Connection facts must come from a caller's cached identity snapshot.
    /// No provider, storage, mount or network dependency is available here.
    pub fn resolve(
        &self,
        parsed: &ParsedAliasPath,
        connection_label: impl Fn(&str) -> Option<String>,
    ) -> Result<ResolvedAliasPath, AliasPathError> {
        let mut request = crate::DynamicResolutionRequest::new(
            std::sync::Arc::new(crate::SystemEnvLookup),
            std::sync::Arc::new(crate::OsKnownFolders),
            std::sync::Arc::new(crate::SystemLocalCalendar::default()),
        );
        self.resolve_with(parsed, connection_label, |target| {
            crate::resolve_dynamic_pick(&mut request, target)
        })
    }

    /// Resolve only the requested base, then append native literal components.
    pub fn resolve_with(
        &self,
        parsed: &ParsedAliasPath,
        connection_label: impl Fn(&str) -> Option<String>,
        mut dynamic: impl FnMut(
            &FavoriteTarget,
        ) -> Result<FavoriteTarget, quickthorn_api::DynamicTargetError>,
    ) -> Result<ResolvedAliasPath, AliasPathError> {
        if self.revision.is_empty() {
            return Err(AliasPathError::AliasUnavailable {
                text: parsed.text.clone(),
                cause: quickthorn_api::AliasUnavailableCause::NoValidRevision,
                diagnostic: None,
            });
        }
        let ordinal = self
            .keys
            .get(&alias_key(&parsed.alias))
            .ok_or_else(|| self.unknown(parsed))?;
        let record = &self.records[*ordinal];
        let repair = |cause: String| AliasPathError::TargetNeedsRepair {
            text: parsed.text.clone(),
            favorite_id: record.id.clone(),
            cause,
        };
        if record.folder_target().is_none() {
            return Err(AliasPathError::NotAFolderDestination {
                text: parsed.text.clone(),
                favorite_id: record.id.clone(),
            });
        }
        let mut target = crate::favorites::pick_only_target(record, None)
            .map_err(|_| repair("Choose one durable folder target".into()))?;
        let is_dynamic = matches!(
            target,
            FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. }
        );
        let dynamic_error = |error| AliasPathError::DynamicTarget {
            text: parsed.text.clone(),
            favorite_id: record.id.clone(),
            error: Box::new(error),
        };
        if is_dynamic {
            target = dynamic(&target).map_err(dynamic_error)?;
        }
        let mut label = None;
        match &mut target {
            FavoriteTarget::Local { .. } => {
                let mut path = crate::favorite_local_path(&target).map_err(|_| {
                    repair("The saved native folder cannot be represented on this platform".into())
                })?;
                for segment in &parsed.segments {
                    if is_dynamic {
                        crate::explicit_paths::validate_native_fragment(segment, false).map_err(
                            |cause| {
                                dynamic_error(
                                    quickthorn_api::DynamicTargetError::InvalidResolvedPath {
                                        cause,
                                        token: None,
                                    },
                                )
                            },
                        )?;
                    }
                    path.push(quickthorn_vfs::VfsName::from(segment.clone()));
                }
                target = crate::favorite_local_target(&path);
            }
            FavoriteTarget::SavedConnection {
                connection_id,
                relative_path,
            } => {
                label = Some(connection_label(connection_id).ok_or_else(|| repair("Choose a connection; this saved connection was forgotten or is unavailable".into()))?);
                for segment in &parsed.segments {
                    let segment =
                        segment
                            .to_str()
                            .ok_or_else(|| AliasPathError::InvalidAliasPath {
                                text: parsed.text.clone(),
                                reason: AliasPathInvalidReason::ForbiddenCharacter,
                            })?;
                    if !relative_path.is_empty() {
                        relative_path.push('/');
                    }
                    relative_path.push_str(segment);
                }
            }
            FavoriteTarget::UnresolvedLegacy { reason, .. } => return Err(repair(reason.clone())),
            FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. } => {
                return Err(repair(
                    "Dynamic favorite resolution is not available yet".into(),
                ));
            }
        }
        if is_dynamic {
            crate::dynamic_resolution::validate_final_pick(&target).map_err(dynamic_error)?;
        }
        if !is_dynamic || !matches!(target, FavoriteTarget::Local { .. }) {
            crate::favorites::validate_target(&target).map_err(|_| {
                AliasPathError::InvalidAliasPath {
                    text: parsed.text.clone(),
                    reason: AliasPathInvalidReason::ForbiddenCharacter,
                }
            })?;
        }
        Ok(ResolvedAliasPath {
            dynamic_resolution: None,
            existing_tabs: Vec::new(),
            text: parsed.text.clone(),
            alias: record.alias.clone().unwrap_or_default(),
            favorite_id: record.id.clone(),
            label: record.name.clone(),
            rest: parsed.rest.clone(),
            display: crate::favorite_target_display(&target),
            target,
            connection_label: label,
            directory_intent: parsed.directory_intent,
            bare: parsed.bare,
            store_revision: self.revision.clone(),
        })
    }

    fn prefix_ordinals(&self, prefix: &str) -> Vec<usize> {
        let mut ordinals: Vec<_> = self
            .keys
            .range(prefix.to_owned()..)
            .take_while(|(key, _)| key.starts_with(prefix))
            .map(|(_, ordinal)| *ordinal)
            .collect();
        ordinals.sort_unstable();
        ordinals
    }

    fn unknown(&self, parsed: &ParsedAliasPath) -> AliasPathError {
        let key = alias_key(&parsed.alias);
        let prefixes = self
            .prefix_ordinals(&key)
            .into_iter()
            .map(|ordinal| &self.records[ordinal]);
        let labels = self
            .labels
            .get(&key)
            .into_iter()
            .flatten()
            .map(|ordinal| &self.records[*ordinal]);
        let mut seen = std::collections::HashSet::new();
        let suggestions = prefixes
            .chain(labels)
            .filter(|record| seen.insert(&record.id))
            .take(5)
            .map(|record| quickthorn_api::AliasSuggestion {
                favorite_id: record.id.clone(),
                alias: record.alias.clone(),
                label: record.name.clone(),
            })
            .collect();
        AliasPathError::UnknownAlias {
            text: parsed.text.clone(),
            entered_name: parsed.alias.clone(),
            suggestions,
            literal_hint: format!("./@{}", parsed.alias),
        }
    }
}
