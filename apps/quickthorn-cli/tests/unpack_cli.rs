//! Archive jobs through the built CLI and a real named queue.

#![allow(clippy::expect_used)]

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;

use quickthorn_api::{ApiError, ApiErrorKind, ArchiveTestSummary};
use quickthorn_vfs::{ListOptions, LocalProvider, SevenZArchiveProvider, VPath, VfsProvider};

const MEMBERS: &[(&str, &[u8])] = &[("nested/inside.txt", b"inside"), ("other.log", b"other")];

struct Fixture {
    root: tempfile::TempDir,
    queue: PathBuf,
    dest: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let queue = root.path().join("queue");
        let dest = root.path().join("out");
        fs::create_dir(&queue).expect("queue directory");
        fs::create_dir(&dest).expect("destination directory");
        Self { root, queue, dest }
    }

    fn command(&self, subcommand: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .current_dir(self.root.path())
            .arg(subcommand)
            .arg("--queue")
            .arg(&self.queue);
        command
    }

    fn unpack(&self) -> Command {
        let mut command = self.command("unpack");
        command.arg("--dest").arg(&self.dest);
        command
    }

    fn zip(&self, name: &str) -> PathBuf {
        let path = self.root.path().join(name);
        let mut writer = zip::ZipWriter::new(fs::File::create(&path).expect("archive file"));
        for &(name, bytes) in MEMBERS {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .expect("start fixture member");
            writer.write_all(bytes).expect("fixture member bytes");
        }
        writer.finish().expect("finish archive");
        path
    }
}

fn run(command: &mut Command) -> Output {
    command.output().expect("run quickthorn-cli")
}

fn success(output: &Output) {
    assert!(output.status.success(), "{output:?}");
}

fn names(path: &Path) -> BTreeSet<PathBuf> {
    fs::read_dir(path)
        .expect("read directory")
        .map(|entry| entry.expect("entry").file_name().into())
        .collect()
}

#[test]
fn encrypted_pack_without_stdin_refuses_before_submitting_or_overwriting() {
    let fixture = Fixture::new();
    let source = fixture.root.path().join("source.txt");
    fs::write(&source, b"source").expect("source");
    for (name, encrypt_names, exit) in [
        ("locked.zip", false, 4),
        ("names.zip", true, 8),
        ("locked.7z", false, 8),
        ("locked.tar.gz", false, 8),
    ] {
        let destination = fixture.dest.join(name);
        fs::write(&destination, b"existing bytes").expect("existing destination");
        let mut command = fixture.command("pack");
        command.arg(&source).arg("--dest").arg(&destination).args([
            "--encrypt",
            "aes256",
            "--on-conflict",
            "overwrite",
            "--json",
        ]);
        if encrypt_names {
            command.arg("--encrypt-names");
        }
        let output = run(&mut command);
        assert_eq!(output.status.code(), Some(exit), "{output:?}");
        let error: ApiError = serde_json::from_slice(&output.stderr).expect("typed pack refusal");
        assert!(
            matches!(
                (exit, error.kind),
                (
                    4,
                    ApiErrorKind::ArchivePasswordRequired {
                        scope: quickthorn_api::ArchivePasswordScope::Members,
                        method: quickthorn_api::ArchivePasswordMethod::ZipAes,
                        ..
                    }
                ) | (8, ApiErrorKind::ArchiveEncryptionUnsupported { .. })
            ),
            "{name}: {output:?}"
        );
        assert_eq!(
            fs::read(&destination).expect("unchanged destination"),
            b"existing bytes"
        );
    }

    let jobs = run(Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["queue", "list", "--queue"])
        .arg(&fixture.queue));
    success(&jobs);
    assert!(jobs.stdout.is_empty(), "{jobs:?}");
}

#[test]
fn unpack_each_subdir_extracts_member_bytes() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.root.path().join("sources")).expect("second source directory");
    let first = fixture.zip("first.zip");
    let second = fixture.zip("sources/second.zip");

    let output = run(fixture
        .unpack()
        .args([first, second])
        .args(["--each-subdir", "--json"]));
    success(&output);
    let job: serde_json::Value = serde_json::from_slice(&output.stdout).expect("job summary");
    assert_eq!(job["state"], "Completed");

    for folder in ["first", "second"] {
        for &(name, bytes) in MEMBERS {
            assert_eq!(
                fs::read(fixture.dest.join(folder).join(name)).expect("member"),
                bytes
            );
        }
    }
    assert_eq!(
        names(&fixture.dest),
        ["first".into(), "second".into()].into()
    );
}

#[test]
fn unpack_flat_filter_and_skip_conflict_keep_existing_bytes() {
    let fixture = Fixture::new();
    let archive = fixture.zip("valid.zip");
    let output = fixture.dest.join("inside.txt");
    let mut unpack = fixture.unpack();
    unpack.arg(archive).args(["--flat", "--filter", "*.txt"]);
    success(&run(&mut unpack));
    assert_eq!(fs::read(&output).expect("flattened member"), MEMBERS[0].1);
    fs::write(&output, b"pre-existing").expect("replace with an occupant");

    success(&run(unpack.args(["--on-conflict", "skip"])));

    assert_eq!(fs::read(output).expect("occupant"), b"pre-existing");
    assert_eq!(names(&fixture.dest), ["inside.txt".into()].into());
}

#[test]
fn unpack_refuses_the_whole_batch_when_one_source_is_not_an_archive() {
    let fixture = Fixture::new();
    let archive = fixture.zip("valid.zip");
    let non_archive = fixture.root.path().join("plain.txt");
    fs::write(&non_archive, b"plain text").expect("non-archive file");

    let output = run(fixture.unpack().args([archive, non_archive]).arg("--json"));

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: ApiError = serde_json::from_slice(&output.stderr).expect("typed error");
    assert_eq!(error.kind, ApiErrorKind::Vfs);
    assert!(names(&fixture.dest).is_empty());
    assert!(quickthorn_cli::QueueSession::open(Some(&fixture.queue))
        .expect("open queue")
        .list_jobs()
        .expect("queue jobs")
        .is_empty());
}

#[cfg(feature = "dev-fixtures")]
#[test]
fn unpack_refuses_zip_slip_without_writing_outside_destination() {
    use quickthorn_testkit::archive_fixtures::{hostile_archive, HostileArchiveCase};

    let fixture = Fixture::new();
    let archive = fixture.root.path().join("traversal.zip");
    let case = HostileArchiveCase::ParentTraversal;
    let bytes = hostile_archive(quickthorn_vfs::ArchiveKind::Zip, case).expect("zip fixture");
    fs::write(&archive, bytes).expect("write archive fixture");
    let before = names(fixture.root.path());

    let output = run(fixture.unpack().arg(archive).arg("--each-subdir"));

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains(case.member_name()));
    assert_eq!(names(fixture.root.path()), before);
    assert!(names(&fixture.dest).is_empty());
}

#[test]
fn archive_test_verifies_all_members_without_extracting() {
    let fixture = Fixture::new();
    let archive = fixture.zip("valid.zip");
    let before = names(fixture.root.path());
    let archive_bytes = fs::read(&archive).expect("archive bytes");

    let output = run(Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(fixture.root.path())
        .args(["archive-test", "valid.zip", "--json"]));

    success(&output);
    let report: ArchiveTestSummary = serde_json::from_slice(&output.stdout).expect("summary");
    assert_eq!(report.checked, MEMBERS.len() as u64);
    assert_eq!(report.ok, report.checked);
    assert!(report.failures.is_empty());
    assert_eq!(report.overflow, 0);
    assert_eq!(fs::read(&archive).expect("archive bytes"), archive_bytes);
    assert_eq!(names(fixture.root.path()), before);
    assert!(names(&fixture.dest).is_empty());
}

#[cfg(feature = "dev-fixtures")]
#[test]
fn archive_test_reports_corrupt_member_without_extracting() {
    use quickthorn_api::ArchiveTestFailureKind;
    use quickthorn_testkit::archive_fixtures::{hostile_archive, HostileArchiveCase};

    let fixture = Fixture::new();
    let archive = fixture.root.path().join("corrupt.zip");
    let case = HostileArchiveCase::Corrupt;
    let bytes = hostile_archive(quickthorn_vfs::ArchiveKind::Zip, case).expect("zip fixture");
    fs::write(&archive, &bytes).expect("write archive fixture");
    let before = names(fixture.root.path());

    let output = run(fixture.command("archive-test").arg(&archive).arg("--json"));

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let report: ArchiveTestSummary = serde_json::from_slice(&output.stdout).expect("summary");
    let [failure] = report.failures.as_slice() else {
        panic!("expected one member failure, got {report:?}");
    };
    assert_eq!(failure.member.as_deref(), Some(case.member_name()));
    assert!(matches!(
        failure.failure,
        ArchiveTestFailureKind::Corrupt(_)
    ));
    assert_eq!(report.checked, report.ok + report.failures.len() as u64);
    assert_eq!(fs::read(&archive).expect("archive bytes"), bytes);
    assert_eq!(names(fixture.root.path()), before);
    assert!(names(&fixture.dest).is_empty());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn undo_removes_unpacked_entries_even_after_archive_test() {
    let fixture = Fixture::new();
    let archive = fixture.zip("valid.zip");
    let occupant = fixture.dest.join("unrelated.txt");
    fs::write(&occupant, b"pre-existing").expect("write unrelated file");
    success(&run(fixture.unpack().arg(&archive).arg("--each-subdir")));
    assert_eq!(
        fs::read(fixture.dest.join("valid").join(MEMBERS[0].0)).expect("member"),
        MEMBERS[0].1
    );
    success(&run(fixture.command("archive-test").arg(&archive)));

    success(&run(&mut fixture.command("undo")));

    assert_eq!(names(&fixture.dest), ["unrelated.txt".into()].into());
    assert_eq!(
        fs::read(occupant).expect("unrelated bytes"),
        b"pre-existing"
    );
    assert!(archive.is_file());
}

fn run_pack_script(fixture: &Fixture) {
    // At the root, inbox and out sort as indices 1 and 2 after the parent row.
    let mut child = fixture
        .command("workspace")
        .arg("--root")
        .arg(fixture.root.path())
        .arg("--session-store")
        .arg(fixture.root.path().join("session.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("workspace process");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(
            br#"exec cursor.to {"index":2}
exec nav.enter
exec panel.switch
exec cursor.to {"index":1}
exec nav.enter
exec select.pattern {"pattern":"*.txt"}
exec file.pack {"name":"bundle.7z"}
"#,
        )
        .expect("workspace script");
    success(&child.wait_with_output().expect("workspace result"));
}

#[test]
fn workspace_pack_exec_writes_7z_members_and_bytes() {
    let fixture = Fixture::new();
    let inbox = fixture.root.path().join("inbox");
    fs::create_dir(&inbox).expect("source directory");
    let files: &[(&str, &[u8])] = &[("alpha.txt", b"alpha"), ("beta.txt", b"beta")];
    for &(name, bytes) in files {
        fs::write(inbox.join(name), bytes).expect("pack source");
    }
    run_pack_script(&fixture);

    assert_eq!(names(&fixture.dest), ["bundle.7z".into()].into());
    let archive = SevenZArchiveProvider::new(
        Arc::new(LocalProvider::new(fixture.dest)),
        VPath::parse("/bundle.7z").expect("archive path"),
    );
    let members: BTreeSet<_> = archive
        .list(&VPath::parse("/").expect("root"), ListOptions::default())
        .expect("list archive")
        .map(|entry| entry.expect("member").name.display())
        .collect();
    assert_eq!(
        members,
        files.iter().map(|(name, _)| (*name).to_owned()).collect()
    );
    for &(name, bytes) in files {
        let member = VPath::parse(&format!("/{name}")).expect("member path");
        assert_eq!(
            archive
                .read(&member)
                .expect("open member")
                .read_to_end()
                .expect("member bytes"),
            bytes
        );
    }
}
