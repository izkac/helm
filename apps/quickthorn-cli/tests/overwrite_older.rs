//! Phase 5 proves the real parser, local provider and durable queue together.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use std::{
    fs,
    path::Path,
    process::Command,
    time::{Duration, UNIX_EPOCH},
};

fn put(path: &Path, bytes: &[u8], seconds: u64) {
    fs::write(path, bytes).unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
        .unwrap();
}

#[test]
fn phase5_cli_overwrite_older_replaces_old_bytes_and_preserves_equal_and_newer() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let destination = dir.path().join("destination");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::create_dir(dir.path().join("queue")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command.arg("copy");
    for (name, existing_time) in [
        ("old.txt", 1_700_000_000),
        ("equal.txt", 1_700_000_100),
        ("newer.txt", 1_700_000_200),
    ] {
        put(&source.join(name), b"incoming", 1_700_000_100);
        put(&destination.join(name), b"existing", existing_time);
        command.arg(source.join(name));
    }
    let output = command
        .arg(&destination)
        .args(["--on-conflict", "overwrite-older", "--queue"])
        .arg(dir.path().join("queue"))
        .arg("--wait")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(destination.join("old.txt")).unwrap(), b"incoming");
    for name in ["equal.txt", "newer.txt"] {
        assert_eq!(fs::read(destination.join(name)).unwrap(), b"existing");
    }
    for name in ["old.txt", "equal.txt", "newer.txt"] {
        assert_eq!(fs::read(source.join(name)).unwrap(), b"incoming");
    }
    let journals: Vec<_> = fs::read_dir(dir.path().join("queue"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    assert!(journals
        .iter()
        .any(|p| fs::read_to_string(p).is_ok_and(|text| text.contains("OverwriteOlder"))));
}
