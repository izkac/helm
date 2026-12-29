use std::{fs, process::Command};

#[test]
fn link_contract_check_create_and_collision() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let out = root.path().join("out");
    fs::write(&source, b"original").unwrap();
    fs::create_dir(&out).unwrap();
    let run = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["link", "--wait", "--json", "--kind", "hardlink"])
            .args(extra)
            .arg(&source)
            .arg(&out)
            .output()
            .unwrap()
    };
    let checked = run(&["--check"]);
    assert!(checked.status.success(), "{:?}", checked);
    assert!(!out.join("source").exists());
    let created = run(&[]);
    assert!(created.status.success(), "{:?}", created);
    let value: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    assert_eq!(value["state"], "Completed");
    assert_eq!(value["items"][0]["kind"], "hardlink");
    fs::write(out.join("source"), b"shared").unwrap();
    assert_eq!(fs::read(&source).unwrap(), b"shared");
    assert!(!run(&["--on-conflict", "fail"]).status.success());
    let skipped = run(&["--on-conflict", "skip"]);
    assert!(!skipped.status.success());
    let report: serde_json::Value = serde_json::from_slice(&skipped.stdout).unwrap();
    assert_eq!(report["state"], "CompletedWithErrors");
    assert_eq!(report["items"], serde_json::json!([]));
    assert_eq!(report["failures"], serde_json::json!([]));
    assert_eq!(fs::read(out.join("source")).unwrap(), b"shared");
    assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
    assert!(run(&["--on-conflict", "rename"]).status.success());
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
    assert_eq!(fs::read(out.join("source")).unwrap(), b"shared");
}

#[test]
fn link_contract_relative_target_can_be_opened() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    let out = root.path().join("out");
    fs::write(&source, b"original").unwrap();
    fs::create_dir(&out).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["link", "--wait", "--json", "--relative"])
        .arg(&source)
        .arg(&out)
        .output()
        .unwrap();
    if cfg!(windows)
        && !result.status.success()
        && String::from_utf8_lossy(&result.stdout).contains("PrivilegeRequired")
    {
        assert!(fs::symlink_metadata(out.join("source")).is_err());
        return;
    }
    assert!(result.status.success(), "{:?}", result);
    assert_eq!(fs::read(out.join("source")).unwrap(), b"original");
    assert_eq!(
        fs::read_link(out.join("source")).unwrap(),
        std::path::Path::new("..").join("source")
    );
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn link_contract_durable_queue_removes_only_the_published_name() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("tree");
    let file = src.join("child");
    let out = dir.path().join("out");
    let queue = dir.path().join("queue");
    for folder in [&src, &out, &queue] {
        fs::create_dir(folder).unwrap();
    }
    fs::write(&file, b"keep").unwrap();
    let run = |kind: &str, target: &std::path::Path, dest: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["link", "--wait", "--json", "--queue"])
            .arg(&queue)
            .args(["--kind", kind])
            .arg(target)
            .arg(dest)
            .output()
            .unwrap()
    };
    if cfg!(windows) {
        assert!(!run("junction", &src, &src).status.success());
        assert_eq!(fs::read_dir(&src).unwrap().count(), 1);
    }
    for kind in ["hardlink", "symlink", "junction"] {
        if kind == "junction" && !cfg!(windows) {
            continue;
        }
        let target = if kind == "junction" { &src } else { &file };
        let result = run(kind, target, &out);
        let link = out.join(target.file_name().unwrap());
        if cfg!(windows)
            && kind == "symlink"
            && !result.status.success()
            && String::from_utf8_lossy(&result.stdout).contains("PrivilegeRequired")
        {
            assert!(fs::symlink_metadata(link).is_err());
            continue;
        }
        assert!(result.status.success(), "{result:?}");
        let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["items"][0]["kind"], kind);
        if kind == "hardlink" {
            fs::write(&link, b"shared").unwrap();
            assert_eq!(fs::read(&file).unwrap(), b"shared");
            fs::write(&file, b"keep").unwrap();
        } else {
            assert_eq!(
                fs::canonicalize(&link).unwrap(),
                fs::canonicalize(target).unwrap()
            );
            if kind == "symlink" {
                assert!(fs::read_link(&link).unwrap().is_absolute());
            }
        }
        let undo = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["undo", "--queue"])
            .arg(&queue)
            .output()
            .unwrap();
        assert!(undo.status.success(), "{undo:?}");
        assert!(fs::symlink_metadata(link).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"keep");
    }
}
