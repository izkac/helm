//! favorites-only-picker 2.3: the grouped Favorites outline and folding, driven
//! through fresh `quickthorn-cli workspace` processes that share one profile.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{
    FavoriteMutationResult, FavoriteTarget, FolderOutlineItem, FolderOutlineSectionKind,
    FolderSearchWindow,
};
use quickthorn_core::{favorite_local_target, FavoriteStore};
use quickthorn_vfs::VPath;
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("fixture");
        for name in ["root", "profile"] {
            fs::create_dir(dir.path().join(name)).expect("fixture folder");
        }
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn folder(&self, name: &str) -> VPath {
        let at = self.path("root").join(name);
        fs::create_dir_all(&at).expect("folder");
        VPath::from_os_path(&fs::canonicalize(at).expect("canonical")).expect("path")
    }

    fn workspace(&self) -> Child {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.env_clear().envs(
            ["SystemRoot", "PATH", "TEMP", "TMP"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        );
        for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
            command.env(key, self.path("profile"));
        }
        command
            .arg("workspace")
            .arg("--root")
            .arg(self.path("root"))
            .arg("--settings-store")
            .arg(self.path("settings.toml"))
            .arg("--hotlist-store")
            .arg(self.path("hotlist.toml"))
            .arg("--session-store")
            .arg(self.path("session.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("workspace")
    }

    /// One fresh workspace process running `script`, then quitting.
    fn run(&self, script: &str) -> String {
        let mut child = self.workspace();
        writeln!(
            child.stdin.take().expect("stdin"),
            "{}{script}quit",
            navigate(&self.path("root"))
        )
        .expect("script");
        let output = child.wait_with_output().expect("finished");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success(),
            "stderr={} stdout={stdout}",
            String::from_utf8_lossy(&output.stderr)
        );
        stdout
    }

    /// Open `target` in a fresh process, for the panes as they are there, and
    /// return what the process printed, the left pane's listing included.
    fn open(&self, target: &FavoriteTarget) -> String {
        let mut child = self.workspace();
        let mut stdin = child.stdin.take().expect("stdin");
        let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
        writeln!(stdin, "query folder-context").expect("context query");
        let mut printed = String::new();
        while !printed.contains("folder-context: ") {
            let read = stdout.read_line(&mut printed).expect("context");
            assert!(read > 0, "ended early: {printed}");
        }
        let context: Value = record(&printed, "folder-context");
        let open = json!({"intent":"open-found","mode":"current","context":context,
            "destination":{"target":target}});
        write!(
            stdin,
            "exec folders.open {open}\nwait\nquery window left\nquit\n"
        )
        .expect("open");
        stdout.read_to_string(&mut printed).expect("output");
        assert!(child.wait().expect("finished").success(), "{printed}");
        printed
    }

    fn outline(&self, text: &str) -> FolderSearchWindow {
        record(&self.run(&query(text)), "folders")
    }

    fn group(&self, name: &str) -> String {
        let out = self.run(&format!(
            "exec hotlist.group_save {}\n",
            json!({"expected_revision": self.outline("").store_revision,
                "mutation": {"kind":"save_group","group":{"id":"","name":name}}})
        ));
        let _saved: FavoriteMutationResult = record(&out, "favorite-mutation");
        let store = FavoriteStore::at(self.path("hotlist.toml"));
        let saved = store.load().expect("favorites");
        let group = saved.groups().iter().find(|group| group.name == name);
        group.expect("saved group").id.clone()
    }

    fn save(&self, name: &str, group: Option<&str>) {
        let at = self.folder(name);
        self.run(&format!(
            "exec hotlist.add {}\n",
            json!({"record": {"id":"","name":name,"target":favorite_local_target(&at),"group_id":group}})
        ));
    }
}

fn navigate(at: &Path) -> String {
    let at = VPath::from_os_path(&fs::canonicalize(at).expect("canonical")).expect("path");
    format!("navigate {}\nwait\n", json!(at.display()))
}

fn query(text: &str) -> String {
    format!(
        "query folders {}\n",
        json!({"source":"favorites","text":text,"outline":true,"len":200})
    )
}

fn record<T: serde::de::DeserializeOwned>(out: &str, prefix: &str) -> T {
    let prefix = format!("{prefix}: ");
    let line = out
        .lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .unwrap_or_else(|| panic!("no `{prefix}` record in {out}"));
    serde_json::from_str(line).expect("typed record")
}

/// The outline in words: `# heading (count)` or a folder's name.
fn shown(window: &FolderSearchWindow) -> Vec<String> {
    let outline = window.outline.as_ref().expect("outline");
    let words = outline.items.iter().map(|item| match *item {
        FolderOutlineItem::Heading { section } => {
            let section = &outline.sections[section as usize];
            let name = match section.kind {
                FolderOutlineSectionKind::Elsewhere => "elsewhere",
                _ => section.name.as_deref().expect("group name"),
            };
            format!("# {name} ({})", section.count)
        }
        FolderOutlineItem::Folder { row } => window.rows[row as usize].name.clone(),
        FolderOutlineItem::Pair { pair } => window.pairs[pair as usize].name.clone(),
    });
    words.collect()
}

#[test]
fn favorites_fold_across_processes_and_an_unsaved_folder_is_found_and_opened() {
    let fixture = Fixture::new();
    let (media, work) = (fixture.group("Media"), fixture.group("Work"));
    fixture.save("films", Some(&media));
    fixture.save("music", Some(&media));
    fixture.save("client", Some(&work));
    fixture.save("inbox", None);

    // A visited folder is in no favorites list.
    let forgotten = fixture.path("root").join("forgotten-notes");
    fs::create_dir(&forgotten).expect("folder");
    fs::write(forgotten.join("landed.txt"), b"here").expect("file");
    let visited = fixture.run(&format!("{}{}", navigate(&forgotten), query("")));
    let open = [
        "inbox",
        "# Media (2)",
        "films",
        "music",
        "# Work (1)",
        "client",
    ];
    assert_eq!(shown(&record(&visited, "folders")), open);

    // Fold one group; the next process still sees it folded and nothing else.
    fixture.run(&format!(
        "exec hotlist.fold_groups {}\n",
        json!({"folded": true, "group_ids": [media]})
    ));
    let folded = ["inbox", "# Media (2)", "# Work (1)", "client"];
    assert_eq!(shown(&fixture.outline("")), folded);
    // Folding never hides a match.
    assert_eq!(shown(&fixture.outline("films")), ["films"]);
    fixture.run("exec hotlist.fold_groups {\"folded\":false,\"all\":true}\n");
    assert_eq!(shown(&fixture.outline("")), open);

    // Typed text finds the unsaved folder below the favorites, and it opens.
    let found = fixture.run(&format!("{}{}", navigate(&forgotten), query("forgotten")));
    let window: FolderSearchWindow = record(&found, "folders");
    assert_eq!(
        shown(&window),
        ["# elsewhere (1)", "forgotten-notes"],
        "{found}"
    );
    let outline = window.outline.as_ref().expect("outline");
    assert_eq!(outline.initial, Some(1));
    let opened = fixture.open(&window.rows[0].target);
    assert!(opened.contains("landed.txt"), "{opened}");
}
