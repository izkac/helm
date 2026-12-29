#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

#[test]
fn small_file_case_drives_the_durable_engine_and_verifies_output() {
    let root = tempfile::tempdir().expect("benchmark parent");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "bench",
            "--small-files",
            "--entries",
            "8",
            "--iterations",
            "1",
            "--small-files-root",
        ])
        .arg(root.path())
        .output()
        .expect("run CLI");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("benchmark JSON");
    assert_eq!(report["case"], "small-files");
    assert_eq!(report["verified_files_per_sample"], 8);
    assert_eq!(report["file_bytes"], 5000);
    assert_eq!(
        report["samples_seconds"].as_array().expect("samples").len(),
        1
    );
    assert_eq!(
        std::fs::read_dir(root.path()).expect("parent").count(),
        0,
        "only the benchmark's owned temporary tree is removed"
    );
}

#[test]
fn small_file_check_refuses_an_undersized_fixture() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["bench", "--small-files", "--entries", "8", "--check"])
        .output()
        .expect("run CLI");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("at least 10000 entries and 3 iterations")
    );
}
