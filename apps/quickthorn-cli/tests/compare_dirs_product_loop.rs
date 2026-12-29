//! Drive both pane selections through the real workspace script interface.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs::{self, File, FileTimes};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

#[test]
fn compare_dirs_marks_both_panes_in_the_workspace() {
    let fixture = tempfile::tempdir().unwrap();
    let left = fixture.path().join("left");
    let right = fixture.path().join("right");
    fs::create_dir(&left).unwrap();
    fs::create_dir(&right).unwrap();
    for (dir, name, seconds) in [
        (&left, "left-only.txt", 100),
        (&right, "right-only.txt", 100),
        (&left, "new-left.txt", 203),
        (&right, "new-left.txt", 200),
        (&left, "new-right.txt", 200),
        (&right, "new-right.txt", 202),
        (&left, "same.txt", 100),
        (&right, "same.txt", 100),
    ] {
        File::create(dir.join(name))
            .unwrap()
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
            .unwrap();
    }
    let right_path = quickthorn_vfs::VPath::from_os_path(&right.canonicalize().unwrap()).unwrap();
    let right_json = serde_json::to_string(&right_path.display()).unwrap();
    let stores = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
        .arg(&left)
        .arg("--session-store")
        .arg(stores.path().join("session.toml"))
        .arg("--connections-store")
        .arg(stores.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(stores.path().join("settings.toml"))
        .arg("--hotlist-store")
        .arg(stores.path().join("hotlist.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    write!(
        child.stdin.take().unwrap(),
        "exec select.all\n\
         exec panel.switch\n\
         navigate {right_json}\n\
         exec select.all\n\
         compare-dirs\n\
         query selection left\n\
         query selection right\n\
         compare-dirs {{\"timestamp_tolerance_secs\":2}}\n\
         query selection left\n\
         query selection right\n"
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let selections = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("selection: "))
        .collect::<Vec<_>>();
    println!("compare-dirs selections (left/right, exact then 2 seconds): {selections:?}");
    assert_eq!(
        selections,
        [
            "left-only.txt new-left.txt",
            "new-right.txt right-only.txt",
            "left-only.txt new-left.txt",
            "right-only.txt",
        ],
        "{stdout}",
    );
}
