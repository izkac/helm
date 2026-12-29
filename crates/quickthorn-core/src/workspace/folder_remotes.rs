//! Cached durable remote identity. Parsing and picks never connect or probe.
use super::Workspace;
use crate::error::Result;
use crate::favorites::{invalid, validate_target};
use crate::{ConnectionKind, CoreError, SavedConnection};
use quickthorn_api::{FavoriteTarget, RemoteRouteIdentity};
use quickthorn_vfs::{VPath, VfsName};

pub(super) fn saved_identity(
    saved: &SavedConnection,
    relative_path: String,
) -> RemoteRouteIdentity {
    match saved.kind {
        ConnectionKind::Transfer(transport) => RemoteRouteIdentity::Transfer {
            transport,
            host: saved.host.clone(),
            port: saved.port,
            username: saved.username.clone(),
            root: saved.remote_root.clone().unwrap_or_else(|| "/".into()),
            relative_path,
        },
        ConnectionKind::Sftp => RemoteRouteIdentity::Sftp {
            host: saved.host.clone(),
            port: saved.port,
            username: saved.username.clone(),
            root: saved.remote_root.clone().unwrap_or_else(|| "/".into()),
            relative_path,
        },
        ConnectionKind::Smb => RemoteRouteIdentity::Smb {
            host: saved.host.clone(),
            share: saved.share.clone().unwrap_or_default(),
            relative_path,
        },
    }
}

impl Workspace {
    pub fn folder_favorite_draft(
        &self,
        source: quickthorn_api::CapturedFolderPane,
    ) -> Result<quickthorn_api::FolderFavoriteDraft> {
        let index = self.captured_folder_index(&source)?;
        let tab = self
            .column(source.pane)
            .tab(index)
            .ok_or(CoreError::FolderTargetStale)?;
        let path = tab.file()?.path();
        let draft = self.path_favorite_draft(path)?;
        Ok(quickthorn_api::FolderFavoriteDraft {
            source,
            name: draft.name,
            saved_id: draft.saved_id,
            target: draft.target,
            connection: draft.connection,
        })
    }

    pub(super) fn path_favorite_draft(
        &self,
        path: &VPath,
    ) -> Result<quickthorn_api::DroppedFavoriteDraft> {
        let name = super::hotlist::default_label(path);
        let target = self.saved_folder_target_at(path).or_else(|| {
            (self
                .mounts
                .provider_kind_at(path)
                .is_ok_and(|kind| kind == quickthorn_vfs::ProviderKind::Local)
                && self.remote_identity_at(path).is_none())
            .then(|| crate::favorites::favorite_local_target(path))
        });
        if let Some(target) = target {
            return Ok(quickthorn_api::DroppedFavoriteDraft {
                token: 0,
                name,
                saved_id: self
                    .hotlist
                    .entries()
                    .iter()
                    .find(|entry| entry.folder_target() == Some(&target))
                    .map(|entry| entry.id.clone()),
                target: Some(target),
                connection: None,
            });
        }
        let identity = self
            .remote_identity_at(path)
            .ok_or_else(|| invalid("target", "This route has no durable folder identity"))?;
        if path
            .segments()
            .iter()
            .any(|name| name.as_os_str().to_str().is_none())
        {
            return Err(invalid(
                "target",
                "This remote folder name cannot be stored without losing its identity",
            )
            .into());
        }
        let connection = match identity {
            RemoteRouteIdentity::Transfer {
                transport,
                host,
                port,
                username,
                root,
                relative_path,
            } => quickthorn_api::FolderRemoteDraft {
                transport: transport.fields(Some(&root)),
                kind: transport.kind(),
                host,
                port: Some(port),
                username: Some(username),
                remote_root: Some(root),
                relative_path,
                share: None,
            },
            RemoteRouteIdentity::Sftp {
                host,
                port,
                username,
                root,
                relative_path,
            } => quickthorn_api::FolderRemoteDraft {
                transport: Default::default(),
                kind: quickthorn_api::ConnectionKind::Sftp,
                host,
                port: Some(port),
                username: Some(username),
                remote_root: Some(root),
                relative_path,
                share: None,
            },
            RemoteRouteIdentity::Smb {
                host,
                share,
                relative_path,
            } => quickthorn_api::FolderRemoteDraft {
                transport: Default::default(),
                kind: quickthorn_api::ConnectionKind::Smb,
                host,
                port: None,
                username: None,
                remote_root: None,
                share: Some(share),
                relative_path,
            },
        };
        Ok(quickthorn_api::DroppedFavoriteDraft {
            token: 0,
            name,
            saved_id: None,
            target: None,
            connection: Some(connection),
        })
    }

    pub(super) fn folder_target_display(&self, target: &FavoriteTarget) -> String {
        if let FavoriteTarget::SavedConnection {
            connection_id,
            relative_path,
        } = target
        {
            if let Ok(saved) = self.cached_saved_folder_connection(connection_id) {
                let host = if saved.host.contains(':') && !saved.host.starts_with('[') {
                    format!("[{}]", saved.host)
                } else {
                    saved.host.clone()
                };
                return match saved.kind {
                    ConnectionKind::Sftp | ConnectionKind::Transfer(_) => format!(
                        "{}://{}@{}:{}/{}{}{}",
                        match saved.kind {
                            ConnectionKind::Transfer(p) => p.scheme(),
                            _ => "sftp",
                        },
                        encode_uri_component(&saved.username, false),
                        host,
                        saved.port,
                        encode_uri_component(
                            saved
                                .remote_root
                                .as_deref()
                                .unwrap_or("/")
                                .trim_matches('/'),
                            true
                        ),
                        if saved
                            .remote_root
                            .as_deref()
                            .unwrap_or("/")
                            .trim_matches('/')
                            .is_empty()
                            || relative_path.is_empty()
                        {
                            ""
                        } else {
                            "/"
                        },
                        encode_uri_component(relative_path, true)
                    ),
                    ConnectionKind::Smb => format!(
                        "smb://{}/{}{}{}",
                        host,
                        encode_uri_component(saved.share.as_deref().unwrap_or_default(), false),
                        if relative_path.is_empty() { "" } else { "/" },
                        encode_uri_component(relative_path, true)
                    ),
                };
            }
        }
        crate::favorites::favorite_target_display(target)
    }

    /// Transfer observations use cached identity only, never provider or store I/O.
    pub(super) fn cached_transfer_destination(
        &self,
        target: &FavoriteTarget,
    ) -> quickthorn_api::FolderTransferDestination {
        use quickthorn_api::FolderDestinationAvailability as Availability;
        let display = self.folder_target_display(target);
        let unavailable = |availability| quickthorn_api::FolderTransferDestination {
            target: target.clone(),
            display: display.clone(),
            editable_text: None,
            availability,
        };
        let path = match target {
            FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. } => {
                return unavailable(Availability::Unsupported {
                    reason: "Resolve this dynamic favorite before choosing a destination".into(),
                });
            }
            FavoriteTarget::UnresolvedLegacy { reason, .. } => {
                return unavailable(Availability::NeedsRepair {
                    reason: reason.clone(),
                });
            }
            FavoriteTarget::SavedConnection {
                connection_id,
                relative_path,
            } => {
                let saved = match self.cached_saved_folder_connection(connection_id) {
                    Ok(saved) => saved,
                    Err(_) => return unavailable(Availability::NeedsRepair {
                        reason: "Choose a connection; this saved connection was forgotten or is unavailable".into(),
                    }),
                };
                match self.mounted_saved_folder(&saved, relative_path) {
                    Ok(Some(path)) => path,
                    Ok(None) => {
                        return unavailable(Availability::NotConnected {
                            connection_id: saved.id,
                            label: saved.nickname,
                        })
                    }
                    Err(error) => {
                        return unavailable(Availability::NeedsRepair {
                            reason: error.to_string(),
                        })
                    }
                }
            }
            FavoriteTarget::Local { .. } => {
                let path = match crate::favorites::favorite_local_path(target) {
                    Ok(path) => path,
                    Err(error) => {
                        return unavailable(Availability::NeedsRepair {
                            reason: error.to_string(),
                        })
                    }
                };
                if let Some(remote) = self.saved_folder_target_at(&path) {
                    return self.cached_transfer_destination(&remote);
                }
                if self
                    .mounts
                    .provider_kind_at(&path)
                    .is_ok_and(|kind| kind != quickthorn_vfs::ProviderKind::Local)
                {
                    return unavailable(Availability::Unsupported {
                        reason: "This route has no supported durable transfer target".into(),
                    });
                }
                path
            }
        };
        if self.mounts.provider_kind_at(&path).is_ok_and(|kind| {
            !matches!(
                kind,
                quickthorn_vfs::ProviderKind::Local
                    | quickthorn_vfs::ProviderKind::Sftp
                    | quickthorn_vfs::ProviderKind::Ftp
                    | quickthorn_vfs::ProviderKind::WebDav
            )
        }) {
            return unavailable(Availability::Unsupported {
                reason: "This route has no supported durable transfer target".into(),
            });
        }
        if let FavoriteTarget::SavedConnection { relative_path, .. } = target {
            let relative_count = relative_path
                .split('/')
                .filter(|part| !part.is_empty())
                .count();
            let root_len = path.segments().len() - relative_count;
            let root = VPath::from_segments(path.segments()[..root_len].to_vec());
            let owns_folder = match (self.mounts.resolve(&root), self.mounts.resolve(&path)) {
                (Ok((expected, mut relative)), Ok((actual, actual_relative))) => {
                    for name in &path.segments()[root_len..] {
                        relative.push(name.clone());
                    }
                    std::sync::Arc::ptr_eq(&expected, &actual) && relative == actual_relative
                }
                _ => false,
            };
            if !owns_folder {
                return unavailable(Availability::NeedsRepair {
                    reason: "Another mounted route shadows this saved connection's folder".into(),
                });
            }
        }
        let parts: Option<Vec<_>> = path
            .segments()
            .iter()
            .map(|part| part.as_os_str().to_str())
            .collect();
        let Some(parts) = parts else {
            return unavailable(Availability::NotRepresentable);
        };
        let mut text = if cfg!(windows)
            && matches!(target, FavoriteTarget::Local { .. })
            && parts
                .first()
                .is_some_and(|part| part.len() == 1 && part.as_bytes()[0].is_ascii_alphabetic())
        {
            format!(
                "{}:{}{}",
                parts[0],
                std::path::MAIN_SEPARATOR,
                parts[1..].join(std::path::MAIN_SEPARATOR_STR)
            )
        } else {
            format!("/{}", parts.join("/"))
        };
        if !text.ends_with(['/', std::path::MAIN_SEPARATOR]) {
            text.push(std::path::MAIN_SEPARATOR);
        }
        if !super::transfer::parse_destination(&text)
            .is_ok_and(|(parsed, trailing)| parsed == path && trailing)
        {
            return unavailable(Availability::NotRepresentable);
        }
        quickthorn_api::FolderTransferDestination {
            target: target.clone(),
            display,
            editable_text: Some(text),
            availability: Availability::Available,
        }
    }

    pub(super) fn cached_folder_availability(
        &self,
        target: &FavoriteTarget,
    ) -> quickthorn_api::FolderAvailability {
        match target {
            FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. } => {
                quickthorn_api::FolderAvailability::Ready
            }
            FavoriteTarget::Local { .. } => quickthorn_api::FolderAvailability::Ready,
            FavoriteTarget::UnresolvedLegacy { reason, .. } => {
                quickthorn_api::FolderAvailability::Repair {
                    reason: reason.clone(),
                }
            }
            FavoriteTarget::SavedConnection {
                connection_id,
                relative_path,
            } => match self.cached_saved_folder_connection(connection_id) {
                Err(_) => quickthorn_api::FolderAvailability::Repair {
                    reason:
                        "Choose a connection; this saved connection was forgotten or is unavailable"
                            .into(),
                },
                Ok(saved) => match self.mounted_saved_folder(&saved, relative_path) {
                    Ok(Some(_)) => quickthorn_api::FolderAvailability::Ready,
                    Ok(None) => quickthorn_api::FolderAvailability::ConnectionRequired,
                    Err(error) => quickthorn_api::FolderAvailability::Repair {
                        reason: error.to_string(),
                    },
                },
            },
        }
    }

    pub(super) fn cached_saved_folder_connection(&self, id: &str) -> Result<SavedConnection> {
        self.folder_work
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|saved| saved.id == id)
            .cloned()
            .ok_or_else(|| CoreError::ConnectionsIdNotFound(id.into()))
    }

    pub(super) fn saved_folder_target_at(&self, path: &VPath) -> Option<FavoriteTarget> {
        if path
            .segments()
            .iter()
            .any(|name| name.as_os_str().to_str().is_none())
        {
            return None;
        }
        let identity = self.remote_identity_at(path)?;
        let relative_path = match &identity {
            RemoteRouteIdentity::Sftp { relative_path, .. }
            | RemoteRouteIdentity::Transfer { relative_path, .. }
            | RemoteRouteIdentity::Smb { relative_path, .. } => relative_path.clone(),
        };
        let connections = self
            .folder_work
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut matches = connections
            .iter()
            .filter(|saved| saved_identity(saved, relative_path.clone()) == identity);
        let saved = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some(FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path,
        })
    }

    /// Resolve against registered runtime locations, using endpoint identity;
    /// persisted mount spellings and display labels never participate.
    pub(super) fn mounted_saved_folder(
        &self,
        saved: &SavedConnection,
        relative: &str,
    ) -> Result<Option<VPath>> {
        let identity = saved_identity(saved, String::new());
        let mut roots = Vec::new();
        match &identity {
            RemoteRouteIdentity::Sftp { .. } | RemoteRouteIdentity::Transfer { .. } => {
                for (id, live) in &self.remote_route_identities {
                    let mut live = live.clone();
                    if let RemoteRouteIdentity::Sftp { relative_path, .. }
                    | RemoteRouteIdentity::Transfer { relative_path, .. } = &mut live
                    {
                        relative_path.clear();
                    }
                    if live == identity {
                        if let Some(location) = self.remote_locations.get(id) {
                            let root = VPath::from_os_path(&location.root)?;
                            if self.mounts.provider_kind_at(&root).is_ok_and(|kind| {
                                matches!(
                                    kind,
                                    quickthorn_vfs::ProviderKind::Sftp
                                        | quickthorn_vfs::ProviderKind::Ftp
                                        | quickthorn_vfs::ProviderKind::WebDav
                                )
                            }) {
                                roots.push(root);
                            }
                        }
                    }
                }
            }
            RemoteRouteIdentity::Smb { host, share, .. } => {
                for (location, access) in self.cached_locations_with_access() {
                    // OS mount refreshes need not register a separate VFS root:
                    // the system Local provider can route a newly mounted share.
                    // Unknown access is inconclusive; only confirmed unavailability
                    // disproves the retained cached mount identity.
                    if access == quickthorn_platform::drives::DriveAccess::Unavailable {
                        continue;
                    }
                    if location
                        .smb_identity
                        .as_ref()
                        .is_some_and(|smb| smb.matches_endpoint(host, share))
                    {
                        let root = VPath::from_os_path(&location.root)?;
                        if self
                            .mounts
                            .provider_kind_at(&root)
                            .is_ok_and(|kind| kind == quickthorn_vfs::ProviderKind::Local)
                        {
                            roots.push(root);
                        }
                    }
                }
            }
        }
        roots.sort_by_key(VPath::display);
        roots.dedup();
        if roots.len() > 1 {
            return Err(invalid(
                "connection",
                "Choose the exact mounted connection; multiple mounts match this endpoint",
            )
            .into());
        }
        Ok(roots.pop().map(|mut root| {
            for part in relative.split('/').filter(|part| !part.is_empty()) {
                root.push(VfsName::from(part));
            }
            root
        }))
    }

    pub(super) fn parse_saved_remote_folder(&self, text: &str) -> Result<FavoriteTarget> {
        let address = if let Some(unc) = text.strip_prefix("\\\\") {
            format!("smb://{}", unc.replace('\\', "/"))
        } else {
            text.into()
        };
        let (scheme, rest) = address
            .split_once("://")
            .ok_or_else(|| invalid("path", "Use sftp://, smb:// or a UNC address"))?;
        let kind = match scheme.to_ascii_lowercase().as_str() {
            "sftp" => ConnectionKind::Sftp,
            "ftp" => ConnectionKind::Transfer(quickthorn_api::TransferProtocol::Ftp),
            "ftps" => ConnectionKind::Transfer(quickthorn_api::TransferProtocol::Ftps),
            "ftps-implicit" => {
                ConnectionKind::Transfer(quickthorn_api::TransferProtocol::ImplicitFtps)
            }
            "dav" | "davs" => ConnectionKind::Transfer(quickthorn_api::TransferProtocol::WebDav {
                unencrypted: scheme.eq_ignore_ascii_case("dav"),
                bearer: false,
            }),
            "smb" => ConnectionKind::Smb,
            _ => {
                return Err(invalid(
                    "path",
                    "Only sftp://, smb:// and UNC remote addresses are supported",
                )
                .into())
            }
        };
        if rest.contains(['?', '#', '\\']) {
            return Err(invalid(
                "path",
                "Remote addresses cannot contain queries, fragments or backslashes",
            )
            .into());
        }
        let (authority, raw_path) = rest.split_once('/').unwrap_or((rest, ""));
        let (username, endpoint) = if let Some((user, endpoint)) = authority.rsplit_once('@') {
            if kind == ConnectionKind::Smb
                || user.contains(':')
                || user.to_ascii_lowercase().contains("%3a")
            {
                return Err(
                    invalid("path", "Passwords are not accepted in remote addresses").into(),
                );
            }
            (decode(user)?, endpoint)
        } else {
            (String::new(), authority)
        };
        let (host, port) = if endpoint.starts_with('[') {
            let close = endpoint
                .find(']')
                .ok_or_else(|| invalid("path", "Complete the bracketed IPv6 host"))?;
            let tail = &endpoint[close + 1..];
            (
                &endpoint[1..close],
                if tail.is_empty() {
                    kind.default_port()
                } else {
                    parse_port(
                        tail.strip_prefix(':')
                            .ok_or_else(|| invalid("path", "Invalid host suffix"))?,
                    )?
                },
            )
        } else if let Some((host, port)) = endpoint.rsplit_once(':') {
            (host, parse_port(port)?)
        } else {
            (endpoint, kind.default_port())
        };
        if host.is_empty() || host.contains(['@', '%']) || host.chars().any(char::is_whitespace) {
            return Err(invalid("path", "Enter a complete remote host").into());
        }
        let explicit_port = if endpoint.starts_with('[') {
            endpoint
                .find(']')
                .is_some_and(|close| !endpoint[close + 1..].is_empty())
        } else {
            endpoint.contains(':')
        };
        if kind == ConnectionKind::Smb && explicit_port {
            return Err(invalid("path", "SMB addresses cannot contain a port").into());
        }
        let path = decode(raw_path)?;
        let mut matched = Vec::new();
        for saved in self
            .folder_work
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
        {
            if saved.kind != kind
                || saved.host.trim_matches(['[', ']']).to_lowercase() != host.to_lowercase()
            {
                continue;
            }
            let relative = match kind {
                ConnectionKind::Sftp | ConnectionKind::Transfer(_) => {
                    if saved.port != port || saved.username != username {
                        continue;
                    }
                    let root = saved
                        .remote_root
                        .as_deref()
                        .unwrap_or("/")
                        .trim_matches('/');
                    if root.is_empty() {
                        path.as_str()
                    } else if path == root {
                        ""
                    } else if let Some(relative) = path.strip_prefix(&format!("{root}/")) {
                        relative
                    } else {
                        continue;
                    }
                }
                ConnectionKind::Smb => {
                    let (share, relative) = path.split_once('/').unwrap_or((&path, ""));
                    if saved
                        .share
                        .as_deref()
                        .is_none_or(|saved_share| !saved_share.eq_ignore_ascii_case(share))
                    {
                        continue;
                    }
                    relative
                }
            };
            let target = FavoriteTarget::SavedConnection {
                connection_id: saved.id.clone(),
                relative_path: relative.trim_end_matches('/').into(),
            };
            validate_target(&target)?;
            matched.push(target);
        }
        if matched.len() == 1 {
            return Ok(matched.remove(0));
        }
        Err(invalid(
            "connection",
            if matched.is_empty() {
                "Save or choose the connection for this address"
            } else {
                "Choose the saved connection; multiple records match this address"
            },
        )
        .into())
    }
}

/// Encode UTF-8 bytes, retaining only URI-unreserved characters and the path's
/// existing separators. Literal percent escapes must be encoded exactly once.
fn encode_uri_component(text: &str, preserve_slashes: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~')
            || (preserve_slashes && byte == b'/')
        {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    encoded
}

fn parse_port(text: &str) -> Result<u16> {
    text.parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| invalid("path", "Choose a remote port from 1 to 65535").into())
}
fn decode(text: &str) -> Result<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut source = text.as_bytes().iter().copied();
    while let Some(byte) = source.next() {
        if byte == b'%' {
            let hex = |byte: u8| char::from(byte).to_digit(16).map(|digit| digit as u8);
            let high = source
                .next()
                .and_then(hex)
                .ok_or_else(|| invalid("path", "Invalid percent encoding"))?;
            let low = source
                .next()
                .and_then(hex)
                .ok_or_else(|| invalid("path", "Invalid percent encoding"))?;
            bytes.push(high * 16 + low);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes)
        .map_err(|_| invalid("path", "Remote path encoding must be UTF-8").into())
}
