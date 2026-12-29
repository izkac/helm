//! No-replace publication on `SftpProvider`, against the fixture server.
//!
//! The shared no-replace conformance cases, run on their own so the SFTP
//! suite's unrelated platform differences cannot hide them, plus a raw look
//! at the server's directory: a refused publish must leave no staging file
//! behind even where the provider's own listing would hide one.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use quickthorn_testkit::conformance::{
    self, CaseSensitivity, CaseStatus, Expectations, ProviderInstance, ProviderUnderTest,
};
use quickthorn_vfs::sftp_fixture::FixtureServer;
use quickthorn_vfs::{VPath, VfsError, VfsProvider, WriteOptions};

const NO_REPLACE_CASES: &[&str] = &[
    "a_no_replace_write_reports_an_occupant_created_mid_write",
    "a_no_replace_write_to_a_free_destination_publishes_normally",
    "a_default_write_over_an_existing_file_replaces_it_atomically",
    "a_no_replace_fast_copy_never_replaces_an_occupant",
];

#[test]
fn sftp_provider_passes_the_no_replace_conformance_cases() {
    let expectations = Expectations {
        case_sensitivity: if cfg!(any(target_os = "macos", target_os = "windows")) {
            CaseSensitivity::Insensitive
        } else {
            CaseSensitivity::Sensitive
        },
        ..Expectations::default()
    };
    let under_test = ProviderUnderTest::new("SftpProvider", expectations, || {
        let server = FixtureServer::start(&[]);
        let provider = server.connect_provider();
        ProviderInstance::owning(Box::new(provider), server)
    });
    let report = conformance::run(&under_test);

    for case in NO_REPLACE_CASES {
        let status = report
            .outcomes
            .iter()
            .find(|outcome| outcome.case == *case)
            .map(|outcome| &outcome.status);
        assert_eq!(
            status,
            Some(&CaseStatus::Passed),
            "{case} must pass on SftpProvider\n{}",
            report.render()
        );
    }
}

#[test]
fn a_refused_no_replace_publish_leaves_nothing_on_the_server_but_the_occupant() {
    let server = FixtureServer::start(&[]);
    let provider = server.connect_provider();
    let dest = VPath::parse("/taken.bin").expect("vpath");

    let mut handle = provider
        .write(
            &dest,
            WriteOptions {
                no_replace: true,
                ..WriteOptions::default()
            },
        )
        .expect("open");
    handle.write_all(b"mine").expect("stage");
    std::fs::write(server.root_path().join("taken.bin"), b"theirs").expect("occupant");

    let err = handle.finish().expect_err("occupied destination");
    assert!(
        matches!(err, VfsError::AlreadyExists { .. }),
        "expected AlreadyExists, got {err:?}"
    );
    let names: Vec<String> = std::fs::read_dir(server.root_path())
        .expect("read server root")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        names,
        vec!["taken.bin".to_owned()],
        "staging must be removed"
    );
    assert_eq!(
        std::fs::read(server.root_path().join("taken.bin")).expect("read occupant"),
        b"theirs"
    );
}
