//! Integration test for `quickthorn-cli drives`: enumerated mount roots must be
//! REAL, listable filesystem paths, not merely non-empty text.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;
use std::process::Command;

#[test]
fn drives_prints_at_least_one_real_listable_root() {
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("drives")
        .output()
        .expect("quickthorn-cli drives must spawn and run to completion");

    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let rows: Vec<&str> = stdout.lines().filter(|l| !l.is_empty()).collect();
    assert!(
        !rows.is_empty(),
        "expected at least one enumerated mount root, got empty output"
    );
    for row in &rows {
        let (root, rest) = row
            .split_once('\t')
            .unwrap_or_else(|| panic!("drive row must contain a capacity suffix: `{row}`"));
        let (capacity, media) = rest
            .rsplit_once('\t')
            .unwrap_or_else(|| panic!("drive row must print media: `{row}`"));
        assert!(
            matches!(media, "fixed" | "removable" | "unknown"),
            "drive row must print media: `{row}`"
        );
        assert!(
            capacity == "space unknown" || capacity.contains(" free of "),
            "drive row must contain known or explicit unknown capacity: `{row}`"
        );
        let path = Path::new(root);
        assert!(
            path.exists(),
            "printed root `{root}` must be a real, existing filesystem path"
        );
        assert!(
            path.read_dir().is_ok(),
            "printed root `{root}` must be listable (a real mount root, not a dangling entry)"
        );
    }
}
