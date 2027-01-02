use std::cell::Cell;
use std::fs;
use std::io::{self, Read};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FileColorLoadState, FileColorRulesResult, FileColorSlot, Query, QueryResult, Row,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{EntryAttributes, MountTable, VPath};

use crate::file_colors::{
    FileColorError, FileColorLoadStatus, FileColorStore, MAX_FILE_BYTES, MAX_NAME_PATTERNS,
    MAX_PATTERN_CHARS, MAX_RULES, STORE_FILE_NAME,
};
use crate::{PaneSide, SettingsStore, Workspace};

thread_local! {
    static RULE_BYTES_READ: Cell<usize> = const { Cell::new(0) };
}

pub(crate) struct CountedRead(pub(crate) fs::File);

impl Read for CountedRead {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.0.read(buffer)?;
        RULE_BYTES_READ.set(RULE_BYTES_READ.get() + count);
        Ok(count)
    }
}

const ARCHIVE_RULE: &str = r#"
[[rule]]
id = "archives"
name = "Archives"
color = "orange"
names = ["*.tar.gz"]
extensions = ["zip"]
"#;

fn invalid_document(source: &str, rule: Option<usize>, id: Option<&str>, field: &str, fix: &str) {
    let dir = tempfile::tempdir().expect("store directory");
    let store = FileColorStore::at(dir.path().join(STORE_FILE_NAME));
    fs::write(store.path(), source).expect("write fixture");
    let Err(FileColorError::Invalid(issue)) = store.read() else {
        panic!("expected invalid {field} in {source}");
    };
    assert_eq!(issue.path, store.path());
    assert_eq!(issue.rule_index, rule);
    assert_eq!(issue.rule_id.as_deref(), id);
    assert_eq!(issue.field, field);
    assert!(issue.fix.contains(fix), "{issue}");
}

#[test]
fn rejects_bad_documents_with_actionable_errors() {
    invalid_document("not = [", None, None, "file", "TOML");
    invalid_document("version = 2", None, None, "version", "version = 1");
    invalid_document("", None, None, "version", "version = 1");
    invalid_document("version = '1'", None, None, "version", "version = 1");
    invalid_document("version = 1\nextra = true", None, None, "extra", "Remove");
    invalid_document("version = 1\nrule = 'all'", None, None, "rule", "[[rule]]");
    invalid_document("version = 1\nrule = [1]", Some(1), None, "rule", "[[rule]]");
    invalid_document(
        &format!("version = 1\n{ARCHIVE_RULE}{ARCHIVE_RULE}"),
        Some(2),
        Some("archives"),
        "id",
        "unique",
    );
    let first = "[[rule]]\nid='all'\nname='All'\ncolor='blue'\n";
    invalid_document(
        &format!("version = 1\n{first}{ARCHIVE_RULE}"),
        Some(1),
        Some("all"),
        "conditions",
        "last",
    );
}

#[test]
fn rejects_bad_rule_fields_with_the_rule_id() {
    for (source, field, fix) in [
        ("extra = true", "extra", "Remove"),
        ("enabled = 'on'", "enabled", "true or false"),
        ("hidden = 'on'", "hidden", "true or false"),
        ("readonly = 1", "readonly", "true or false"),
        ("system = []", "system", "true or false"),
        ("executable = 'off'", "executable", "true or false"),
        ("kind = 'folder'", "kind", "file, dir or symlink"),
        ("min_size = '1 XB'", "min_size", "MiB"),
        ("min_size = '18446744073709551615 TB'", "min_size", "MiB"),
        (
            "min_size = '1 KB'\nmax_size = '1000 B'",
            "min_size/max_size",
            "smaller",
        ),
        ("newer_than = '10s'", "newer_than", "1 minute"),
        ("older_than = '0m'", "older_than", "1 minute"),
        ("newer_than = '3651d'", "newer_than", "3650 days"),
        (
            "newer_than = '60m'\nolder_than = '1h'",
            "older_than/newer_than",
            "smaller",
        ),
    ] {
        invalid_document(
            &format!("version = 1\n{ARCHIVE_RULE}{source}\n"),
            Some(1),
            Some("archives"),
            field,
            fix,
        );
    }

    for (from, to, field, fix) in [
        ("orange", "crimson", "color", "red, orange"),
        ("Archives", "", "name", "nonempty"),
        ("zip", ".zip", "extensions", "without a dot"),
        ("*.tar.gz", "", "names", "nonempty"),
    ] {
        invalid_document(
            &format!("version = 1\n{}", ARCHIVE_RULE.replace(from, to)),
            Some(1),
            Some("archives"),
            field,
            fix,
        );
    }
    invalid_document(
        &format!(
            "version = 1\n{}",
            ARCHIVE_RULE.replace("id = \"archives\"", "id = 'Bad ID'")
        ),
        Some(1),
        Some("Bad ID"),
        "id",
        "lowercase",
    );
    invalid_document(
        &format!(
            "version = 1\n{}",
            ARCHIVE_RULE.replace("name = \"Archives\"", "")
        ),
        Some(1),
        Some("archives"),
        "name",
        "nonempty",
    );
}

#[test]
fn enforces_rule_pattern_and_byte_limits() {
    let rules = (0..=MAX_RULES)
        .map(|index| ARCHIVE_RULE.replace("archives", &format!("archive-{index}")))
        .collect::<String>();
    invalid_document(
        &format!("version = 1\n{rules}"),
        None,
        None,
        "rule",
        &MAX_RULES.to_string(),
    );

    let patterns = vec!["'x'"; MAX_NAME_PATTERNS + 1].join(",");
    invalid_document(
        &format!(
            "version = 1\n{}",
            ARCHIVE_RULE.replace("[\"*.tar.gz\"]", &format!("[{patterns}]"))
        ),
        Some(1),
        Some("archives"),
        "names",
        &MAX_NAME_PATTERNS.to_string(),
    );
    invalid_document(
        &format!(
            "version = 1\n{}",
            ARCHIVE_RULE.replace("*.tar.gz", &"é".repeat(MAX_PATTERN_CHARS + 1))
        ),
        Some(1),
        Some("archives"),
        "names",
        &MAX_PATTERN_CHARS.to_string(),
    );
    invalid_document(
        &format!("version = 1\n#{}", "x".repeat(MAX_FILE_BYTES)),
        None,
        None,
        "file",
        "64 KiB",
    );
}

#[test]
fn round_trips_and_refuses_a_stale_revision() {
    let dir = tempfile::tempdir().expect("store directory");
    let store = FileColorStore::at(dir.path().join(STORE_FILE_NAME));
    let missing = store.read().expect("missing store");
    assert_eq!(missing.status(), &FileColorLoadStatus::Missing);
    assert!(missing.rules().is_empty());
    assert!(!store.path().exists());

    let source = format!("version = 1\n{ARCHIVE_RULE}");
    let draft = FileColorStore::at(dir.path().join("draft.toml"));
    fs::write(draft.path(), &source).expect("write rules");
    let draft = draft.read().expect("valid rules");
    assert!(draft.rules()[0].enabled);
    let dry_run = store
        .save(missing.revision(), draft.rules(), true, false)
        .expect("valid dry run");
    assert!(!store.path().exists());

    let written = store
        .save(missing.revision(), draft.rules(), false, false)
        .expect("write rules");
    assert_eq!(written.rules(), draft.rules());
    assert_eq!(written.revision(), dry_run.revision());
    assert_eq!(written.revision(), store.read().expect("saved").revision());
    assert_eq!(written.status(), &FileColorLoadStatus::Loaded);

    let external_edit = format!("{source}# changed by another editor\n");
    fs::write(store.path(), &external_edit).expect("edit");
    assert!(matches!(
        store.save(written.revision(), &[], false, false),
        Err(FileColorError::Conflict { .. })
    ));
    assert_eq!(
        fs::read_to_string(store.path()).expect("unchanged"),
        external_edit
    );
}

#[test]
fn replacing_an_oversized_store_refuses_a_same_length_tail_edit() {
    let dir = tempfile::tempdir().expect("store directory");
    let store = FileColorStore::at(dir.path().join(STORE_FILE_NAME));
    let mut bytes = vec![b'x'; MAX_FILE_BYTES + 2];
    fs::write(store.path(), &bytes).expect("oversized rules file");
    let original = fs::metadata(store.path()).expect("original metadata");
    let modified = original.modified().expect("original timestamp");
    let mut workspace = open_workspace(&dir);
    let stale = rules_for_edit(&mut workspace);
    assert!(matches!(
        stale.status,
        FileColorLoadState::LoadFailed { .. }
    ));
    assert!(matches!(
        store.save(&stale.revision, &[], false, false),
        Err(FileColorError::ReplaceRequired { .. })
    ));
    assert!(matches!(
        store.save(workspace.file_color_rules().revision(), &[], false, true),
        Err(FileColorError::Conflict { .. })
    ));

    *bytes.last_mut().expect("tail past the read limit") = b'y';
    fs::write(store.path(), &bytes).expect("same-length tail edit");
    fs::OpenOptions::new()
        .write(true)
        .open(store.path())
        .expect("open edited file")
        .set_times(fs::FileTimes::new().set_modified(modified))
        .expect("preserve timestamp");
    let changed = fs::metadata(store.path()).expect("edited metadata");
    assert_eq!(changed.len(), original.len());
    assert_eq!(changed.modified().expect("edited timestamp"), modified);

    let error = store
        .save(&stale.revision, &[], false, true)
        .expect_err("new tail must fence the replacement");
    let FileColorError::Conflict {
        expected, actual, ..
    } = error
    else {
        panic!("expected a typed conflict, got {error:?}");
    };
    assert_eq!(expected, stale.revision);
    assert_ne!(actual, expected);
    assert_eq!(fs::read(store.path()).expect("edited bytes survive"), bytes);

    let current = rules_for_edit(&mut workspace);
    assert_eq!(actual, current.revision);
    let replacement = store
        .save(&current.revision, &[], false, true)
        .expect("explicit replacement with the current editor revision");
    assert_eq!(replacement.status(), &FileColorLoadStatus::Loaded);
}

fn rules_for_edit(workspace: &mut Workspace) -> FileColorRulesResult {
    let registry = crate::workspace::commands::build_registry().expect("command registry");
    let keymap = crate::keymap::default_keymap().expect("default keymap");
    let QueryResult::FileColorRules(result) =
        crate::handle_query(Some(workspace), &registry, &keymap, Query::FileColorRules)
            .expect("editor rules query")
    else {
        panic!("expected a file colour rules result");
    };
    result
}

fn open_workspace(dir: &tempfile::TempDir) -> Workspace {
    let vfs = FakeVfs::builder().dir("/a").file("/a/safe.txt", 1).build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    let start = VPath::parse("/a").expect("path");
    Workspace::new_with_settings(
        mounts,
        start.clone(),
        start,
        Some(SettingsStore::at(dir.path().join("settings.toml"))),
    )
    .expect("workspace opens")
}

#[test]
fn opening_a_workspace_reads_only_the_bounded_prefix_of_an_oversized_store() {
    let dir = tempfile::tempdir().expect("store directory");
    let fixture_size = MAX_FILE_BYTES * 4;
    fs::write(dir.path().join(STORE_FILE_NAME), vec![b'x'; fixture_size])
        .expect("oversized rules file");

    RULE_BYTES_READ.set(0);
    let workspace = open_workspace(&dir);
    let bytes_read = RULE_BYTES_READ.get();
    let bound = MAX_FILE_BYTES + 1;
    assert!(
        bytes_read <= bound,
        "read {bytes_read} bytes, limit is {bound}"
    );
    assert!(matches!(
        workspace.file_color_rules().status(),
        FileColorLoadStatus::LoadFailed { message, .. } if message.contains("size limit")
    ));
}

#[test]
fn workspace_opens_with_a_broken_store_and_replace_is_explicit() {
    let dir = tempfile::tempdir().expect("store directory");
    let store = FileColorStore::at(dir.path().join(STORE_FILE_NAME));
    let broken = "version = [invalid";
    fs::write(store.path(), broken).expect("broken rules fixture");

    let mut workspace = open_workspace(&dir);
    let tab = workspace.column(PaneSide::Left).active().id();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let window = workspace
            .query_list_window(tab, 0, 10)
            .expect("listing succeeds");
        if window.complete {
            assert!(window.rows.iter().any(|row| row.name == "safe.txt"));
            break;
        }
        assert!(Instant::now() < deadline, "listing did not complete");
        std::thread::yield_now();
    }

    let rules = workspace.file_color_rules();
    let FileColorLoadStatus::LoadFailed { path, message } = rules.status() else {
        panic!("workspace did not report the broken store");
    };
    assert_eq!(path, store.path());
    assert!(message.contains("TOML"), "{message}");
    assert!(rules.rules().is_empty());
    assert!(matches!(
        store.save(rules.revision(), &[], false, false),
        Err(FileColorError::ReplaceRequired { .. })
    ));
    assert_eq!(fs::read_to_string(store.path()).expect("unchanged"), broken);
    let replacement = store
        .save(rules.revision(), &[], false, true)
        .expect("explicit replacement");
    assert_eq!(replacement.status(), &FileColorLoadStatus::Loaded);
    assert_eq!(
        store.read().expect("read replacement").revision(),
        replacement.revision()
    );
}

#[test]
fn production_loader_reads_the_checked_in_example() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("file-colors.toml.example");
    let example = FileColorStore::at(path).read().expect("checked-in example");
    assert_eq!(example.status(), &FileColorLoadStatus::Loaded);
    let row = Row {
        name: "archive.zip".into(),
        size: 2 * 1024,
        is_dir: false,
        is_symlink: false,
        is_hidden: false,
        mtime: Some(1_000),
        match_line: None,
        match_column: None,
        file_color: None,
        selected: false,
        pending_cut: false,
        is_parent: false,
        dir_size_computed: false,
        dir_size_pending: false,
        entry_token: None,
        content_identity: None,
        entry_kind: None,
    };
    let mut evaluator = example.for_window(|| 1_600).expect("enabled example rule");
    for (system, executable) in [(Some(false), None), (None, Some(false))] {
        let attributes = EntryAttributes {
            readonly: Some(false),
            system,
            executable,
        };
        let color = evaluator
            .color_for(&row, &row.name, attributes)
            .expect("example matches archive");
        assert_eq!(color.rule_id, "recent-archives");
        assert_eq!(color.slot, FileColorSlot::Orange);
    }
}
