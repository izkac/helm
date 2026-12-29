//! Portable Quickthorn favorites, parsed without destination I/O.
use std::{collections::HashSet, ffi::OsStr, sync::Arc};

use quickthorn_api::{
    ConnectionKind, FavoritePathSegment, FavoritePlace, FavoritePlaceTarget, FavoriteTarget,
    FavoriteViewPreset, FavoritesImportBound as Bound, FavoritesImportNoteKind,
    FavoritesImportSource, FavoritesImportStatus, FavoritesImportSyntaxProblem as Syntax,
    FavoritesImportUnsupportedReason as Reason, FavoritesInterchangeError,
    FAVORITES_IMPORT_MAX_CANDIDATES,
};
use serde::Deserialize;
use toml::Value;

use super::{
    check_line_bounds, credential_key, note, sanitize_label, ImportConnectionDescriptor,
    ImportTarget, ParsedFavoriteEntry, ParsedFavoritesSource, SafeImportText,
    MAX_QUICKTHORN_SOURCE_BYTES,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    #[serde(rename = "format")]
    _format: String,
    #[serde(rename = "version")]
    _version: u32,
    #[serde(default)]
    group: Vec<Group>,
    #[serde(default)]
    favorite: Vec<Favorite>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    name: String,
}

/// Separate from FavoriteRecord: portable documents never carry store IDs.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Favorite {
    label: String,
    group: Option<String>,
    alias: Option<String>,
    quick_key: Option<i64>,
    kind: Option<String>,
    target: Option<Value>,
    left: Option<Value>,
    right: Option<Value>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Target {
    Local {
        path: Option<String>,
        platform: Option<String>,
        segments: Option<Vec<FavoritePathSegment>>,
        view: Option<FavoriteViewPreset>,
    },
    Remote {
        path: String,
        connection: Descriptor,
        view: Option<FavoriteViewPreset>,
    },
    Template {
        template: String,
        view: Option<FavoriteViewPreset>,
    },
    RemoteTemplate {
        template: String,
        connection: Descriptor,
        view: Option<FavoriteViewPreset>,
    },
    Unresolved {
        path: String,
        // Required in the portable shape, but arbitrary prose is never returned.
        reason: String,
        view: Option<FavoriteViewPreset>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    kind: ConnectionKind,
    host: String,
    port: u16,
    user: String,
    share: Option<String>,
    nickname: Option<String>,
}

/// Parse the versioned portable document with safe, typed diagnostics only.
pub fn parse_quickthorn_favorites(
    bytes: &[u8],
) -> Result<ParsedFavoritesSource, FavoritesInterchangeError> {
    if bytes.len() as u64 > MAX_QUICKTHORN_SOURCE_BYTES {
        return Err(limit(
            Bound::SourceBytes,
            MAX_QUICKTHORN_SOURCE_BYTES as usize,
        ));
    }
    check_line_bounds(bytes)?;
    let text = std::str::from_utf8(bytes).map_err(|_| syntax(Syntax::InvalidUtf8))?;
    let value: Value = toml::from_str(text).map_err(|_| syntax(Syntax::InvalidDocument))?;
    let table = value
        .as_table()
        .ok_or_else(|| syntax(Syntax::InvalidDocument))?;
    if table
        .keys()
        .any(|key| !matches!(key.as_str(), "format" | "version" | "group" | "favorite"))
    {
        return Err(syntax(Syntax::UnknownTopLevelField));
    }
    let format = table
        .get("format")
        .ok_or_else(|| syntax(Syntax::MissingRequiredField))?;
    let version = table
        .get("version")
        .ok_or_else(|| syntax(Syntax::MissingRequiredField))?;
    let previous = "helm-favorites"; // previous name
    if !matches!(format.as_str(), Some(name) if name == "quickthorn-favorites" || name == previous)
    {
        return Err(syntax(Syntax::InvalidDocument));
    }
    match version.as_integer() {
        Some(1) => {}
        Some(_) => return Err(syntax(Syntax::UnsupportedVersion)),
        None => return Err(syntax(Syntax::InvalidDocument)),
    }
    for (field, bound, maximum) in [
        (
            "favorite",
            Bound::Candidates,
            FAVORITES_IMPORT_MAX_CANDIDATES,
        ),
        ("group", Bound::Groups, crate::MAX_FAVORITE_GROUPS),
    ] {
        if table
            .get(field)
            .and_then(Value::as_array)
            .is_some_and(|items| items.len() > maximum)
        {
            return Err(limit(bound, maximum));
        }
    }
    let document: Document = value
        .try_into()
        .map_err(|_| syntax(Syntax::InvalidDocument))?;
    let declarations = document
        .group
        .into_iter()
        .map(|group| {
            let (name, notes) = sanitize_label(&group.name, "Imported group", &[]);
            (name, notes)
        })
        .collect::<Vec<_>>();
    let mut parsed = ParsedFavoritesSource {
        source: FavoritesImportSource::Quickthorn,
        groups: Vec::new(),
        entries: Vec::with_capacity(document.favorite.len()),
        reports: Vec::new(),
    };
    for (position, favorite) in document.favorite.into_iter().enumerate() {
        parsed
            .entries
            .push(parse_favorite(favorite, position, &declarations)?);
    }
    let used = parsed
        .entries
        .iter()
        .filter_map(|entry| entry.menus.first())
        .map(|name| crate::alias_key(name))
        .collect::<HashSet<_>>();
    parsed.groups = declarations
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| used.contains(&crate::alias_key(name)))
        .collect();
    Ok(parsed)
}

fn parse_favorite(
    favorite: Favorite,
    position: usize,
    declarations: &[(String, Vec<quickthorn_api::FavoritesImportNote>)],
) -> Result<ParsedFavoriteEntry, FavoritesInterchangeError> {
    for target in [&favorite.target, &favorite.left, &favorite.right]
        .into_iter()
        .flatten()
    {
        let size = serde_json::to_vec(target)
            .map_err(|_| syntax(Syntax::InvalidDocument))?
            .len();
        if size > crate::MAX_FAVORITE_TARGET_BYTES {
            return Err(limit(Bound::TargetBytes, crate::MAX_FAVORITE_TARGET_BYTES));
        }
    }
    let credentials = [&favorite.target, &favorite.left, &favorite.right]
        .into_iter()
        .flatten()
        .any(has_credentials)
        || [&favorite.label]
            .into_iter()
            .chain(favorite.group.iter())
            .chain(favorite.alias.iter())
            .any(|text| SafeImportText::new(text).had_credentials());
    let (label, mut notes) = sanitize_label(&favorite.label, "Imported folder", &[]);
    let menus = favorite
        .group
        .as_deref()
        .map(|group| {
            let (name, group_notes) = sanitize_label(group, "Imported group", &[]);
            notes.extend(group_notes);
            if let Some((_, declaration_notes)) = declarations
                .iter()
                .find(|(declared, _)| crate::alias_key(declared) == crate::alias_key(&name))
            {
                for note in declaration_notes {
                    if !notes.contains(note) {
                        notes.push(note.clone());
                    }
                }
            }
            Arc::from([name])
        })
        .unwrap_or_else(|| Arc::from([]));
    let quick_key = favorite
        .quick_key
        .filter(|slot| (1..=9).contains(slot))
        .and_then(|slot| u8::try_from(slot).ok());
    if favorite.quick_key.is_some() && quick_key.is_none() {
        notes.push(note(FavoritesImportNoteKind::QuickKeyInvalid, None));
    }
    let mut entry = ParsedFavoriteEntry {
        id: format!("favorite{}", position + 1),
        label,
        menus,
        primary: None,
        secondary: None,
        alias: favorite.alias.as_deref().map(SafeImportText::new),
        quick_key,
        accelerators: Vec::new(),
        notes,
        status: None,
        reason: None,
    };
    if credentials {
        entry.label = "Imported folder".into();
        entry.menus = Arc::from([]);
        entry.alias = None;
        unsupported(&mut entry, Reason::Credentials);
        return Ok(entry);
    }
    let targets = match (
        favorite.kind.as_deref(),
        favorite.target,
        favorite.left,
        favorite.right,
    ) {
        (None, Some(target), None, None) => Some((target, None)),
        (Some("pair"), None, Some(left), Some(right)) => Some((left, Some(right))),
        _ => None,
    };
    let Some((first, second)) = targets else {
        unsupported(&mut entry, Reason::InvalidTarget);
        return Ok(entry);
    };
    let result = parse_target(first).and_then(|first| {
        second
            .map(parse_target)
            .transpose()
            .map(|second| (first, second))
    });
    match result {
        Ok((first, second)) => {
            let unresolved = is_unresolved(&first) || second.as_ref().is_some_and(is_unresolved);
            // The store only retains unresolved destinations as single-folder migration records.
            if unresolved && second.is_some() {
                unsupported(&mut entry, Reason::UnresolvedEntry);
            } else {
                entry.primary = Some(first);
                entry.secondary = second;
                if unresolved {
                    unsupported(&mut entry, Reason::UnresolvedEntry);
                }
            }
        }
        Err(TargetError::Unsupported(reason)) => unsupported(&mut entry, reason),
        Err(TargetError::Limit) => {
            return Err(limit(Bound::TargetBytes, crate::MAX_FAVORITE_TARGET_BYTES));
        }
    }
    Ok(entry)
}

enum TargetError {
    Unsupported(Reason),
    Limit,
}

impl From<Reason> for TargetError {
    fn from(reason: Reason) -> Self {
        Self::Unsupported(reason)
    }
}

fn parse_target(value: Value) -> Result<ImportTarget, TargetError> {
    let kind = value
        .get("kind")
        .and_then(Value::as_str)
        .ok_or(Reason::InvalidTarget)?;
    if !matches!(
        kind,
        "local" | "remote" | "template" | "remote_template" | "unresolved"
    ) {
        return Err(Reason::UnknownTargetKind.into());
    }
    let target: Target = value.try_into().map_err(|_| Reason::InvalidTarget)?;
    match target {
        Target::Local {
            path,
            platform,
            segments,
            view,
        } => {
            let target = match (path, platform, segments) {
                (Some(path), None, None) => {
                    if super::unc::is_unc_path(&path) {
                        return unc_path(&path, view);
                    }
                    local_path(&path)?
                }
                (None, Some(platform), Some(segments)) => {
                    if platform != native_platform() {
                        return Err(Reason::ForeignPlatform.into());
                    }
                    let target = FavoriteTarget::Local { segments };
                    let path =
                        crate::favorite_local_path(&target).map_err(|_| Reason::InvalidTarget)?;
                    // Windows local VPaths must carry exactly one drive segment first.
                    #[cfg(windows)]
                    if !path
                        .segments()
                        .first()
                        .and_then(|name| name.as_os_str().to_str())
                        .is_some_and(|drive| {
                            drive.len() == 1 && drive.as_bytes()[0].is_ascii_uppercase()
                        })
                    {
                        return Err(Reason::InvalidTarget.into());
                    }
                    for name in path.segments() {
                        crate::explicit_paths::validate_native_fragment(name.as_os_str(), false)
                            .map_err(|_| Reason::InvalidTarget)?;
                    }
                    target
                }
                _ => return Err(Reason::InvalidTarget.into()),
            };
            typed(target, view)
        }
        Target::Template { template, view } => typed(FavoriteTarget::Template { template }, view),
        Target::Remote {
            path,
            connection,
            view,
        } => remote(connection, path, None, view),
        Target::RemoteTemplate {
            template,
            connection,
            view,
        } => remote(connection, String::new(), Some(template), view),
        Target::Unresolved { path, reason, view } => {
            if path.is_empty() || reason.is_empty() {
                return Err(Reason::InvalidTarget.into());
            }
            typed(
                FavoriteTarget::UnresolvedLegacy {
                    path,
                    reason: "Imported entry needs repair".into(),
                },
                view,
            )
        }
    }
}

fn typed(
    target: FavoriteTarget,
    view: Option<FavoriteViewPreset>,
) -> Result<ImportTarget, TargetError> {
    if serde_json::to_vec(&target)
        .map_err(|_| Reason::InvalidTarget)?
        .len()
        > crate::MAX_FAVORITE_TARGET_BYTES
    {
        return Err(TargetError::Limit);
    }
    let place = FavoritePlaceTarget { target, view };
    crate::favorites::validate_place(&FavoritePlace::Folder(place.clone()))
        .map_err(|_| Reason::InvalidTarget)?;
    Ok(ImportTarget::Typed(place))
}

fn local_path(path: &str) -> Result<FavoriteTarget, Reason> {
    let windows_drive = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && path.as_bytes().get(1) == Some(&b':');
    if (!cfg!(windows) && windows_drive)
        || (cfg!(windows) && path.starts_with('/') && !path.starts_with("//"))
    {
        return Err(Reason::ForeignPlatform);
    }
    let native = OsStr::new(path);
    crate::explicit_paths::validate_native_fragment(native, true)
        .map_err(|_| Reason::InvalidTarget)?;
    let path = crate::explicit_paths::parse_explicit_native_path(native)
        .map_err(|_| Reason::InvalidTarget)?;
    Ok(crate::favorite_local_target(&path))
}

fn unc_path(path: &str, view: Option<FavoriteViewPreset>) -> Result<ImportTarget, TargetError> {
    if cfg!(windows) {
        return Err(Reason::UncRoutingUnavailable.into());
    }
    let mut parsed = super::unc::parse_unc_target(path)?;
    let ImportTarget::Remote {
        relative_path,
        view: parsed_view,
        ..
    } = &mut parsed
    else {
        return Err(Reason::InvalidTarget.into());
    };
    // Reuse the portable remote target/preset validator; this temporary ID never escapes.
    typed(
        FavoriteTarget::SavedConnection {
            connection_id: "portable-validation".into(),
            relative_path: relative_path.clone(),
        },
        view.clone(),
    )?;
    *parsed_view = view;
    Ok(parsed)
}

fn native_platform() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else {
        "unix"
    }
}

fn remote(
    connection: Descriptor,
    path: String,
    template: Option<String>,
    view: Option<FavoriteViewPreset>,
) -> Result<ImportTarget, TargetError> {
    if connection.host.trim().is_empty()
        || connection
            .host
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
        || connection.host.contains(['/', '\\', '@'])
        || connection.port == 0
        || connection.user.chars().any(char::is_control)
        || connection.share.as_ref().is_some_and(|share| {
            share.is_empty() || share.contains(['/', '\\']) || share.chars().any(char::is_control)
        })
        || (connection.kind == ConnectionKind::Smb && connection.share.is_none())
        || (connection.kind == ConnectionKind::Sftp && connection.share.is_some())
        || connection
            .nickname
            .as_ref()
            .is_some_and(|name| name.chars().any(char::is_control))
    {
        return Err(Reason::InvalidTarget.into());
    }
    let target = match &template {
        Some(template) => FavoriteTarget::RemoteTemplate {
            connection_id: "portable-validation".into(),
            template: super::templates::remote_validation_template(template)?,
        },
        None => FavoriteTarget::SavedConnection {
            connection_id: "portable-validation".into(),
            relative_path: path.clone(),
        },
    };
    // The temporary validator ID never escapes; no saved connection is created.
    typed(target, view.clone())?;
    Ok(ImportTarget::Remote {
        descriptor: Box::new(ImportConnectionDescriptor {
            kind: connection.kind,
            host: connection.host,
            port: connection.port,
            user: connection.user,
            share: connection.share,
            nickname: connection.nickname,
        }),
        relative_path: path,
        template,
        view,
    })
}

/// Screen unknown opaque tables before discarding them; never retain their text.
fn has_credentials(value: &Value) -> bool {
    match value {
        Value::String(text) => SafeImportText::new(text).had_credentials(),
        Value::Array(items) => items.iter().any(has_credentials),
        Value::Table(table) => {
            // Descriptor fields are not a URI individually. Screen their
            // combined authority so split userinfo cannot bypass redaction.
            let authority_credentials = table
                .get("host")
                .and_then(Value::as_str)
                .zip(table.get("user").and_then(Value::as_str))
                .is_some_and(|(host, user)| {
                    SafeImportText::new(&format!("//{user}@{host}")).had_credentials()
                });
            authority_credentials
                || table.iter().any(|(key, value)| {
                    credential_key(key)
                        || SafeImportText::new(key).had_credentials()
                        || has_credentials(value)
                })
        }
        _ => false,
    }
}

fn is_unresolved(target: &ImportTarget) -> bool {
    matches!(
        target,
        ImportTarget::Typed(FavoritePlaceTarget {
            target: FavoriteTarget::UnresolvedLegacy { .. },
            ..
        })
    )
}

fn unsupported(entry: &mut ParsedFavoriteEntry, reason: Reason) {
    entry.status = Some(FavoritesImportStatus::Unsupported);
    entry.reason = Some(reason);
    if reason == Reason::Credentials {
        entry.label = "Imported folder".into();
        entry.menus = Arc::from([]);
        entry.alias = None;
        entry.primary = None;
        entry.secondary = None;
        for note in &mut entry.notes {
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

fn syntax(problem: Syntax) -> FavoritesInterchangeError {
    FavoritesInterchangeError::Syntax {
        source: FavoritesImportSource::Quickthorn,
        problem,
    }
}

fn limit(bound: Bound, maximum: usize) -> FavoritesInterchangeError {
    FavoritesInterchangeError::LimitExceeded {
        bound,
        limit: maximum as u64,
    }
}
