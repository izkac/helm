//! Git ignore rules and opening content hits through the real Quickthorn CLI.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use quickthorn_api::{FindOutcome, FindResult};

const NEEDLE: &str = "NEEDLE_TOKEN";
const SOURCE: &str = "src/lib.rs";
const MATCH_LINE: u64 = 3;
const MATCH_COLUMN: u64 = 5;
const TARGET_DESCENDANTS: &[&str] = &[
    "target/generated.txt",
    "target/a.txt",
    "target/b.txt",
    "target/sub",
    "target/sub/c.txt",
];

fn git_env(command: &mut Command, scratch: &Path) {
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", scratch.join("absent.gitconfig"));
}

fn git(root: &Path, scratch: &Path, args: &[&str]) -> Output {
    let mut command = Command::new("git");
    command.current_dir(root).args(args);
    git_env(&mut command, scratch);
    command.output().expect("run Git fixture command")
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("command output is UTF-8")
}

fn find(root: &Path, scratch: &Path, settings: &Path, skip_ignored: bool) -> FindResult {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .args(["find", "--root"])
        .arg(root)
        .args(["--name", "*", "--content", NEEDLE, "--settings-file"])
        .arg(settings)
        .arg("--json");
    if skip_ignored {
        command.arg("--skip-ignored");
    }
    git_env(&mut command, scratch);
    let output = success(command.output().expect("run Quickthorn Find"));
    serde_json::from_str(&output).expect("Find result JSON")
}

fn assert_hits(result: &FindResult, root: &Path, paths: &[&str]) {
    assert_eq!(result.outcome, FindOutcome::Exhausted);
    assert_eq!(result.window.total, paths.len() as u64);
    let source = vpath(root, SOURCE);
    let hit = result
        .window
        .rows
        .iter()
        .find(|row| row.name == source)
        .expect("Find includes src/lib.rs");
    assert_eq!(hit.match_line, Some(MATCH_LINE));
    assert_eq!(hit.match_column, Some(MATCH_COLUMN));

    let mut actual: Vec<_> = result.window.rows.iter().map(|row| &row.name).collect();
    let mut expected: Vec<_> = paths.iter().map(|path| vpath(root, path)).collect();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected.iter().collect::<Vec<_>>());
}

fn vpath(root: &Path, path: &str) -> String {
    let path = root
        .join(path)
        .canonicalize()
        .expect("canonicalize hit path");
    quickthorn_vfs::VPath::from_os_path(&path)
        .expect("fixture has a VFS path")
        .display()
}

#[cfg(windows)]
fn write_editor_probe(scratch: &Path) -> PathBuf {
    let editor = scratch.join("editor.cmd");
    fs::write(
        &editor,
        concat!(
            "@echo off\r\n",
            "if not [%4]==[] exit /b 1\r\n",
            ">\"%~dp0editor-argv.tmp\" echo %1\r\n",
            ">>\"%~dp0editor-argv.tmp\" echo %2\r\n",
            ">>\"%~dp0editor-argv.tmp\" echo %3\r\n",
            "move /y \"%~dp0editor-argv.tmp\" \"%~dp0editor-argv.txt\" >nul\r\n",
        ),
    )
    .expect("write Windows editor probe");
    editor
}

#[cfg(unix)]
fn write_editor_probe(scratch: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let editor = scratch.join("editor.sh");
    fs::write(
        &editor,
        "#!/bin/sh\ncd -- \"$(dirname -- \"$0\")\" || exit 1\nprintf '%s\\n' \"$@\" >editor-argv.tmp\nmv editor-argv.tmp editor-argv.txt\n",
    )
    .expect("write Unix editor probe");
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).expect("make probe executable");
    editor
}

fn assert_editor_argv(scratch: &Path, source: &Path) {
    let log = scratch.join("editor-argv.txt");
    let deadline = Instant::now() + Duration::from_secs(5);
    let contents = loop {
        match fs::read_to_string(&log) {
            Ok(contents) => break contents,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("editor did not record its arguments at {log:?}: {error}"),
        }
    };
    let source = source.canonicalize().expect("canonicalize source path");
    let args: Vec<_> = contents.lines().map(|arg| arg.trim_matches('"')).collect();
    assert_eq!(
        args,
        [
            source.to_str().expect("UTF-8 source path"),
            &format!("--line={MATCH_LINE}"),
            &format!("--col={MATCH_COLUMN}")
        ]
    );
}

fn open_find_hit(root: &Path, scratch: &Path, settings: &Path) -> String {
    let script_path = scratch.join("workspace.txt");
    // Feed exactly one hit into the pane so View and Edit both take their target
    // and coordinates from a real Find result.
    fs::write(
        &script_path,
        format!(
            "exec find.start {{\"name\":\"lib.rs\",\"content\":\"{NEEDLE}\",\"skip_git_ignored\":true}}\n\
             exec find.feed_to_listbox\n\
             exec view.open\n\
             query view\n\
             exec view.close\n\
             exec file.edit\n"
        ),
    )
    .expect("write workspace directives");
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .args(["workspace", "--root"])
        .arg(root)
        .arg("--settings-store")
        .arg(settings)
        .arg("--session-store")
        .arg(scratch.join("session.toml"))
        .arg("--no-auto-reconnect")
        .stdin(Stdio::from(
            fs::File::open(script_path).expect("open workspace directives"),
        ));
    git_env(&mut command, scratch);
    success(command.output().expect("run Quickthorn workspace"))
}

#[test]
fn find_skip_ignored_and_line_jump_product_loop() {
    let git_check = Command::new("git")
        .arg("--version")
        .output()
        .expect("git must be installed to run the Find product-loop gate");
    success(git_check);

    let fixture = tempfile::tempdir().expect("temp fixture");
    let scratch = fixture.path();
    let root = scratch.join("source tree");
    fs::create_dir_all(root.join("src")).expect("create src");
    fs::create_dir_all(root.join("target/sub")).expect("create target tree");
    fs::write(root.join(".gitignore"), "target/\n*.log\n!keep.log\n").expect("write ignore rules");
    fs::write(
        root.join(SOURCE),
        format!("first line\nsecond line\n    {NEEDLE}\n"),
    )
    .expect("write source with match on line 3, column 5");
    for path in [
        "target/generated.txt",
        "debug.log",
        "keep.log",
        "tracked.log",
    ] {
        fs::write(root.join(path), NEEDLE).expect("write matching file");
    }
    for path in ["target/a.txt", "target/b.txt", "target/sub/c.txt"] {
        fs::write(root.join(path), "build output").expect("write extra build output");
    }

    for args in [
        &["init", "--quiet"][..],
        &["config", "user.name", "Quickthorn Test"],
        &["config", "user.email", "quickthorn-test@example.invalid"],
        &["add", ".gitignore", SOURCE],
        &["add", "-f", "tracked.log"],
        &["commit", "--quiet", "-m", "Add fixture files"],
    ] {
        success(git(&root, scratch, args));
    }
    let tracked = git(&root, scratch, &["check-ignore", "--", "tracked.log"]);
    assert_eq!(tracked.status.code(), Some(1), "{tracked:?}");
    assert_eq!(
        success(git(
            &root,
            scratch,
            &["check-ignore", "--no-index", "--", "tracked.log"]
        ))
        .trim(),
        "tracked.log"
    );

    let settings = scratch.join("settings.toml");
    let editor = write_editor_probe(scratch);
    let editor = toml::Value::String(editor.to_str().expect("UTF-8 editor path").to_owned());
    fs::write(
        &settings,
        format!("[vcs]\ngit = true\n[tools]\neditor = {editor}\neditor_line_args = [\"{{path}}\", \"--line={{line}}\", \"--col={{column}}\"]\n"),
    )
    .expect("write isolated settings");

    let all = find(&root, scratch, &settings, false);
    assert_hits(
        &all,
        &root,
        &[
            SOURCE,
            "target/generated.txt",
            "debug.log",
            "keep.log",
            "tracked.log",
        ],
    );
    assert_eq!(all.coverage.skipped_git_ignored, 0);

    let filtered = find(&root, scratch, &settings, true);
    assert_hits(&filtered, &root, &[SOURCE, "keep.log", "tracked.log"]);
    assert_eq!(filtered.coverage.skipped_git_ignored, 2);
    assert!(
        all.scanned >= filtered.scanned + TARGET_DESCENDANTS.len() as u64,
        "pruning target/ must remove its descendants from scanned: {} without skipping, {} with skipping",
        all.scanned, filtered.scanned
    );

    let workspace = open_find_hit(&root, scratch, &settings);
    let first_visible_line = workspace.lines().find(|line| line.starts_with('L'));
    assert_eq!(
        first_visible_line,
        Some(format!("L{MATCH_LINE:04}:     {NEEDLE}").as_str()),
        "{workspace}"
    );
    let target = format!("target_line_zero_based={} ", MATCH_LINE - 1);
    assert!(
        workspace
            .lines()
            .any(|line| line.starts_with("viewer_navigation: ") && line.contains(&target)),
        "{workspace}"
    );
    assert_editor_argv(scratch, &root.join(SOURCE));
}

#[test]
fn settings_example_editor_line_args_templates_load() {
    let example = include_str!("../../../crates/quickthorn-core/settings.toml.example");
    let templates: Vec<_> = example
        .lines()
        .filter_map(|line| line.strip_prefix("# editor_line_args = "))
        .collect();
    let expected: [&[&str]; 3] = [
        &["--goto", "{path}:{line}:{column}"],
        &["-n{line}", "-c{column}", "{path}"],
        &["+{line}", "{path}"],
    ];
    assert_eq!(
        templates.len(),
        expected.len(),
        "editor examples in settings.toml.example"
    );

    let dir = tempfile::tempdir().expect("temp settings directory");
    let path = dir.path().join("settings.toml");
    let store = quickthorn_core::SettingsStore::at(path.clone());
    for (template, expected_args) in templates.into_iter().zip(expected) {
        fs::write(&path, format!("[tools]\neditor_line_args = {template}\n"))
            .expect("write uncommented line-argument example");
        let settings = store.load().expect("example must pass settings validation");
        assert_eq!(
            settings.tools.editor_line_args.expect("line arguments"),
            expected_args
        );
    }
}
