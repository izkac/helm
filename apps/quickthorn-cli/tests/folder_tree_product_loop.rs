#![allow(clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{ChildStdin, ChildStdout, Command, Stdio};

use quickthorn_api::{
    FolderTreeNodeKind, FolderTreeNodeState, FolderTreeResult, FolderTreeRow, PaneSide,
};
use quickthorn_vfs::VPath;
use serde_json::json;

const TREE_READ_ATTEMPTS: usize = 8;
const FIXTURE_WINDOW_LEN: usize = 256;

fn run_workspace<T>(
    root: &Path,
    script: impl FnOnce(&mut WorkspaceScript) -> Option<T>,
) -> (String, T) {
    let state = tempfile::tempdir().expect("private workspace state");
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
        .arg(root)
        .arg("--settings-store")
        .arg(state.path().join("settings.toml"))
        .arg("--session-store")
        .arg(state.path().join("session.toml"))
        .arg("--no-auto-reconnect")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start quickthorn-cli workspace");
    let mut workspace = WorkspaceScript {
        input: child.stdin.take().expect("workspace stdin"),
        output: BufReader::new(child.stdout.take().expect("workspace stdout")),
        transcript: String::new(),
    };
    let result = script(&mut workspace);
    let WorkspaceScript {
        input,
        mut output,
        mut transcript,
    } = workspace;
    drop(input);
    output
        .read_to_string(&mut transcript)
        .expect("workspace transcript");
    let output = child.wait_with_output().expect("workspace exit");
    assert!(
        output.status.success(),
        "workspace failed: {}\n{transcript}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result =
        result.unwrap_or_else(|| panic!("workspace exited before answering:\n{transcript}"));
    (transcript, result)
}

struct WorkspaceScript {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    transcript: String,
}

impl WorkspaceScript {
    fn send(&mut self, directives: &str) {
        self.input
            .write_all(directives.as_bytes())
            .expect("send directives");
    }

    fn tree_page(&mut self, offset: usize, len: usize) -> Option<FolderTreeResult> {
        writeln!(
            self.input,
            "query tree shared --offset {offset} --len {len}"
        )
        .expect("request tree page");
        loop {
            let mut line = String::new();
            if self
                .output
                .read_line(&mut line)
                .expect("read workspace record")
                == 0
            {
                return None;
            }
            if let Some(tree) = line.strip_prefix("tree: ") {
                return Some(serde_json::from_str(tree).expect("tree page"));
            }
            self.transcript.push_str(&line);
        }
    }

    fn fixture_tree(&mut self, fixture: &str, required: &[&str]) -> Option<FixtureTree> {
        let fixture_prefix = format!("{fixture}/");
        for _ in 0..TREE_READ_ATTEMPTS {
            self.send("wait-tree\n");
            let root_page = self.tree_page(0, 1)?;
            let Some(cursor) = root_page.cursor_index else {
                continue;
            };
            // The followed row is inside the fixture's contiguous subtree.
            let offset = cursor.saturating_sub(FIXTURE_WINDOW_LEN / 2);
            let mut window = self.tree_page(offset, FIXTURE_WINDOW_LEN)?;
            let settled = self.tree_page(0, 0)?;
            if !same_tree(&root_page, &window) || !same_tree(&window, &settled) {
                continue;
            }
            let in_fixture = |row: &FolderTreeRow| {
                let path = row.path.as_str();
                path == fixture || path.starts_with(&fixture_prefix)
            };
            // Seeing the fixture root and passing the subtree's end proves
            // that absence checks also cover every row in the fixture.
            let Some(first) = window
                .rows
                .iter()
                .position(|row| row.path.as_str() == fixture)
            else {
                continue;
            };
            if offset + window.rows.len() < window.total
                && window.rows.last().is_some_and(in_fixture)
            {
                continue;
            }
            window.rows.retain(in_fixture);
            if required
                .iter()
                .all(|path| window.rows.iter().any(|row| row.path.as_str() == *path))
            {
                let root = root_page.rows.into_iter().next().expect("first tree row");
                return Some(FixtureTree {
                    window,
                    offset: offset + first,
                    root,
                });
            }
        }
        panic!(
            "could not read a stable tree window for {fixture} with {required:?} \
             after {TREE_READ_ATTEMPTS} attempts"
        );
    }
}

struct FixtureTree {
    window: FolderTreeResult,
    offset: usize,
    root: FolderTreeRow,
}

fn same_tree(first: &FolderTreeResult, next: &FolderTreeResult) -> bool {
    (first.generation, first.total, first.cursor_index)
        == (next.generation, next.total, next.cursor_index)
}

fn fixture_path(root: &Path) -> String {
    VPath::from_os_path(&root.canonicalize().expect("canonical fixture"))
        .expect("fixture VPath")
        .display()
}

#[test]
fn directives_page_the_shared_tree() {
    let root = tempfile::tempdir().expect("folder tree root");
    fs::create_dir(root.path().join("child")).expect("fixture child");
    let fixture = fixture_path(root.path());
    let child = format!("{fixture}/child");
    let (_, (first, page, count)) = run_workspace(root.path(), |workspace| {
        workspace.send(
            r#"
command {"SetFolderTreeLayout":{"layout":"shared"}}
wait-tree
exec tree.expand {"view":"shared"}
"#,
        );
        for _ in 0..TREE_READ_ATTEMPTS {
            workspace.send("wait-tree\n");
            let anchor = workspace.tree_page(0, 0)?;
            let Some(index) = anchor.cursor_index else {
                continue;
            };
            let first = workspace.tree_page(index, 2)?;
            let page = workspace.tree_page(index + 1, 1)?;
            let count = workspace.tree_page(0, 0)?;
            if [&first, &page, &count]
                .iter()
                .all(|next| same_tree(&anchor, next))
                && first
                    .rows
                    .iter()
                    .map(|row| row.path.as_str())
                    .eq([fixture.as_str(), child.as_str()])
            {
                return Some((first, page, count));
            }
        }
        panic!("could not page fixture {fixture} and {child} after {TREE_READ_ATTEMPTS} attempts");
    });
    assert_eq!(first.rows.len(), 2);
    assert_eq!(first.rows[0].path.as_str(), fixture);
    assert_eq!(first.rows[1].path.as_str(), child);
    assert_eq!(page.rows, first.rows[1..]);
    assert_eq!(count.total, first.total);
    assert_eq!(count.pending_loads, 0);
    assert!(count.rows.is_empty());
}

fn tree_row<'a>(tree: &'a FolderTreeResult, path: &str) -> &'a FolderTreeRow {
    tree.rows
        .iter()
        .find(|row| row.path.as_str() == path)
        .unwrap_or_else(|| panic!("missing tree row at {path}"))
}

fn records<'a>(stdout: &'a str, prefix: &str) -> Vec<&'a str> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .collect()
}

#[test]
fn follows_expands_opens_and_leaves_an_archive() {
    let root = tempfile::tempdir().expect("folder tree root");
    let fixture = root.path();
    for dir in ["a/b/c", "a/b/sibling", "a/x/first", "a/x/second"] {
        fs::create_dir_all(fixture.join(dir)).expect("fixture directory");
    }
    fs::write(fixture.join("a/b/c/keep.txt"), "selected file").expect("write selected file");
    let archive_name = "payload.zip";
    let archive_file =
        fs::File::create(fixture.join("a/b/c").join(archive_name)).expect("create zip");
    let archive_dirs = ["photos", "reports"];
    let mut zip = zip::ZipWriter::new(archive_file);
    for dirname in archive_dirs {
        zip.add_directory(
            format!("{dirname}/"),
            zip::write::SimpleFileOptions::default(),
        )
        .expect("add archive folder");
    }
    zip.finish().expect("write zip");

    let root_path = fixture_path(fixture);
    let a = format!("{root_path}/a");
    let b = format!("{a}/b");
    let followed = format!("{b}/c");
    let sibling = format!("{b}/sibling");
    let x = format!("{a}/x");
    let first = format!("{x}/first");
    let second = format!("{x}/second");
    let archive = format!("{followed}/{archive_name}");
    let [photos, reports] = archive_dirs.map(|name| format!("{archive}/{name}"));
    let expand_x = json!({"view":"shared", "path":&x});
    let open_x = json!({"view":"shared", "path":&x, "target":"other"});
    let expand_archive = json!({"view":"shared", "path":&archive});
    let navigate_archive = json!({"Navigate":{"path":&archive}});
    let (stdout, [revealed, expanded, mounted, unmounted]) = run_workspace(fixture, |workspace| {
        workspace.send(&format!(
            r#"
command {{"SetFolderTreeLayout":{{"layout":"shared"}}}}
navigate {navigate_followed}
"#,
            navigate_followed = json!(followed),
        ));
        let revealed = workspace.fixture_tree(&root_path, &[&a, &b, &followed, &x, &sibling])?;
        workspace.send(&format!(
            r#"
exec tree.expand {expand_x}
"#
        ));
        let expanded = workspace.fixture_tree(&root_path, &[&x, &first, &second])?;
        workspace.send(&format!(
            r#"
exec select.pattern {{"pattern":"keep.txt"}}
query selection left
query path left
query path right
exec tree.open {open_x}
query path right
query path left
query selection left
exec cursor.last
exec nav.enter
query path left
exec tree.expand {expand_archive}
"#
        ));
        let mounted = workspace.fixture_tree(&root_path, &[&archive, &photos, &reports])?;
        workspace.send(&format!(
            r#"
exec nav.parent
command-refused {navigate_archive}
query path left
"#
        ));
        let unmounted = workspace.fixture_tree(&root_path, &[&followed])?;
        workspace.send(
            r#"
exec select.pattern {"pattern":"keep.txt"}
query cursor left
query selection left
exec tree.pane_toggle
exec tree.cursor {"move":"home"}
exec tree.pane_toggle
exec-refused tree.cursor {"move":"home"}
query cursor left
query selection left
"#,
        );
        Some([revealed, expanded, mounted, unmounted])
    });
    for window in [
        &revealed.window,
        &expanded.window,
        &mounted.window,
        &unmounted.window,
    ] {
        assert_eq!(window.pending_loads, 0);
        assert_eq!(window.followed_pane, PaneSide::Left);
    }

    let root_row = &revealed.root;
    assert_eq!(root_row.path, revealed.window.root_path);
    assert_eq!(root_row.depth, 0);
    assert_eq!(root_row.state, FolderTreeNodeState::Expanded);
    for path in [&root_path, &a, &b] {
        assert_eq!(
            tree_row(&revealed.window, path).state,
            FolderTreeNodeState::Expanded
        );
    }
    let current = tree_row(&revealed.window, &followed);
    assert!(current.has_cursor && current.is_followed && !current.is_expanded);
    assert_eq!(
        revealed.window.rows[revealed.window.cursor_index.expect("tree cursor") - revealed.offset],
        *current
    );
    for path in [&x, &sibling] {
        assert_eq!(
            tree_row(&revealed.window, path).state,
            FolderTreeNodeState::NotLoaded
        );
    }

    let expanded_x = tree_row(&expanded.window, &x);
    assert_eq!(expanded_x.state, FolderTreeNodeState::Expanded);
    for path in [&first, &second] {
        let child = tree_row(&expanded.window, path);
        assert_eq!(child.depth, expanded_x.depth + 1);
        assert_eq!(child.state, FolderTreeNodeState::NotLoaded);
    }

    assert_eq!(
        records(&stdout, "path: "),
        [
            followed.as_str(),
            root_path.as_str(),
            x.as_str(),
            followed.as_str(),
            archive.as_str(),
            followed.as_str()
        ],
        "pane paths after opening x and leaving the archive"
    );
    assert_eq!(records(&stdout, "selection: "), ["keep.txt"; 4]);
    assert_eq!(records(&stdout, "cursor: "), [archive_name; 2]);

    let mounted_archive = tree_row(&mounted.window, &archive);
    assert_eq!(mounted_archive.kind, FolderTreeNodeKind::Archive);
    assert_eq!(mounted_archive.state, FolderTreeNodeState::Expanded);
    for path in [&photos, &reports] {
        let child = tree_row(&mounted.window, path);
        assert_eq!(child.kind, FolderTreeNodeKind::Folder);
        assert_eq!(child.depth, mounted_archive.depth + 1);
    }
    let archive_prefix = format!("{archive}/");
    assert!(unmounted.window.rows.iter().all(|row| {
        let path = row.path.as_str();
        path != archive && !path.starts_with(&archive_prefix)
    }));
}
