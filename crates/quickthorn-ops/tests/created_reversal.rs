#![allow(clippy::expect_used, clippy::panic)]
// Linux/Windows-only tests use some imports; they idle elsewhere.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(unused_imports))]

use quickthorn_api::JobId;
use quickthorn_ops::{
    execute_reverse_item, plan_created_reversal, plan_reversal, preflight_reverse_plan, EffectPath,
    ProviderIdentity, RelocationIdentity, ReverseExecutionMode, ReverseItemOutcome,
    ReversePlanItem, ReversePreflightError, ReverseRefusal, UndoEffect, UndoOrigin, UndoReceipt,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    LocalProvider, MutationProof, RenameOptions, VPath, VfsProvider, WriteOptions,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn provider_identity() -> ProviderIdentity {
    ProviderIdentity::new("fake:created-reversal")
}

fn created(value: &str, proof: MutationProof) -> UndoEffect {
    UndoEffect::Created {
        target: EffectPath::new(provider_identity(), path(value)),
        proof,
    }
}

fn relocated(from: &str, to: &str, identity: &str) -> UndoEffect {
    UndoEffect::Relocated {
        from: EffectPath::new(provider_identity(), path(from)),
        to: EffectPath::new(provider_identity(), path(to)),
        identity: RelocationIdentity::new(identity).expect("valid relocation identity"),
    }
}

fn replace_bytes(provider: &dyn VfsProvider, target: &VPath, bytes: &[u8]) {
    let mut writer = provider
        .write(target, WriteOptions::default())
        .expect("open replacement");
    writer.write_all(bytes).expect("write replacement");
    writer.finish().expect("publish replacement");
}

fn read_bytes(provider: &dyn VfsProvider, target: &VPath) -> Vec<u8> {
    let mut reader = provider.read(target).expect("open file");
    reader.read_to_end().expect("read file")
}

#[test]
fn created_tree_reverse_plan_is_leaf_first_with_an_exact_guard_tag_per_effect() {
    let receipt = UndoReceipt::new(
        JobId::new(41),
        UndoOrigin::Copy,
        73,
        vec![
            created("/tree", MutationProof::new(1, [1; 16])),
            created("/tree/child.txt", MutationProof::new(1, [2; 16])),
        ],
    );

    let plan = plan_created_reversal(&receipt).expect("plan Created effects");

    assert_eq!(plan.items().len(), 2);
    assert!(matches!(
        &plan.items()[0],
        ReversePlanItem::RemoveCreated { target, tag, .. }
            if target.path() == &path("/tree/child.txt")
                && tag.as_str() == "uc-29-49-1"
    ));
    assert!(matches!(
        &plan.items()[1],
        ReversePlanItem::RemoveCreated { target, tag, .. }
            if target.path() == &path("/tree")
                && tag.as_str() == "uc-29-49-0"
    ));
}

#[test]
fn relocation_reverse_plan_uses_to_to_from_direction_in_receipt_reverse_order() {
    let receipt = UndoReceipt::new(
        JobId::new(51),
        UndoOrigin::MultiRename,
        83,
        vec![
            relocated("/a", "/temporary", "entry-a"),
            relocated("/b", "/a", "entry-b"),
            relocated("/temporary", "/b", "entry-a"),
        ],
    );

    let plan = plan_reversal(&receipt).expect("plan relocated effects");

    let directions: Vec<_> = plan
        .items()
        .iter()
        .map(|item| match item {
            ReversePlanItem::Relocate {
                source,
                destination,
                ..
            } => (source.path().display(), destination.path().display()),
            other => panic!("expected relocation, got {other:?}"),
        })
        .collect();
    assert_eq!(
        directions,
        vec![
            ("/b".to_owned(), "/temporary".to_owned()),
            ("/a".to_owned(), "/b".to_owned()),
            ("/temporary".to_owned(), "/a".to_owned()),
        ]
    );
}

#[test]
fn later_file_edits_travel_back_with_the_same_relocated_entry() {
    let vfs = FakeVfs::builder()
        .file_with_content("/moved.txt", b"original".to_vec())
        .build();
    let identity = vfs
        .capture_relocation_identity(&path("/moved.txt"))
        .expect("capture moved entry identity");
    let receipt = UndoReceipt::new(
        JobId::new(52),
        UndoOrigin::Rename,
        84,
        vec![relocated("/original.txt", "/moved.txt", &identity)],
    );
    replace_bytes(&vfs, &path("/moved.txt"), b"edited later");
    let plan = plan_reversal(&receipt).expect("plan relocation");

    preflight_reverse_plan(&plan, &provider_identity(), &vfs).expect("preflight relocation");
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Relocated
    );
    assert_eq!(read_bytes(&vfs, &path("/original.txt")), b"edited later");
    assert!(vfs.metadata(&path("/moved.txt")).is_err());
}

#[test]
fn occupied_original_fails_whole_plan_preflight_before_any_relocation_mutates() {
    let vfs = FakeVfs::builder()
        .file_with_content("/first-moved", b"first".to_vec())
        .file_with_content("/second-moved", b"second".to_vec())
        .file_with_content("/second-original", b"collision".to_vec())
        .build();
    let first_identity = vfs
        .capture_relocation_identity(&path("/first-moved"))
        .expect("first identity");
    let second_identity = vfs
        .capture_relocation_identity(&path("/second-moved"))
        .expect("second identity");
    let receipt = UndoReceipt::new(
        JobId::new(53),
        UndoOrigin::MultiRename,
        85,
        vec![
            relocated("/second-original", "/second-moved", &second_identity),
            relocated("/first-original", "/first-moved", &first_identity),
        ],
    );
    let plan = plan_reversal(&receipt).expect("plan relocations");

    assert_eq!(
        preflight_reverse_plan(&plan, &provider_identity(), &vfs),
        Err(ReversePreflightError::Refused {
            item_index: 1,
            reason: ReverseRefusal::DestinationOccupied,
        })
    );
    assert_eq!(read_bytes(&vfs, &path("/first-moved")), b"first");
    assert_eq!(read_bytes(&vfs, &path("/second-moved")), b"second");
    assert_eq!(read_bytes(&vfs, &path("/second-original")), b"collision");
}

#[test]
fn recreated_relocation_destination_is_stale_and_remains_untouched() {
    let vfs = FakeVfs::builder()
        .file_with_content("/moved", b"recorded".to_vec())
        .build();
    let identity = vfs
        .capture_relocation_identity(&path("/moved"))
        .expect("recorded identity");
    vfs.delete(&path("/moved"), quickthorn_vfs::DeleteMode::Single)
        .expect("remove recorded entry");
    replace_bytes(&vfs, &path("/moved"), b"replacement");
    let receipt = UndoReceipt::new(
        JobId::new(54),
        UndoOrigin::Rename,
        86,
        vec![relocated("/original", "/moved", &identity)],
    );
    let plan = plan_reversal(&receipt).expect("plan relocation");

    assert_eq!(
        preflight_reverse_plan(&plan, &provider_identity(), &vfs),
        Err(ReversePreflightError::Refused {
            item_index: 0,
            reason: ReverseRefusal::Stale,
        })
    );
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::Stale)
    );
    assert_eq!(read_bytes(&vfs, &path("/moved")), b"replacement");
    assert!(vfs.metadata(&path("/original")).is_err());
}

#[test]
fn source_occupancy_after_preflight_is_refused_at_the_rename_boundary() {
    let vfs = FakeVfs::builder()
        .file_with_content("/moved", b"moved entry".to_vec())
        .build();
    let identity = vfs
        .capture_relocation_identity(&path("/moved"))
        .expect("recorded identity");
    let receipt = UndoReceipt::new(
        JobId::new(55),
        UndoOrigin::Move,
        87,
        vec![relocated("/original", "/moved", &identity)],
    );
    let plan = plan_reversal(&receipt).expect("plan relocation");
    preflight_reverse_plan(&plan, &provider_identity(), &vfs).expect("free original preflight");
    replace_bytes(&vfs, &path("/original"), b"racing occupant");

    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::DestinationOccupied)
    );
    assert_eq!(read_bytes(&vfs, &path("/moved")), b"moved entry");
    assert_eq!(read_bytes(&vfs, &path("/original")), b"racing occupant");
}

#[test]
fn later_nested_directory_edits_travel_back_with_the_relocated_tree() {
    let vfs = FakeVfs::builder().dir("/moved").build();
    let identity = vfs
        .capture_relocation_identity(&path("/moved"))
        .expect("directory identity");
    replace_bytes(&vfs, &path("/moved/later.txt"), b"later child");
    let receipt = UndoReceipt::new(
        JobId::new(56),
        UndoOrigin::Move,
        88,
        vec![relocated("/original", "/moved", &identity)],
    );
    let plan = plan_reversal(&receipt).expect("plan directory relocation");

    preflight_reverse_plan(&plan, &provider_identity(), &vfs).expect("preflight directory");
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Relocated
    );
    assert_eq!(
        read_bytes(&vfs, &path("/original/later.txt")),
        b"later child"
    );
}

#[test]
fn multi_rename_swap_preflights_virtually_and_unwinds_in_reverse_order() {
    let vfs = FakeVfs::builder()
        .file_with_content("/a", b"A".to_vec())
        .file_with_content("/b", b"B".to_vec())
        .build();
    let identity_a = vfs
        .capture_relocation_identity(&path("/a"))
        .expect("A identity");
    let identity_b = vfs
        .capture_relocation_identity(&path("/b"))
        .expect("B identity");
    vfs.rename(&path("/a"), &path("/temporary"), RenameOptions::default())
        .expect("park A");
    vfs.rename(&path("/b"), &path("/a"), RenameOptions::default())
        .expect("move B to A");
    vfs.rename(&path("/temporary"), &path("/b"), RenameOptions::default())
        .expect("move A to B");
    let receipt = UndoReceipt::new(
        JobId::new(57),
        UndoOrigin::MultiRename,
        89,
        vec![
            relocated("/a", "/temporary", &identity_a),
            relocated("/b", "/a", &identity_b),
            relocated("/temporary", "/b", &identity_a),
        ],
    );
    let plan = plan_reversal(&receipt).expect("plan swap reversal");

    preflight_reverse_plan(&plan, &provider_identity(), &vfs).expect("preflight swap");
    let outcomes: Vec<_> = plan
        .items()
        .iter()
        .map(|item| {
            execute_reverse_item(
                item,
                &provider_identity(),
                &vfs,
                ReverseExecutionMode::Fresh,
            )
        })
        .collect();
    assert_eq!(outcomes, vec![ReverseItemOutcome::Relocated; 3]);
    assert_eq!(read_bytes(&vfs, &path("/a")), b"A");
    assert_eq!(read_bytes(&vfs, &path("/b")), b"B");
    assert!(vfs.metadata(&path("/temporary")).is_err());
}

#[test]
fn relocation_chain_unwinds_without_treating_a_planned_vacancy_as_a_collision() {
    let vfs = FakeVfs::builder()
        .file_with_content("/b", b"A".to_vec())
        .file_with_content("/c", b"B".to_vec())
        .build();
    let identity_a = vfs
        .capture_relocation_identity(&path("/b"))
        .expect("A identity");
    let identity_b = vfs
        .capture_relocation_identity(&path("/c"))
        .expect("B identity");
    let receipt = UndoReceipt::new(
        JobId::new(59),
        UndoOrigin::MultiRename,
        91,
        vec![
            relocated("/b", "/c", &identity_b),
            relocated("/a", "/b", &identity_a),
        ],
    );
    let plan = plan_reversal(&receipt).expect("plan chain reversal");

    preflight_reverse_plan(&plan, &provider_identity(), &vfs).expect("preflight chain");
    for item in plan.items() {
        assert_eq!(
            execute_reverse_item(
                item,
                &provider_identity(),
                &vfs,
                ReverseExecutionMode::Fresh,
            ),
            ReverseItemOutcome::Relocated
        );
    }
    assert_eq!(read_bytes(&vfs, &path("/a")), b"A");
    assert_eq!(read_bytes(&vfs, &path("/b")), b"B");
    assert!(vfs.metadata(&path("/c")).is_err());
}

#[test]
fn checkpointed_relocation_is_idempotent_but_fresh_missing_source_is_stale() {
    let vfs = FakeVfs::builder()
        .file_with_content("/moved", b"entry".to_vec())
        .build();
    let identity = vfs
        .capture_relocation_identity(&path("/moved"))
        .expect("identity");
    let receipt = UndoReceipt::new(
        JobId::new(58),
        UndoOrigin::Rename,
        90,
        vec![relocated("/original", "/moved", &identity)],
    );
    let plan = plan_reversal(&receipt).expect("plan relocation");
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Relocated
    );
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::Missing)
    );
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::RecoveredCheckpointed,
        ),
        ReverseItemOutcome::AlreadyRelocated
    );
}

/// After a power cut the last few items may have run without a checkpoint.
#[test]
fn an_item_that_ran_just_before_a_power_cut_counts_only_when_its_result_is_there() {
    let vfs = FakeVfs::builder()
        .file_with_content("/moved", b"entry".to_vec())
        .file_with_content("/copy", b"copy".to_vec())
        .build();
    let identity = vfs
        .capture_relocation_identity(&path("/moved"))
        .expect("identity");
    let proof = vfs.capture_mutation_proof(&path("/copy")).expect("proof");
    let receipt = UndoReceipt::new(
        JobId::new(59),
        UndoOrigin::Copy,
        91,
        vec![
            relocated("/original", "/moved", &identity),
            created("/copy", proof),
        ],
    );
    let plan = plan_reversal(&receipt).expect("plan");
    let run = |item| {
        execute_reverse_item(
            item,
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::RecoveredUncertain,
        )
    };
    let [remove, relocate] = plan.items() else {
        panic!("two items");
    };
    assert_eq!(
        run(remove),
        ReverseItemOutcome::Removed,
        "it had not run yet"
    );
    assert_eq!(run(remove), ReverseItemOutcome::AlreadyRemoved);
    assert_eq!(run(relocate), ReverseItemOutcome::Relocated);
    assert_eq!(run(relocate), ReverseItemOutcome::AlreadyRelocated);
    // Gone from both places: nothing shows that the item did this.
    vfs.delete(&path("/original"), quickthorn_vfs::DeleteMode::Single)
        .expect("remove");
    assert_eq!(
        run(relocate),
        ReverseItemOutcome::Refused(ReverseRefusal::Missing)
    );
}

#[test]
fn same_size_edit_is_refused_at_the_guard_boundary_and_preserved_byte_exactly() {
    let vfs = FakeVfs::builder()
        .file_with_content("/copy.txt", b"before".to_vec())
        .build();
    let target = path("/copy.txt");
    let proof = vfs
        .capture_mutation_proof(&target)
        .expect("capture created result");
    let receipt = UndoReceipt::new(
        JobId::new(42),
        UndoOrigin::Copy,
        74,
        vec![created("/copy.txt", proof)],
    );
    let plan = plan_created_reversal(&receipt).expect("plan Created effect");
    replace_bytes(&vfs, &target, b"edited");

    let outcome = execute_reverse_item(
        &plan.items()[0],
        &provider_identity(),
        &vfs,
        ReverseExecutionMode::Fresh,
    );

    assert_eq!(outcome, ReverseItemOutcome::Refused(ReverseRefusal::Stale));
    assert_eq!(read_bytes(&vfs, &target), b"edited");
}

#[test]
fn created_tree_removes_its_known_child_before_its_original_empty_directory() {
    let vfs = FakeVfs::builder().dir("/tree").build();
    let directory = path("/tree");
    let directory_proof = vfs
        .capture_mutation_proof(&directory)
        .expect("capture newly created empty directory");
    let child = path("/tree/child.txt");
    replace_bytes(&vfs, &child, b"child");
    let child_proof = vfs
        .capture_mutation_proof(&child)
        .expect("capture created child");
    let receipt = UndoReceipt::new(
        JobId::new(43),
        UndoOrigin::Copy,
        75,
        vec![
            created("/tree", directory_proof),
            created("/tree/child.txt", child_proof),
        ],
    );
    let plan = plan_created_reversal(&receipt).expect("plan Created tree");

    let outcomes: Vec<_> = plan
        .items()
        .iter()
        .map(|item| {
            execute_reverse_item(
                item,
                &provider_identity(),
                &vfs,
                ReverseExecutionMode::Fresh,
            )
        })
        .collect();

    assert_eq!(
        outcomes,
        vec![ReverseItemOutcome::Removed, ReverseItemOutcome::Removed]
    );
    assert!(vfs.metadata(&directory).is_err());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_created_tree_proof_returns_to_its_created_state_after_known_children_are_removed() {
    let root = tempfile::tempdir().expect("local provider root");
    std::fs::create_dir(root.path().join("tree")).expect("create directory");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let directory = path("/tree");
    let directory_proof = provider
        .capture_mutation_proof(&directory)
        .expect("capture newly created empty directory");
    std::fs::write(root.path().join("tree/child.txt"), b"child").expect("create child");
    let child = path("/tree/child.txt");
    let child_proof = provider
        .capture_mutation_proof(&child)
        .expect("capture created child");
    let receipt = UndoReceipt::new(
        JobId::new(44),
        UndoOrigin::Copy,
        76,
        vec![
            created("/tree", directory_proof),
            created("/tree/child.txt", child_proof),
        ],
    );
    let plan = plan_created_reversal(&receipt).expect("plan local Created tree");

    let outcomes: Vec<_> = plan
        .items()
        .iter()
        .map(|item| {
            execute_reverse_item(
                item,
                &provider_identity(),
                &provider,
                ReverseExecutionMode::Fresh,
            )
        })
        .collect();

    assert_eq!(
        outcomes,
        vec![ReverseItemOutcome::Removed, ReverseItemOutcome::Removed]
    );
    assert!(!root.path().join("tree").exists());
}

#[test]
fn unchanged_created_file_is_removed_without_recursive_or_unconditional_delete() {
    let vfs = FakeVfs::builder()
        .file_with_content("/copy.txt", b"created bytes".to_vec())
        .build();
    let target = path("/copy.txt");
    let proof = vfs
        .capture_mutation_proof(&target)
        .expect("capture created output");
    let receipt = UndoReceipt::new(
        JobId::new(45),
        UndoOrigin::Copy,
        77,
        vec![created("/copy.txt", proof)],
    );
    let plan = plan_created_reversal(&receipt).expect("plan Created file");

    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Removed
    );
    assert!(vfs.metadata(&target).is_err());
}

#[test]
fn unrelated_new_child_refuses_directory_removal_and_preserves_the_tree() {
    let vfs = FakeVfs::builder().dir("/tree").build();
    let directory = path("/tree");
    let proof = vfs
        .capture_mutation_proof(&directory)
        .expect("capture empty directory");
    replace_bytes(&vfs, &path("/tree/unrelated.txt"), b"keep me");
    let receipt = UndoReceipt::new(
        JobId::new(46),
        UndoOrigin::Mkdir,
        78,
        vec![created("/tree", proof)],
    );
    let plan = plan_created_reversal(&receipt).expect("plan Created directory");

    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::DirectoryNotEmpty)
    );
    assert_eq!(read_bytes(&vfs, &path("/tree/unrelated.txt")), b"keep me");
    assert!(vfs.metadata(&directory).is_ok());
}

#[test]
fn recreated_output_with_the_same_bytes_is_stale_and_is_preserved() {
    let vfs = FakeVfs::builder()
        .file_with_content("/copy.txt", b"same bytes".to_vec())
        .build();
    let target = path("/copy.txt");
    let proof = vfs
        .capture_mutation_proof(&target)
        .expect("capture original created output");
    vfs.delete(&target, quickthorn_vfs::DeleteMode::Single)
        .expect("remove original output outside Quickthorn undo");
    replace_bytes(&vfs, &target, b"same bytes");
    let receipt = UndoReceipt::new(
        JobId::new(47),
        UndoOrigin::Copy,
        79,
        vec![created("/copy.txt", proof)],
    );
    let plan = plan_created_reversal(&receipt).expect("plan Created file");

    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::Stale)
    );
    assert_eq!(read_bytes(&vfs, &target), b"same bytes");
}

#[test]
fn missing_created_output_is_stale_fresh_but_idempotent_after_a_durable_checkpoint() {
    let receipt = UndoReceipt::new(
        JobId::new(48),
        UndoOrigin::CreateFile,
        80,
        vec![created("/missing.txt", MutationProof::new(1, [9; 16]))],
    );
    let plan = plan_created_reversal(&receipt).expect("plan missing Created file");
    let vfs = FakeVfs::builder().build();

    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::Missing)
    );
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::RecoveredCheckpointed,
        ),
        ReverseItemOutcome::AlreadyRemoved
    );
}

#[test]
fn provider_identity_mismatch_refuses_without_touching_the_created_output() {
    let vfs = FakeVfs::builder()
        .file_with_content("/copy.txt", b"keep".to_vec())
        .build();
    let target = path("/copy.txt");
    let proof = vfs.capture_mutation_proof(&target).expect("capture output");
    let receipt = UndoReceipt::new(
        JobId::new(49),
        UndoOrigin::Copy,
        81,
        vec![created("/copy.txt", proof)],
    );
    let plan = plan_created_reversal(&receipt).expect("plan Created file");

    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &ProviderIdentity::new("other:provider"),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch)
    );
    assert_eq!(read_bytes(&vfs, &target), b"keep");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_guard_boundary_never_deletes_a_new_public_occupant() {
    use std::sync::{Arc, Barrier};
    use std::thread;

    const SPARSE_LEN: u64 = 32 * 1024 * 1024;

    let root = tempfile::tempdir().expect("local provider root");
    let real = root.path().join("created.bin");
    std::fs::File::create(&real)
        .expect("create sparse output")
        .set_len(SPARSE_LEN)
        .expect("size sparse output");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let target = path("/created.bin");
    let proof = provider
        .capture_mutation_proof(&target)
        .expect("capture created sparse output");
    let receipt = UndoReceipt::new(
        JobId::new(50),
        UndoOrigin::Copy,
        82,
        vec![created("/created.bin", proof)],
    );
    let plan = plan_created_reversal(&receipt).expect("plan Created file");
    let barrier = Arc::new(Barrier::new(2));
    let injector_barrier = Arc::clone(&barrier);
    let injector_path = real.clone();
    let injector = thread::spawn(move || {
        injector_barrier.wait();
        while injector_path.exists() {
            thread::yield_now();
        }
        std::fs::write(injector_path, b"new occupant").expect("inject new public occupant");
    });
    barrier.wait();

    let outcome = execute_reverse_item(
        &plan.items()[0],
        &provider_identity(),
        &provider,
        ReverseExecutionMode::Fresh,
    );
    injector.join().expect("injector thread");

    assert_eq!(outcome, ReverseItemOutcome::Removed);
    assert_eq!(
        std::fs::read(real).expect("read new occupant"),
        b"new occupant"
    );
}

/// A power cut while a file was on its way back leaves half of it under its
/// real name, marked. A resumed undo clears that away; nothing else goes.
#[test]
#[cfg(windows)]
fn bringing_a_file_back_replaces_only_its_own_unfinished_copy() {
    use std::io::Write as _;
    use std::os::windows::fs::OpenOptionsExt as _;

    const HIDDEN_SYSTEM_TEMPORARY: u32 = 0x2 | 0x4 | 0x100;
    let root = tempfile::tempdir().expect("folder");
    let (from, to) = (root.path().join("from.txt"), root.path().join("to.txt"));
    let provider = LocalProvider::new(root.path().to_path_buf());
    let run = |mode| {
        let proof = provider
            .capture_mutation_proof(&path("/to.txt"))
            .expect("proof");
        let receipt = UndoReceipt::new(
            JobId::new(60),
            UndoOrigin::Move,
            92,
            vec![UndoEffect::MovedCrossVolume {
                from: EffectPath::new(provider_identity(), path("/from.txt")),
                to: EffectPath::new(provider_identity(), path("/to.txt")),
                proof,
                backup: None,
            }],
        );
        let plan = plan_reversal(&receipt).expect("plan");
        execute_reverse_item(&plan.items()[0], &provider_identity(), &provider, mode)
    };
    let occupied = ReverseItemOutcome::Refused(ReverseRefusal::DestinationOccupied);
    let half = |attributes| {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .attributes(attributes)
            .open(&from)
            .and_then(|mut file| file.write_all(b"who"))
            .expect("half a file");
    };

    std::fs::write(&to, b"whole").expect("file");
    let time = std::fs::metadata(&to)
        .and_then(|m| m.modified())
        .expect("time");
    half(HIDDEN_SYSTEM_TEMPORARY);
    assert_eq!(run(ReverseExecutionMode::Fresh), occupied);
    assert_eq!(
        run(ReverseExecutionMode::RecoveredUncertain),
        ReverseItemOutcome::Relocated
    );
    assert_eq!(std::fs::read(&from).expect("file"), b"whole");
    let found = std::fs::metadata(&from).expect("file");
    assert_eq!(found.modified().expect("time"), time);
    assert!(!to.exists());

    // Somebody's own file under that name stays.
    std::fs::remove_file(&from).expect("remove");
    std::fs::write(&to, b"whole").expect("file");
    half(0x2);
    assert_eq!(run(ReverseExecutionMode::RecoveredUncertain), occupied);
    assert_eq!(std::fs::read(&from).expect("file"), b"who");
    assert_eq!(std::fs::read(&to).expect("file"), b"whole");
}
