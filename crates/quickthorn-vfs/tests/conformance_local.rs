//! `LocalProvider` against the shared write-side conformance suite.
//!
//! This is the test the suite exists for. `FakeVfs` passing it proves the
//! cases are self-consistent; `LocalProvider` passing the **same** cases is
//! what makes them a contract, because a semantic the two implement
//! differently is precisely the defect that ships green unit tests and
//! corrupts real files.
//!
//! Every case gets its own `TempDir`, handed to the instance rather than
//! dropped here, so "a fresh provider per case" and "no test writes outside a
//! directory it owns" are one mechanism instead of two conventions that can
//! drift apart. The assertions at the bottom hold the harness to both.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use quickthorn_testkit::conformance::{
    self, CaseSensitivity, Expectations, ProviderInstance, ProviderUnderTest,
};
use quickthorn_vfs::LocalProvider;

/// What this OS's default filesystem actually does, declared rather than
/// discovered.
///
/// A declaration the suite then holds us to from both sides: it asserts the
/// declared behaviour *and* fails a provider whose behaviour contradicts what
/// it declared. Guessing wrong therefore surfaces as a failure naming the
/// case, not as a silently skipped one.
fn local_expectations() -> Expectations {
    Expectations {
        // ext4 and friends are case-sensitive; default APFS and NTFS fold.
        // This is the one axis where the same code genuinely means different
        // things on different machines, which is why the descriptor exists.
        case_sensitivity: if cfg!(any(target_os = "macos", target_os = "windows")) {
            CaseSensitivity::Insensitive
        } else {
            CaseSensitivity::Sensitive
        },
        // Not a platform choice: the contract settles on refusing, and
        // `LocalProvider::rename` implements it on top of a `rename(2)` that
        // would otherwise clobber.
        rename_over_existing: conformance::RenameOverExisting::Refuse,
        reserved_names: Vec::new(),
        // `LocalProvider::resolve` prefixes every Windows path with `\\?\`
        // unconditionally, so the legacy MAX_PATH limit does not apply and
        // there is no limit worth modelling on any supported platform.
        //
        // Reserved DOS device names (`con`/`prn`/…) are likewise empty: the
        // same `\\?\` form bypasses that namespace, so creating `con`
        // returns `Ok(())`. Declaring names the provider does not refuse
        // fails the suite's declaration check. Soft refusal is a later
        // product decision, not a claim while the medium accepts them.
        max_path_len: None,
    }
}

/// Strong mutation proofs and undo backups need `LocalProvider`'s Linux-only
/// strong path geometry; elsewhere both capability flags are false.
const NON_LINUX_UNDO_SKIPS: &[&str] = &[
    "same_size_file_edit_invalidates_a_mutation_proof",
    "directory_child_set_mutation_invalidates_a_mutation_proof",
    "guarded_delete_refuses_stale_state_and_preserves_changed_bytes",
    "guarded_delete_with_a_matching_proof_removes_the_entry",
    "guarded_recursive_directory_delete_is_refused",
    "stashing_and_restoring_a_destination_is_private_and_byte_exact",
    "occupied_restore_refuses_without_losing_either_entry",
    "exact_tag_cleanup_preserves_another_backup_and_a_user_lookalike",
    "ancestor_rename_carries_exact_backup_ownership",
];

#[test]
fn local_provider_passes_the_write_side_conformance_suite() {
    // Each case's temporary directory, recorded as the factory hands it out,
    // so the assertions below can prove both halves of "a fresh provider per
    // case, over a directory it owns and removes".
    let roots: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&roots);

    let under_test = ProviderUnderTest::new("LocalProvider", local_expectations(), move || {
        let dir = tempfile::tempdir().expect("temporary directory for one conformance case");
        recorder
            .lock()
            .expect("root recorder")
            .push(dir.path().to_path_buf());
        ProviderInstance::owning(Box::new(LocalProvider::new(dir.path().to_path_buf())), dir)
    });

    let report = conformance::run(&under_test);

    // Every capability is implemented, so every case must actually run —
    // except strong undo, which `LocalProvider` offers only on Linux and
    // Windows (ADR-0150).
    // `assert_conformant_with_skips` refuses any other skip as well as a
    // failure, which is what stops this from passing by quietly covering less
    // than `FakeVfs` does.
    let expected_skips: &[&str] = if cfg!(any(target_os = "linux", windows)) {
        &[]
    } else {
        NON_LINUX_UNDO_SKIPS
    };
    report.assert_conformant_with_skips(expected_skips);
    assert_eq!(
        report.passed_case_names().len(),
        conformance::cases().len() - expected_skips.len(),
        "every case must run against a provider that implements everything\n{}",
        report.render()
    );

    let roots = roots.lock().expect("root recorder");
    assert_eq!(
        roots.len(),
        conformance::cases().len(),
        "the factory must be called once per case — a shared provider lets one case pass \
         on another's leftovers"
    );
    let mut unique = roots.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), roots.len(), "each case needs its own root");
    for root in unique {
        assert!(
            !root.exists(),
            "the temporary root {} outlived its case",
            root.display()
        );
    }
}
