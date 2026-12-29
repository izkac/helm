//! Zip / tar archive providers against the shared write-side conformance suite.
//!
//! Each case gets a fresh empty archive on a FakeVfs parent. Archive providers
//! report `watch: false`; the runner skips cases whose `requires` include that
//! flag (none today). Capability obligations still assert the watch refusal.
//!
//! SevenZ is read-only (`write`/`mkdir`/`delete`/`rename` false), so the
//! write-side suite would skip every case (no way to seed an empty medium).
//! Read/mutation contracts for 7z live in `sevenz_archive_provider.rs`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{Cursor, Write};
use std::sync::Arc;

use quickthorn_testkit::conformance::{
    self, CaseSensitivity, Expectations, ProviderInstance, ProviderUnderTest, RenameOverExisting,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ArchiveKind, TarArchiveProvider, VPath, VfsProvider, ZipArchiveProvider};

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid path")
}

fn zip_expectations() -> Expectations {
    Expectations {
        case_sensitivity: CaseSensitivity::Sensitive,
        rename_over_existing: RenameOverExisting::Refuse,
        reserved_names: Vec::new(),
        // ZIP member names accept the suite's ~305-character probe.
        max_path_len: None,
    }
}

/// ustar `Header::set_path` accepts at most 100 bytes for a file member name
/// (measured). Display form is `"/" + name`, so the declared limit is 101.
fn tar_expectations() -> Expectations {
    Expectations {
        case_sensitivity: CaseSensitivity::Sensitive,
        rename_over_existing: RenameOverExisting::Refuse,
        reserved_names: Vec::new(),
        max_path_len: Some(101),
    }
}

/// Minimal valid empty zip (central directory only).
fn empty_zip_bytes() -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let writer = zip::ZipWriter::new(&mut cursor);
        writer.finish().expect("empty zip");
    }
    cursor.into_inner()
}

/// Minimal valid empty ustar.
fn empty_tar_bytes() -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut buf);
        builder.finish().expect("empty tar");
    }
    buf
}

fn empty_tar_gz_bytes() -> Vec<u8> {
    let tar = empty_tar_bytes();
    let mut out = Vec::new();
    {
        let mut encoder = flate2::write::GzEncoder::new(&mut out, flate2::Compression::default());
        encoder.write_all(&tar).expect("gzip write");
        encoder.finish().expect("gzip finish");
    }
    out
}

/// RED fixture: archive path is missing on the parent — list/read/write fail.
fn broken_zip_missing_blob() -> ProviderUnderTest {
    ProviderUnderTest::new(
        "ZipArchiveProvider(missing blob)",
        zip_expectations(),
        || {
            let parent = Arc::new(FakeVfs::empty());
            let zip = ZipArchiveProvider::new(
                Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
                vp("/data/missing.zip"),
            );
            ProviderInstance::owning(Box::new(zip), parent)
        },
    )
}

fn zip_under_test() -> ProviderUnderTest {
    ProviderUnderTest::new("ZipArchiveProvider", zip_expectations(), || {
        let parent = Arc::new(
            FakeVfs::builder()
                .dir("/data")
                .file_with_content("/data/archive.zip", empty_zip_bytes())
                .build(),
        );
        let zip = ZipArchiveProvider::new(
            Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
            vp("/data/archive.zip"),
        );
        ProviderInstance::owning(Box::new(zip), parent)
    })
}

fn tar_under_test() -> ProviderUnderTest {
    ProviderUnderTest::new("TarArchiveProvider", tar_expectations(), || {
        let parent = Arc::new(
            FakeVfs::builder()
                .dir("/data")
                .file_with_content("/data/archive.tar", empty_tar_bytes())
                .build(),
        );
        let tar = TarArchiveProvider::new(
            Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
            vp("/data/archive.tar"),
            ArchiveKind::Tar,
        );
        ProviderInstance::owning(Box::new(tar), parent)
    })
}

fn tar_gz_under_test() -> ProviderUnderTest {
    ProviderUnderTest::new("TarArchiveProvider(TarGz)", tar_expectations(), || {
        let parent = Arc::new(
            FakeVfs::builder()
                .dir("/data")
                .file_with_content("/data/archive.tar.gz", empty_tar_gz_bytes())
                .build(),
        );
        let tar = TarArchiveProvider::new(
            Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
            vp("/data/archive.tar.gz"),
            ArchiveKind::TarGz,
        );
        ProviderInstance::owning(Box::new(tar), parent)
    })
}

/// Cases the suite must skip for archive providers. Measured by running the
/// suite — do not invent entries here without a matching skip reason.
///
/// Archives do not advertise `fast_copy` (F75); those two cases skip by
/// capability. `watch: false` still does not produce runner skips (no case
/// requires `Capability::Watch`); watch refusal is covered inside
/// `capability_flags_are_obligations`. Proof and backup cases skip because an
/// archive rewrite cannot conditionally publish against the exact blob read,
/// so writable archives keep both undo capability flags false.
const ARCHIVE_EXPECTED_SKIPS: &[&str] = &[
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
    "set_attributes_updates_mtime_and_preserves_contents",
];

#[test]
fn suite_rejects_a_zip_provider_whose_archive_blob_is_missing() {
    let report = conformance::run(&broken_zip_missing_blob());
    assert!(
        !report.failures().is_empty(),
        "a zip over a missing parent blob must fail the suite, not pass silently\n{}",
        report.render()
    );
}

#[test]
fn zip_archive_provider_passes_the_write_side_conformance_suite() {
    let report = conformance::run(&zip_under_test());
    report.assert_conformant_with_skips(ARCHIVE_EXPECTED_SKIPS);
    assert_eq!(
        report.passed_case_names().len() + report.skipped_case_names().len(),
        conformance::cases().len(),
        "every case must be accounted for\n{}",
        report.render()
    );
}

#[test]
fn tar_archive_provider_passes_the_write_side_conformance_suite() {
    let report = conformance::run(&tar_under_test());
    report.assert_conformant_with_skips(ARCHIVE_EXPECTED_SKIPS);
    assert_eq!(
        report.passed_case_names().len() + report.skipped_case_names().len(),
        conformance::cases().len(),
        "every case must be accounted for\n{}",
        report.render()
    );
}

#[test]
fn tar_gz_archive_provider_passes_the_write_side_conformance_suite() {
    let report = conformance::run(&tar_gz_under_test());
    report.assert_conformant_with_skips(ARCHIVE_EXPECTED_SKIPS);
    assert_eq!(
        report.passed_case_names().len() + report.skipped_case_names().len(),
        conformance::cases().len(),
        "every case must be accounted for\n{}",
        report.render()
    );
}
