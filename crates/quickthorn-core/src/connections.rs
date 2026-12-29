//! Saved remote connections store (TOML under the platform data dir).
//!
//! Persists non-secret connection fields — a stable opaque record id,
//! nickname, kind, host, optional port, optional username, optional remote
//! root, optional share, optional auto-reconnect. Passwords MUST NOT appear in
//! this file; credentials stay in the OS keychain (ADR-0037). Kind is `sftp` or
//! `smb`. SMB entries require `share` and omit unused SFTP fields.
//!
//! # Schema
//!
//! Version 1 (`CURRENT_VERSION`) is the only schema this build writes:
//!
//! ```toml
//! version = 1
//!
//! [[connection]]
//! id = "c4f1a9e2b7d34a5f"        # opaque, stable for the record's lifetime
//! nickname = "nas-media"          # display label; unique within the store
//! kind = "sftp"
//! host = "nas.local"
//! port = 22
//! username = "user"
//! remote_root = "/media"
//! auto_reconnect = true
//!
//! [[connection]]
//! id = "9b02d77c15e8f3aa"
//! nickname = "media"
//! kind = "smb"
//! host = "atheneum"
//! share = "multimedia"
//! auto_reconnect = true
//! ```
//!
//! The record `id` is a persistence namespace only. It is **not** the derived
//! endpoint identity (`ep:smb:{host}/{share}` / `ep:sftp:{user}@{host}:{port}`)
//! and it is **not** the keychain account (`quickthorn.sftp` / `user@host:port`);
//! renaming or migrating a record never rewrites either.
//!
//! # Migration and backup
//!
//! Legacy files (no `version`, no per-record `id`) stay readable. On the first
//! read that needs it, [`ConnectionStore::list`] allocates an opaque id per
//! legacy record, preserves every other field, and replaces the file
//! atomically (temp sibling + `sync_all` + rename, the same pattern
//! [`crate::session_store`] uses). Before that replacement it publishes
//! `connections.toml.v1.bak` holding the exact legacy bytes. A previously
//! published backup with identical bytes is reused; one with different bytes
//! is a typed error, so an older snapshot is never silently destroyed. If the
//! write fails the legacy file is left untouched — there is no partial store.
//!
//! Migration never changes endpoint identity, credential account keys,
//! startup preferences or nicknames.
//!
//! # Downgrade limit
//!
//! Version 1 writes `version = 1` and per-record ids; a legacy reader that
//! rejects unknown fields will refuse the migrated file. Restoring the
//! `.v1.bak` snapshot is the only supported downgrade, and it loses every
//! post-migration edit (including ids and renames). A store written by a newer
//! schema version is rejected with a typed error and is never overwritten.
//!
//! Default path: [`default_path`] (`data_dir()/connections.toml`). Tests and
//! callers may inject any path via [`ConnectionStore::at`]. Example file:
//! `examples/connections.example.toml` (crate root).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

/// Schema version written by this build. Legacy files carry no `version`.
pub const CURRENT_VERSION: i64 = 1;

/// Saved connection kinds. Unknown values fail at parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionKind {
    Transfer(quickthorn_api::TransferProtocol),
    /// SFTP remote.
    Sftp,
    /// SMB share (OS-mounted; Quickthorn does not store an SMB password).
    Smb,
}

impl ConnectionKind {
    /// Wire / TOML form of this kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transfer(p) => p.kind().as_str(),
            Self::Sftp => "sftp",
            Self::Smb => "smb",
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Self::Sftp => 22,
            Self::Smb => 445,
            Self::Transfer(p) => p.default_port(),
        }
    }
    pub fn fields(self, root: Option<&str>) -> quickthorn_api::RemoteFields {
        match self {
            Self::Transfer(p) => p.fields(root),
            _ => Default::default(),
        }
    }
    pub(crate) fn service(self) -> &'static str {
        match self {
            Self::Transfer(quickthorn_api::TransferProtocol::WebDav { .. }) => "quickthorn.webdav",
            Self::Transfer(_) => "quickthorn.ftp",
            _ => quickthorn_platform::credentials::SFTP_SERVICE,
        }
    }
    pub(crate) fn account(self, user: &str, host: &str, port: u16, root: &str) -> String {
        match self {
            Self::Transfer(p) => {
                let mode = if matches!(
                    p,
                    quickthorn_api::TransferProtocol::WebDav { bearer: true, .. }
                ) {
                    "bearer"
                } else {
                    "password"
                };
                format!(
                    "{}:{mode}:{}:{user}@{host}:{port}#{root}",
                    p.scheme(),
                    user.len()
                )
            }
            _ => quickthorn_platform::credentials::sftp_account(user, host, port),
        }
    }
    /// Parse a kind string. Unknown values are rejected.
    pub fn parse(raw: &str) -> Result<Self> {
        Self::with_fields(raw, &Default::default())
    }

    pub fn with_fields(raw: &str, fields: &quickthorn_api::RemoteFields) -> Result<Self> {
        use quickthorn_api::{TlsMode as M, TransferProtocol as T};
        let bad =
            || CoreError::ConnectionsSyntax("Protocol and encryption settings disagree".into());
        if raw != "webdav" && (fields.base_path.is_some() || fields.bearer.unwrap_or(false)) {
            return Err(bad());
        }
        match raw {
            "ftp"
                if matches!(fields.tls_mode, None | Some(M::None))
                    && fields.unencrypted != Some(false) =>
            {
                Ok(Self::Transfer(T::Ftp))
            }
            "ftps" if !fields.unencrypted.unwrap_or(false) => {
                Ok(Self::Transfer(match fields.tls_mode {
                    Some(M::Implicit) => T::ImplicitFtps,
                    Some(M::None) => return Err(bad()),
                    _ => T::Ftps,
                }))
            }
            "webdav" if fields.tls_mode.is_none() => Ok(Self::Transfer(T::WebDav {
                unencrypted: fields.unencrypted.unwrap_or(false),
                bearer: fields.bearer.unwrap_or(false),
            })),
            "ftp" | "ftps" | "webdav" => Err(bad()),
            "sftp" | "smb" if fields.tls_mode.is_some() || fields.unencrypted.unwrap_or(false) => {
                Err(bad())
            }
            "sftp" => Ok(Self::Sftp),
            "smb" => Ok(Self::Smb),
            other => Err(CoreError::ConnectionsKind {
                kind: other.to_owned(),
            }),
        }
    }
}

/// How a saved SFTP connection signs in. A passphrase is never part of this:
/// it lives only in the credential store.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SavedAuth {
    /// Password from the credential store (every record before key support).
    #[default]
    Password,
    /// Private key file at this path.
    KeyFile(String),
    /// The running SSH agent.
    Agent,
}

impl SavedAuth {
    /// Build from the wire pair. `key` without a path is a typed error; a
    /// path given with another method is ignored.
    pub fn from_wire(
        method: quickthorn_api::SftpAuthMethod,
        key_file: Option<String>,
    ) -> Result<Self> {
        match method {
            quickthorn_api::SftpAuthMethod::Password => Ok(Self::Password),
            quickthorn_api::SftpAuthMethod::Agent => Ok(Self::Agent),
            quickthorn_api::SftpAuthMethod::Key => key_file
                .filter(|path| !path.trim().is_empty())
                .map(Self::KeyFile)
                .ok_or_else(|| {
                    CoreError::ConnectionsSyntax(
                        "key sign-in is missing required field `key_file`".to_owned(),
                    )
                }),
        }
    }

    /// The wire method.
    pub fn method(&self) -> quickthorn_api::SftpAuthMethod {
        match self {
            Self::Password => quickthorn_api::SftpAuthMethod::Password,
            Self::KeyFile(_) => quickthorn_api::SftpAuthMethod::Key,
            Self::Agent => quickthorn_api::SftpAuthMethod::Agent,
        }
    }

    /// The key file path, for a key record.
    pub fn key_file(&self) -> Option<&str> {
        match self {
            Self::KeyFile(path) => Some(path),
            _ => None,
        }
    }
}

/// One saved remote connection (non-secret fields only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedConnection {
    /// Stable opaque record id. Empty on input drafts; the store assigns it
    /// on write and returns the persisted value from every read.
    pub id: String,
    /// Unique display nickname within the store (legacy lookup key).
    pub nickname: String,
    /// Connection kind (`sftp` or `smb`).
    pub kind: ConnectionKind,
    /// Hostname or IP.
    pub host: String,
    /// TCP port. Unused for SMB (stored as `0`, omitted from TOML).
    pub port: u16,
    /// Login username. Unused for SMB (stored empty, omitted from TOML).
    pub username: String,
    /// Optional remote start path after connect (SFTP).
    pub remote_root: Option<String>,
    /// SMB share name. Required for `kind=smb`; omitted for SFTP.
    pub share: Option<String>,
    /// When true, workspace open may attempt a best-effort reconnect.
    pub auto_reconnect: bool,
    /// SFTP sign-in method. Unused for SMB.
    pub auth: SavedAuth,
}

impl SavedConnection {
    /// Key for an explicit CLI password or WebDAV token.
    pub fn credential_key(&self) -> (&'static str, String) {
        (
            self.kind.service(),
            self.kind.account(
                &self.username,
                &self.host,
                self.port,
                self.remote_root.as_deref().unwrap_or("/"),
            ),
        )
    }
    /// Protocol port used when matching or exporting a saved endpoint.
    pub(crate) fn effective_port(&self) -> u16 {
        match self.kind {
            ConnectionKind::Smb => 445,
            kind if self.port == 0 => kind.default_port(),
            _ => self.port,
        }
    }

    /// Attach a persisted record id (chainable, for input drafts).
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }
}

/// Durable TOML store for [`SavedConnection`] entries.
#[derive(Debug, Clone)]
pub struct ConnectionStore {
    path: PathBuf,
}

/// Default on-disk path: `<data_dir>/connections.toml`.
pub fn default_path() -> Result<PathBuf> {
    let dir = quickthorn_platform::paths::data_dir()
        .map_err(|e| CoreError::ConnectionsIo(e.to_string()))?;
    Ok(dir.join("connections.toml"))
}

impl ConnectionStore {
    /// Store backed by an injectable path (tests, custom locations).
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Store at [`default_path`].
    pub fn open_default() -> Result<Self> {
        Ok(Self::at(default_path()?))
    }

    /// Path this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Bounded read-only import facts. Refuse legacy before its parser allocates
    /// transient record IDs; no locks, backups, parents or files are created.
    pub fn load_import_snapshot(
        &self,
    ) -> std::result::Result<
        (Vec<SavedConnection>, String),
        quickthorn_api::FavoritesInterchangeError,
    > {
        use quickthorn_api::{FavoritesImportBound, FavoritesInterchangeError as Error};
        use std::io::Read;
        let file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Vec::new(), blake3::hash(&[]).to_hex().to_string()));
            }
            Err(_) => return Err(Error::StoreLoadFailed),
        };
        let limit = crate::favorites::MAX_FAVORITES_FILE_BYTES;
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::StoreLoadFailed)?;
        if bytes.len() as u64 > limit {
            return Err(Error::LimitExceeded {
                bound: FavoritesImportBound::ConnectionsBytes,
                limit,
            });
        }
        let source = std::str::from_utf8(&bytes).map_err(|_| Error::StoreLoadFailed)?;
        let raw: RawConnectionsDoc = toml::from_str(source).map_err(|_| Error::StoreLoadFailed)?;
        if raw.version != Some(CURRENT_VERSION)
            || raw
                .connection
                .iter()
                .any(|r| crate::favorites::validate_id(&r.id).is_err())
        {
            return Err(Error::StoreLoadFailed);
        }
        let parsed = parse_connections_toml(source).map_err(|_| Error::StoreLoadFailed)?;
        Ok((
            parsed.connections,
            blake3::hash(&bytes).to_hex().to_string(),
        ))
    }

    /// List all saved connections. A missing file yields an empty list.
    ///
    /// A legacy store is migrated in place the first time it is listed: ids
    /// are allocated, the original bytes are published to
    /// `<file>.v1.bak`, and the versioned document is installed atomically.
    pub fn list(&self) -> Result<Vec<SavedConnection>> {
        let Some((source, parsed)) = self.read_document()? else {
            return Ok(Vec::new());
        };
        if !parsed.needs_migration {
            return Ok(parsed.connections);
        }
        // The document was read from disk, so it exists: every record whose id
        // was absent is repaired and the pre-migration bytes are backed up.
        let legacy = source;
        write_connections_toml_with_legacy(&self.path, &parsed.connections, Some(&legacy))?;
        Ok(parsed.connections)
    }

    /// Look up one connection by nickname.
    pub fn get(&self, nickname: &str) -> Result<SavedConnection> {
        self.list()?
            .into_iter()
            .find(|c| c.nickname == nickname)
            .ok_or_else(|| CoreError::ConnectionsNotFound(nickname.to_owned()))
    }

    /// Look up one connection by its stable record id.
    pub fn get_by_id(&self, id: &str) -> Result<SavedConnection> {
        self.list()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| CoreError::ConnectionsIdNotFound(id.to_owned()))
    }

    /// Insert a record under a nickname that no other record owns, assigning a
    /// fresh opaque id, then persist atomically. Unlike [`Self::save`] an
    /// existing nickname is a typed collision error, never an upsert.
    pub fn create(&self, connection: SavedConnection) -> Result<SavedConnection> {
        validate_kind_fields(&connection)?;
        // Ids are store-assigned: accepting a caller's id would let a later
        // lookup by that id address a record the caller never wrote.
        if !connection.id.is_empty() {
            return Err(CoreError::ConnectionsSyntax(format!(
                "connection `{}` supplies record id `{}` on create; record ids are \
                 store-assigned — omit the id",
                connection.nickname, connection.id
            )));
        }
        let mut entries = self.list()?;
        if entries.iter().any(|c| c.nickname == connection.nickname) {
            return Err(CoreError::ConnectionsNicknameTaken(connection.nickname));
        }
        let used: HashSet<String> = entries.iter().map(|c| c.id.clone()).collect();
        let record = connection.with_id(generate_record_id(&used));
        entries.push(record.clone());
        write_connections_toml(&self.path, &entries)?;
        Ok(record)
    }

    /// Replace the record the id addresses with `connection`, then persist
    /// atomically. The address itself never changes; a nickname owned by a
    /// *different* record is a typed collision error.
    pub fn update(&self, id: &str, connection: SavedConnection) -> Result<()> {
        validate_kind_fields(&connection)?;
        let mut entries = self.list()?;
        let target = entries
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| CoreError::ConnectionsIdNotFound(id.to_owned()))?;
        if let Some(collision) = entries
            .iter()
            .find(|c| c.nickname == connection.nickname && c.id != id)
        {
            return Err(CoreError::ConnectionsNicknameTaken(
                collision.nickname.clone(),
            ));
        }
        let mut replacement = connection;
        replacement.id.clone_from(&entries[target].id);
        entries[target] = replacement;
        write_connections_toml(&self.path, &entries)
    }

    /// Atomically change only the addressed record's label. Every other field —
    /// id, endpoint, start folder, startup choice — is left byte-identical.
    /// A nickname owned by a *different* record is a typed collision error.
    pub fn rename(&self, id: &str, name: &str) -> Result<()> {
        let mut entries = self.list()?;
        let target = entries
            .iter()
            .position(|c| c.id == id)
            .ok_or_else(|| CoreError::ConnectionsIdNotFound(id.to_owned()))?;
        if let Some(collision) = entries.iter().find(|c| c.nickname == name && c.id != id) {
            return Err(CoreError::ConnectionsNicknameTaken(
                collision.nickname.clone(),
            ));
        }
        entries[target].nickname = name.to_owned();
        write_connections_toml(&self.path, &entries)
    }

    /// Remove only the addressed record, and with it that record's startup
    /// preference. Credentials (keychain) and live mounts are not this store's
    /// to touch, so they survive; callers that own them must not be asked to
    /// clean up here. Unknown ids are a typed not-found error.
    pub fn forget(&self, id: &str) -> Result<()> {
        let mut entries = self.list()?;
        let before = entries.len();
        entries.retain(|c| c.id != id);
        if entries.len() == before {
            return Err(CoreError::ConnectionsIdNotFound(id.to_owned()));
        }
        write_connections_toml(&self.path, &entries)
    }

    /// Insert or replace by nickname, then persist. An existing record keeps
    /// its id; a new record is assigned one before the atomic write.
    pub fn save(&self, connection: SavedConnection) -> Result<()> {
        validate_kind_fields(&connection)?;
        let mut entries = self.list()?;
        if let Some(existing) = entries
            .iter_mut()
            .find(|c| c.nickname == connection.nickname)
        {
            let mut replacement = connection;
            replacement.id.clone_from(&existing.id);
            *existing = replacement;
        } else {
            // Ids are store-assigned. A caller that supplies one for a brand-new
            // nickname would otherwise have it silently replaced, so a later
            // lookup by that id would target a different record than the caller
            // believes: refuse instead of churning identity.
            if !connection.id.is_empty() {
                return Err(CoreError::ConnectionsSyntax(format!(
                    "connection `{}` supplies record id `{}` on nickname save; record ids are \
                     store-assigned — omit the id, or use the stable-ID create/update commands",
                    connection.nickname, connection.id
                )));
            }
            let used: HashSet<String> = entries.iter().map(|c| c.id.clone()).collect();
            let id = generate_record_id(&used);
            entries.push(connection.with_id(id));
        }
        write_connections_toml(&self.path, &entries)
    }

    /// Remove a connection by nickname. Unknown nicknames are a typed error.
    pub fn delete(&self, nickname: &str) -> Result<()> {
        let mut entries = self.list()?;
        let before = entries.len();
        entries.retain(|c| c.nickname != nickname);
        if entries.len() == before {
            return Err(CoreError::ConnectionsNotFound(nickname.to_owned()));
        }
        write_connections_toml(&self.path, &entries)
    }

    /// Read the file and parse it, allowing missing version/ids so a legacy
    /// document can be recognized and migrated.
    fn read_document(&self) -> Result<Option<(String, ParsedStore)>> {
        let Some(source) = read_store_file(&self.path)? else {
            return Ok(None);
        };
        let parsed = parse_connections_toml(&source)?;
        Ok(Some((source, parsed)))
    }
}

/// Publish the pre-migration file as `<file>.v1.bak` exactly once. An
/// identical existing backup is reused (an earlier attempt reached
/// publication); a different one is refused rather than overwritten.
fn publish_legacy_backup(path: &Path, source: &[u8]) -> Result<()> {
    let backup = legacy_backup_path(path);
    match std::fs::read(&backup) {
        Ok(existing) if existing == source => return Ok(()),
        Ok(_) => {
            return Err(CoreError::ConnectionsIo(format!(
                "pre-migration backup `{}` differs from the current legacy connections \
                 store; preserve or relocate it before retrying",
                backup.display()
            )))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(&backup, e)),
    }
    let tmp = temp_path_of(&backup);
    write_synced(&tmp, source)?;
    std::fs::hard_link(&tmp, &backup).map_err(|e| io_error(&backup, e))?;
    std::fs::remove_file(&tmp).map_err(|e| io_error(&tmp, e))
}

/// Parse outcome: the connections plus whether anything still needs writing.
struct ParsedStore {
    connections: Vec<SavedConnection>,
    needs_migration: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawConnectionsDoc {
    /// `None` (key absent) marks a legacy document. Kept optional so the
    /// difference between "no version" and "wrong version" stays visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<i64>,
    #[serde(default)]
    connection: Vec<RawConnection>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawConnection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tls_mode: Option<quickthorn_api::TlsMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unencrypted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bearer: Option<bool>,
    nickname: String,
    kind: String,
    host: String,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    share: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    auto_reconnect: bool,
    /// Absent in legacy documents; always written by this build.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    id: String,
    /// `"key"` or `"agent"`; absent means password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auth: Option<quickthorn_api::SftpAuthMethod>,
    /// Private key path for `auth = "key"`. Never a passphrase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key_file: Option<String>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

fn nonempty_share(share: Option<String>) -> Option<String> {
    share.filter(|value| !value.trim().is_empty())
}

pub(crate) fn validate_transfer(
    host: &str,
    user: &str,
    root: &str,
    incompatible: bool,
) -> Result<()> {
    if incompatible
        || host.is_empty()
        || host.contains(['@', '/', '\\', '#', '?'])
        || (host.contains(':') && host.parse::<std::net::Ipv6Addr>().is_err())
        || host.chars().any(char::is_whitespace)
        || user.is_empty()
        || user.contains(':')
        || !root.starts_with('/')
        || root.contains(['\\', '?', '#'])
        || root.split('/').any(|p| matches!(p, "." | ".."))
        || [host, user, root]
            .iter()
            .any(|s| s.chars().any(char::is_control))
    {
        return Err(CoreError::ConnectionsSyntax("Enter a host, username and absolute remote folder without credentials, traversal or SSH options".into()));
    }
    Ok(())
}
fn validate_kind_fields(connection: &SavedConnection) -> Result<()> {
    match connection.kind {
        ConnectionKind::Transfer(_) => validate_transfer(
            &connection.host,
            &connection.username,
            connection.remote_root.as_deref().unwrap_or("/"),
            connection.share.is_some() || connection.auth != SavedAuth::Password,
        ),
        ConnectionKind::Sftp => Ok(()),
        ConnectionKind::Smb => {
            if connection
                .share
                .as_deref()
                .map(str::trim)
                .is_some_and(|share| !share.is_empty())
            {
                Ok(())
            } else {
                Err(CoreError::ConnectionsSyntax(format!(
                    "SMB connection `{}` is missing required field `share`",
                    connection.nickname
                )))
            }
        }
    }
}

fn read_store_file(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CoreError::ConnectionsIo(e.to_string())),
    }
}

/// Parse a store document. Unknown schema versions, unknown fields, unknown
/// kinds, duplicate nicknames and duplicate ids fail visibly.
///
/// Missing `version` and missing per-record `id` are *not* errors: they mark a
/// legacy document, whose records are assigned ids (the assigned values are
/// distinct from every id already present). The caller is responsible for the
/// atomic persist when [`ParsedStore::needs_migration`] is set.
fn parse_connections_toml(source: &str) -> Result<ParsedStore> {
    let doc: RawConnectionsDoc = toml::from_str(source)
        .map_err(|error| CoreError::ConnectionsSyntax(safe_parse_error(source, &error)))?;

    match doc.version {
        Some(version) if version != CURRENT_VERSION => {
            return Err(CoreError::ConnectionsSyntax(format!(
                "unsupported connections schema version {version} (this build supports version \
                 {CURRENT_VERSION})"
            )))
        }
        _ => {}
    }
    let legacy_schema = doc.version.is_none();

    let mut seen_nicknames = HashSet::with_capacity(doc.connection.len());
    let mut seen_ids: HashSet<String> = HashSet::with_capacity(doc.connection.len());
    let mut used_ids: HashSet<String> = HashSet::with_capacity(doc.connection.len());
    let mut assigned_any = false;
    let mut out = Vec::with_capacity(doc.connection.len());
    for raw in doc.connection {
        if !seen_nicknames.insert(raw.nickname.clone()) {
            return Err(CoreError::ConnectionsSyntax(format!(
                "duplicate connection nickname `{}`",
                raw.nickname
            )));
        }
        if !raw.id.is_empty() && !seen_ids.insert(raw.id.clone()) {
            return Err(CoreError::ConnectionsSyntax(format!(
                "duplicate connection id `{}`",
                raw.id
            )));
        }
        if !raw.id.is_empty() {
            used_ids.insert(raw.id.clone());
        }
        let id = if raw.id.is_empty() {
            assigned_any = true;
            let id = generate_record_id(&used_ids);
            used_ids.insert(id.clone());
            // A generated id joins the seen set too: a later record that names
            // it explicitly must fail the duplicate check rather than persist a
            // store with two records sharing one identity.
            seen_ids.insert(id.clone());
            id
        } else {
            raw.id.clone()
        };
        let fields = quickthorn_api::RemoteFields {
            tls_mode: raw.tls_mode,
            base_path: raw.base_path,
            unencrypted: raw.unencrypted,
            bearer: raw.bearer,
        };
        let kind = ConnectionKind::with_fields(&raw.kind, &fields)?;
        if fields.base_path.is_some() && raw.remote_root.is_some() {
            return Err(CoreError::ConnectionsSyntax(
                "Choose one WebDAV base path".into(),
            ));
        }
        let saved = SavedConnection {
            id,
            nickname: raw.nickname,
            kind,
            host: raw.host,
            port: if raw.port == 0 && matches!(kind, ConnectionKind::Transfer(_)) {
                kind.default_port()
            } else {
                raw.port
            },
            username: raw.username,
            remote_root: fields.base_path.or(raw.remote_root),
            share: nonempty_share(raw.share),
            auto_reconnect: raw.auto_reconnect,
            auth: SavedAuth::from_wire(raw.auth.unwrap_or_default(), raw.key_file)?,
        };
        validate_kind_fields(&saved)?;
        out.push(saved);
    }

    Ok(ParsedStore {
        connections: out,
        needs_migration: legacy_schema || assigned_any,
    })
}

/// Keep parser diagnostics useful without echoing the source line. TOML's
/// default Display includes the full offending line, which can expose a
/// hand-written forbidden `password = "..."` value through startup reports.
fn safe_parse_error(source: &str, error: &toml::de::Error) -> String {
    let Some(span) = error.span() else {
        return "invalid connections document".to_owned();
    };
    let prefix = &source[..span.start.min(source.len())];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = prefix
        .rsplit_once('\n')
        .map_or(prefix.len(), |(_, tail)| tail.len())
        + 1;
    let field = source
        .lines()
        .nth(line.saturating_sub(1))
        .and_then(|line| line.split_once('=').map(|(key, _)| key.trim()))
        .filter(|key| {
            !key.is_empty()
                && key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        });
    match field {
        Some(field) => format!("invalid field `{field}` at line {line}, column {column}"),
        None => format!("invalid connections document at line {line}, column {column}"),
    }
}

/// A complete document staged beside its target. The store only becomes
/// visible through [`StagedWrite::commit`], so a failure at any earlier point
/// (encoding, staging, backup publication) leaves the current store untouched.
struct StagedWrite {
    tmp: PathBuf,
    target: PathBuf,
}

impl StagedWrite {
    /// Stage the encoded document next to `path`, synced but unpublished.
    fn begin(path: &Path, body: &str) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| io_error(parent, e))?;
            }
        }
        let tmp = temp_path_of(path);
        write_synced(&tmp, body.as_bytes())?;
        Ok(Self {
            tmp,
            target: path.to_path_buf(),
        })
    }

    /// Atomically install the staged document over the current store.
    fn commit(self) -> Result<()> {
        std::fs::rename(&self.tmp, &self.target).map_err(|e| {
            let _ = std::fs::remove_file(&self.tmp);
            io_error(&self.target, e)
        })
    }
}

/// Persist atomically at [`CURRENT_VERSION`]: every record must already carry
/// a non-empty id (the store assigns ids on read/save, never on write).
fn write_connections_toml(path: &Path, entries: &[SavedConnection]) -> Result<()> {
    write_connections_toml_with_legacy(path, entries, None)
}

/// Same as [`write_connections_toml`], optionally publishing `legacy_source`
/// as the pre-migration backup before the new document is installed.
fn write_connections_toml_with_legacy(
    path: &Path,
    entries: &[SavedConnection],
    legacy_source: Option<&str>,
) -> Result<()> {
    if let Some(invalid) = entries.iter().find(|entry| entry.id.is_empty()) {
        return Err(CoreError::ConnectionsSyntax(format!(
            "connection `{}` has no persisted record id",
            invalid.nickname
        )));
    }

    let doc = RawConnectionsDoc {
        version: Some(CURRENT_VERSION),
        connection: entries
            .iter()
            .map(|c| {
                let fields = c.kind.fields(c.remote_root.as_deref());
                RawConnection {
                    tls_mode: fields.tls_mode,
                    unencrypted: fields.unencrypted,
                    bearer: fields.bearer,
                    base_path: fields.base_path.clone(),
                    nickname: c.nickname.clone(),
                    kind: c.kind.as_str().to_owned(),
                    host: c.host.clone(),
                    port: c.port,
                    username: c.username.clone(),
                    remote_root: c.remote_root.clone().filter(|_| fields.base_path.is_none()),
                    share: c.share.clone(),
                    auto_reconnect: c.auto_reconnect,
                    id: c.id.clone(),
                    auth: Some(c.auth.method()).filter(|method| !method.is_password()),
                    key_file: c.auth.key_file().map(str::to_owned),
                }
            })
            .collect(),
    };

    let body =
        toml::to_string_pretty(&doc).map_err(|e| CoreError::ConnectionsSyntax(e.to_string()))?;
    let staged = StagedWrite::begin(path, &body)?;
    if let Some(source) = legacy_source {
        // The backup is published while the legacy store is still in place and
        // before the staged document is installed.
        if let Err(err) = publish_legacy_backup(path, source.as_bytes()) {
            let _ = std::fs::remove_file(&staged.tmp);
            return Err(err);
        }
    }
    staged.commit()
}

fn io_error(path: &Path, error: std::io::Error) -> CoreError {
    CoreError::ConnectionsIo(format!("{}: {error}", path.display()))
}

/// Write a complete sibling file and flush it before it is published.
fn write_synced(path: &Path, body: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(path).map_err(|e| io_error(path, e))?;
    file.write_all(body).map_err(|e| io_error(path, e))?;
    file.sync_all().map_err(|e| io_error(path, e))
}

/// Temp sibling an atomic write installs from.
fn temp_path_of(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Pre-migration snapshot published beside the store.
fn legacy_backup_path(path: &Path) -> PathBuf {
    path.with_file_name(format!(
        "{}.v1.bak",
        path.file_name().unwrap_or_default().to_string_lossy()
    ))
}

/// Opaque record id: wall-clock nanos mixed with a process-local sequence
/// counter and the pid. Never derived from a nickname or an endpoint, so it
/// survives rename and stays unique within the store.
pub(crate) fn generate_record_id(used: &HashSet<String>) -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    loop {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        // xorshift64* spreads the (nanos, sequence, pid) triple so two
        // same-nanosecond calls in different processes do not collide.
        let mut mixed = nanos
            ^ sequence.wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ u64::from(std::process::id()).rotate_left(17);
        mixed ^= mixed >> 12;
        mixed ^= mixed << 25;
        mixed ^= mixed >> 27;
        let candidate = format!("c{:016x}", mixed.wrapping_mul(0x2545_f491_4f6c_dd1d));
        if !used.contains(&candidate) {
            return candidate;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sample(nickname: &str, host: &str) -> SavedConnection {
        SavedConnection {
            id: String::new(),
            nickname: nickname.to_owned(),
            kind: ConnectionKind::Sftp,
            host: host.to_owned(),
            port: 22,
            username: "user".to_owned(),
            remote_root: Some("/media".to_owned()),
            share: None,
            auto_reconnect: true,
            auth: Default::default(),
        }
    }

    /// `sftp-key-agent-sign-in`: the method and key path persist; a store
    /// written before the change reads as password; no secret field exists.
    #[test]
    fn sign_in_method_round_trips_and_defaults_to_password() {
        let (_dir, store) = temp_store();
        let mut key = sample("by-key", "a.example");
        key.auth = SavedAuth::KeyFile("/home/me/.ssh/id_ed25519".to_owned());
        let mut agent = sample("by-agent", "b.example");
        agent.auth = SavedAuth::Agent;
        store.save(key).expect("save key");
        store.save(agent).expect("save agent");
        store.save(sample("plain", "c.example")).expect("save");

        let on_disk = fs::read_to_string(store.path()).expect("read");
        let key_line = "key_file = \"/home/me/.ssh/id_ed25519\"\n";
        assert!(on_disk.contains("auth = \"key\""), "{on_disk}");
        assert!(on_disk.contains(key_line), "{on_disk}");
        assert!(on_disk.contains("auth = \"agent\""), "{on_disk}");
        assert_eq!(
            on_disk.matches("auth = ").count(),
            2,
            "password is the absent default: {on_disk}"
        );
        assert!(!on_disk.to_lowercase().contains("pass"), "{on_disk}");

        let auth = |nickname: &str| store.get(nickname).expect("get").auth;
        assert_eq!(
            auth("by-key"),
            SavedAuth::KeyFile("/home/me/.ssh/id_ed25519".to_owned())
        );
        assert_eq!(auth("by-agent"), SavedAuth::Agent);
        assert_eq!(auth("plain"), SavedAuth::Password);

        // `key` with no file is refused, never read as some other method.
        fs::write(store.path(), on_disk.replace(key_line, "")).expect("write");
        assert!(matches!(store.list(), Err(CoreError::ConnectionsSyntax(_))));
    }

    fn temp_store() -> (tempfile::TempDir, ConnectionStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("connections.toml");
        (dir, ConnectionStore::at(path))
    }

    /// Legacy schema: no `version`, no record `id`. `remote_root` and
    /// `auto_reconnect` must survive migration untouched.
    fn legacy_source(host: &str) -> String {
        format!(
            r#"
[[connection]]
nickname = "nas-media"
kind = "sftp"
host = "{host}"
port = 22
username = "user"
remote_root = "/media"
auto_reconnect = true
"#
        )
    }

    fn backup_path(store: &ConnectionStore) -> PathBuf {
        store.path().with_file_name("connections.toml.v1.bak")
    }

    /// Every `id = "..."` value in a store document, in file order.
    fn record_ids(raw: &str) -> Vec<String> {
        raw.lines()
            .filter_map(|line| line.trim().strip_prefix("id = "))
            .map(|value| value.trim().trim_matches('"').to_owned())
            .collect()
    }

    #[test]
    fn round_trip_save_and_list_preserves_non_secret_fields() {
        let (_dir, store) = temp_store();
        let saved = sample("nas-media", "nas.local");
        store.save(saved.clone()).expect("save");

        let listed = store.list().expect("list");
        assert_eq!(listed.len(), 1);
        assert!(
            !listed[0].id.is_empty(),
            "a saved record must carry a persisted opaque id"
        );
        assert_eq!(listed[0].nickname, saved.nickname);
        assert_eq!(listed[0].kind, saved.kind);
        assert_eq!(listed[0].host, saved.host);
        assert_eq!(listed[0].port, saved.port);
        assert_eq!(listed[0].username, saved.username);
        assert_eq!(listed[0].remote_root, saved.remote_root);
        assert!(listed[0].auto_reconnect);

        let on_disk = fs::read_to_string(store.path()).expect("read toml");
        assert!(
            on_disk.contains(&format!("id = \"{}\"", listed[0].id)),
            "on-disk TOML must persist the record id, got:\n{on_disk}"
        );
        assert!(
            on_disk.contains(&format!("version = {CURRENT_VERSION}")),
            "on-disk TOML must carry the schema version, got:\n{on_disk}"
        );
        assert!(
            !on_disk.to_lowercase().contains("password"),
            "on-disk TOML must not contain a password field, got:\n{on_disk}"
        );
    }

    #[test]
    fn smb_round_trip_save_and_list_preserves_share_without_password() {
        let (_dir, store) = temp_store();
        let saved = SavedConnection {
            id: String::new(),
            nickname: "media".to_owned(),
            kind: ConnectionKind::Smb,
            host: "atheneum".to_owned(),
            port: 0,
            username: String::new(),
            remote_root: None,
            share: Some("multimedia".to_owned()),
            auto_reconnect: true,
            auth: Default::default(),
        };
        store.save(saved).expect("save");

        let listed = store.list().expect("list");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].kind, ConnectionKind::Smb);
        assert_eq!(listed[0].share.as_deref(), Some("multimedia"));
        assert!(listed[0].auto_reconnect);
        assert!(!listed[0].id.is_empty(), "SMB records carry an id too");

        let on_disk = fs::read_to_string(store.path()).expect("read toml");
        assert!(
            on_disk.contains("kind = \"smb\""),
            "TOML kind must be smb, got:\n{on_disk}"
        );
        assert!(
            on_disk.contains("share = \"multimedia\""),
            "TOML must persist share, got:\n{on_disk}"
        );
        assert!(
            !on_disk.to_lowercase().contains("password"),
            "on-disk TOML must not contain a password field, got:\n{on_disk}"
        );
        assert!(
            !on_disk.contains("port"),
            "SMB TOML must omit unused SFTP port, got:\n{on_disk}"
        );
        assert!(
            !on_disk.contains("username"),
            "SMB TOML must omit unused SFTP username, got:\n{on_disk}"
        );
        assert!(
            !on_disk.contains("remote_root"),
            "SMB TOML must omit unused SFTP remote_root, got:\n{on_disk}"
        );
    }

    #[test]
    fn smb_without_share_fails_loud() {
        let (_dir, store) = temp_store();
        fs::write(
            store.path(),
            r#"
[[connection]]
nickname = "media"
kind = "smb"
host = "atheneum"
auto_reconnect = true
"#,
        )
        .expect("write");
        let err = store.list().expect_err("SMB without share must fail");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax for missing share, got {err:?}"
        );
        let rendered = err.to_string();
        assert!(
            rendered.contains("share"),
            "error should name the missing field, got {rendered}"
        );
    }

    #[test]
    fn missing_store_lists_empty_without_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ConnectionStore::at(dir.path().join("does-not-exist.toml"));
        let listed = store.list().expect("missing file is empty, not an error");
        assert!(listed.is_empty());
    }

    #[test]
    fn empty_existing_file_lists_empty() {
        let (_dir, store) = temp_store();
        fs::write(store.path(), "").expect("write empty");
        let listed = store.list().expect("empty document is valid");
        assert!(listed.is_empty());
    }

    #[test]
    fn malformed_toml_returns_typed_syntax_error() {
        let (_dir, store) = temp_store();
        let source = "this is not [ valid toml";
        fs::write(store.path(), source).expect("write");
        let err = store.list().expect_err("malformed TOML must fail loud");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax, got {err:?}"
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("store readable"),
            source,
            "a malformed document must never be rewritten"
        );
        assert!(
            !backup_path(&store).exists(),
            "a malformed document must not publish a backup"
        );
    }

    #[test]
    fn password_field_in_toml_is_rejected() {
        let (_dir, store) = temp_store();
        fs::write(
            store.path(),
            r#"
version = 1

[[connection]]
id = "c000000000000001"
nickname = "leak"
kind = "sftp"
host = "h"
port = 22
username = "u"
password = "secret"
"#,
        )
        .expect("write");
        let err = store.list().expect_err("password field must be rejected");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax for unknown password field, got {err:?}"
        );
        let rendered = format!("{err:?} {err}");
        assert!(
            rendered.contains("password"),
            "reason should name the field"
        );
        assert!(
            !rendered.contains("secret"),
            "parser diagnostics must not echo forbidden credential values: {rendered}"
        );
    }

    #[test]
    fn legacy_password_field_is_rejected_without_overwriting_the_store() {
        let (_dir, store) = temp_store();
        let source = format!(
            "{}\npassword = \"secret\"\n",
            legacy_source("nas.local").trim_end()
        );
        fs::write(store.path(), &source).expect("write");
        let err = store
            .list()
            .expect_err("legacy password field must be rejected");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax, got {err:?}"
        );
        assert!(
            !format!("{err:?} {err}").contains("secret"),
            "diagnostics must not echo the forbidden value"
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("store still readable"),
            source,
            "a rejected document must not be migrated or overwritten"
        );
        assert!(
            !backup_path(&store).exists(),
            "a rejected document must not publish a backup"
        );
    }

    #[test]
    fn upsert_by_nickname_keeps_single_entry_with_latest_host_and_stable_id() {
        let (_dir, store) = temp_store();
        store
            .save(sample("nas", "old.example"))
            .expect("first save");
        let first = store.get("nas").expect("first get");

        store
            .save(sample("nas", "new.example"))
            .expect("upsert save");
        let listed = store.list().expect("list");
        assert_eq!(listed.len(), 1, "upsert must not duplicate nicknames");
        assert_eq!(
            listed[0].host, "new.example",
            "upsert must keep the latest host (discriminating fixture)"
        );
        assert_eq!(listed[0].nickname, "nas");
        assert_eq!(
            listed[0].id, first.id,
            "upsert by nickname must retain the record's id"
        );
    }

    #[test]
    fn nickname_save_refuses_a_caller_supplied_id_for_a_new_record() {
        let (_dir, store) = temp_store();
        let mut draft = sample("nas", "nas.local");
        draft.id = "c0123456789abcdef".to_owned();

        let err = store
            .save(draft)
            .expect_err("a caller-supplied id on a new nickname must be refused");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax, got {err:?}"
        );
        assert!(
            err.to_string().contains("store-assigned"),
            "the refusal must explain that ids are store-assigned, got {err}"
        );
        assert!(
            store.list().expect("list").is_empty(),
            "a refused save must not persist anything"
        );
    }

    #[test]
    fn saved_ids_are_unique_across_records() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "a.example")).expect("save one");
        store.save(sample("two", "b.example")).expect("save two");
        let listed = store.list().expect("list");
        assert_eq!(listed.len(), 2);
        assert!(!listed[0].id.is_empty() && !listed[1].id.is_empty());
        assert_ne!(
            listed[0].id, listed[1].id,
            "two records must not share an id: {listed:?}"
        );
    }

    #[test]
    fn delete_removes_existing_entry() {
        let (_dir, store) = temp_store();
        store.save(sample("keep", "a.example")).expect("save keep");
        store.save(sample("drop", "b.example")).expect("save drop");
        store.delete("drop").expect("delete");

        let nicknames: Vec<_> = store
            .list()
            .expect("list")
            .into_iter()
            .map(|c| c.nickname)
            .collect();
        assert_eq!(nicknames, vec!["keep".to_owned()]);
    }

    #[test]
    fn delete_unknown_nickname_returns_not_found() {
        let (_dir, store) = temp_store();
        store.save(sample("only", "h.example")).expect("save");
        let err = store
            .delete("missing")
            .expect_err("unknown nickname must fail");
        match err {
            CoreError::ConnectionsNotFound(name) => assert_eq!(name, "missing"),
            other => panic!("expected ConnectionsNotFound, got {other:?}"),
        }
    }

    #[test]
    fn additional_remote_protocols_separate_cleartext_and_token_accounts() {
        use quickthorn_api::TransferProtocol::*;
        let keys = [
            Ftp,
            Ftps,
            ImplicitFtps,
            WebDav {
                unencrypted: false,
                bearer: true,
            },
            WebDav {
                unencrypted: true,
                bearer: true,
            },
            WebDav {
                unencrypted: false,
                bearer: false,
            },
        ]
        .map(|p| ConnectionKind::Transfer(p).account("alice", "host", 123, "/"));
        assert_eq!(
            keys.iter().collect::<std::collections::HashSet<_>>().len(),
            keys.len()
        );
    }

    #[test]
    fn additional_remote_protocols_round_trip_and_refuse_downgrades() {
        let (_dir, store) = temp_store();
        let data = r#"version = 1
[[connection]]
id = "alpha"
nickname = "Secure"
kind = "ftps"
host = "example.org"
username = "alice"
tls_mode = "implicit"
[[connection]]
id = "beta"
nickname = "Cloud"
kind = "webdav"
host = "example.org"
username = "alice"
base_path = "/dav/Team Documents"
bearer = true
"#;
        fs::write(store.path(), data).unwrap();
        let records = store.list().unwrap();
        assert_eq!(records[0].effective_port(), 990);
        assert_eq!(records[1].effective_port(), 443);
        store.rename("alpha", "Work").unwrap();
        let text = fs::read_to_string(store.path()).unwrap();
        assert!(
            text.contains("implicit")
                && text.contains("/dav/Team Documents")
                && text.contains("bearer = true")
        );
        assert_eq!(store.get_by_id("beta").unwrap(), records[1]);
        for invalid in [
            data.replace("implicit", "none"),
            data.replace("example.org", "alice:password@bad.host"),
            data.replace("/dav/", "/../"),
            data.replace("bearer = true", "token = 'secret'"),
        ] {
            fs::write(store.path(), invalid).unwrap();
            assert!(store.list().is_err());
        }
    }

    #[test]
    fn unknown_kind_on_load_returns_typed_kind_error() {
        let (_dir, store) = temp_store();
        let source = r#"
[[connection]]
nickname = "nfs-share"
kind = "nfs"
host = "nas.local"
port = 2049
username = "user"
"#;
        fs::write(store.path(), source).expect("write");
        let err = store.list().expect_err("unknown kind must fail");
        match err {
            CoreError::ConnectionsKind { kind } => assert_eq!(kind, "nfs"),
            other => panic!("expected ConnectionsKind, got {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(store.path()).expect("store readable"),
            source,
            "an unknown kind must not be migrated or overwritten"
        );
        assert!(
            !backup_path(&store).exists(),
            "an unknown kind must not publish a backup"
        );
    }

    #[test]
    fn duplicate_nicknames_in_file_fail_loud() {
        let (_dir, store) = temp_store();
        fs::write(
            store.path(),
            r#"
[[connection]]
nickname = "dup"
kind = "sftp"
host = "a.example"
port = 22
username = "u"

[[connection]]
nickname = "dup"
kind = "sftp"
host = "b.example"
port = 22
username = "u"
"#,
        )
        .expect("write");
        let err = store.list().expect_err("duplicate nicknames must fail");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax for duplicates, got {err:?}"
        );
    }

    #[test]
    fn default_path_ends_with_connections_toml() {
        let path = default_path().expect("data_dir resolves on CI/dev hosts");
        assert_eq!(
            path.file_name().and_then(|s| s.to_str()),
            Some("connections.toml")
        );
    }

    #[test]
    fn get_returns_saved_connection_by_nickname() {
        let (_dir, store) = temp_store();
        store.save(sample("nas", "nas.local")).expect("save");
        let got = store.get("nas").expect("get");
        assert_eq!(got.nickname, "nas");
        assert_eq!(got.host, "nas.local");
        assert_eq!(got.port, 22);
        assert_eq!(got.username, "user");
        assert_eq!(got.remote_root.as_deref(), Some("/media"));
        assert!(got.auto_reconnect);
        assert!(!got.id.is_empty());
    }

    #[test]
    fn legacy_store_migrates_to_stable_ids_with_backup() {
        let (_dir, store) = temp_store();
        let legacy = legacy_source("nas.local");
        fs::write(store.path(), &legacy).expect("seed legacy store");

        let listed = store.list().expect("legacy store must migrate, not fail");
        assert_eq!(listed.len(), 1, "migration must keep the record");
        assert!(
            !listed[0].id.is_empty(),
            "migration must allocate an opaque id, got {listed:?}"
        );

        let migrated = fs::read_to_string(store.path()).expect("read migrated store");
        assert_eq!(
            record_ids(&migrated),
            vec![listed[0].id.clone()],
            "the migrated file must persist exactly the allocated id, got:\n{migrated}"
        );
        assert!(
            migrated.contains(&format!("version = {CURRENT_VERSION}")),
            "migration must stamp the schema version, got:\n{migrated}"
        );
        assert!(
            migrated.contains("nickname = \"nas-media\"")
                && migrated.contains("host = \"nas.local\"")
                && migrated.contains("port = 22")
                && migrated.contains("username = \"user\"")
                && migrated.contains("remote_root = \"/media\"")
                && migrated.contains("auto_reconnect = true"),
            "migration must preserve every legacy field, got:\n{migrated}"
        );

        let backup = backup_path(&store);
        assert_eq!(
            fs::read_to_string(&backup).expect("pre-migration backup must exist"),
            legacy,
            "the backup must hold the exact pre-migration bytes"
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("read store"),
            migrated,
            "the backup must not replace the migrated store"
        );
    }

    #[test]
    fn second_read_keeps_the_migrated_id_without_a_new_backup() {
        let (_dir, store) = temp_store();
        fs::write(store.path(), legacy_source("nas.local")).expect("seed legacy store");

        let first = store.list().expect("first list migrates");
        let backup_bytes =
            fs::read(backup_path(&store)).expect("backup published on first migration");
        let second = store.list().expect("second list reads the migrated store");

        assert_eq!(
            first[0].id, second[0].id,
            "re-reading must keep the migrated id stable"
        );
        assert_eq!(
            fs::read(backup_path(&store)).expect("backup still readable"),
            backup_bytes,
            "an identical backup must be reused, not rewritten"
        );
    }

    /// The legacy store reads cleanly, but the atomic write cannot stage: the
    /// staged temp sibling path is occupied by a directory, so `File::create`
    /// fails. The failure therefore lands **after** a successful legacy read and
    /// **before** any backup or rename, which is the real "migration write
    /// fails" shape the spec requires.
    #[test]
    fn failed_migration_write_keeps_the_legacy_store() {
        let (_dir, store) = temp_store();
        let legacy = legacy_source("nas.local");
        fs::write(store.path(), &legacy).expect("seed legacy store");
        let staged = store.path().with_file_name("connections.toml.tmp");
        fs::create_dir(&staged).expect("occupy the staged temp path with a directory");

        let err = store
            .list()
            .expect_err("a failed atomic write must be a typed error");
        assert!(
            matches!(err, CoreError::ConnectionsIo(_)),
            "expected ConnectionsIo, got {err:?}"
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("legacy store still readable"),
            legacy,
            "a failed migration must leave the original legacy records recoverable"
        );
        assert!(
            !backup_path(&store).exists(),
            "no backup may be published for a store that was never migrated"
        );
        assert!(
            staged.is_dir(),
            "the blocked staged path must not have been replaced by a store file"
        );
    }

    #[test]
    fn differing_existing_backup_is_refused_without_overwriting() {
        let (_dir, store) = temp_store();
        let legacy = legacy_source("nas.local");
        fs::write(store.path(), &legacy).expect("seed legacy store");
        let old_backup = legacy_source("older.example");
        fs::write(backup_path(&store), &old_backup).expect("seed differing backup");

        let err = store
            .list()
            .expect_err("a differing pre-migration backup must be refused");
        assert!(
            matches!(err, CoreError::ConnectionsIo(_)),
            "expected ConnectionsIo, got {err:?}"
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("legacy store readable"),
            legacy,
            "a refused migration must not overwrite the legacy store"
        );
        assert_eq!(
            fs::read_to_string(backup_path(&store)).expect("existing backup readable"),
            old_backup,
            "a differing backup must never be overwritten"
        );
    }

    #[test]
    fn unknown_schema_version_is_rejected_without_overwriting() {
        let (_dir, store) = temp_store();
        let source = "version = 99\n\n[[connection]]\nid = \"c1\"\nnickname = \"n\"\nkind = \"sftp\"\nhost = \"h\"\n";
        fs::write(store.path(), source).expect("write");

        let err = store
            .list()
            .expect_err("a newer schema version must fail visibly");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax, got {err:?}"
        );
        assert!(
            err.to_string().contains("version"),
            "the error should name the schema version, got {err}"
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("store readable"),
            source,
            "an unknown schema version must not be overwritten"
        );
    }

    #[test]
    fn duplicate_ids_fail_loud_without_overwriting() {
        let (_dir, store) = temp_store();
        let source = r#"
version = 1

[[connection]]
id = "c-duplicate"
nickname = "one"
kind = "sftp"
host = "a.example"

[[connection]]
id = "c-duplicate"
nickname = "two"
kind = "sftp"
host = "b.example"
"#;
        fs::write(store.path(), source).expect("write");

        let err = store.list().expect_err("duplicate ids must fail");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax, got {err:?}"
        );
        assert!(
            err.to_string().contains("duplicate connection id"),
            "the error should name the duplicate id, got {err}"
        );
        assert_eq!(
            fs::read_to_string(store.path()).expect("store readable"),
            source,
            "a rejected document must not be rewritten"
        );
        assert!(
            !backup_path(&store).exists(),
            "a rejected document must not publish a backup"
        );
    }

    #[test]
    fn migrated_smb_record_keeps_share_and_startup_preference() {
        let (_dir, store) = temp_store();
        let source = r#"
[[connection]]
nickname = "media"
kind = "smb"
host = "atheneum"
share = "multimedia"
auto_reconnect = true
"#;
        fs::write(store.path(), source).expect("seed legacy smb record");

        let listed = store.list().expect("legacy SMB store must migrate");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].share.as_deref(), Some("multimedia"));
        assert!(listed[0].auto_reconnect);
        assert_eq!(listed[0].host, "atheneum");

        let migrated = fs::read_to_string(store.path()).expect("read store");
        assert!(
            migrated.contains("share = \"multimedia\"")
                && migrated.contains("auto_reconnect = true"),
            "migration must preserve the share and start preference, got:\n{migrated}"
        );
        assert!(
            !migrated.contains("password"),
            "migration must not introduce secrets, got:\n{migrated}"
        );
    }

    // --- Explicit stable-ID mutation API (workspace-network-connections 2.2)

    /// The id-of-nickname helper the mutation tests address records with.
    fn id_of(store: &ConnectionStore, nickname: &str) -> String {
        store.get(nickname).expect("seeded record").id
    }

    /// Re-read the store *from disk* and return the record the id addresses.
    /// Every mutation guard asserts through this, so a handler that only
    /// updates an in-memory copy cannot pass.
    fn reloaded(store: &ConnectionStore, id: &str) -> SavedConnection {
        ConnectionStore::at(store.path())
            .list()
            .expect("re-read the persisted store")
            .into_iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("record `{id}` missing from the persisted store"))
    }

    #[test]
    fn create_assigns_a_fresh_id_and_persists_the_record() {
        let (_dir, store) = temp_store();
        store.save(sample("existing", "old.example")).expect("seed");
        let existing_id = id_of(&store, "existing");

        let created = store
            .create(sample("fresh", "new.example"))
            .expect("create a new nickname");
        assert!(
            !created.id.is_empty(),
            "create must assign a persisted id, got {created:?}"
        );
        assert_ne!(
            created.id, existing_id,
            "create must allocate a fresh id, not reuse one"
        );

        let on_disk = reloaded(&store, &created.id);
        assert_eq!(on_disk.nickname, "fresh");
        assert_eq!(on_disk.host, "new.example");
        assert_eq!(on_disk.port, 22);
        assert_eq!(on_disk.username, "user");
        assert_eq!(on_disk.remote_root.as_deref(), Some("/media"));
        assert!(on_disk.auto_reconnect);
        assert_eq!(
            store.list().expect("list"),
            vec![reloaded(&store, &existing_id), on_disk.clone(),],
            "create must append without disturbing the existing record"
        );
    }

    /// A stored id is not a draft: `create` refuses it the same way legacy
    /// `save` does, so a later lookup by that id cannot address a record the
    /// caller never wrote.
    #[test]
    fn create_refuses_a_caller_supplied_id() {
        let (_dir, store) = temp_store();
        let draft = sample("fresh", "new.example").with_id("c0123456789abcdef");

        let err = store
            .create(draft)
            .expect_err("create must not accept a caller-supplied id");
        assert!(
            matches!(err, CoreError::ConnectionsSyntax(_)),
            "expected ConnectionsSyntax, got {err:?}"
        );
        assert!(
            store.list().expect("list").is_empty(),
            "a refused create must not persist anything"
        );
    }

    #[test]
    fn create_refuses_an_existing_nickname_instead_of_upserting() {
        let (_dir, store) = temp_store();
        store.save(sample("taken", "old.example")).expect("seed");
        let taken_id = id_of(&store, "taken");

        let err = store
            .create(sample("taken", "new.example"))
            .expect_err("an existing nickname must be refused, not upserted");
        match err {
            CoreError::ConnectionsNicknameTaken(nickname) => assert_eq!(nickname, "taken"),
            other => panic!("expected ConnectionsNicknameTaken, got {other:?}"),
        }

        let on_disk = reloaded(&store, &taken_id);
        assert_eq!(
            on_disk.host, "old.example",
            "a refused create must leave the existing record untouched"
        );
        assert_eq!(
            store.list().expect("list").len(),
            1,
            "a refused create must not add a record"
        );
    }

    #[test]
    fn create_nickname_collision_is_case_sensitive() {
        let (_dir, store) = temp_store();
        store.save(sample("nas", "old.example")).expect("seed");

        let created = store
            .create(sample("NAS", "new.example"))
            .expect("a differently cased nickname is a different nickname");
        assert_eq!(created.nickname, "NAS");
        assert_eq!(
            store.list().expect("list").len(),
            2,
            "case must not be folded when checking nickname uniqueness"
        );
    }

    #[test]
    fn update_by_id_changes_only_the_addressed_record_and_persists_it() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "one.example")).expect("seed one");
        store.save(sample("two", "two.example")).expect("seed two");
        let one_id = id_of(&store, "one");
        let two_id = id_of(&store, "two");
        let two_before = reloaded(&store, &two_id);

        let mut patched = reloaded(&store, &one_id);
        patched.host = "one-new.example".to_owned();
        patched.port = 2222;
        patched.remote_root = Some("/srv".to_owned());
        patched.auto_reconnect = false;
        store.update(&one_id, patched).expect("update by id");

        let on_disk = reloaded(&store, &one_id);
        assert_eq!(on_disk.host, "one-new.example");
        assert_eq!(on_disk.port, 2222);
        assert_eq!(on_disk.remote_root.as_deref(), Some("/srv"));
        assert!(!on_disk.auto_reconnect);
        assert_eq!(on_disk.id, one_id, "update must never churn the id");
        assert_eq!(
            reloaded(&store, &two_id),
            two_before,
            "update must leave every other record byte-identical"
        );
    }

    #[test]
    fn update_by_id_refuses_a_collision_with_a_different_record() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "one.example")).expect("seed one");
        store.save(sample("two", "two.example")).expect("seed two");
        let one_id = id_of(&store, "one");
        let two_id = id_of(&store, "two");

        let mut patched = reloaded(&store, &one_id);
        patched.nickname = "two".to_owned();
        let err = store
            .update(&one_id, patched)
            .expect_err("a nickname owned by another record must be refused");
        assert!(
            matches!(err, CoreError::ConnectionsNicknameTaken(ref nickname) if nickname == "two"),
            "expected ConnectionsNicknameTaken(two), got {err:?}"
        );

        assert_eq!(
            reloaded(&store, &one_id).nickname,
            "one",
            "a refused update must not rewrite the addressed record"
        );
        assert_eq!(
            reloaded(&store, &two_id).nickname,
            "two",
            "a refused update must not touch the colliding record"
        );
    }

    /// Renaming a record to the nickname it already has is a no-op, not a
    /// collision with itself.
    #[test]
    fn update_by_id_accepts_its_own_nickname_unchanged() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "one.example")).expect("seed");
        let one_id = id_of(&store, "one");

        let mut same = reloaded(&store, &one_id);
        same.host = "moved.example".to_owned();
        store
            .update(&one_id, same)
            .expect("keeping the record's own nickname is not a collision");

        let on_disk = reloaded(&store, &one_id);
        assert_eq!(on_disk.nickname, "one");
        assert_eq!(on_disk.host, "moved.example");
    }

    #[test]
    fn update_by_unknown_id_is_a_typed_not_found() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "one.example")).expect("seed");

        let err = store
            .update("c-missing", sample("one", "elsewhere.example"))
            .expect_err("an unknown id must fail");
        match err {
            CoreError::ConnectionsIdNotFound(id) => assert_eq!(id, "c-missing"),
            other => panic!("expected ConnectionsIdNotFound, got {other:?}"),
        }
        assert_eq!(
            reloaded(&store, &id_of(&store, "one")).host,
            "one.example",
            "an unknown-id update must not write anything"
        );
    }

    #[test]
    fn rename_changes_only_the_label_and_keeps_every_other_field() {
        let (_dir, store) = temp_store();
        store.save(sample("nas-media", "nas.local")).expect("seed");
        let id = id_of(&store, "nas-media");
        let before = reloaded(&store, &id);

        store.rename(&id, "renamed").expect("rename by id");

        let after = reloaded(&store, &id);
        assert_eq!(after.nickname, "renamed", "rename must change the label");
        assert_eq!(
            after,
            SavedConnection {
                nickname: "renamed".to_owned(),
                ..before.clone()
            },
            "rename must change nothing but the nickname"
        );
        assert_eq!(after.id, id, "rename must retain the stable id");
        assert_eq!(after.host, "nas.local");
        assert_eq!(after.port, 22);
        assert_eq!(after.username, "user");
        assert_eq!(after.remote_root.as_deref(), Some("/media"));
        assert!(after.auto_reconnect, "rename must keep the startup choice");
    }

    #[test]
    fn rename_refuses_a_nickname_owned_by_a_different_record() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "one.example")).expect("seed one");
        store.save(sample("two", "two.example")).expect("seed two");
        let one_id = id_of(&store, "one");
        let two_id = id_of(&store, "two");

        let err = store
            .rename(&one_id, "two")
            .expect_err("renaming onto another record's nickname must be refused");
        match err {
            CoreError::ConnectionsNicknameTaken(nickname) => assert_eq!(nickname, "two"),
            other => panic!("expected ConnectionsNicknameTaken, got {other:?}"),
        }

        assert_eq!(
            reloaded(&store, &one_id).nickname,
            "one",
            "a refused rename must leave the addressed label alone"
        );
        assert_eq!(
            reloaded(&store, &two_id).nickname,
            "two",
            "a refused rename must leave the other record alone"
        );
    }

    #[test]
    fn rename_to_the_same_nickname_is_allowed() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "one.example")).expect("seed");
        let id = id_of(&store, "one");

        store
            .rename(&id, "one")
            .expect("renaming a record to its own nickname is not a collision");
        assert_eq!(reloaded(&store, &id).nickname, "one");
    }

    #[test]
    fn rename_by_unknown_id_is_a_typed_not_found() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "one.example")).expect("seed");

        let err = store
            .rename("c-missing", "renamed")
            .expect_err("an unknown id must fail");
        match err {
            CoreError::ConnectionsIdNotFound(id) => assert_eq!(id, "c-missing"),
            other => panic!("expected ConnectionsIdNotFound, got {other:?}"),
        }
        assert_eq!(reloaded(&store, &id_of(&store, "one")).nickname, "one");
    }

    #[test]
    fn forget_removes_only_the_addressed_record() {
        let (_dir, store) = temp_store();
        store
            .save(sample("keep", "keep.example"))
            .expect("seed keep");
        store
            .save(sample("drop", "drop.example"))
            .expect("seed drop");
        let keep_id = id_of(&store, "keep");
        let drop_id = id_of(&store, "drop");
        let keep_before = reloaded(&store, &keep_id);

        store.forget(&drop_id).expect("forget by id");

        let listed = ConnectionStore::at(store.path())
            .list()
            .expect("re-read the persisted store");
        assert_eq!(
            listed,
            vec![keep_before],
            "forget must leave exactly the other record, reloaded from disk"
        );
        assert!(
            store.get("drop").is_err(),
            "the forgotten nickname must no longer resolve"
        );
        assert_eq!(
            store.get("keep").expect("kept record").id,
            keep_id,
            "forget must not churn the surviving record's id"
        );
    }

    /// The `Aliases` scenario at store level: two names, one endpoint;
    /// forgetting one keeps the other. The endpoint identity
    /// (`ep:sftp:...`) is derived from host/port/username, so the survivor
    /// still resolves to the very same mount/credential account.
    #[test]
    fn forget_one_alias_keeps_the_other_with_the_same_endpoint() {
        let (_dir, store) = temp_store();
        store.save(sample("alias-a", "nas.local")).expect("seed a");
        store.save(sample("alias-b", "nas.local")).expect("seed b");
        let a_id = id_of(&store, "alias-a");
        let b_id = id_of(&store, "alias-b");

        store.forget(&a_id).expect("forget one alias");

        let listed = ConnectionStore::at(store.path())
            .list()
            .expect("re-read the persisted store");
        assert_eq!(listed.len(), 1, "exactly the other alias must remain");
        assert_eq!(listed[0].nickname, "alias-b");
        assert_eq!(listed[0].id, b_id);
        assert_eq!(
            (
                listed[0].host.as_str(),
                listed[0].port,
                listed[0].username.as_str()
            ),
            ("nas.local", 22, "user"),
            "the surviving alias must still name the identical endpoint"
        );
    }

    #[test]
    fn forget_by_unknown_id_is_a_typed_not_found() {
        let (_dir, store) = temp_store();
        store.save(sample("one", "one.example")).expect("seed");

        let err = store
            .forget("c-missing")
            .expect_err("an unknown id must fail");
        match err {
            CoreError::ConnectionsIdNotFound(id) => assert_eq!(id, "c-missing"),
            other => panic!("expected ConnectionsIdNotFound, got {other:?}"),
        }
        assert_eq!(
            store.list().expect("list").len(),
            1,
            "an unknown-id forget must not remove anything"
        );
    }

    /// Runtime integrity: every mutation must be readable from a *fresh*
    /// store over the same path, so a mutation that never reached the disk
    /// cannot pass.
    #[test]
    fn mutations_survive_a_reload_from_disk() {
        let (_dir, store) = temp_store();
        let created = store
            .create(sample("first", "first.example"))
            .expect("create");

        let replayed = ConnectionStore::at(store.path());
        let listed = replayed.list().expect("reload");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, created.id);
        assert_eq!(listed[0].host, "first.example");
        assert!(
            fs::read_to_string(store.path())
                .expect("read toml")
                .contains("nickname = \"first\""),
            "create must persist the record to disk, not only in memory"
        );
    }

    // --- Restart, interrupted-migration and documentation proofs (task 2.3)

    /// Exact bytes of a legacy document (no `version`, no record `id`): one
    /// SFTP and one SMB record whose endpoint fields differ from every default
    /// a freshly built record carries, so a migration that dropped or
    /// defaulted one cannot pass.
    fn legacy_document() -> String {
        r#"
[[connection]]
nickname = "nas-media"
kind = "sftp"
host = "nas.local"
port = 2222
username = "user"
remote_root = "/media"
auto_reconnect = true

[[connection]]
nickname = "media"
kind = "smb"
host = "atheneum"
share = "multimedia"
"#
        .to_owned()
    }

    /// Path of a file checked in beside the crate (`examples/`, `docs/`).
    fn crate_file(relative: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(relative)
    }

    /// A legacy store migrates once; a *fresh* store over the same path (the
    /// shape a restarted process takes) must return the same ids and the same
    /// endpoint fields, and must not rewrite the migrated bytes or the backup.
    #[test]
    fn legacy_store_restart_keeps_the_same_ids_and_endpoint_fields() {
        let (_dir, store) = temp_store();
        let legacy = legacy_document();
        fs::write(store.path(), &legacy).expect("seed legacy store");

        let first = store.list().expect("first open migrates the legacy store");
        assert_eq!(
            first.len(),
            2,
            "migration must keep both records: {first:?}"
        );
        assert!(
            first.iter().all(|record| !record.id.is_empty()),
            "migration must allocate an id per record: {first:?}"
        );
        assert_ne!(first[0].id, first[1].id, "ids must be distinct");
        let migrated_bytes = fs::read(store.path()).expect("read migrated store");

        let restarted = ConnectionStore::at(store.path());
        let second = restarted
            .list()
            .expect("a restarted process reads the migrated store");
        assert_eq!(
            second, first,
            "restart must return the same records with the same ids and endpoints"
        );

        let sftp = second
            .iter()
            .find(|record| record.nickname == "nas-media")
            .expect("sftp record");
        assert_eq!(sftp.kind, ConnectionKind::Sftp);
        assert_eq!(
            (sftp.host.as_str(), sftp.port, sftp.username.as_str()),
            ("nas.local", 2222, "user"),
            "the sftp endpoint fields must survive migration and restart"
        );
        assert_eq!(sftp.remote_root.as_deref(), Some("/media"));
        assert!(
            sftp.auto_reconnect,
            "the startup choice must survive restart"
        );
        let smb = second
            .iter()
            .find(|record| record.nickname == "media")
            .expect("smb record");
        assert_eq!(smb.kind, ConnectionKind::Smb);
        assert_eq!(smb.host, "atheneum");
        assert_eq!(smb.share.as_deref(), Some("multimedia"));
        assert!(!smb.auto_reconnect, "an omitted startup flag must stay off");

        assert_eq!(
            record_ids(&String::from_utf8(migrated_bytes.clone()).expect("utf-8")),
            first
                .iter()
                .map(|record| record.id.clone())
                .collect::<Vec<_>>(),
            "the persisted ids must be exactly what the restart returned"
        );
        assert_eq!(
            fs::read(store.path()).expect("read store"),
            migrated_bytes,
            "a restart must not rewrite the migrated store"
        );
        assert_eq!(
            fs::read(backup_path(&store)).expect("backup readable"),
            legacy.as_bytes(),
            "the pre-migration backup must survive the restart"
        );
    }

    /// A store this build wrote is read back unchanged by a fresh store: the
    /// versioned restart shape needs no migration and publishes no backup.
    #[test]
    fn versioned_store_restart_keeps_the_same_ids_and_endpoint_fields() {
        let (_dir, store) = temp_store();
        let sftp = store
            .create(sample("nas-media", "nas.local"))
            .expect("create sftp record");
        let smb = store
            .create(SavedConnection {
                id: String::new(),
                nickname: "media".to_owned(),
                kind: ConnectionKind::Smb,
                host: "atheneum".to_owned(),
                port: 0,
                username: String::new(),
                remote_root: None,
                share: Some("multimedia".to_owned()),
                auto_reconnect: false,
                auth: Default::default(),
            })
            .expect("create smb record");
        let before = store.list().expect("list before restart");

        let after = ConnectionStore::at(store.path())
            .list()
            .expect("a restarted process reads the versioned store");
        assert_eq!(after, before, "restart must not change any record");
        assert_eq!(
            after
                .iter()
                .map(|record| record.id.clone())
                .collect::<Vec<_>>(),
            vec![sftp.id, smb.id],
            "restart must return the persisted ids in file order"
        );
        assert!(
            !backup_path(&store).exists(),
            "a versioned store needs no pre-migration backup"
        );
    }

    /// The atomic replacement can fail *after* the staged document and the
    /// pre-migration backup were both written: the rename target is occupied by
    /// a non-empty directory, which `rename(2)` refuses to replace. Nothing may
    /// be installed over the target, the staged sibling must be cleaned up, and
    /// the published backup must already hold the exact legacy bytes so the
    /// records stay recoverable.
    ///
    /// `list()` cannot reach this state through its public path (its own read
    /// needs the target to be a file), so the fixture drives the exact private
    /// steps `list()` performs: parse the legacy source, then write it with the
    /// backup.
    #[test]
    fn failed_migration_rename_after_stage_and_backup_leaves_no_partial_store() {
        let (dir, store) = temp_store();
        let target = store.path().to_path_buf();
        let legacy = legacy_document();
        // The exact bytes the migration read from disk; they must be neither
        // rewritten nor lost when the replacement is refused.
        let legacy_file = dir.path().join("legacy-read.toml");
        fs::write(&legacy_file, &legacy).expect("seed the legacy source");

        fs::create_dir(&target).expect("occupy the rename target with a directory");
        fs::write(target.join("occupant"), b"keep").expect("make the target non-empty");

        let parsed = parse_connections_toml(&legacy).expect("legacy document parses");
        assert!(parsed.needs_migration, "fixture must require migration");
        let err = write_connections_toml_with_legacy(&target, &parsed.connections, Some(&legacy))
            .expect_err("a refused rename must surface a typed error");
        assert!(
            matches!(err, CoreError::ConnectionsIo(_)),
            "expected ConnectionsIo, got {err:?}"
        );

        let staged = target.with_file_name("connections.toml.tmp");
        assert!(
            !staged.exists(),
            "the staged sibling must be cleaned up after a refused rename"
        );
        assert_eq!(
            fs::read(backup_path(&store)).expect("the backup is published before the rename"),
            legacy.as_bytes(),
            "the published backup must hold the exact legacy bytes"
        );
        assert!(
            target.is_dir(),
            "a refused rename must not install a partial store over the target"
        );
        assert_eq!(
            fs::read(target.join("occupant")).expect("occupant readable"),
            b"keep",
            "the occupied target must be left untouched"
        );
        assert_eq!(
            fs::read(&legacy_file).expect("legacy source readable"),
            legacy.as_bytes(),
            "the legacy source bytes must be untouched"
        );

        // Recoverability: with the target free again the same legacy bytes
        // migrate successfully and the already-published backup is reused.
        fs::remove_dir_all(&target).expect("free the target");
        fs::write(&target, &legacy).expect("restore the legacy store");
        let recovered = ConnectionStore::at(&target)
            .list()
            .expect("the interrupted migration must be retryable");
        assert_eq!(recovered.len(), 2, "the retry must recover both records");
        assert!(
            recovered.iter().all(|record| !record.id.is_empty()),
            "the retry must allocate ids: {recovered:?}"
        );
        assert_eq!(
            fs::read(backup_path(&store)).expect("backup readable"),
            legacy.as_bytes(),
            "the retry must reuse the identical published backup"
        );
        assert!(
            fs::read_to_string(&target)
                .expect("migrated store readable")
                .contains(&format!("version = {CURRENT_VERSION}")),
            "the retry must install the versioned document"
        );
    }

    /// The checked-in example is a loader fixture, not prose: it must parse
    /// through the real parser, already carry the current schema (so reading it
    /// never rewrites the file) and document the pre-migration backup.
    #[test]
    fn checked_in_example_schema_parses_through_the_loader() {
        let path = crate_file("examples/connections.example.toml");
        let source = fs::read_to_string(&path).expect("the checked-in example must exist");
        let parsed = parse_connections_toml(&source).expect("the example must parse");
        assert!(
            !parsed.needs_migration,
            "the example must already be current schema (version + ids); reading it must not rewrite it"
        );
        assert_eq!(parsed.connections.len(), 2);
        let ids: HashSet<&str> = parsed
            .connections
            .iter()
            .map(|record| record.id.as_str())
            .collect();
        assert_eq!(ids.len(), 2, "example ids must be distinct and non-empty");
        assert!(ids.iter().all(|id| !id.is_empty()));
        let smb = parsed
            .connections
            .iter()
            .find(|record| record.kind == ConnectionKind::Smb)
            .expect("the example must keep an SMB record");
        assert_eq!(smb.share.as_deref(), Some("multimedia"));
        assert!(
            source.contains(&format!("version = {CURRENT_VERSION}")),
            "the example must carry the schema version"
        );
        assert!(
            source.contains("connections.toml.v1.bak"),
            "the example must document the pre-migration backup"
        );
    }

    /// The saved-connections section must document the versioned schema, the
    /// `.v1.bak` backup and the downgrade limit, so an operator going back to
    /// an older build knows the edits made after the upgrade are lost rather
    /// than silently discarded.
    #[test]
    fn running_quickthorn_documents_the_versioned_store_backup_and_downgrade_limit() {
        let docs = fs::read_to_string(crate_file("../../docs/running-quickthorn.md"))
            .expect("docs/running-quickthorn.md must exist");
        let section = docs
            .split_once("### Saved connections")
            .expect("running-quickthorn.md must keep its Saved connections section")
            .1;
        let section = section
            .split_once("\n### ")
            .map_or(section, |(section, _)| section);
        assert!(
            section.contains(&format!("version = {CURRENT_VERSION}")),
            "the saved-connections section must show the versioned schema"
        );
        assert!(
            section.contains("id = \"") && section.contains("opaque"),
            "the section must document the stable opaque record id"
        );
        assert!(
            section.contains("connections.toml.v1.bak"),
            "the section must document the pre-migration backup path"
        );
        assert!(
            section.contains("restor") && (section.contains("lose") || section.contains("loss")),
            "the section must bound the downgrade: restoring the backup loses post-upgrade edits"
        );
    }
}
