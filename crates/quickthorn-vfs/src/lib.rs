//! Quickthorn virtual filesystem layer.
//!
//! Defines [`VPath`], the [`VfsProvider`] trait, typed [`VfsError`] values, and
//! [`MountTable`] for resolving a `VPath` to its provider by longest
//! mount-point prefix. Phase 0 ships the trait surface and path type;
//! concrete providers live in `quickthorn-testkit` / later crates.

mod archive;
mod error;
mod list_pool;
mod local;
mod local_fast_copy;
mod local_undo;
mod local_write;
mod mount;
pub mod name;
mod provider;
mod remote;
pub use remote::{RemoteOptions, RemoteProtocol, RemoteProvider};
mod sftp;
mod sftp_conn;
/// Embedded SFTP server for tests and CI product loops.
pub mod sftp_fixture;
mod vpath;

#[cfg(test)]
mod favorite_auth_error_tests;

#[cfg(feature = "unrar")]
pub use archive::RarArchiveProvider;
pub use archive::{
    inspect_archive_bytes, inspect_archive_from_provider, inspect_archive_with_access,
    is_archive_extension, member_names_for_sources, open_archive_provider,
    open_archive_provider_with_password_source, pack_and_publish, pack_and_publish_with_options,
    pack_and_publish_with_proof, pack_kind_from_name, sniff_archive, sniff_archive_bytes,
    validate_pack_encryption, validate_pack_without_compression, verify_archive,
    verify_archive_with_access, ArchiveAccess, ArchiveEncryptionMethod, ArchiveIndexStatus,
    ArchiveInspectLimits, ArchiveInspectOutcome, ArchiveKey, ArchiveKind, ArchiveMemberInfo,
    ArchivePassword, ArchivePasswordScope, ArchivePasswordSource, ArchiveVerifyError,
    ArchiveVerifyFailure, ArchiveVisitor, ArchiveWalk, DirectZipMember, LocalZipUnpackIndex,
    LocalZipUnpackWorker, MemberAction, PackEncryption, PackInput, PackOptions, PackPublication,
    SevenZArchiveProvider, TarArchiveProvider, WalkMember, ZipArchiveProvider,
};
pub use error::{Result, VfsError};
pub use local::LocalProvider;
pub use mount::{MountTable, MountedProvider};
pub use name::VfsName;
pub use provider::{
    unsupported, Capabilities, CheckVerdict, CheckedWrite, CheckedWriteError, CopyBatchItem,
    CopyBatchOptions, DeleteMode, DirEntry, DirSummary, EntryAttributes, EntrySpecial,
    FastCopyMechanism, FastCopyOptions, FastCopyProgress, FastCopyReport, FileType,
    GuardedBackupRestoreOutcome, GuardedDeleteOutcome, GuardedRelocationOutcome, LinkCreated,
    LinkGuard, LinkKind, LinkTarget, ListOptions, ListingStream, Metadata, MetadataExtras,
    MutationProof, ObjectIdentity, ProviderKind, ProviderRecoveryOutcome, ProviderRecoveryRef,
    ProviderRecoveryStage, ReadCancellation, ReadHandle, ReadSource, RenameBatchItem,
    RenameBatchOptions, RenameBatchReport, RenameOptions, RenamePublication, SetAttributesRequest,
    StagedCheck, StagingTag, SyncDirectory, TargetKind, TryRecvResult, UndoBackupTag,
    UndoIdentities, VfsProvider, WatchEvent, WatchEventKind, WatchGuard, WatchSender, WatchStream,
    WatchWake, WriteHandle, WriteOptions, WritePublication, WriteSink, WATCH_CHANNEL_CAPACITY,
};
pub use sftp::SftpProvider;
pub use sftp_conn::{
    insecure_accept_any_host_key_permitted, reject_insecure_accept_any_host_key_in_production,
    resolve_insecure_accept_any_host_key, sftp_key_needs_passphrase, verify_sftp_host, SftpAuth,
    SftpConnectOptions, SftpConnection, SftpReconnectPolicy,
};
pub use vpath::{relative_link_text, VPath, VPathError};

/// Returns `true` when a local directory entry is a Quickthorn-owned internal
/// staging or undo artifact that [`LocalProvider::list`] hides from listings
/// and recursive searches.
pub fn is_hidden_local_internal_entry(dir: &std::path::Path, name: &std::ffi::OsStr) -> bool {
    local_write::is_staging_name(name)
        || (local_undo::is_internal_name(name)
            && local_undo::is_owned_internal_path(&dir.join(name)))
}

#[cfg(test)]
mod provider_tests {
    use super::*;

    /// Minimal provider that supports nothing except reporting empty capabilities.
    struct StubProvider;

    impl VfsProvider for StubProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
    }

    /// Call every optional [`VfsProvider`] method on `provider`, pairing each
    /// outcome with the [`Capabilities`] flag that claims to govern it.
    ///
    /// Shared by the two obligation tests below (and deliberately exhaustive
    /// over the trait's optional methods) so that adding a method without
    /// deciding what its flag means fails to compile here first.
    fn capability_outcomes(
        provider: &dyn VfsProvider,
        path: &VPath,
    ) -> Vec<(&'static str, bool, Result<()>)> {
        let caps = provider.capabilities();
        let proof = MutationProof::new(0, [0; MutationProof::TOKEN_LEN]);
        let backup_tag = UndoBackupTag::new("capability-check").expect("valid backup tag");
        let target = LinkTarget {
            path: path.clone(),
            relative: None,
            staging_tag: StagingTag::new("test").unwrap(),
        };
        let guard = LinkGuard {
            kind: LinkKind::Symlink,
            identity: [0; 4],
            stored_target: None,
        };
        vec![
            (
                "create_link",
                caps.create_symlink,
                provider
                    .create_link(path, LinkKind::Symlink, &target)
                    .map(|_| ()),
            ),
            (
                "create_link",
                caps.create_hardlink,
                provider
                    .create_link(path, LinkKind::Hardlink, &target)
                    .map(|_| ()),
            ),
            (
                "create_link",
                caps.create_junction,
                provider
                    .create_link(path, LinkKind::Junction, &target)
                    .map(|_| ()),
            ),
            (
                "remove_link_guarded",
                caps.strong_mutation_proof && caps.create_symlink,
                provider.remove_link_guarded(path, &guard),
            ),
            (
                "list",
                caps.list,
                provider.list(path, ListOptions::default()).map(|_| ()),
            ),
            (
                "metadata",
                caps.metadata,
                provider.metadata(path).map(|_| ()),
            ),
            (
                "metadata_no_follow",
                caps.metadata_no_follow,
                provider.metadata_no_follow(path).map(|_| ()),
            ),
            ("read", caps.read, provider.read(path).map(|_| ())),
            (
                "read_bounded_no_follow",
                caps.read_bounded_no_follow,
                provider.read_bounded_no_follow(path, 0).map(|_| ()),
            ),
            (
                "write",
                caps.write,
                provider.write(path, WriteOptions::default()).map(|_| ()),
            ),
            ("mkdir", caps.mkdir, provider.mkdir(path)),
            (
                "delete",
                caps.delete,
                provider.delete(path, DeleteMode::Single),
            ),
            (
                "rename",
                caps.rename,
                provider.rename(path, path, RenameOptions::default()),
            ),
            ("watch", caps.watch, provider.watch(path).map(|_| ())),
            ("fast_copy", caps.fast_copy, {
                let mut continue_ok = |_progress: FastCopyProgress| true;
                provider
                    .fast_copy(path, path, FastCopyOptions::default(), &mut continue_ok)
                    .map(|_| ())
            }),
            (
                "capture_mutation_proof",
                caps.strong_mutation_proof,
                provider.capture_mutation_proof(path).map(|_| ()),
            ),
            (
                "mutation_proof_matches",
                caps.strong_mutation_proof,
                provider.mutation_proof_matches(path, &proof).map(|_| ()),
            ),
            (
                "delete_if_proof_matches",
                caps.strong_mutation_proof,
                provider
                    .delete_if_proof_matches(path, DeleteMode::Single, &proof, &backup_tag)
                    .map(|_| ()),
            ),
            (
                "stash_undo_backup",
                caps.undo_backup,
                provider.stash_undo_backup(path, &backup_tag),
            ),
            (
                "restore_undo_backup",
                caps.undo_backup,
                provider.restore_undo_backup(path, &backup_tag),
            ),
            (
                "discard_undo_backup",
                caps.undo_backup,
                provider.discard_undo_backup(path, &backup_tag),
            ),
            (
                "undo_backup_exists",
                caps.undo_backup,
                provider.undo_backup_exists(path, &backup_tag).map(|_| ()),
            ),
            (
                "restore_backup_if_proof_matches",
                caps.undo_backup && caps.strong_mutation_proof,
                provider
                    .restore_backup_if_proof_matches(path, &backup_tag, &proof, &backup_tag)
                    .map(|_| ()),
            ),
            (
                "set_attributes",
                caps.set_mtime || caps.set_windows_attrs || caps.set_posix_mode,
                provider.set_attributes(path, &SetAttributesRequest::default()),
            ),
        ]
    }

    /// Task 1.1 (f75): default provider does not advertise fast copy, and the
    /// trait default refuses with typed Unsupported — engine negotiates generic.
    #[test]
    fn default_provider_does_not_advertise_or_perform_fast_copy() {
        let p = StubProvider;
        let path = VPath::parse("/src.bin").expect("path");
        let caps = p.capabilities();

        assert!(
            !caps.fast_copy,
            "Default/Capabilities::default must leave fast_copy false"
        );

        let mut continue_ok = |_progress: FastCopyProgress| true;
        match p.fast_copy(&path, &path, FastCopyOptions::default(), &mut continue_ok) {
            Err(VfsError::Unsupported { op }) => assert_eq!(op, "fast_copy"),
            Err(other) => panic!("expected Unsupported {{ op: \"fast_copy\" }}, got {other:?}"),
            Ok(_) => panic!("default fast_copy must fail closed, not succeed"),
        }
        assert!(
            VfsError::Unsupported { op: "fast_copy" }.is_fast_copy_fallback(),
            "Unsupported(fast_copy) is a silent-fallback signal, not an item failure"
        );
    }

    /// EVERY optional [`VfsProvider`] method must default to
    /// [`VfsError::Unsupported`] naming itself — never `Ok`, never a panic.
    ///
    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4): this
    /// test used to check `read`/`watch`/`mkdir` only, so replacing the
    /// `delete` and `rename` defaults with `Ok(())` — silently claiming a
    /// destructive operation succeeded — survived the whole suite. The list
    /// below is exhaustive over the trait's optional methods on purpose.
    #[test]
    fn unsupported_method_yields_unsupported_error() {
        let p = StubProvider;
        let path = VPath::parse("/").expect("root");

        for (op, _flag, result) in capability_outcomes(&p, &path) {
            match result {
                Err(VfsError::Unsupported { op: reported }) => assert_eq!(
                    reported, op,
                    "the default must name the operation it refused"
                ),
                Err(other) => panic!("expected Unsupported {{ op: {op:?} }}, got {other:?}"),
                Ok(_) => panic!("the default {op:?} impl must not report success"),
            }
        }
    }

    /// Task 1.3: a `Capabilities` flag is an obligation, not documentation.
    /// A flag reported `false` must make its operation return
    /// `Unsupported` — that is what lets a caller tell "this provider cannot"
    /// from "this attempt failed" without matching on error text.
    ///
    /// Checked here against the all-`false` default provider; the mirror
    /// assertion for flags reported `true` runs against `FakeVfs` in
    /// `quickthorn-testkit` (and, once it exists, against every provider in the
    /// shared conformance suite).
    #[test]
    fn a_false_capability_flag_obliges_its_operation_to_refuse() {
        let p = StubProvider;
        let path = VPath::parse("/").expect("root");
        let caps = p.capabilities();

        assert_eq!(
            caps,
            Capabilities::default(),
            "this test's subject is the all-false provider"
        );
        assert!(
            !caps.atomic_publish,
            "a provider that does not write cannot promise atomic publish"
        );

        for (op, flag, result) in capability_outcomes(&p, &path) {
            assert!(!flag, "{op}: expected a false flag on the stub provider");
            assert!(
                matches!(result, Err(VfsError::Unsupported { .. })),
                "{op}: a false capability flag must yield Unsupported, got {result:?}"
            );
        }
    }

    /// The `Debug` impls on the VFS handle types are hand-written
    /// (`finish_non_exhaustive`, because their innards are channels and
    /// boxed iterators) and exist purely so a failing test or a log line can
    /// say WHICH type it is holding.
    ///
    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// replacing any of them with a no-op `Ok(())` — rendering the empty
    /// string — survived the whole suite.
    #[test]
    fn debug_impls_name_their_type() {
        let (stream, sender, guard) = WatchStream::channel();
        let listing = ListingStream::from_entries(Vec::new());

        for (rendered, expected) in [
            (format!("{listing:?}"), "ListingStream"),
            (format!("{stream:?}"), "WatchStream"),
            (format!("{sender:?}"), "WatchSender"),
            (format!("{guard:?}"), "WatchGuard"),
            (format!("{:?}", stream.try_recv()), "Empty"),
            (
                format!(
                    "{:?}",
                    TryRecvResult::Event(Ok(WatchEvent {
                        path: VPath::parse("/a").expect("path"),
                        kind: WatchEventKind::Created,
                    }))
                ),
                "Event",
            ),
            (format!("{:?}", TryRecvResult::Terminated), "Terminated"),
        ] {
            assert!(
                rendered.contains(expected),
                "Debug output {rendered:?} must identify the value as {expected:?}"
            );
        }
    }

    #[test]
    fn listing_stream_from_entries_iterates() {
        let stream = ListingStream::from_entries(vec![DirEntry {
            name: "a".into(),
            metadata: Metadata {
                attributes: Default::default(),
                object_identity: None,
                file_type: FileType::File,
                is_hidden: false,
                size: 1,
                mtime: None,
                extras: None,
            },
        }]);
        let items: Vec<_> = stream.collect();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].as_ref().expect("ok").name, VfsName::from("a"));
    }
}

#[cfg(test)]
mod staged_readback_tests;
