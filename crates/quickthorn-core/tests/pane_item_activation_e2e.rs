//! Product-loop e2e.json must record Linux native results separately from
//! compile-only Windows/macOS coverage. A leftover "notRun" / "Proposal only"
//! stamp is stale once the authored cmds have been run on Linux.
#![allow(clippy::expect_used, clippy::panic)]

const E2E: &str =
    include_str!("../../../openspec/changes/archive/2026-09-10-pane-item-activation/e2e.json");
const RUNNING: &str = include_str!("../../../docs/running-quickthorn.md");

#[test]
fn e2e_json_records_linux_native_not_proposal_only() {
    assert!(
        !E2E.contains("\"status\": \"notRun\""),
        "e2e.json still says notRun"
    );
    assert!(
        !E2E.contains("Proposal only"),
        "e2e.json still says Proposal only"
    );
    assert!(
        E2E.contains("Linux"),
        "e2e.json must record that the authored cmds ran on Linux, got {E2E}"
    );
    let lowered = E2E.to_ascii_lowercase();
    assert!(
        lowered.contains("windows") && lowered.contains("macos") && lowered.contains("not run"),
        "e2e.json must say Windows/macOS native was not run, got {E2E}"
    );
}

#[test]
fn running_quickthorn_matrix_separates_linux_native_from_compile_only() {
    let linux = RUNNING
        .lines()
        .find(|line| line.starts_with("| Linux |"))
        .expect("Linux runnable-matrix row");
    assert!(
        linux.contains("Native Linux"),
        "Linux row must claim native evidence, got {linux}"
    );
    assert!(
        linux.contains("Windows/macOS native input was not run"),
        "Linux row must not claim other-OS native, got {linux}"
    );
    let macos = RUNNING
        .lines()
        .find(|line| line.starts_with("| macOS |"))
        .expect("macOS runnable-matrix row");
    assert!(
        macos.contains("Not natively run"),
        "macOS row must stay compile-only, got {macos}"
    );
    let windows = RUNNING
        .lines()
        .find(|line| line.starts_with("| Windows |"))
        .expect("Windows runnable-matrix row");
    assert!(
        windows.contains("Not natively run"),
        "Windows row must stay compile-only, got {windows}"
    );
}
