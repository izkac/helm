//! [`SftpProvider`]: a [`VfsProvider`] over SFTP (`russh` / `russh-sftp`).
//!
//! Browse/read plus write with staging+rename atomic publish (same
//! `.quickthorn-staging.` contract as [`crate::LocalProvider`]). `VfsProvider` is
//! synchronous (ADR-0005); async russh I/O is driven on a dedicated
//! multi-thread tokio runtime owned by the shared [`crate::SftpConnection`].

use std::ffi::OsStr;
use std::io::SeekFrom;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use quickthorn_platform::file_attrs::FileFacts;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio::time::timeout;

/// Bound for a single chunk/flush/close/rename await so a dead session surfaces
/// `Timeout` (reconnectable) instead of hanging on `write_nowait` acks.
const SFTP_CHUNK_IO_TIMEOUT: Duration = Duration::from_secs(10);

/// How much written data may wait for the server's confirmation. Quickthorn keeps a
/// copy of it, so a dropped connection can send it again. Each confirmation
/// may also make the server write to disk, so it must not come too often.
const WRITE_WINDOW: usize = 8 * 1024 * 1024;

/// Counter for unique rename-aside temporary names within this process.
static RENAME_ASIDE_COUNTER: AtomicU64 = AtomicU64::new(0);

use crate::error::{Result, VfsError};
use crate::local_write::{is_staging_name, staging_basename, staging_prefix_for};
use crate::name::VfsName;
use crate::provider::{
    unsupported, Capabilities, CheckVerdict, DeleteMode, DirEntry, EntryAttributes, FileType,
    ListOptions, ListingStream, Metadata, ReadHandle, ReadSource, RenameOptions,
    SetAttributesRequest, StagedCheck, StagingTag, TargetKind, VfsProvider, WriteHandle,
    WriteOptions, WriteSink,
};
use crate::sftp_conn::{is_reconnectable, SftpConnectOptions, SftpConnection};
use crate::vpath::VPath;

/// SFTP-backed [`VfsProvider`] supporting browse plus write-side mutations.
///
/// Writes stage beside the destination under `.quickthorn-staging.*` and rename into
/// place on `finish` (`atomic_publish: true`). `watch` reports
/// [`VfsError::Unsupported`].
pub struct SftpProvider {
    conn: Arc<SftpConnection>,
    remote_root: String,
}

async fn send_symlink(
    session: &SftpSession,
    openssh: bool,
    dest: &str,
    text: &str,
) -> std::result::Result<(), russh_sftp::client::error::Error> {
    if openssh {
        session.symlink(text, dest).await
    } else {
        session.symlink(dest, text).await
    }
}

#[test]
fn link_contract_draft_sftp_roundtrips_relative_text() {
    use crate::sftp_fixture::{FixtureNode, FixtureServer};
    let server = FixtureServer::start(&[
        (
            "shared",
            FixtureNode::Dir(&[("data", FixtureNode::File(b"keep"))]),
        ),
        ("out", FixtureNode::Dir(&[])),
    ]);
    let provider = server.connect_provider();
    assert!(provider.capabilities().create_symlink);
    let link = VPath::parse("/out/alias").unwrap();
    let target = crate::LinkTarget {
        path: VPath::parse("/shared/data").unwrap(),
        relative: Some("../shared/data".into()),
        staging_tag: StagingTag::new("order").unwrap(),
    };
    let created = provider
        .create_link(&link, crate::LinkKind::Symlink, &target)
        .unwrap();
    assert!(created.guard.is_none());
    assert_eq!(created.stored_target, target.relative);
    assert!(matches!(
        provider.create_link(&link, crate::LinkKind::Symlink, &target),
        Err(VfsError::AlreadyExists { .. })
    ));
    provider.conn.runtime().block_on(async {
        let guard = provider.conn.lock().await.unwrap();
        let state = SftpConnection::session_ref(&guard).unwrap();
        assert!(!state.openssh);
        assert_eq!(
            state.sftp.read_link("/out/alias").await.unwrap(),
            "../shared/data"
        );
    });
}

impl SftpProvider {
    /// Connect, authenticate with a password, and open the SFTP subsystem.
    ///
    /// Session lifecycle (including reconnect-with-backoff) lives on the shared
    /// [`SftpConnection`] handle. Read/write sinks clone the `Arc` so mid-transfer
    /// resume can reconnect without Engine API changes.
    pub fn connect(opts: SftpConnectOptions) -> Result<Self> {
        let remote_root = normalize_remote_root(&opts.remote_root);
        let conn = Arc::new(SftpConnection::connect(opts)?);
        Ok(Self { conn, remote_root })
    }

    /// Like [`Self::connect`] with an explicit reconnect backoff policy —
    /// mirrors [`SftpConnection::connect_with_policy`], for a caller (or
    /// test) that needs a non-default schedule on the shared handle.
    pub fn connect_with_policy(
        opts: SftpConnectOptions,
        policy: crate::SftpReconnectPolicy,
    ) -> Result<Self> {
        let remote_root = normalize_remote_root(&opts.remote_root);
        let conn = Arc::new(SftpConnection::connect_with_policy(opts, policy)?);
        Ok(Self { conn, remote_root })
    }

    fn remote_path(&self, path: &VPath) -> Result<String> {
        for segment in path.segments() {
            if segment.as_os_str() == OsStr::new("..") {
                return Err(VfsError::Other {
                    message: format!("path traversal segment '..' rejected in {}", path.display()),
                });
            }
        }
        if path.segments().is_empty() {
            return Ok(self.remote_root.clone());
        }
        let joined = path
            .segments()
            .iter()
            .map(VfsName::display)
            .collect::<Vec<_>>()
            .join("/");
        if self.remote_root == "/" {
            Ok(format!("/{joined}"))
        } else {
            Ok(format!(
                "{}/{joined}",
                self.remote_root.trim_end_matches('/')
            ))
        }
    }

    fn map_sftp_err(err: russh_sftp::client::error::Error, path: &VPath) -> VfsError {
        match err {
            russh_sftp::client::error::Error::Status(status) => match status.status_code {
                StatusCode::NoSuchFile => VfsError::NotFound {
                    path: path.display(),
                },
                StatusCode::PermissionDenied => VfsError::AccessDenied {
                    path: path.display(),
                },
                // SFTP has no FileAlreadyExists / DirectoryNotEmpty codes —
                // callers that need those variants probe before/after Failure.
                other => VfsError::Io {
                    message: format!("{}: SFTP {other}: {}", path.display(), status.error_message),
                },
            },
            other => VfsError::Io {
                message: format!("{}: {other}", path.display()),
            },
        }
    }

    fn map_meta(attrs: &russh_sftp::protocol::FileAttributes, name: &str) -> Metadata {
        use russh_sftp::protocol::FileType as SftpFileType;

        let remote_type = attrs.file_type();
        let file_type = match remote_type {
            SftpFileType::Dir => FileType::Dir,
            SftpFileType::Symlink => FileType::Symlink {
                // Target kind not resolved in this browse slice.
                target: None::<TargetKind>,
            },
            SftpFileType::File | SftpFileType::Other => FileType::File,
        };
        let attributes = attrs
            .permissions
            .map_or_else(EntryAttributes::default, |mode| {
                EntryAttributes::from_posix_mode(mode, matches!(remote_type, SftpFileType::File))
            });
        Metadata {
            attributes,
            object_identity: None,
            file_type,
            is_hidden: name.starts_with('.'),
            size: attrs.len(),
            mtime: attrs.mtime.map(i64::from),
            extras: None,
        }
    }
}

fn normalize_remote_root(root: &str) -> String {
    if root.is_empty() {
        return "/".to_owned();
    }
    let trimmed = root.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    }
}

#[cfg(test)]
#[path = "favorite_sftp_error_tests.rs"]
mod favorite_error_contract_tests;

impl VfsProvider for SftpProvider {
    fn kind(&self) -> crate::ProviderKind {
        crate::ProviderKind::Sftp
    }

    /// Every path under this mount shares the one connection handle, so
    /// `path` does not select between attempts — there is only ever one.
    fn recovery_attempt(&self, _path: &VPath) -> Option<crate::provider::ProviderRecoveryRef> {
        self.conn
            .observe_retry()
            .map(|obs| crate::provider::ProviderRecoveryRef {
                attempt_id: obs.attempt_id.get(),
                generation: obs.generation,
                stage: match obs.stage {
                    crate::sftp_conn::RetryStage::Connecting => {
                        crate::provider::ProviderRecoveryStage::Reconnecting
                    }
                    crate::sftp_conn::RetryStage::Backoff => {
                        crate::provider::ProviderRecoveryStage::Waiting
                    }
                },
                next_retry_in: obs.next_retry_in,
            })
    }

    fn stop_recovery_attempt(
        &self,
        _path: &VPath,
        attempt_id: u64,
    ) -> crate::provider::ProviderRecoveryOutcome {
        use crate::provider::ProviderRecoveryOutcome as Wire;
        use crate::sftp_conn::StopRetryOutcome;
        match self
            .conn
            .stop_retry(crate::sftp_conn::RetryAttemptId::from_raw(attempt_id))
        {
            StopRetryOutcome::Stopped => Wire::Stopped,
            StopRetryOutcome::AlreadyReconnected => Wire::AlreadyReconnected,
            StopRetryOutcome::AlreadyExhausted => Wire::AlreadyExhausted,
            StopRetryOutcome::AlreadyStopped => Wire::AlreadyStopped,
            StopRetryOutcome::UnknownOrStale => Wire::UnknownOrStale,
        }
    }

    /// Every path under this mount shares the one connection handle, so
    /// `path` does not select between sessions — there is only ever one.
    fn lost_provider_signal(&self, _path: &VPath) -> bool {
        self.conn.lost_provider_signal()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            metadata_no_follow: true,
            read: true,
            read_bounded_no_follow: false,
            write: true,
            mkdir: true,
            delete: true,
            rename: true,
            watch: false,
            atomic_publish: true,
            staged_readback: true,
            fast_copy: false,
            strong_mutation_proof: false,
            undo_backup: false,
            set_mtime: true,
            set_windows_attrs: false,
            create_symlink: true,
            create_hardlink: self
                .conn
                .hardlink
                .load(std::sync::atomic::Ordering::Acquire),
            create_junction: false,
            set_posix_mode: true,
        }
    }

    /// A server can join several drives, and one that refuses to rename between
    /// them only says "failure". Quickthorn cannot tell that from any other, so a folder
    /// merge copies and deletes.
    fn may_move_by_name(&self, _from: &VPath, _to: &VPath) -> bool {
        false
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> Result<ListingStream> {
        self.conn
            .run_with_reconnect(|| self.list_without_recovery(path, opts.clone()))
    }

    fn list_without_recovery(&self, path: &VPath, _opts: ListOptions) -> Result<ListingStream> {
        refuse_staging_path(path)?;
        let remote = self.remote_path(path)?;
        let entries = self.conn.runtime().block_on(async {
            let guard = self.conn.lock().await?;
            let state = SftpConnection::session_ref(&guard)?;

            // Distinguish file vs missing vs directory before opendir.
            let attrs = state
                .sftp
                .symlink_metadata(&remote)
                .await
                .map_err(|err| Self::map_sftp_err(err, path))?;
            if !attrs.is_dir() {
                return Err(VfsError::NotADirectory {
                    path: path.display(),
                });
            }

            let read_dir = state
                .sftp
                .read_dir(&remote)
                .await
                .map_err(|err| Self::map_sftp_err(err, path))?;

            let mut out = Vec::new();
            for entry in read_dir {
                let name = entry.file_name();
                if is_staging_name(OsStr::new(&name)) {
                    continue;
                }
                let meta = Self::map_meta(&entry.metadata(), &name);
                out.push(DirEntry {
                    name: VfsName::from(name),
                    metadata: meta,
                });
            }
            Ok(out)
        })?;
        Ok(ListingStream::from_entries(entries))
    }

    fn metadata(&self, path: &VPath) -> Result<Metadata> {
        self.metadata_no_follow(path)
    }

    fn metadata_no_follow(&self, path: &VPath) -> Result<Metadata> {
        refuse_staging_path(path)?;
        let remote = self.remote_path(path)?;
        self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;
                let attrs = state
                    .sftp
                    .symlink_metadata(&remote)
                    .await
                    .map_err(|err| Self::map_sftp_err(err, path))?;
                let name = path
                    .segments()
                    .last()
                    .map(VfsName::display)
                    .unwrap_or_default();
                Ok(Self::map_meta(&attrs, &name))
            })
        })
    }

    fn read(&self, path: &VPath) -> Result<ReadHandle> {
        refuse_staging_path(path)?;
        if path.segments().is_empty() {
            return Err(VfsError::IsADirectory {
                path: path.display(),
            });
        }
        let remote = self.remote_path(path)?;
        let display = path.display();
        let (file, facts) = self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;
                let attrs = state
                    .sftp
                    .symlink_metadata(&remote)
                    .await
                    .map_err(|err| Self::map_sftp_err(err, path))?;
                if attrs.is_dir() {
                    return Err(VfsError::IsADirectory {
                        path: path.display(),
                    });
                }
                // A link's own date and permissions say nothing about the file
                // behind it.
                let facts = (!attrs.is_symlink())
                    .then(|| FileFacts::on_server(attrs.mtime.map(i64::from), attrs.permissions))
                    .flatten();
                state
                    .sftp
                    .open(&remote)
                    .await
                    .map(|file| (file, facts))
                    .map_err(|err| Self::map_sftp_err(err, path))
            })
        })?;

        Ok(ReadHandle::new(Box::new(SftpReadSource {
            conn: Arc::clone(&self.conn),
            file: Mutex::new(file),
            remote_path: remote,
            path_display: display,
            offset: 0,
            facts,
        })))
    }

    fn watch(&self, path: &VPath) -> Result<crate::provider::WatchStream> {
        let _ = path;
        unsupported("watch")
    }

    fn folder_mode(&self, path: &VPath) -> Option<u32> {
        refuse_staging_path(path).ok()?;
        let remote = self.remote_path(path).ok()?;
        self.conn
            .run_with_reconnect(|| {
                self.conn.runtime().block_on(async {
                    let guard = self.conn.lock().await?;
                    let state = SftpConnection::session_ref(&guard)?;
                    let attrs = state.sftp.symlink_metadata(&remote).await;
                    let attrs = attrs.map_err(|err| Self::map_sftp_err(err, path))?;
                    let mode = attrs.permissions.filter(|_| attrs.is_dir());
                    // Zero: the server does not know.
                    Ok(mode.map(|mode| mode & 0o777).filter(|&mode| mode != 0))
                })
            })
            .ok()?
    }

    fn set_attributes(&self, path: &VPath, req: &SetAttributesRequest) -> Result<()> {
        req.validate_against(self.capabilities())?;
        let mtime_u32 = match req.mtime {
            Some(ts) => Some(u32::try_from(ts).map_err(|_| VfsError::InvalidInput {
                message: format!(
                    "SFTP modification time {ts} is outside supported u32 Unix epoch range"
                ),
            })?),
            None => None,
        };
        let atime_u32 = match req.atime {
            Some(ts) => Some(u32::try_from(ts).map_err(|_| VfsError::InvalidInput {
                message: format!("SFTP access time {ts} is outside supported u32 Unix epoch range"),
            })?),
            None => None,
        };
        refuse_staging_path(path)?;
        let remote = self.remote_path(path)?;

        self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;

                let existing = state
                    .sftp
                    .symlink_metadata(&remote)
                    .await
                    .map_err(|err| Self::map_sftp_err(err, path))?;

                if req.is_empty() {
                    return Ok(());
                }

                // SFTP v3 `SSH_FXP_SETSTAT` always follows symlinks (there is
                // no non-following `lsetstat` in SFTP v3). Refuse symlinks so
                // we never silently mutate the link target or copy link times
                // onto it.
                if existing.is_symlink() {
                    return Err(VfsError::Unsupported {
                        op: "set_attributes",
                    });
                }

                // SFTP v3 encodes atime and mtime together under ACMODTIME.
                // When only one timestamp is supplied, preserve the server's
                // existing value for the omitted field; fail closed if the
                // server did not report it rather than inventing a timestamp.
                let (final_atime, final_mtime) = match (atime_u32, mtime_u32) {
                    (Some(a), Some(m)) => (Some(a), Some(m)),
                    (Some(a), None) => {
                        let m = existing.mtime.ok_or(VfsError::Unsupported {
                            op: "set_attributes",
                        })?;
                        (Some(a), Some(m))
                    }
                    (None, Some(m)) => {
                        let a = existing.atime.ok_or(VfsError::Unsupported {
                            op: "set_attributes",
                        })?;
                        (Some(a), Some(m))
                    }
                    (None, None) => (None, None),
                };

                let attrs = russh_sftp::protocol::FileAttributes {
                    size: None,
                    uid: None,
                    user: None,
                    gid: None,
                    group: None,
                    permissions: req.posix_mode,
                    atime: final_atime,
                    mtime: final_mtime,
                };
                state
                    .sftp
                    .set_metadata(&remote, attrs)
                    .await
                    .map_err(|err| Self::map_sftp_err(err, path))?;
                Ok(())
            })
        })
    }

    fn write(&self, path: &VPath, opts: WriteOptions) -> Result<WriteHandle> {
        refuse_staging_path(path)?;
        if path.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot write over the provider root".to_owned(),
            });
        }
        let remote = self.remote_path(path)?;
        let display = path.display();
        let staging = staging_remote_path(&remote, opts.staging_tag.as_ref());
        let file = self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;

                if let Some(parent) = parent_remote_path(&remote) {
                    let parent_attrs =
                        state
                            .sftp
                            .symlink_metadata(parent)
                            .await
                            .map_err(|err| match err {
                                russh_sftp::client::error::Error::Status(status)
                                    if status.status_code == StatusCode::NoSuchFile =>
                                {
                                    VfsError::NotFound {
                                        path: parent.to_owned(),
                                    }
                                }
                                other => Self::map_sftp_err(other, path),
                            })?;
                    if !parent_attrs.is_dir() {
                        return Err(VfsError::NotADirectory {
                            path: parent.to_owned(),
                        });
                    }
                }

                match state.sftp.symlink_metadata(&remote).await {
                    Ok(attrs) if attrs.is_dir() => {
                        return Err(VfsError::IsADirectory {
                            path: path.display(),
                        });
                    }
                    Ok(_) => {}
                    Err(russh_sftp::client::error::Error::Status(status))
                        if status.status_code == StatusCode::NoSuchFile => {}
                    Err(err) => return Err(Self::map_sftp_err(err, path)),
                }

                // Exclusive create: never truncate someone else's in-flight stage.
                let file = state
                    .sftp
                    .open_with_flags(
                        &staging,
                        OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                    )
                    .await
                    .map_err(|err| Self::map_sftp_err(err, path))?;
                Ok(file)
            })
        })?;

        Ok(WriteHandle::new(Box::new(SftpWriteSink {
            conn: Arc::clone(&self.conn),
            file: Mutex::new(Some(file)),
            staging_remote: staging,
            dest_remote: remote,
            path_display: display,
            offset: 0,
            unconfirmed: Vec::new(),
            no_replace: opts.no_replace,
            facts: None,
        })))
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<()> {
        refuse_staging_path(dest)?;
        let remote = self.remote_path(dest)?;
        let Some(parent) = parent_remote_path(&remote) else {
            return Ok(());
        };
        let prefix = staging_prefix_for(tag);
        self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;
                let entries = match state.sftp.read_dir(parent).await {
                    Ok(entries) => entries,
                    Err(russh_sftp::client::error::Error::Status(status))
                        if status.status_code == StatusCode::NoSuchFile =>
                    {
                        return Ok(());
                    }
                    Err(err) => {
                        return Err(VfsError::Io {
                            message: format!(
                                "cannot scan {parent} for an incomplete write to {}: {err}",
                                dest.display()
                            ),
                        });
                    }
                };
                for entry in entries {
                    let name = entry.file_name();
                    if !name.starts_with(&prefix) {
                        continue;
                    }
                    let child = if parent == "/" {
                        format!("/{name}")
                    } else {
                        format!("{parent}/{name}")
                    };
                    match state.sftp.remove_file(&child).await {
                        Ok(()) => {}
                        Err(russh_sftp::client::error::Error::Status(status))
                            if status.status_code == StatusCode::NoSuchFile => {}
                        Err(err) => {
                            return Err(VfsError::Io {
                                message: format!(
                                    "cannot discard the incomplete write to {}: {err}",
                                    dest.display()
                                ),
                            });
                        }
                    }
                }
                Ok(())
            })
        })
    }

    fn create_link(
        &self,
        link: &VPath,
        kind: crate::LinkKind,
        target: &crate::LinkTarget,
    ) -> Result<crate::LinkCreated> {
        if !self.capabilities().supports_link(kind) {
            return Err(VfsError::Unsupported { op: "create_link" });
        }
        refuse_staging_path(link)?;
        let dest = self.remote_path(link)?;
        let source = self.remote_path(&target.path)?;
        self.conn.runtime().block_on(async {
            let guard = self.conn.lock().await?;
            let state = SftpConnection::session_ref(&guard)?;
            let session = &state.sftp;
            let meta = session
                .symlink_metadata(&source)
                .await
                .map_err(|e| Self::map_sftp_err(e, &target.path))?;
            if session.symlink_metadata(&dest).await.is_ok() {
                return Err(VfsError::AlreadyExists {
                    path: link.display(),
                });
            }
            let reply = match kind {
                crate::LinkKind::Hardlink => {
                    if !matches!(meta.file_type(), russh_sftp::protocol::FileType::File) {
                        return Err(VfsError::NotRegularFile {
                            path: target.path.display(),
                        });
                    }
                    session.hardlink(&source, &dest).await
                }
                crate::LinkKind::Symlink => {
                    let text = target.relative.as_ref().unwrap_or(&source);
                    send_symlink(session, state.openssh, &dest, text)
                        .await
                        .map(|_| true)
                }
                crate::LinkKind::Junction => {
                    return Err(VfsError::Unsupported { op: "create_link" })
                }
            };
            match reply {
                Ok(true) => Ok(crate::LinkCreated {
                    guard: None,
                    stored_target: (kind == crate::LinkKind::Symlink)
                        .then(|| target.relative.clone().unwrap_or(source)),
                }),
                Ok(false) => Err(VfsError::Unsupported { op: "create_link" }),
                Err(_) if session.symlink_metadata(&dest).await.is_ok() => {
                    Err(VfsError::AlreadyExists {
                        path: link.display(),
                    })
                }
                Err(e) => Err(Self::map_sftp_err(e, link)),
            }
        })
    }

    fn mkdir(&self, path: &VPath) -> Result<()> {
        refuse_staging_path(path)?;
        if path.segments().is_empty() {
            return Err(VfsError::AlreadyExists {
                path: path.display(),
            });
        }
        let remote = self.remote_path(path)?;
        self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;

                if let Some(parent) = parent_remote_path(&remote) {
                    let parent_attrs =
                        state
                            .sftp
                            .symlink_metadata(parent)
                            .await
                            .map_err(|err| match err {
                                russh_sftp::client::error::Error::Status(status)
                                    if status.status_code == StatusCode::NoSuchFile =>
                                {
                                    VfsError::NotFound {
                                        path: parent.to_owned(),
                                    }
                                }
                                other => Self::map_sftp_err(other, path),
                            })?;
                    if !parent_attrs.is_dir() {
                        return Err(VfsError::NotADirectory {
                            path: parent.to_owned(),
                        });
                    }
                }

                match state.sftp.create_dir(&remote).await {
                    Ok(()) => Ok(()),
                    Err(russh_sftp::client::error::Error::Status(status))
                        if status.status_code == StatusCode::Failure =>
                    {
                        // Probe: Failure is the SFTP catch-all for "already exists".
                        match state.sftp.symlink_metadata(&remote).await {
                            Ok(_) => Err(VfsError::AlreadyExists {
                                path: path.display(),
                            }),
                            Err(_) => Err(Self::map_sftp_err(
                                russh_sftp::client::error::Error::Status(status),
                                path,
                            )),
                        }
                    }
                    Err(err) => Err(Self::map_sftp_err(err, path)),
                }
            })
        })
    }

    fn delete(&self, path: &VPath, mode: DeleteMode) -> Result<()> {
        refuse_staging_path(path)?;
        if path.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot delete the provider root".to_owned(),
            });
        }
        let remote = self.remote_path(path)?;
        self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;
                delete_remote(&state.sftp, path, &remote, mode).await
            })
        })
    }

    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> Result<()> {
        refuse_staging_path(from)?;
        refuse_staging_path(to)?;
        if from.segments().is_empty() || to.segments().is_empty() {
            return Err(VfsError::InvalidInput {
                message: "cannot rename the provider root".to_owned(),
            });
        }
        if is_descendant(from, to) {
            return Err(VfsError::InvalidInput {
                message: format!(
                    "cannot move {} into its own descendant {}",
                    from.display(),
                    to.display()
                ),
            });
        }
        let remote_from = self.remote_path(from)?;
        let remote_to = self.remote_path(to)?;
        self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;

                // Same path: no-op success if source exists.
                if remote_from == remote_to {
                    state
                        .sftp
                        .symlink_metadata(&remote_from)
                        .await
                        .map(|_| ())
                        .map_err(|err| Self::map_sftp_err(err, from))?;
                    return Ok(());
                }

                let from_attrs = state
                    .sftp
                    .symlink_metadata(&remote_from)
                    .await
                    .map_err(|err| Self::map_sftp_err(err, from))?;
                if let Some(parent) = parent_remote_path(&remote_to) {
                    let parent_attrs =
                        state
                            .sftp
                            .symlink_metadata(parent)
                            .await
                            .map_err(|err| match err {
                                russh_sftp::client::error::Error::Status(status)
                                    if status.status_code == StatusCode::NoSuchFile =>
                                {
                                    VfsError::NotFound {
                                        path: parent.to_owned(),
                                    }
                                }
                                other => Self::map_sftp_err(other, to),
                            })?;
                    if !parent_attrs.is_dir() {
                        return Err(VfsError::NotADirectory {
                            path: parent.to_owned(),
                        });
                    }
                }

                let dest_exists = match state.sftp.symlink_metadata(&remote_to).await {
                    Ok(existing) => {
                        if existing.is_dir() || !opts.overwrite || from_attrs.is_dir() {
                            return Err(VfsError::AlreadyExists { path: to.display() });
                        }
                        true
                    }
                    Err(russh_sftp::client::error::Error::Status(status))
                        if status.status_code == StatusCode::NoSuchFile =>
                    {
                        false
                    }
                    Err(err) => return Err(Self::map_sftp_err(err, to)),
                };

                if dest_exists {
                    // SFTP rename does not replace; use rename-aside so a failed
                    // source→dest move can restore the original destination.
                    rename_overwrite_aside(&state.sftp, &remote_from, &remote_to, to).await
                } else {
                    state
                        .sftp
                        .rename(&remote_from, &remote_to)
                        .await
                        .map_err(|err| Self::map_sftp_err(err, to))
                }
            })
        })
    }
}

/// Publish `staging` at `dest` only if nothing is there.
///
/// SFTP v3 `SSH_FXP_RENAME` is specified to fail when the target exists
/// (OpenSSH implements it with `link` + `unlink`; only the `posix-rename`
/// extension replaces), so a plain rename is the server's own no-replace
/// publish and this never uses the rename-aside replacing path.
///
/// The destination is still probed first, and a failed rename is confirmed
/// with a second probe: the protocol reports an occupied target only as a
/// generic `SSH_FX_FAILURE`, and some servers implement plain rename with
/// replacing semantics anyway. **Documented window:** on such a server an
/// entry created between the probe and the rename is replaced; on a
/// conforming server the rename itself refuses it. Either way the staged file
/// is removed when the destination is found occupied.
async fn publish_no_replace(
    sftp: &SftpSession,
    path_display: &str,
    staging: &str,
    dest: &str,
) -> Result<()> {
    let occupied = || VfsError::AlreadyExists {
        path: path_display.to_owned(),
    };
    match sftp.symlink_metadata(dest).await {
        Ok(_) => {
            let _ = sftp.remove_file(staging).await;
            return Err(occupied());
        }
        Err(russh_sftp::client::error::Error::Status(status))
            if status.status_code == StatusCode::NoSuchFile => {}
        Err(err) => {
            // Keep staging on a transport failure so a reconnect can publish.
            let vfs_err = VfsError::Io {
                message: format!("publishing {path_display}: {err}"),
            };
            if !is_reconnectable(&vfs_err) {
                let _ = sftp.remove_file(staging).await;
            }
            return Err(vfs_err);
        }
    }

    match timeout(SFTP_CHUNK_IO_TIMEOUT, sftp.rename(staging, dest)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => {
            if sftp.symlink_metadata(dest).await.is_ok() {
                let _ = sftp.remove_file(staging).await;
                return Err(occupied());
            }
            let vfs_err = VfsError::Io {
                message: format!("publishing {path_display}: {err}"),
            };
            if !is_reconnectable(&vfs_err) {
                let _ = sftp.remove_file(staging).await;
            }
            Err(vfs_err)
        }
        Err(_) => Err(VfsError::Io {
            message: format!("publishing {path_display}: Timeout"),
        }),
    }
}

/// Replace an existing file destination without `remove_file` first.
///
/// Moves `remote_to` aside, renames `remote_from` into place, then deletes the
/// aside. If the source rename fails, restores the aside back to `remote_to`
/// so the destination is not left destroyed.
async fn rename_overwrite_aside(
    sftp: &SftpSession,
    remote_from: &str,
    remote_to: &str,
    to: &VPath,
) -> Result<()> {
    let aside = rename_aside_remote_path(remote_to);
    sftp.rename(remote_to, &aside)
        .await
        .map_err(|err| SftpProvider::map_sftp_err(err, to))?;

    match sftp.rename(remote_from, remote_to).await {
        Ok(()) => {
            // Best-effort cleanup; source is already at dest.
            let _ = sftp.remove_file(&aside).await;
            Ok(())
        }
        Err(err) => {
            // Restore original destination before surfacing the failure.
            let _ = sftp.rename(&aside, remote_to).await;
            Err(SftpProvider::map_sftp_err(err, to))
        }
    }
}

/// Sibling temporary path for rename-aside (`.quickthorn-rename-aside.<pid>.<n>`).
fn rename_aside_remote_path(remote_to: &str) -> String {
    let n = RENAME_ASIDE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = format!(".quickthorn-rename-aside.{pid}.{n}");
    match parent_remote_path(remote_to) {
        Some("/") | None => format!("/{name}"),
        Some(parent) => format!("{parent}/{name}"),
    }
}

async fn delete_remote(
    sftp: &SftpSession,
    path: &VPath,
    remote: &str,
    mode: DeleteMode,
) -> Result<()> {
    let attrs = sftp
        .symlink_metadata(remote)
        .await
        .map_err(|err| SftpProvider::map_sftp_err(err, path))?;

    if mode == DeleteMode::EmptyDirectory && !attrs.is_dir() {
        return Err(VfsError::NotADirectory {
            path: path.display(),
        });
    }
    if attrs.is_dir() {
        match mode {
            DeleteMode::Single | DeleteMode::EmptyDirectory => {
                if dir_has_children(sftp, path, remote).await? {
                    return Err(VfsError::DirectoryNotEmpty {
                        path: path.display(),
                    });
                }
                sftp.remove_dir(remote)
                    .await
                    .map_err(|err| SftpProvider::map_sftp_err(err, path))
            }
            DeleteMode::Recursive => delete_dir_recursive(sftp, path, remote).await,
        }
    } else {
        sftp.remove_file(remote)
            .await
            .map_err(|err| SftpProvider::map_sftp_err(err, path))
    }
}

/// OpenSSH (and [`crate::sftp_fixture::FixtureServer`]) emit these on every
/// readdir. They are not real children — an empty dir still lists `.` / `..`.
fn is_dot_or_dotdot(name: &str) -> bool {
    name == "." || name == ".."
}

#[cfg(test)]
fn listing_has_children<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    names.into_iter().any(|name| !is_dot_or_dotdot(name))
}

async fn dir_has_children(sftp: &SftpSession, path: &VPath, remote: &str) -> Result<bool> {
    let entries = sftp
        .read_dir(remote)
        .await
        .map_err(|err| SftpProvider::map_sftp_err(err, path))?;
    // Skip "." / ".." even if a future client stops filtering them (russh-sftp
    // ReadDir already drops dots today; FixtureServer still emits them).
    Ok(entries
        .into_iter()
        .any(|entry| !is_dot_or_dotdot(&entry.file_name())))
}

async fn delete_dir_recursive(sftp: &SftpSession, path: &VPath, remote: &str) -> Result<()> {
    let entries = sftp
        .read_dir(remote)
        .await
        .map_err(|err| SftpProvider::map_sftp_err(err, path))?;
    for entry in entries {
        let name = entry.file_name();
        if is_dot_or_dotdot(&name) {
            continue;
        }
        let child_remote = if remote == "/" {
            format!("/{name}")
        } else {
            format!("{remote}/{name}")
        };
        // Child VPath for typed errors: append segment under `path`.
        let child_display = if path.segments().is_empty() {
            format!("/{name}")
        } else {
            format!("{}/{name}", path.display().trim_end_matches('/'))
        };
        let child_path = VPath::parse(&child_display).map_err(|_| VfsError::Other {
            message: format!("invalid child path {child_display}"),
        })?;
        let child_attrs = entry.metadata();
        if child_attrs.is_dir() {
            Box::pin(delete_dir_recursive(sftp, &child_path, &child_remote)).await?;
        } else {
            sftp.remove_file(&child_remote)
                .await
                .map_err(|err| SftpProvider::map_sftp_err(err, &child_path))?;
        }
    }
    sftp.remove_dir(remote)
        .await
        .map_err(|err| SftpProvider::map_sftp_err(err, path))
}

fn is_descendant(from: &VPath, to: &VPath) -> bool {
    let (from, to) = (from.segments(), to.segments());
    to.len() > from.len() && to[..from.len()] == *from
}

struct SftpReadSource {
    conn: Arc<SftpConnection>,
    file: Mutex<russh_sftp::client::fs::File>,
    remote_path: String,
    path_display: String,
    offset: u64,
    /// Unix seconds, as the server reported it when the file was opened.
    /// Date and permissions, when the server told them.
    facts: Option<FileFacts>,
}

impl SftpReadSource {
    fn read_chunk_once(&mut self, buf: &mut [u8]) -> Result<usize> {
        let path = self.path_display.clone();
        self.conn.runtime().block_on(async {
            let mut file = self.file.lock().await;
            match timeout(SFTP_CHUNK_IO_TIMEOUT, file.read(buf)).await {
                Ok(Ok(n)) => Ok(n),
                Ok(Err(err)) => Err(VfsError::Io {
                    message: format!("{path}: {err}"),
                }),
                Err(_) => Err(VfsError::Io {
                    message: format!("{path}: Timeout"),
                }),
            }
        })
    }

    fn reopen_at_offset(&mut self) -> Result<()> {
        let remote = self.remote_path.clone();
        let path = self.path_display.clone();
        let offset = self.offset;
        self.conn.runtime().block_on(async {
            let mut file = {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;
                state.sftp.open(&remote).await.map_err(|err| VfsError::Io {
                    message: format!("{path}: {err}"),
                })?
            };
            timeout(SFTP_CHUNK_IO_TIMEOUT, file.seek(SeekFrom::Start(offset)))
                .await
                .map_err(|_| VfsError::Io {
                    message: format!("{path}: Timeout"),
                })?
                .map_err(|err| VfsError::Io {
                    message: format!("{path}: {err}"),
                })?;
            *self.file.lock().await = file;
            Ok(())
        })
    }
}

impl ReadSource for SftpReadSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize> {
        match self.read_chunk_once(buf) {
            Ok(n) => {
                self.offset = self.offset.saturating_add(n as u64);
                Ok(n)
            }
            Err(err) if is_reconnectable(&err) => {
                self.conn.reconnect_with_backoff()?;
                self.reopen_at_offset()?;
                let n = self.read_chunk_once(buf)?;
                self.offset = self.offset.saturating_add(n as u64);
                Ok(n)
            }
            Err(err) => Err(err),
        }
    }

    fn file_facts(&self) -> Option<FileFacts> {
        self.facts
    }
}

struct SftpWriteSink {
    conn: Arc<SftpConnection>,
    file: Mutex<Option<russh_sftp::client::fs::File>>,
    staging_remote: String,
    dest_remote: String,
    path_display: String,
    /// Bytes the server has confirmed. A dropped connection resumes here.
    offset: u64,
    /// Bytes sent after `offset` and not confirmed yet; at most
    /// [`WRITE_WINDOW`] plus one chunk.
    unconfirmed: Vec<u8>,
    /// [`WriteOptions::no_replace`]: publish with a plain (non-replacing)
    /// rename and report an occupant as [`VfsError::AlreadyExists`].
    no_replace: bool,
    /// Date and permissions the published file gets.
    facts: Option<FileFacts>,
}

impl SftpWriteSink {
    /// Give the staged file `mode` and `modified`. Best effort: a server may
    /// refuse either, and the bytes matter more.
    async fn set_staged_facts(&self, mode: Option<u32>, modified: Option<u64>) {
        let mut attrs = russh_sftp::protocol::FileAttributes::empty();
        attrs.permissions = mode;
        attrs.mtime = modified.and_then(|seconds| u32::try_from(seconds).ok());
        if attrs.mtime.is_some() {
            // The protocol sends both times or neither.
            let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
            attrs.atime = u32::try_from(now.as_secs()).ok();
        }
        let sftp = {
            let Ok(guard) = self.conn.lock().await else {
                return;
            };
            let Ok(state) = SftpConnection::session_ref(&guard) else {
                return;
            };
            Arc::clone(&state.sftp)
        };
        let set = sftp.set_metadata(&self.staging_remote, attrs);
        let _ = timeout(SFTP_CHUNK_IO_TIMEOUT, set).await;
    }

    fn write_chunk_once(&mut self, buf: &[u8]) -> Result<usize> {
        let path = self.path_display.clone();
        self.conn.runtime().block_on(async {
            let mut guard = self.file.lock().await;
            let file = guard.as_mut().ok_or_else(|| VfsError::Other {
                message: format!(
                    "write handle for {path} used after it was completed or abandoned"
                ),
            })?;
            // Returns before the server answers; `confirm_once` collects the
            // answers, so `offset` only advances for bytes the server has.
            await_io(&path, file.write(buf)).await
        })
    }

    /// Wait until the server has confirmed everything sent so far.
    fn confirm_once(&mut self) -> Result<()> {
        if self.unconfirmed.is_empty() {
            return Ok(());
        }
        let path = self.path_display.clone();
        self.conn.runtime().block_on(async {
            let mut guard = self.file.lock().await;
            let file = guard.as_mut().ok_or_else(|| VfsError::Other {
                message: format!(
                    "write handle for {path} used after it was completed or abandoned"
                ),
            })?;
            await_io(&path, file.flush()).await
        })?;
        self.offset = self.offset.saturating_add(self.unconfirmed.len() as u64);
        self.unconfirmed.clear();
        Ok(())
    }

    /// Run `op`; when the connection dropped, reconnect, send the unconfirmed
    /// bytes again from `offset` and run it once more.
    fn with_resume<T>(&mut self, op: impl Fn(&mut Self) -> Result<T>) -> Result<T> {
        match op(self) {
            Err(err) if is_reconnectable(&err) => {
                self.conn.reconnect_with_backoff()?;
                self.reopen_staging_at_offset()?;
                let again = std::mem::take(&mut self.unconfirmed);
                let mut sent = 0;
                while sent < again.len() {
                    sent += self.write_chunk_once(&again[sent..])?;
                }
                self.unconfirmed = again;
                op(self)
            }
            done => done,
        }
    }

    fn reopen_staging_at_offset(&mut self) -> Result<()> {
        let staging = self.staging_remote.clone();
        let path = self.path_display.clone();
        let offset = self.offset;
        self.conn.runtime().block_on(async {
            let mut file = {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;
                // Existing staging: WRITE only — no EXCLUDE/TRUNCATE.
                state
                    .sftp
                    .open_with_flags(&staging, OpenFlags::WRITE)
                    .await
                    .map_err(|err| VfsError::Io {
                        message: format!("{path}: {err}"),
                    })?
            };
            timeout(SFTP_CHUNK_IO_TIMEOUT, file.seek(SeekFrom::Start(offset)))
                .await
                .map_err(|_| VfsError::Io {
                    message: format!("{path}: Timeout"),
                })?
                .map_err(|err| VfsError::Io {
                    message: format!("{path}: {err}"),
                })?;
            *self.file.lock().await = Some(file);
            Ok(())
        })
    }

    fn clear_dead_file(&mut self) {
        self.conn.runtime().block_on(async {
            let mut guard = self.file.lock().await;
            if let Some(mut file) = guard.take() {
                let _ = timeout(Duration::from_millis(200), file.shutdown()).await;
            }
        });
    }

    /// Close the fully confirmed file, then atomic-publish staging → dest.
    fn finish_once(&mut self) -> Result<()> {
        let path = self.path_display.clone();
        let staging = self.staging_remote.clone();
        let dest = self.dest_remote.clone();
        self.conn.runtime().block_on(async {
            let mut guard = self.file.lock().await;
            let mut file = guard.take().ok_or_else(|| VfsError::Other {
                message: format!("write handle for {path} completed twice"),
            })?;

            // Keep staging on reconnectable failure so resume can publish.
            if let Err(err) = await_io(&path, file.shutdown()).await {
                if !is_reconnectable(&err) {
                    let _ = self.remove_staging_locked().await;
                }
                return Err(err);
            }
            drop(guard);

            self.publish_staging_async(&path, &staging, &dest).await
        })
    }

    async fn remove_staging_locked(&self) {
        let Ok(guard) = self.conn.lock().await else {
            return;
        };
        let Ok(state) = SftpConnection::session_ref(&guard) else {
            return;
        };
        let _ = state.sftp.remove_file(&self.staging_remote).await;
    }

    async fn publish_staging_async(
        &self,
        path_display: &str,
        staging: &str,
        dest: &str,
    ) -> Result<()> {
        let sftp = {
            let guard = self.conn.lock().await?;
            let state = SftpConnection::session_ref(&guard)?;
            Arc::clone(&state.sftp)
        };

        if let Some(facts) = self.facts {
            self.set_staged_facts(facts.mode(), facts.modified_seconds())
                .await;
        }

        if self.no_replace {
            return publish_no_replace(&sftp, path_display, staging, dest).await;
        }

        if let Ok(attrs) = sftp.symlink_metadata(dest).await {
            if attrs.is_dir() {
                let _ = sftp.remove_file(staging).await;
                return Err(VfsError::IsADirectory {
                    path: path_display.to_owned(),
                });
            }
            let dest_vpath = VPath::parse(path_display).map_err(|_| VfsError::Other {
                message: format!("invalid destination path {path_display}"),
            })?;
            return rename_overwrite_aside(&sftp, staging, dest, &dest_vpath).await;
        }

        match timeout(SFTP_CHUNK_IO_TIMEOUT, sftp.rename(staging, dest)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => {
                let vfs_err = VfsError::Io {
                    message: format!("publishing {path_display}: {err}"),
                };
                if !is_reconnectable(&vfs_err) {
                    let _ = sftp.remove_file(staging).await;
                }
                Err(vfs_err)
            }
            Err(_) => Err(VfsError::Io {
                message: format!("publishing {path_display}: Timeout"),
            }),
        }
    }

    /// After reconnect: probe before re-rename. If the prior rename already
    /// committed (staging gone, dest present with size ≥ tracked offset),
    /// treat publish as success instead of false-failing on a missing staging.
    fn publish_after_reconnect(&mut self) -> Result<()> {
        let path = self.path_display.clone();
        let staging = self.staging_remote.clone();
        let dest = self.dest_remote.clone();
        let offset = self.offset;
        self.conn.runtime().block_on(async {
            if self
                .publish_already_committed(&staging, &dest, offset)
                .await?
            {
                return Ok(());
            }
            self.publish_staging_async(&path, &staging, &dest).await
        })
    }

    /// Staging missing + dest file size ≥ `offset` ⇒ prior publish committed.
    async fn publish_already_committed(
        &self,
        staging: &str,
        dest: &str,
        offset: u64,
    ) -> Result<bool> {
        let sftp = {
            let guard = self.conn.lock().await?;
            let state = SftpConnection::session_ref(&guard)?;
            Arc::clone(&state.sftp)
        };

        let staging_missing = match sftp.symlink_metadata(staging).await {
            Ok(_) => false,
            Err(russh_sftp::client::error::Error::Status(status))
                if status.status_code == StatusCode::NoSuchFile =>
            {
                true
            }
            Err(err) => {
                return Err(VfsError::Io {
                    message: format!("probing staging after reconnect: {err}"),
                });
            }
        };
        if !staging_missing {
            return Ok(false);
        }

        match sftp.symlink_metadata(dest).await {
            Ok(attrs) if !attrs.is_dir() && attrs.len() >= offset => Ok(true),
            Ok(_) => Ok(false),
            Err(russh_sftp::client::error::Error::Status(status))
                if status.status_code == StatusCode::NoSuchFile =>
            {
                Ok(false)
            }
            Err(err) => Err(VfsError::Io {
                message: format!("probing dest after reconnect: {err}"),
            }),
        }
    }
}

impl WriteSink for SftpWriteSink {
    fn carry_file_facts(&mut self, facts: FileFacts) {
        self.facts = Some(facts);
        let untouched = self.offset == 0 && self.unconfirmed.is_empty();
        if let Some(mode) = facts.mode().filter(|_| untouched) {
            // Private before the first byte. The owner keeps access until the
            // file is published: a dropped connection reopens it.
            self.conn
                .runtime()
                .block_on(self.set_staged_facts(Some(mode | 0o600), None));
        }
    }

    fn write_chunk(&mut self, buf: &[u8]) -> Result<usize> {
        if self.unconfirmed.len() >= WRITE_WINDOW {
            self.with_resume(Self::confirm_once)?;
        }
        let accepted = self.with_resume(|sink| sink.write_chunk_once(buf))?;
        self.unconfirmed.extend_from_slice(&buf[..accepted]);
        Ok(accepted)
    }

    fn finish(&mut self) -> Result<()> {
        self.with_resume(Self::confirm_once)?;
        match self.finish_once() {
            Ok(()) => Ok(()),
            Err(err) if is_reconnectable(&err) => {
                self.conn.reconnect_with_backoff()?;
                self.clear_dead_file();
                self.publish_after_reconnect()
            }
            Err(err) => Err(err),
        }
    }

    fn check_staged(&mut self, check: &mut StagedCheck<'_>) -> Result<CheckVerdict> {
        // The server must have every byte before they are read back. Open a
        // separate read handle, leaving the writer ready for normal publication.
        self.with_resume(Self::confirm_once)?;
        let file = self.conn.run_with_reconnect(|| {
            self.conn.runtime().block_on(async {
                let guard = self.conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;
                state
                    .sftp
                    .open(&self.staging_remote)
                    .await
                    .map_err(|err| VfsError::Io {
                        message: format!(
                            "cannot read staged bytes for {}: {err}",
                            self.path_display
                        ),
                    })
            })
        })?;
        let mut reader = SftpReadSource {
            conn: Arc::clone(&self.conn),
            file: Mutex::new(file),
            remote_path: self.staging_remote.clone(),
            path_display: self.path_display.clone(),
            offset: 0,
            facts: None,
        };
        let verdict = check(&mut reader);
        let close = self.conn.runtime().block_on(await_io(
            &self.path_display,
            reader.file.get_mut().shutdown(),
        ));
        let verdict = verdict?;
        if verdict == CheckVerdict::Match {
            close?;
        }
        Ok(verdict)
    }

    fn abandon(&mut self) {
        self.conn.runtime().block_on(async {
            if let Some(mut file) = self.file.lock().await.take() {
                let _ = timeout(Duration::from_millis(200), file.shutdown()).await;
            }
            let Ok(guard) = self.conn.lock().await else {
                return;
            };
            let Ok(state) = SftpConnection::session_ref(&guard) else {
                return;
            };
            let _ = timeout(
                Duration::from_secs(2),
                state.sftp.remove_file(&self.staging_remote),
            )
            .await;
        });
    }
}

/// Bound a single await so dead-session I/O surfaces `Timeout` (reconnectable).
async fn await_io<T, F>(path: &str, fut: F) -> Result<T>
where
    F: std::future::Future<Output = std::io::Result<T>>,
{
    match timeout(SFTP_CHUNK_IO_TIMEOUT, fut).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(err)) => Err(VfsError::Io {
            message: format!("{path}: {err}"),
        }),
        Err(_) => Err(VfsError::Io {
            message: format!("{path}: Timeout"),
        }),
    }
}

/// Staging name is not on this provider's surface — same contract as local.
fn refuse_staging_path(path: &VPath) -> Result<()> {
    for segment in path.segments() {
        if is_staging_name(segment.as_os_str()) {
            return Err(VfsError::NotFound {
                path: path.display(),
            });
        }
    }
    Ok(())
}

/// Sibling staging path beside `remote_dest` (`.quickthorn-staging…`).
fn staging_remote_path(remote_dest: &str, tag: Option<&StagingTag>) -> String {
    let name = staging_basename(tag);
    match parent_remote_path(remote_dest) {
        Some("/") | None => format!("/{name}"),
        Some(parent) => format!("{parent}/{name}"),
    }
}

/// Parent directory of an absolute remote SFTP path (`"/a/b"` → `"/a"`).
fn parent_remote_path(remote: &str) -> Option<&str> {
    let trimmed = remote.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/"),
        Some(i) => Some(&trimmed[..i]),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{listing_has_children, parent_remote_path, rename_aside_remote_path};

    #[test]
    fn attributes_from_sftp_permissions_preserve_known_and_unknown_values() {
        use russh_sftp::protocol::FileAttributes;

        let cases = [
            (Some(0o100_555), Some(true), Some(true)),
            (Some(0o100_644), Some(false), Some(false)),
            (Some(0o040_755), Some(false), Some(false)),
            (None, None, None),
        ];
        for (permissions, readonly, executable) in cases {
            let attrs = FileAttributes {
                permissions,
                ..FileAttributes::empty()
            };
            let attributes = super::SftpProvider::map_meta(&attrs, "entry").attributes;
            assert_eq!(attributes.readonly, readonly);
            assert_eq!(attributes.system, None);
            assert_eq!(attributes.executable, executable);
        }
    }

    #[test]
    fn listing_with_only_dot_entries_is_empty() {
        // Regression: OpenSSH readdir includes "." / ".." for empty dirs.
        // DeleteMode::Single must treat that as empty (not DirectoryNotEmpty).
        assert!(!listing_has_children([".", ".."]));
        assert!(!listing_has_children(["."]));
        assert!(!listing_has_children([]));
        assert!(listing_has_children([".", "..", "child.txt"]));
        assert!(listing_has_children(["child.txt"]));
    }

    #[test]
    fn parent_remote_path_splits_absolute_paths() {
        assert_eq!(parent_remote_path("/a/b"), Some("/a"));
        assert_eq!(parent_remote_path("/a"), Some("/"));
        assert_eq!(parent_remote_path("/"), None);
    }

    #[test]
    fn rename_aside_path_is_sibling_under_parent() {
        let aside = rename_aside_remote_path("/dir/dst.txt");
        assert!(
            aside.starts_with("/dir/.quickthorn-rename-aside."),
            "aside must sit beside dest under parent, got {aside}"
        );
        let root_aside = rename_aside_remote_path("/dst.txt");
        assert!(
            root_aside.starts_with("/.quickthorn-rename-aside."),
            "root-sibling aside expected, got {root_aside}"
        );
    }
}
