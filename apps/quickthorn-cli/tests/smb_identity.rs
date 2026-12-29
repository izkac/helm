#![allow(clippy::expect_used)]

use quickthorn_platform::opener::{FakeOpener, SystemOpener};
use std::sync::Arc;

#[test]
fn smb_assist_names_only_the_exact_endpoint_from_metadata() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let winner = dir.path().join("chosen-root");
    let sibling = dir.path().join("sibling-root");
    std::fs::create_dir(&winner).expect("winner root");
    std::fs::create_dir(&sibling).expect("sibling root");
    let fixture = dir.path().join("drives.json");
    std::fs::write(&fixture, serde_json::to_vec(&serde_json::json!([
        {"root": sibling, "label": "nas.local Public", "kind": "network", "smb_identity": {"host": "nas.local", "share": "Storage"}},
        {"root": winner, "label": "Chosen share", "kind": "network", "smb_identity": {"host": "NAS.local.", "share": "Public"}}
    ])).expect("serialize fixture")).expect("write fixture");
    let opener = Arc::new(FakeOpener::new());
    let rendered = quickthorn_cli::run_smb_assist(
        "nas.local",
        "Public",
        true,
        Arc::clone(&opener) as Arc<dyn SystemOpener>,
        Some(&fixture),
    )
    .expect("exact mounted endpoint opens");
    assert!(
        rendered.contains(&winner.display().to_string()),
        "{rendered}"
    );
    assert!(
        !rendered.contains(&sibling.display().to_string()),
        "{rendered}"
    );
    assert!(opener.mounted_invokes().is_empty());
}

#[test]
fn smb_assist_rejects_sibling_and_unknown_identity() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let fixture = dir.path().join("drives.json");
    let root = dir.path().join("nas.local-Public");
    std::fs::create_dir(&root).expect("root");
    for identity in [
        serde_json::json!({"host": "nas.local", "share": "Storage"}),
        serde_json::Value::Null,
    ] {
        std::fs::write(&fixture, serde_json::to_vec(&serde_json::json!([
            {"root": root, "label": "nas.local Public", "kind": "network", "smb_identity": identity}
        ])).expect("serialize fixture")).expect("write fixture");
        let opener = Arc::new(FakeOpener::new());
        let error = quickthorn_cli::run_smb_assist(
            "nas.local",
            "Public",
            true,
            Arc::clone(&opener) as Arc<dyn SystemOpener>,
            Some(&fixture),
        )
        .expect_err("a different/unknown share cannot satisfy Open");
        assert!(error.to_string().contains("did not appear"), "{error}");
        assert_eq!(opener.mounted_invokes().len(), 1);
    }
}
