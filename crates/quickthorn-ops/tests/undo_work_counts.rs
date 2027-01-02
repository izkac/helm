#![cfg(all(debug_assertions, any(target_os = "linux", windows)))]
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use quickthorn_api::JobId;
use quickthorn_ops::{
    execute, BackupCheckpoint, BackupOwnership, ConflictPolicy, Control, CopyPathKind, EffectPath,
    Executed, ItemContext, ItemMutation, OverwriteBackupContext, PlanItem, ProviderIdentity,
    UndoEffect, UndoOrigin, UndoReceipt,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_vfs::{
    Capabilities, FastCopyOptions, FastCopyProgress, ListOptions, ListingStream, LocalProvider,
    Metadata, MutationProof, ProviderKind, RenameOptions, RenamePublication, UndoBackupTag, VPath,
    VfsProvider,
};

const MULTI_CHUNK_BYTES: usize = 3 * 64 * 1024 + 17;

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn context<'a>(provider: &'a dyn VfsProvider, trash: &'a FakeTrash) -> ItemContext<'a> {
    ItemContext {
        provider,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: true,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash,
        overwrite_backup: None,
    }
}

#[derive(Default)]
struct ProviderCalls {
    list: AtomicUsize,
    metadata: AtomicUsize,
    rename_with_undo_facts: AtomicUsize,
}

impl ProviderCalls {
    fn snapshot(&self) -> (usize, usize, usize) {
        (
            self.list.load(Ordering::Relaxed),
            self.metadata.load(Ordering::Relaxed),
            self.rename_with_undo_facts.load(Ordering::Relaxed),
        )
    }
}

struct CountingLocal {
    inner: LocalProvider,
    calls: Arc<ProviderCalls>,
}

impl VfsProvider for CountingLocal {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.calls.list.fetch_add(1, Ordering::Relaxed);
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.calls.metadata.fetch_add(1, Ordering::Relaxed);
        self.inner.metadata(path)
    }

    fn rename_with_undo_facts(
        &self,
        from: &VPath,
        to: &VPath,
        opts: RenameOptions,
    ) -> quickthorn_vfs::Result<RenamePublication> {
        self.calls
            .rename_with_undo_facts
            .fetch_add(1, Ordering::Relaxed);
        self.inner.rename_with_undo_facts(from, to, opts)
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
}

fn rename_work(children: usize, bytes_per_child: usize) -> ((usize, usize, usize), usize, usize) {
    let root = tempfile::tempdir().expect("provider root");
    let source = root.path().join("source");
    std::fs::create_dir(&source).expect("source directory");
    for index in 0..children {
        let branch = source.join(format!("branch-{index:04}"));
        std::fs::create_dir(&branch).expect("branch directory");
        std::fs::write(branch.join("entry.bin"), vec![index as u8; bytes_per_child])
            .expect("branch content");
    }

    let calls = Arc::new(ProviderCalls::default());
    let provider = CountingLocal {
        inner: LocalProvider::new(root.path().to_path_buf()),
        calls: Arc::clone(&calls),
    };
    let trash = FakeTrash::new();
    LocalProvider::reset_proof_io_test_counts();
    LocalProvider::reset_recursive_work_test_count();

    let outcome = execute(
        &PlanItem::move_entry(path("/source"), path("/moved"), 0),
        &context(&provider, &trash),
    );
    let Executed::Done { mutations, .. } = outcome else {
        panic!("rename must complete: {outcome:?}");
    };
    assert!(matches!(
        mutations.as_slice(),
        [ItemMutation::Relocated { from, to, .. }]
            if from == &path("/source") && to == &path("/moved")
    ));
    assert!(root.path().join("moved").is_dir());

    (
        calls.snapshot(),
        LocalProvider::recursive_work_test_count(),
        LocalProvider::proof_io_test_counts().0 + LocalProvider::proof_io_test_counts().1,
    )
}

#[test]
fn fast_rename_and_relocation_fact_work_are_constant_for_small_and_hostile_trees() {
    let small = rename_work(1, 1);
    let hostile = rename_work(256, 256 * 1024);

    assert_eq!(small, hostile, "tree size must not change rename work");
    assert_eq!(small.0, (0, 1, 1), "one target probe and one rename call");
    assert_eq!(small.1, 0, "rename must visit no descendants");
    assert_eq!(small.2, 0, "rename identity must read no file bytes");
}

#[test]
fn streamed_effect_proofs_add_zero_destination_reads_and_fast_copy_adds_no_proof_pass() {
    let root = tempfile::tempdir().expect("provider root");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let trash = FakeTrash::new();
    let bytes = vec![0x5a; MULTI_CHUNK_BYTES];
    std::fs::create_dir(root.path().join("out")).expect("output directory");
    std::fs::write(root.path().join("source.bin"), &bytes).expect("source bytes");

    LocalProvider::reset_proof_io_test_counts();
    let created = execute(
        &PlanItem::copy_file(
            path("/source.bin"),
            path("/out/created.bin"),
            bytes.len() as u64,
        ),
        &context(&provider, &trash),
    );
    let Executed::Done { mutations, .. } = created else {
        panic!("streamed copy must complete: {created:?}");
    };
    let [ItemMutation::Created { target, proof }] = mutations.as_slice() else {
        panic!("streamed copy must emit one Created fact: {mutations:?}");
    };
    assert_eq!(LocalProvider::proof_io_test_counts(), (0, 0));
    assert!(provider
        .mutation_proof_matches(target, proof)
        .expect("Created proof matches"));

    std::fs::write(root.path().join("out/replaced.bin"), b"prior bytes")
        .expect("prior destination");
    let tag = UndoBackupTag::new("work-count-replaced").expect("backup tag");
    let ownership = BackupOwnership::new(
        JobId::new(41),
        0,
        EffectPath::new(
            ProviderIdentity::new("local:work-count"),
            path("/out/replaced.bin"),
        ),
        tag.clone(),
    );
    let checkpoints = Mutex::new(Vec::new());
    let checkpoint = |state, _: &BackupOwnership| {
        checkpoints.lock().expect("checkpoint lock").push(state);
        if state == BackupCheckpoint::Stashed {
            LocalProvider::reset_proof_io_test_counts();
        }
        Ok(())
    };
    let mut overwrite = context(&provider, &trash);
    overwrite.policy = ConflictPolicy::Overwrite;
    overwrite.overwrite_backup = Some(OverwriteBackupContext {
        ownership,
        checkpoint: &checkpoint,
    });
    let replaced = execute(
        &PlanItem::copy_file(
            path("/source.bin"),
            path("/out/replaced.bin"),
            bytes.len() as u64,
        ),
        &overwrite,
    );
    let Executed::Done { mutations, .. } = replaced else {
        panic!("streamed overwrite must complete: {replaced:?}");
    };
    let [ItemMutation::Replaced {
        target,
        backup,
        proof,
    }] = mutations.as_slice()
    else {
        panic!("streamed overwrite must emit one Replaced fact: {mutations:?}");
    };
    assert_eq!(backup.tag(), &tag);
    assert_eq!(LocalProvider::proof_io_test_counts(), (0, 0));
    assert!(provider
        .mutation_proof_matches(target, proof)
        .expect("Replaced proof matches"));

    let mut segment = |_progress: FastCopyProgress| true;
    LocalProvider::reset_proof_io_test_counts();
    let direct = provider
        .fast_copy(
            &path("/source.bin"),
            &path("/out/direct-fast.bin"),
            FastCopyOptions::default(),
            &mut segment,
        )
        .expect("direct fast copy");
    let direct_work = LocalProvider::proof_io_test_counts();
    assert!(
        direct.proof.is_none(),
        "unsupported fast proof stays explicit"
    );

    let copy_paths = Mutex::new(Vec::new());
    let observe = |kind| copy_paths.lock().expect("copy path lock").push(kind);
    let mut fast = context(&provider, &trash);
    fast.force_generic_copy = false;
    fast.on_copy_path = Some(&observe);
    LocalProvider::reset_proof_io_test_counts();
    let fast_outcome = execute(
        &PlanItem::copy_file(
            path("/source.bin"),
            path("/out/runner-fast.bin"),
            bytes.len() as u64,
        ),
        &fast,
    );
    let Executed::Done { mutations, .. } = fast_outcome else {
        panic!("runner fast copy must complete: {fast_outcome:?}");
    };
    assert_eq!(
        LocalProvider::proof_io_test_counts(),
        direct_work,
        "runner must not add a destination proof pass after fast publication"
    );
    assert_eq!(
        *copy_paths.lock().expect("copy path lock"),
        vec![CopyPathKind::Fast]
    );
    assert!(matches!(
        mutations.as_slice(),
        [ItemMutation::Irreversible { .. }]
    ));
}

#[test]
fn bounded_listing_does_not_visit_large_receipt_history_or_backup_content() {
    let provider_root = tempfile::tempdir().expect("provider root");
    let journal_root = tempfile::tempdir().expect("journal root");
    let provider = LocalProvider::new(provider_root.path().to_path_buf());
    for index in 0..12 {
        std::fs::write(
            provider_root.path().join(format!("visible-{index:02}.txt")),
            b"visible",
        )
        .expect("visible entry");
    }
    for index in 0..64 {
        let name = format!("hidden-{index:02}.bin");
        let vpath = path(&format!("/{name}"));
        std::fs::write(provider_root.path().join(&name), vec![index as u8; 4096])
            .expect("backup source");
        provider
            .stash_undo_backup(
                &vpath,
                &UndoBackupTag::new(format!("history-hidden-{index:02}")).expect("backup tag"),
            )
            .expect("stash hidden backup");
    }

    let journal_path = journal_root.path().join("queue.jsonl");
    let mut journal = quickthorn_ops::Journal::open(&journal_path).expect("journal");
    for sequence in 1..=256 {
        let receipt = UndoReceipt::new(
            JobId::new(sequence),
            UndoOrigin::Copy,
            sequence,
            vec![UndoEffect::Created {
                target: EffectPath::new(
                    ProviderIdentity::new("local:history"),
                    path(&format!("/historical-{sequence}.bin")),
                ),
                proof: MutationProof::new(1, [sequence as u8; MutationProof::TOKEN_LEN]),
            }],
        );
        journal
            .record_undo_receipt(&receipt)
            .expect("record receipt history");
        if sequence == 256 {
            journal
                .record_undo_ready_marker(&receipt)
                .expect("arm newest receipt");
        }
    }
    drop(journal);
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay large history");
    assert!(matches!(
        recovered.undo,
        quickthorn_ops::RecoveredUndo::Ready(_)
    ));

    UndoReceipt::reset_effect_history_test_count();
    LocalProvider::reset_proof_io_test_counts();
    LocalProvider::reset_backup_fingerprint_test_count();
    let rows = provider
        .list(&path("/"), ListOptions::default())
        .expect("list root")
        .take(5)
        .collect::<quickthorn_vfs::Result<Vec<_>>>()
        .expect("bounded listing rows");

    assert_eq!(rows.len(), 5);
    assert_eq!(UndoReceipt::effect_history_test_count(), 0);
    assert_eq!(LocalProvider::proof_io_test_counts(), (0, 0));
    assert_eq!(LocalProvider::backup_fingerprint_test_count(), 0);
}
