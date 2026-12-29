#![allow(clippy::unwrap_used)] // Test fixture setup and assertions.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn managed(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command.args(["managed", "--config-dir"]).arg(config);
    command
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn add_root(config: &Path, root: &Path) {
    stdout(
        managed(config)
            .args([
                "config", "add-root", "fixture", "--mode", "observe", "--path",
            ])
            .arg(root)
            .output()
            .unwrap(),
    );
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
fn tree_hash(path: &Path) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut entries: Vec<_> = fs::read_dir(path).unwrap().map(Result::unwrap).collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    let mut hash = DefaultHasher::new();
    for entry in entries {
        entry.file_name().hash(&mut hash);
        let is_dir = entry.file_type().unwrap().is_dir();
        is_dir.hash(&mut hash);
        if is_dir {
            tree_hash(&entry.path()).hash(&mut hash);
        } else {
            fs::read(entry.path()).unwrap().hash(&mut hash);
        }
    }
    hash.finish()
}

#[cfg(any(
    windows,
    all(target_os = "linux", target_env = "gnu"),
    target_os = "macos"
))]
#[test]
fn plan_saves_the_same_json_it_prints_and_leaves_the_root_untouched() {
    use std::collections::BTreeMap;
    use std::time::{Duration, SystemTime};

    use serde_json::Value;

    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let root = temp.path().join("managed");
    let expired = root.join("z-expired");
    let unleased = root.join("a-unleased");
    fs::create_dir_all(&expired).unwrap();
    fs::create_dir(&unleased).unwrap();
    let note = expired.join(".quickthorn-lease.json");
    fs::write(
        &note,
        serde_json::to_vec(&serde_json::json!({
            "schema": "quickthorn.lease/v1",
            "kind": "tmp",
            "producer": "managed-plan-test",
            "created": "2000-01-01T00:00:00Z",
            "path": expired.canonicalize().unwrap(),
        }))
        .unwrap(),
    )
    .unwrap();
    let data = expired.join("data.txt");
    fs::write(&data, b"preserve these bytes").unwrap();
    fs::write(unleased.join("data.txt"), b"preserve these too").unwrap();
    if !cfg!(windows) {
        let old = SystemTime::now() - Duration::from_secs(60 * 60);
        for path in [&note, &data, &expired] {
            fs::File::open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(old))
                .unwrap();
        }
    }
    add_root(&config, &root);
    let expected = [
        (expired.file_name().unwrap(), "quarantine"),
        (unleased.file_name().unwrap(), "report-only"),
    ];
    let before = tree_hash(&root);
    let config_before = tree_hash(&config);
    let plan_path = temp.path().join("saved plan.json");
    let json = stdout(
        managed(&config)
            .args(["plan", "--root", "fixture", "--json", "--out"])
            .arg(&plan_path)
            .output()
            .unwrap(),
    );
    let saved = fs::read(&plan_path).unwrap();
    assert_eq!(json.trim_end().as_bytes(), saved);
    let api_plan: quickthorn_api::ManagedPlan = serde_json::from_slice(&saved).unwrap();
    assert_eq!(serde_json::to_vec_pretty(&api_plan).unwrap(), saved);
    let plan: Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(plan["schema"], "quickthorn.plan/v1");
    let folders = plan["folders"].as_array().unwrap();
    let verdicts: BTreeMap<_, _> = folders
        .iter()
        .map(|folder| {
            let path = Path::new(folder["path"].as_str().unwrap());
            assert!(!folder["reasons"].as_array().unwrap().is_empty());
            let identity: quickthorn_platform::folder_identity::FolderIdentity =
                serde_json::from_value(folder["identity"].clone()).unwrap();
            assert_eq!(serde_json::to_value(identity).unwrap(), folder["identity"]);
            (
                path.file_name().unwrap(),
                folder["verdict"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(folders.len(), expected.len());
    assert_eq!(verdicts, BTreeMap::from(expected), "{plan:#}");

    let count = |verdict| {
        expected
            .iter()
            .filter(|(_, value)| *value == verdict)
            .count()
    };
    let display = stdout(
        managed(&config)
            .args(["plan", "--root", "fixture", "--out"])
            .arg(&plan_path)
            .output()
            .unwrap(),
    );
    assert!(display.starts_with(&format!(
        "{} to set aside, {} to keep, {} report only",
        count("quarantine"),
        count("keep"),
        count("report-only")
    )));
    let set_aside = display.lines().nth(1).unwrap();
    assert!(set_aside.contains("z-expired") && set_aside.contains("Set aside"));
    let expected_bytes = fs::metadata(&note).unwrap().len() + fs::metadata(&data).unwrap().len();
    assert!(display
        .lines()
        .next()
        .unwrap()
        .contains(&format!("{expected_bytes} B expected to free")));
    assert!(display.lines().nth(2).unwrap().contains("a-unleased"));
    assert!(display.contains("No managed folders were changed."));
    let written: Value = serde_json::from_slice(&fs::read(&plan_path).unwrap()).unwrap();
    assert!(display.trim_end().ends_with(&format!(
        "Saved the plan to {}. It expires at {}.",
        plan_path.display(),
        written["expires"].as_str().unwrap()
    )));
    assert_eq!(tree_hash(&root), before);
    assert_eq!(tree_hash(&config), config_before);
}

#[test]
fn plan_succeeds_when_empty_and_explains_how_to_fix_an_unknown_root() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config");
    let root = temp.path().join("empty");
    fs::create_dir(&root).unwrap();
    add_root(&config, &root);
    let display = stdout(managed(&config).arg("plan").output().unwrap());
    assert!(display.starts_with("0 to set aside, 0 to keep, 0 report only"));

    let unknown = managed(&config)
        .args(["plan", "--root", "unknown"])
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    let error = String::from_utf8(unknown.stderr).unwrap();
    assert!(error.contains("unknown managed location"));
    assert!(error.contains("Fix: run quickthorn-cli managed config show to check the ids"));
}
