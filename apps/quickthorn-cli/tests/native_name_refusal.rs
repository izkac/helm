//! F78: a name that is not valid Unicode is refused, never replaced by a
//! look-alike. Command arguments carry paths as text, so `n<invalid>` would
//! otherwise turn into the ordinary name `n\u{fffd}`, which can also exist.
// macOS refuses to create a name that is not UTF-8.
#![cfg(any(target_os = "linux", windows))]
#![allow(clippy::unwrap_used)]

use std::{ffi::OsString, fs, path::Path, process::Command};

fn native_name() -> OsString {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[u16::from(b'n'), 0xd800])
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![b'n', 0xff])
    }
}

#[test]
fn commands_refuse_a_name_they_cannot_carry_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("files");
    let destination = dir.path().join("destination");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(&destination).unwrap();
    let native = folder.join(native_name());
    let look_alike = folder.join("n\u{fffd}");
    fs::write(&native, "native").unwrap();
    fs::write(&look_alike, "look-alike").unwrap();
    let renamed = folder.join("renamed");
    let absent = destination.join(native_name());

    let text = |value: &str| OsString::from(value);
    let path = |value: &Path| value.as_os_str().to_owned();
    for args in [
        vec![text("view"), path(&native)],
        vec![
            text("edit"),
            path(&native),
            text("--editor"),
            text("quickthorn-test-no-such-editor"),
        ],
        vec![text("copy"), path(&native), path(&destination)],
        vec![text("move"), path(&native), path(&destination)],
        vec![text("rename"), path(&native), path(&renamed)],
        vec![text("rename"), path(&look_alike), path(&absent)],
        vec![text("mkdir"), path(&absent)],
        vec![text("delete"), path(&native), text("--yes")],
        vec![
            text("multi-rename"),
            path(&native),
            text("--search"),
            text("n"),
            text("--replace"),
            text("m"),
        ],
        vec![
            text("vcs"),
            text("run"),
            text("git"),
            text("diff"),
            text("--dry-run"),
            path(&native),
        ],
        vec![
            text("find"),
            text("--name"),
            text("x"),
            text("--root"),
            path(&native),
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .env("LOCALAPPDATA", dir.path())
            .env("XDG_CONFIG_HOME", dir.path())
            .args(&args)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?} was accepted");
        assert!(error.contains("not valid Unicode"), "{args:?}: {error}");
        assert_eq!(fs::read(&native).unwrap(), b"native", "{args:?}");
        assert_eq!(fs::read(&look_alike).unwrap(), b"look-alike", "{args:?}");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2, "{args:?}");
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 0, "{args:?}");
    }
}
