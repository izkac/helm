//! `SftpProvider` against the shared write-side conformance suite.
//!
//! Each case gets a fresh empty [`FixtureServer`] and a provider connected
//! with `insecure_accept_any_host_key` (fixture only). `SftpProvider` advertises
//! write / mkdir / delete / rename / `atomic_publish` and `watch: false`.
//!
//! Watch-dependent cases are skipped by the runner when advertised false;
//! today no suite case requires `Capability::Watch`, so the expected skip
//! list is empty — watch refusal still runs inside
//! `capability_flags_are_obligations`. Atomic-publish cases run because
//! `atomic_publish` is true.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use quickthorn_testkit::conformance::{
    self, CaseSensitivity, Expectations, ProviderInstance, ProviderUnderTest, RenameOverExisting,
};
use quickthorn_vfs::sftp_fixture::FixtureServer;
use quickthorn_vfs::VfsName;

/// The fixture writes a new file through a plain Win32 path, and whether a
/// DOS device name (`con`, `nul`, …) can be a file there depends on the
/// Windows build: older ones open the device, newer ones only treat the bare
/// name as special. So ask this host the same way the fixture will: a name is
/// reserved if a plain create fails or no such file appears afterwards.
fn dos_device_names_this_host_refuses() -> Vec<VfsName> {
    if !cfg!(windows) {
        return Vec::new();
    }
    ["con", "prn", "nul", "aux"]
        .into_iter()
        .filter(|name| {
            let dir = tempfile::tempdir().expect("probe dir");
            let created = std::fs::write(dir.path().join(name), b"probe").is_ok();
            let listed = std::fs::read_dir(dir.path())
                .expect("list probe dir")
                .any(|entry| entry.is_ok_and(|entry| entry.file_name() == *name));
            !(created && listed)
        })
        .map(VfsName::from)
        .collect()
}

fn sftp_expectations() -> Expectations {
    Expectations {
        // Fixture serves a local temp tree; on Linux that is case-sensitive.
        case_sensitivity: if cfg!(any(target_os = "macos", target_os = "windows")) {
            CaseSensitivity::Insensitive
        } else {
            CaseSensitivity::Sensitive
        },
        rename_over_existing: RenameOverExisting::Refuse,
        reserved_names: dos_device_names_this_host_refuses(),
        max_path_len: None,
    }
}

/// Cases the suite must skip for SFTP. Measured by running the suite — do not
/// invent entries here without a matching skip reason.
///
/// `watch: false` does not produce runner skips today (no case requires
/// `Capability::Watch`). Atomic-publish cases are **not** skipped because
/// `SftpProvider` advertises `atomic_publish: true`. Fast-copy cases skip
/// because SFTP does not advertise `fast_copy` (F75 — local-provider only).
/// Proof and backup cases skip because SFTP has no mutation-time conditional
/// primitive, so both undo capability flags remain false.
const SFTP_EXPECTED_SKIPS: &[&str] = &[
    "fast_copy_round_trip_is_byte_exact",
    "cancelled_fast_copy_leaves_no_destination_or_enumerable_temporary",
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

fn sftp_under_test() -> ProviderUnderTest {
    ProviderUnderTest::new("SftpProvider", sftp_expectations(), || {
        let server = FixtureServer::start(&[]);
        let provider = server.connect_provider();
        ProviderInstance::owning(Box::new(provider), server)
    })
}

#[test]
fn sftp_provider_passes_the_write_side_conformance_suite() {
    let report = conformance::run(&sftp_under_test());
    report.assert_conformant_with_skips(SFTP_EXPECTED_SKIPS);
    assert_eq!(
        report.passed_case_names().len() + report.skipped_case_names().len(),
        conformance::cases().len(),
        "every case must be accounted for\n{}",
        report.render()
    );
    // Advertised write surface must actually exercise, not skip past, the
    // write/mkdir/delete/rename/atomic cases. Empty skip list + full account
    // above already implies this; assert a non-trivial pass count so a
    // future suite that only skips does not go green quietly.
    assert!(
        report.passed_case_names().len() > 20,
        "expected most write-side cases to run against advertised SFTP caps\n{}",
        report.render()
    );
}
