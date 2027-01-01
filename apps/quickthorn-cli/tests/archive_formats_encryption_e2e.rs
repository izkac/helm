use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn browse_joliet_image_and_copy_member_bytes() {
    let root = tempfile::tempdir().expect("workspace root");
    let stores = tempfile::tempdir().expect("workspace stores");
    fs::write(
        root.path().join("disc.iso"),
        include_bytes!("../../../crates/quickthorn-vfs/fuzz/corpus/iso_list/joliet"),
    )
    .expect("write fixture");

    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
        .arg(root.path())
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
        .expect("start quickthorn-cli workspace");
    child
        .stdin
        .take()
        .expect("workspace input")
        .write_all(
            b"exec cursor.down\n\
          exec nav.enter\n\
          wait\n\
          query window left\n\
          exec cursor.down\n\
          exec nav.enter\n\
          wait\n\
          query window left\n\
          exec cursor.down\n\
          exec file.copy\n\
          wait\n",
        )
        .expect("browse ISO and copy nested member");

    let output = child.wait_with_output().expect("workspace output");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.lines().any(|line| line.starts_with("Dökumente\t")),
        "{stdout}"
    );
    assert_eq!(
        stdout
            .lines()
            .filter(|line| *line == "Read me first.txt\t15")
            .count(),
        2,
        "{stdout}"
    );
    assert_eq!(
        fs::read(root.path().join("Read me first.txt")).expect("copied member"),
        b"hello from ISO\n",
    );
}

#[test]
fn workspace_unlocks_header_encrypted_archive_and_copies_member() {
    let root = tempfile::tempdir().expect("workspace root");
    let stores = tempfile::tempdir().expect("workspace stores");
    let file = root.path().join("locked.7z");
    fs::write(
        &file,
        include_bytes!("../../../crates/quickthorn-vfs/tests/fixtures/7z-encrypted-headers.7z"),
    )
    .unwrap();
    let archive = quickthorn_vfs::VPath::from_os_path(&file)
        .unwrap()
        .to_string();
    let session = stores.path().join("session.toml");
    let settings = stores.path().join("settings.toml");
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
        .arg(root.path())
        .arg("--session-store")
        .arg(&session)
        .arg("--connections-store")
        .arg(stores.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(&settings)
        .arg("--hotlist-store")
        .arg(stores.path().join("hotlist.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let secret = "helm-fixtur\u{e9}";
    let wrong = "fixture-only-invalid";
    let args = |password| serde_json::json!({"archive": &archive, "password": password});
    writeln!(
        child.stdin.take().unwrap(),
        "exec cursor.down\nexec-refused nav.enter\nexec-refused archive.unlock {}\nexec archive.unlock {}\nexec nav.enter\nquery window left\nexec cursor.down\nexec file.copy\nwait\nexec archive.forget_passwords\nexec-refused view.open",
        args(wrong),
        args(secret),
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stdout.contains(secret) && !stderr.contains(secret));
    assert!(!stdout.contains(wrong) && !stderr.contains(wrong));
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(stdout
        .lines()
        .any(|line| line.starts_with("a-secret.txt\t")));
    assert_eq!(
        fs::read(root.path().join("a-secret.txt")).unwrap(),
        b"Helm 7z reference member.\n",
    );
    for store in [session, settings].into_iter().filter(|path| path.exists()) {
        let text = fs::read_to_string(store).unwrap();
        assert!(!text.contains(secret) && !text.contains(wrong));
    }
}

#[test]
fn standalone_archive_commands_accept_passwords_only_on_stdin() {
    let root = tempfile::tempdir().unwrap();
    let fixture = root.path().join("locked.7z");
    fs::write(
        &fixture,
        include_bytes!("../../../crates/quickthorn-vfs/tests/fixtures/7z-encrypted-headers.7z"),
    )
    .unwrap();

    let test = |flags: &[&str], input: &[u8]| {
        archive_command(
            root.path(),
            &["archive-test", "locked.7z", "--json"],
            flags,
            input,
        )
    };
    let missing = test(&[], b"");
    assert_archive_error(&missing, 4, "archive_password_required");
    let error: serde_json::Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(
        error["kind"]["archive_password_required"]["scope"],
        "Headers"
    );
    assert_archive_error(
        &test(&["--password-stdin"], b"fixture-only-invalid\n"),
        5,
        "archive_password_rejected",
    );
    let success = test(
        &["--password-stdin"],
        "helm-fixtur\u{e9}\r\nignored\n".as_bytes(),
    );
    assert!(success.status.success(), "{success:?}");
    let report: quickthorn_api::ArchiveTestSummary =
        serde_json::from_slice(&success.stdout).unwrap();
    assert_eq!((report.checked, report.ok), (2, 2));
    assert!(report.failures.is_empty());

    for input in [
        vec![b'\n'],
        format!("{}\r\n", "x".repeat(1025)).into_bytes(),
    ] {
        assert_eq!(test(&["--password-stdin"], &input).status.code(), Some(1));
    }
    fs::write(
        root.path().join("locked.zip"),
        include_bytes!("../../../crates/quickthorn-vfs/tests/fixtures/zip-aes256.zip"),
    )
    .unwrap();
    let longest = format!("{}\r\n", "x".repeat(1024));
    assert_archive_error(
        &archive_command(
            root.path(),
            &["archive-test", "locked.zip", "--json"],
            &["--password-stdin"],
            longest.as_bytes(),
        ),
        5,
        "archive_password_rejected",
    );

    fs::write(root.path().join("payload.txt"), b"pack this\n").unwrap();
    let refused = archive_command(
        root.path(),
        &["pack", "payload.txt", "--dest", "refused.7z", "--json"],
        &["--encrypt", "aes256", "--encrypt-names", "--password-stdin"],
        b"fixture-only-invalid\n",
    );
    assert_archive_error(&refused, 8, "archive_encryption_unsupported");
    assert!(!root.path().join("refused.7z").exists());
    let plain = archive_command(
        root.path(),
        &["pack", "payload.txt", "--dest", "plain.7z"],
        &[],
        b"",
    );
    assert!(plain.status.success(), "{plain:?}");
    fs::create_dir(root.path().join("plain-out")).unwrap();
    let unpacked = archive_command(
        root.path(),
        &["unpack", "plain.7z", "--dest", "plain-out"],
        &[],
        b"",
    );
    assert!(unpacked.status.success(), "{unpacked:?}");
    assert_eq!(
        fs::read(root.path().join("plain-out/payload.txt")).unwrap(),
        b"pack this\n"
    );
}

#[allow(
    clippy::expect_used,
    reason = "test failures should identify the CLI fixture step"
)]
fn archive_command(
    cwd: &std::path::Path,
    args: &[&str],
    flags: &[&str],
    input: &[u8],
) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(cwd)
        .args(args)
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn archive command");
    child
        .stdin
        .take()
        .expect("piped archive stdin")
        .write_all(input)
        .expect("write archive input");
    let result = child.wait_with_output().expect("wait for archive command");
    for stream in [&result.stdout, &result.stderr] {
        let text = String::from_utf8_lossy(stream);
        for secret in ["helm-fixture", "helm-fixtur\u{e9}", "fixture-only-invalid"] {
            assert!(
                !text.contains(secret),
                "archive command output exposed a password"
            );
        }
    }
    result
}

#[allow(
    clippy::expect_used,
    reason = "test failures should identify the CLI fixture step"
)]
fn assert_archive_error(output: &std::process::Output, exit: i32, kind: &str) {
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    let error: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("decode archive error JSON");
    assert!(error["kind"].get(kind).is_some(), "{error}");
}

#[test]
fn mount_compressed_tar_fixtures_and_copy_member_bytes() {
    for (name, fixture) in [
        (
            "fixture.tar.xz",
            include_bytes!(
                "../../../crates/quickthorn-vfs/tests/fixtures/compressed-tar/nested.tar.xz"
            )
            .as_slice(),
        ),
        (
            "fixture.tar.zst",
            include_bytes!(
                "../../../crates/quickthorn-vfs/tests/fixtures/compressed-tar/nested.tar.zst"
            )
            .as_slice(),
        ),
        (
            "fixture.tar.bz2",
            include_bytes!(
                "../../../crates/quickthorn-vfs/tests/fixtures/compressed-tar/nested.tar.bz2"
            )
            .as_slice(),
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join(name);
        fs::write(&archive, fixture).unwrap();
        let path = serde_json::to_string(
            &quickthorn_vfs::VPath::from_os_path(&archive)
                .unwrap()
                .to_string(),
        )
        .unwrap();
        let output = workspace(root.path(), &format!(
            "query archive-index {path}\nexec cursor.down\nexec nav.enter\nquery archive-index {path}\nquery window left\nexec cursor.down\nexec nav.enter\nquery window left\nexec cursor.down\nexec file.copy\nwait\n"
        ));
        assert!(output.status.success(), "{name}: {output:?}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut statuses = stdout
            .lines()
            .filter_map(|line| line.strip_prefix("archive-index: "));
        assert_eq!(statuses.next(), Some("\"NotIndexed\""));
        let ready: quickthorn_api::ArchiveIndexStatus =
            serde_json::from_str(statuses.next().unwrap()).unwrap();
        assert!(
            matches!(ready, quickthorn_api::ArchiveIndexStatus::Ready { members, udf_present: false } if members > 0)
        );
        assert!(
            stdout.lines().any(|line| line.starts_with("nested\t")),
            "{stdout}"
        );
        assert!(
            stdout.lines().any(|line| line.starts_with("inside.txt\t")),
            "{stdout}"
        );
        assert_eq!(
            fs::read(root.path().join("inside.txt")).unwrap(),
            b"archive member payload\n"
        );
    }
}

#[test]
fn pack_compressed_tar_variants_and_read_back_members() {
    for extension in ["tar.xz", "tar.zst", "tar.bz2"] {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("payload.txt"), b"packed tar member\n").unwrap();
        fs::create_dir(root.path().join("out")).unwrap();
        let dest = format!("out/packed.{extension}");
        let packed = archive_command(
            root.path(),
            &["pack", "payload.txt", "--dest", &dest, "--json"],
            &[],
            b"",
        );
        assert!(packed.status.success(), "{packed:?}");
        let output = workspace(root.path().join("out").as_path(), "exec cursor.down\nexec nav.enter\nquery window left\nexec cursor.down\nexec file.copy\nwait\n");
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| line.starts_with("payload.txt\t")));
        assert_eq!(
            fs::read(root.path().join("out/payload.txt")).unwrap(),
            b"packed tar member\n"
        );
    }
}

#[test]
fn unpack_reference_aes_zip_and_read_back_new_encrypted_zip() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("reference.zip"),
        include_bytes!("../../../crates/quickthorn-vfs/tests/fixtures/zip-aes256.zip"),
    )
    .unwrap();
    fs::create_dir(root.path().join("out")).unwrap();
    let unpack = |name, flags: &[&str], input: &[u8]| {
        archive_command(
            root.path(),
            &["unpack", name, "--dest", "out", "--json"],
            flags,
            input,
        )
    };
    let success = unpack("reference.zip", &["--password-stdin"], b"helm-fixture\n");
    assert!(success.status.success(), "{success:?}");
    assert_eq!(
        fs::read(root.path().join("out/member.txt")).unwrap(),
        b"Helm ZIP interoperability fixture.\n"
    );

    fs::write(root.path().join("payload.txt"), b"encrypted pack member\n").unwrap();
    let packed = archive_command(
        root.path(),
        &["pack", "payload.txt", "--dest", "packed.zip", "--json"],
        &["--encrypt", "aes256", "--password-stdin"],
        b"fixture-only-invalid\n",
    );
    assert!(packed.status.success(), "{packed:?}");
    let locked = unpack("packed.zip", &[], b"");
    assert_archive_error(&locked, 4, "archive_password_required");
    assert!(!root.path().join("out/payload.txt").exists());
    let wrong = unpack("packed.zip", &["--password-stdin"], b"helm-fixture\n");
    assert_archive_error(&wrong, 5, "archive_password_rejected");
    assert!(!root.path().join("out/payload.txt").exists());
    let success = unpack(
        "packed.zip",
        &["--password-stdin"],
        b"fixture-only-invalid\n",
    );
    assert!(success.status.success(), "{success:?}");
    assert_eq!(
        fs::read(root.path().join("out/payload.txt")).unwrap(),
        b"encrypted pack member\n"
    );
}

#[allow(
    clippy::expect_used,
    reason = "test failures should identify the CLI fixture step"
)]
fn workspace(root: &std::path::Path, input: &str) -> std::process::Output {
    let stores = tempfile::tempdir().expect("create workspace stores");
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
        .arg(root)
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
        .expect("spawn workspace CLI");
    child
        .stdin
        .take()
        .expect("piped workspace stdin")
        .write_all(input.as_bytes())
        .expect("write workspace commands");
    child.wait_with_output().expect("wait for workspace CLI")
}

#[test]
fn pack_without_compression_keeps_full_size_and_refuses_compressing_formats() {
    let root = tempfile::tempdir().unwrap();
    let text = "sample line\n".repeat(500);
    fs::write(root.path().join("payload.txt"), &text).unwrap();
    let pack = |dest: &str| {
        archive_command(
            root.path(),
            &["pack", "payload.txt", "--dest", dest, "--no-compression"],
            &["--json"],
            b"",
        )
    };
    let packed = pack("plain.zip");
    assert!(packed.status.success(), "{packed:?}");
    assert!(fs::metadata(root.path().join("plain.zip")).unwrap().len() > text.len() as u64);
    fs::create_dir(root.path().join("out")).unwrap();
    let unpacked = archive_command(
        root.path(),
        &["unpack", "plain.zip", "--dest", "out"],
        &[],
        b"",
    );
    assert!(unpacked.status.success(), "{unpacked:?}");
    assert_eq!(
        fs::read_to_string(root.path().join("out/payload.txt")).unwrap(),
        text
    );

    for dest in ["refused.tar.gz", "refused.7z"] {
        let refused = pack(dest);
        assert!(!refused.status.success(), "{refused:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("always compresses"));
        assert!(!root.path().join(dest).exists());
    }
}
