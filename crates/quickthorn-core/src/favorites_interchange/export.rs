//! Portable favorites export and explicit atomic publication.
use super::SafeImportText;
use crate::{ConnectionKind, ConnectionStore, FavoriteSnapshot, FavoriteStore, SavedConnection};
use quickthorn_api::{
    FavoritePathSegment, FavoritePlace, FavoritePlaceTarget, FavoriteTarget, FavoriteViewPreset,
    FavoritesExportArgs, FavoritesExportDropped, FavoritesExportFormat, FavoritesExported,
    FavoritesImportBound, FavoritesImportOptionField, FavoritesInterchangeError as Error,
    FavoritesInterchangeOperation,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Read one bounded snapshot of each store and export only non-secret data.
/// Run this disk operation outside the workspace mutex.
pub fn export_favorites(
    store: &FavoriteStore,
    connections: &ConnectionStore,
    args: &FavoritesExportArgs,
) -> Result<FavoritesExported, Error> {
    export_with_connections(store, Some(connections), args)
}

pub(crate) fn export_with_connections(
    store: &FavoriteStore,
    connections: Option<&ConnectionStore>,
    args: &FavoritesExportArgs,
) -> Result<FavoritesExported, Error> {
    if args.path.is_empty()
        || args.path.len() > 32768
        || credentials(&args.path)
        || !Path::new(&args.path).is_absolute()
    {
        return Err(Error::InvalidOptions {
            field: FavoritesImportOptionField::Destination,
        });
    }
    let destination = normalize(Path::new(&args.path))?;
    let protected: Vec<_> = std::iter::once(store.path())
        .chain(connections.map(ConnectionStore::path))
        .collect();
    check_destination(&destination, &protected)?;
    if !args.overwrite && fs::symlink_metadata(&destination).is_ok() {
        return Err(Error::DestinationExists);
    }
    let snapshot = store.load_import_snapshot()?;
    let connections = connections
        .map(ConnectionStore::load_import_snapshot)
        .transpose()?
        .map(|(rows, _)| rows)
        .unwrap_or_default();
    let index = connections.iter().map(|c| (c.id.as_str(), c)).collect();
    let (bytes, result) = encode(&snapshot, &index, args.format)?;
    write_destination(&destination, &protected, &bytes, args.overwrite)?;
    Ok(result)
}

// Separate DTOs have no serialization field for an ID, revision or secret.
#[derive(Serialize)]
struct Document {
    format: &'static str,
    version: u32,
    group: Vec<Group>,
    favorite: Vec<Favorite>,
}
#[derive(Serialize)]
struct Group {
    name: String,
}
#[derive(Serialize)]
struct Favorite {
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alias: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quick_key: Option<u8>,
    #[serde(flatten)]
    place: Place,
}
#[derive(Serialize)]
#[serde(untagged)]
enum Place {
    Folder {
        target: Target,
    },
    Pair {
        kind: &'static str,
        left: Target,
        right: Target,
    },
}
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Target {
    Local {
        platform: &'static str,
        segments: Vec<FavoritePathSegment>,
        #[serde(skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
    Remote {
        path: String,
        connection: Descriptor,
        #[serde(skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
    Template {
        template: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
    RemoteTemplate {
        template: String,
        connection: Descriptor,
        #[serde(skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
    Unresolved {
        path: String,
        reason: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        view: Option<FavoriteViewPreset>,
    },
}
#[derive(Serialize)]
struct Descriptor {
    kind: &'static str,
    host: String,
    port: u16,
    user: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    share: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    nickname: Option<String>,
}
type Connections<'a> = HashMap<&'a str, &'a SavedConnection>;

fn encode(
    snapshot: &FavoriteSnapshot,
    connections: &Connections<'_>,
    format: FavoritesExportFormat,
) -> Result<(Vec<u8>, FavoritesExported), Error> {
    let groups: HashMap<_, _> = snapshot
        .groups()
        .iter()
        .map(|g| (g.id.as_str(), g.name.as_str()))
        .collect();
    let mut dropped = FavoritesExportDropped::default();
    let mut written = 0;
    let bytes = match format {
        FavoritesExportFormat::Quickthorn => {
            let identities: HashSet<_> = snapshot
                .entries()
                .iter()
                .map(|record| record.id.as_str())
                .chain(snapshot.groups().iter().map(|group| group.id.as_str()))
                .chain(connections.keys().copied())
                .collect();
            let revision = snapshot.revision();
            let credential_rows: Vec<_> = snapshot
                .entries()
                .iter()
                .map(|record| {
                    credentials(&record.name)
                        || record.alias.as_deref().is_some_and(credentials)
                        || record
                            .group_id
                            .as_deref()
                            .and_then(|id| groups.get(id))
                            .is_some_and(|name| credentials(name))
                        || record
                            .place
                            .targets()
                            .any(|place| target_credentials(place, connections))
                })
                .collect();
            // A secret in a rejected target may be repeated verbatim in its
            // group name. Remove that context as well as the row's own text.
            let tainted_groups: HashSet<_> = snapshot
                .entries()
                .iter()
                .zip(&credential_rows)
                .filter(|(_, credential_row)| **credential_row)
                .filter_map(|(record, _)| record.group_id.as_deref())
                .collect();
            dropped.groups = tainted_groups.len() as u64;
            let mut document = Document {
                format: "quickthorn-favorites",
                version: 1,
                group: snapshot
                    .groups()
                    .iter()
                    .filter(|g| !tainted_groups.contains(g.id.as_str()))
                    .map(|g| Group {
                        name: safe(&g.name),
                    })
                    .collect(),
                favorite: Vec::new(),
            };
            for (record, credential_row) in snapshot.entries().iter().zip(credential_rows) {
                let place = if credential_row {
                    Place::Folder {
                        target: unresolved("[credentials removed]", "Favorite needs repair"),
                    }
                } else {
                    match &record.place {
                        FavoritePlace::Folder(target) => Place::Folder {
                            target: portable_target(target, connections, &identities, &revision),
                        },
                        FavoritePlace::Pair { left, right } => Place::Pair {
                            kind: "pair",
                            left: portable_target(left, connections, &identities, &revision),
                            right: portable_target(right, connections, &identities, &revision),
                        },
                    }
                };
                document.favorite.push(Favorite {
                    label: if credential_row {
                        "Favorite needs repair".into()
                    } else {
                        record.name.clone()
                    },
                    group: if credential_row {
                        None
                    } else {
                        record
                            .group_id
                            .as_deref()
                            .filter(|id| !tainted_groups.contains(id))
                            .and_then(|id| groups.get(id))
                            .map(|name| safe(name))
                    },
                    alias: if credential_row {
                        None
                    } else {
                        record.alias.clone()
                    },
                    quick_key: record.quick_key,
                    place,
                });
            }
            written = document.favorite.len() as u64;
            toml::to_string_pretty(&document)
                .map_err(|_| io_error())?
                .into_bytes()
        }
        FavoritesExportFormat::Gtk => {
            dropped.groups = snapshot.groups().len() as u64;
            let mut output = String::new();
            for record in snapshot.entries() {
                dropped.aliases += u64::from(record.alias.is_some());
                dropped.quick_keys += u64::from(record.quick_key.is_some());
                for place in record.place.targets() {
                    dropped.dynamic_targets += u64::from(matches!(
                        place.target,
                        FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. }
                    ));
                    dropped.unresolved += u64::from(matches!(
                        place.target,
                        FavoriteTarget::UnresolvedLegacy { .. }
                    ));
                }
                let FavoritePlace::Folder(place) = &record.place else {
                    dropped.pairs += 1;
                    continue;
                };
                if matches!(
                    place.target,
                    FavoriteTarget::Template { .. }
                        | FavoriteTarget::RemoteTemplate { .. }
                        | FavoriteTarget::UnresolvedLegacy { .. }
                ) {
                    continue;
                }
                if target_credentials(place, connections) {
                    dropped.unresolved += 1;
                    continue;
                }
                let Some(uri) = gtk_uri(&place.target, connections) else {
                    dropped.unresolved += 1;
                    continue;
                };
                output.push_str(&uri);
                output.push(' ');
                output.push_str(
                    &safe(&record.name)
                        .chars()
                        .filter(|c| !c.is_control())
                        .collect::<String>(),
                );
                output.push('\n');
                written += 1;
            }
            output.into_bytes()
        }
    };
    let limit = match format {
        FavoritesExportFormat::Quickthorn => super::MAX_QUICKTHORN_SOURCE_BYTES,
        FavoritesExportFormat::Gtk => super::MAX_FOREIGN_SOURCE_BYTES,
    };
    if bytes.len() as u64 > limit {
        return Err(Error::LimitExceeded {
            bound: FavoritesImportBound::ExportBytes,
            limit,
        });
    }
    super::check_line_bounds(&bytes)?;
    Ok((
        bytes,
        FavoritesExported {
            format,
            written,
            dropped,
        },
    ))
}
fn credentials(text: &str) -> bool {
    SafeImportText::new(text).had_credentials()
}
fn safe(text: &str) -> String {
    SafeImportText::new(text).into_string()
}
fn target_credentials(place: &FavoritePlaceTarget, connections: &Connections<'_>) -> bool {
    let target = match &place.target {
        FavoriteTarget::Local { segments } => segments
            .iter()
            .any(|s| matches!(s, FavoritePathSegment::Text { value } if credentials(value))),
        FavoriteTarget::SavedConnection {
            connection_id,
            relative_path,
        } => {
            credentials(relative_path)
                || connections
                    .get(connection_id.as_str())
                    .is_some_and(|c| connection_credentials(c))
        }
        FavoriteTarget::RemoteTemplate {
            connection_id,
            template,
        } => {
            credentials(template)
                || connections
                    .get(connection_id.as_str())
                    .is_some_and(|c| connection_credentials(c))
        }
        FavoriteTarget::Template { template } => credentials(template),
        FavoriteTarget::UnresolvedLegacy { path, reason } => {
            credentials(path) || credentials(reason)
        }
    };
    target
        || place
            .view
            .as_ref()
            .and_then(|v| v.filter.as_deref())
            .is_some_and(credentials)
}
fn connection_credentials(c: &SavedConnection) -> bool {
    [&c.host, &c.username, &c.nickname]
        .into_iter()
        .chain(c.share.iter())
        .chain(c.remote_root.iter())
        .any(|s| credentials(s))
        || credentials(&format!("//{}@{}", c.username, c.host))
}
fn descriptor(c: &SavedConnection) -> Descriptor {
    Descriptor {
        kind: c.kind.as_str(),
        host: c.host.clone(),
        port: c.effective_port(),
        user: c.username.clone(),
        share: c.share.clone(),
        nickname: Some(c.nickname.clone()),
    }
}
fn unresolved(path: &str, reason: &str) -> Target {
    Target::Unresolved {
        path: path.into(),
        reason: reason.into(),
        view: None,
    }
}
fn portable_target(
    place: &FavoritePlaceTarget,
    connections: &Connections<'_>,
    identities: &HashSet<&str>,
    revision: &str,
) -> Target {
    let view = place.view.clone();
    match &place.target {
        FavoriteTarget::Local { segments } => Target::Local {
            platform: if cfg!(windows) { "windows" } else { "unix" },
            segments: segments.clone(),
            view,
        },
        FavoriteTarget::SavedConnection {
            connection_id,
            relative_path,
        } => connections.get(connection_id.as_str()).map_or_else(
            || unresolved("[unavailable]", "Saved connection unavailable"),
            |c| Target::Remote {
                path: relative_path.clone(),
                connection: descriptor(c),
                view,
            },
        ),
        FavoriteTarget::Template { template } => Target::Template {
            template: template.clone(),
            view,
        },
        FavoriteTarget::RemoteTemplate {
            connection_id,
            template,
        } => connections.get(connection_id.as_str()).map_or_else(
            || unresolved("[unavailable]", "Saved connection unavailable"),
            |c| Target::RemoteTemplate {
                template: template.clone(),
                connection: descriptor(c),
                view,
            },
        ),
        FavoriteTarget::UnresolvedLegacy { path, reason } => Target::Unresolved {
            path: repair_text(path, "[unavailable]", identities, revision),
            reason: repair_text(reason, "Favorite needs repair", identities, revision),
            view,
        },
    }
}
fn repair_text(text: &str, fallback: &str, identities: &HashSet<&str>, revision: &str) -> String {
    // IDs have a validated ASCII token grammar. One captured hash set keeps
    // scanning legacy diagnostics linear in their text, rather than ID count.
    let machine_identity = text
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .any(|token| identities.contains(token));
    if credentials(text) || machine_identity || text.contains(revision) {
        fallback.into()
    } else {
        text.into()
    }
}
fn percent_encode(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut output = String::new();
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(byte as char);
        } else {
            output.push('%');
            output.push(HEX[(byte >> 4) as usize] as char);
            output.push(HEX[(byte & 15) as usize] as char);
        }
    }
    output
}
fn gtk_uri(target: &FavoriteTarget, connections: &Connections<'_>) -> Option<String> {
    match target {
        FavoriteTarget::Local { .. } => {
            let path = crate::favorite_local_path(target).ok()?;
            let mut parts = Vec::new();
            for (i, name) in path.segments().iter().enumerate() {
                #[cfg(unix)]
                let bytes = {
                    use std::os::unix::ffi::OsStrExt;
                    name.as_os_str().as_bytes()
                };
                #[cfg(windows)]
                let bytes = name.as_os_str().to_str()?.as_bytes();
                if cfg!(windows) && i == 0 {
                    if bytes.len() != 1 || !bytes[0].is_ascii_alphabetic() {
                        return None;
                    }
                    parts.push(format!("{}:", bytes[0] as char));
                } else {
                    parts.push(percent_encode(bytes));
                }
            }
            let mut uri = format!("file:///{}", parts.join("/"));
            if cfg!(windows) && parts.len() == 1 {
                uri.push('/');
            }
            Some(uri)
        }
        FavoriteTarget::SavedConnection {
            connection_id,
            relative_path,
        } => {
            let c = connections.get(connection_id.as_str())?;
            let host = if c.host.parse::<std::net::Ipv6Addr>().is_ok() {
                format!("[{}]", c.host)
            } else {
                c.host.clone()
            };
            let (authority, root) = match c.kind {
                ConnectionKind::Sftp => {
                    let root = c.remote_root.as_deref().unwrap_or("/");
                    if !root.starts_with('/') || root.split('/').any(|p| matches!(p, "." | "..")) {
                        return None;
                    }
                    let user = if c.username.is_empty() {
                        String::new()
                    } else {
                        format!("{}@", percent_encode(c.username.as_bytes()))
                    };
                    (
                        format!("sftp://{user}{host}:{}", c.effective_port()),
                        root.trim_matches('/'),
                    )
                }
                ConnectionKind::Smb => (format!("smb://{host}"), c.share.as_deref()?),
                ConnectionKind::Transfer(_) => return None,
            };
            let path = [root, relative_path.as_str()]
                .into_iter()
                .filter(|p| !p.is_empty())
                .flat_map(|p| p.split('/'))
                .map(|p| percent_encode(p.as_bytes()))
                .collect::<Vec<_>>()
                .join("/");
            Some(format!("{authority}/{path}"))
        }
        _ => None,
    }
}

fn io_error() -> Error {
    Error::Io {
        operation: FavoritesInterchangeOperation::WriteExport,
    }
}
fn normalize(path: &Path) -> Result<PathBuf, Error> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(|_| io_error())?.join(path)
    };
    let mut output = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                output.pop();
            }
            _ => output.push(component.as_os_str()),
        }
    }
    Ok(output)
}
/// Resolve only store/destination ancestors, never a favorite's target.
fn identity(path: &Path) -> Result<PathBuf, Error> {
    let mut ancestor = normalize(path)?;
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(&ancestor) {
            Ok(mut canonical) => {
                for part in missing.into_iter().rev() {
                    canonical.push(part);
                }
                return Ok(canonical);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                missing.push(ancestor.file_name().ok_or_else(io_error)?.to_os_string());
                if !ancestor.pop() {
                    return Err(io_error());
                }
            }
            Err(_) => return Err(io_error()),
        }
    }
}
fn parent_identity(path: &Path) -> Result<PathBuf, Error> {
    let path = normalize(path)?;
    Ok(identity(path.parent().ok_or_else(io_error)?)?.join(path.file_name().ok_or_else(io_error)?))
}
fn paths_equal(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        quickthorn_platform::environment::names_equal(
            &left.to_string_lossy(),
            &right.to_string_lossy(),
        )
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}
fn control_name(name: &str, base: &str) -> bool {
    let (name, base) = if cfg!(windows) {
        (name.to_lowercase(), base.to_lowercase())
    } else {
        (name.into(), base.into())
    };
    let name = if cfg!(windows) {
        name.split(':')
            .next()
            .unwrap_or_default()
            .trim_end_matches(['.', ' '])
    } else {
        &name
    };
    if name == base {
        return true;
    }
    let Some(suffix) = name.strip_prefix(&base) else {
        return false;
    };
    if matches!(suffix, ".lock" | ".tmp") {
        return true;
    }
    if suffix
        .strip_prefix(".v")
        .and_then(|s| s.strip_suffix(".bak"))
        .is_some_and(digits)
    {
        return true;
    }
    suffix
        .strip_prefix('.')
        .and_then(|s| s.strip_suffix(".tmp"))
        .and_then(|s| s.split_once('-'))
        .is_some_and(|(pid, seq)| digits(pid) && digits(seq))
}
fn digits(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}
fn check_destination(destination: &Path, stores: &[&Path]) -> Result<(), Error> {
    let destinations = [parent_identity(destination)?, identity(destination)?];
    for store in stores {
        for store in [parent_identity(store)?, identity(store)?] {
            for destination in &destinations {
                if paths_equal(destination, &store)
                    || destination
                        .parent()
                        .zip(store.parent())
                        .is_some_and(|(left, right)| paths_equal(left, right))
                        && destination.file_name().zip(store.file_name()).is_some_and(
                            |(name, base)| {
                                control_name(&name.to_string_lossy(), &base.to_string_lossy())
                            },
                        )
                {
                    return Err(Error::ForbiddenDestination);
                }
            }
        }
    }
    Ok(())
}
fn write_destination(
    path: &Path,
    protected: &[&Path],
    bytes: &[u8],
    overwrite: bool,
) -> Result<(), Error> {
    let (temporary, mut file) = create_temporary(path)?;
    let result = (|| {
        file.write_all(bytes).map_err(|_| io_error())?;
        file.sync_all().map_err(|_| io_error())?;
        drop(file);
        check_destination(path, protected)?;
        publish(&temporary, path, overwrite)
    })();
    // Remove only this invocation's exclusively-created sibling.
    let _ = fs::remove_file(&temporary);
    result
}
fn create_temporary(path: &Path) -> Result<(PathBuf, File), Error> {
    for _ in 0..128 {
        let mut name = path.file_name().ok_or_else(io_error)?.to_os_string();
        name.push(format!(
            ".{}-{}.tmp",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        let temporary = path.with_file_name(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => return Ok((temporary, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(io_error()),
        }
    }
    Err(io_error())
}
fn publish(temporary: &Path, destination: &Path, overwrite: bool) -> Result<(), Error> {
    if overwrite {
        fs::rename(temporary, destination)
    } else {
        // Publication cannot replace a file that appeared after preflight.
        quickthorn_platform::rename_no_replace(temporary, destination)
    }
    .map_err(|e| {
        if !overwrite && e.kind() == std::io::ErrorKind::AlreadyExists {
            Error::DestinationExists
        } else {
            io_error()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    static TEMPORARIES: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn occupied_destination_at_publication_is_never_replaced() {
        let _guard = TEMPORARIES
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let dir = tempfile::tempdir().expect("directory");
        let destination = dir.path().join("export.toml");
        let (temporary, mut file) = create_temporary(&destination).expect("exclusive sibling");
        file.write_all(b"export").expect("stage");
        file.sync_all().expect("sync");
        drop(file);
        fs::write(&destination, b"arrived after preflight").expect("competing publication");
        assert_eq!(
            publish(&temporary, &destination, false),
            Err(Error::DestinationExists)
        );
        assert_eq!(
            fs::read(&destination).expect("winner"),
            b"arrived after preflight"
        );
        assert_eq!(fs::read(&temporary).expect("stage preserved"), b"export");
    }

    #[test]
    fn occupied_temporary_is_not_truncated_or_removed() {
        let _guard = TEMPORARIES
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let dir = tempfile::tempdir().expect("directory");
        let destination = dir.path().join("export.toml");
        // Only this test uses create_temporary for this destination, so another
        // test's sequence increment cannot make the occupied path ours.
        let sequence = SEQUENCE.load(Ordering::Relaxed);
        let occupied = destination
            .with_file_name(format!("export.toml.{}-{sequence}.tmp", std::process::id()));
        fs::write(&occupied, b"another writer").expect("unowned sibling");
        let (temporary, file) = create_temporary(&destination).expect("skip occupied sibling");
        drop(file);
        assert_ne!(temporary, occupied);
        assert_eq!(
            fs::read(&occupied).expect("unowned remains"),
            b"another writer"
        );
        fs::remove_file(temporary).expect("remove owned sibling");
        assert_eq!(
            fs::read(&occupied).expect("unowned remains"),
            b"another writer"
        );
    }
}
