//! F9/4.2: one-shot commands must publish real records without startup writes.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_api::{FavoriteMutation, FavoriteRecord};
use quickthorn_core::FavoriteStore;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

struct Fixture {
    root: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }
    fn write(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        fs::write(&path, text).unwrap();
        path
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        cmd.env_clear().envs(
            // The last one keeps a coverage run from writing its result into the
            // folder these tests compare.
            ["SystemRoot", "TEMP", "TMP", "PATH", "LLVM_PROFILE_FILE"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|v| (key, v))),
        );
        for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
            cmd.env(key, self.path("personal-config-must-stay-absent"));
        }
        cmd.current_dir(self.root.path());
        cmd
    }
    fn import(&self, from: &str, file: &Path, store: &Path, extra: &[&str]) -> Output {
        self.command()
            .args(["hotlist", "import", "--from", from])
            .arg(file)
            .arg("--store")
            .arg(store)
            .arg("--connections-store")
            .arg(self.path("connections.toml"))
            .args(extra)
            .output()
            .unwrap()
    }
    fn export(&self, format: &str, file: &Path, store: &Path, extra: &[&str]) -> Output {
        self.command()
            .args(["hotlist", "export", "--format", format])
            .arg(file)
            .arg("--store")
            .arg(store)
            .arg("--connections-store")
            .arg(self.path("connections.toml"))
            .args(extra)
            .output()
            .unwrap()
    }
    fn tc(&self) -> PathBuf {
        self.write("wincmd.ini", format!("[DirMenu]\nmenu1=-Work\nmenu2=First\ncmd2=cd {}\nmenu3=Second\ncmd3=cd {}\nmenu4=--\n", self.path("first").display(), self.path("second").display()))
    }
}
fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
fn success(output: &Output) {
    assert!(output.status.success(), "{}", text(output));
}
fn records(output: &Output, prefix: &str) -> Vec<Value> {
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix(&format!("{prefix}: ")))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn record(output: &Output, prefix: &str) -> Value {
    let rows = records(output, prefix);
    assert_eq!(rows.len(), 1, "{}", text(output));
    rows[0].clone()
}
fn failure(output: &Output, kind: &str) {
    assert!(!output.status.success(), "{}", text(output));
    assert!(
        text(output).contains(&format!("\"kind\":\"{kind}\"")),
        "{}",
        text(output)
    );
    assert!(
        records(output, "import-summary").is_empty(),
        "failed bindings must not look like successful previews"
    );
}
fn tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, at: &Path, result: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                result.insert(path.strip_prefix(root).unwrap().to_path_buf(), vec![]);
                visit(root, &path, result);
            } else {
                result.insert(
                    path.strip_prefix(root).unwrap().to_path_buf(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    visit(root, root, &mut result);
    result
}

#[test]
fn f9_one_shot_dry_run_apply_and_portable_roundtrip_keep_real_order_groups_and_ids() {
    let f = Fixture::new();
    let source = f.tc();
    let store = f.path("hotlist.toml");
    // Existing current store: a dry run may not touch its bytes or lock.
    FavoriteStore::at(&store)
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    String::new(),
                    "Existing",
                    quickthorn_core::favorite_local_target(
                        &quickthorn_vfs::VPath::parse("/C/existing").unwrap(),
                    ),
                ),
            },
        )
        .unwrap();
    let before = tree(f.root.path());
    let dry = f.import("tc", &source, &store, &["--dry-run"]);
    success(&dry);
    assert_eq!(tree(f.root.path()), before);
    let summary = record(&dry, "import-summary");
    let rows = records(&dry, "import-candidate");
    assert_eq!(summary["total"], rows.len());
    assert_eq!(
        rows.iter()
            .map(|r| r["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["First", "Second"]
    );
    for row in &rows {
        assert!(row.get("matching_connection_count").is_some());
        assert!(row.get("matching_connection_ids").is_none());
    }
    let apply = f.import(
        "total-commander",
        &source,
        &store,
        &[
            "--expect-digest",
            summary["digest"].as_str().unwrap(),
            "--expect-revision",
            summary["store_revision"].as_str().unwrap(),
        ],
    );
    success(&apply);
    let applied = record(&apply, "import-applied");
    let saved = FavoriteStore::at(&store).load().unwrap();
    assert_eq!(
        saved
            .entries()
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
        ["Existing", "First", "Second"]
    );
    assert_eq!(
        applied["favorite_ids"],
        serde_json::json!(saved.entries()[1..]
            .iter()
            .map(|r| &r.id)
            .collect::<Vec<_>>())
    );
    assert_eq!(applied["revision"], saved.revision());
    assert_eq!(saved.groups()[0].name, "Work");
    assert_eq!(saved.entries()[1].group_id, saved.entries()[2].group_id);
    assert!(saved.entries()[1].folder_target().is_some());
    let portable = f.path("portable.toml");
    let exported = f.export("quickthorn", &portable, &store, &[]);
    success(&exported);
    assert_eq!(
        record(&exported, "export")["written"],
        saved.entries().len()
    );
    let fresh = f.path("fresh.toml");
    let round = f.import("quickthorn", &portable, &fresh, &[]);
    success(&round);
    let reloaded = FavoriteStore::at(&fresh).load().unwrap();
    assert_eq!(
        reloaded
            .entries()
            .iter()
            .map(|r| (&r.name, &r.place))
            .collect::<Vec<_>>(),
        saved
            .entries()
            .iter()
            .map(|r| (&r.name, &r.place))
            .collect::<Vec<_>>()
    );
    assert_eq!(reloaded.groups()[0].name, "Work");
    let gtk = f.path("bookmarks");
    let exported = f.export("gtk", &gtk, &fresh, &[]);
    success(&exported);
    assert!(fs::read_to_string(gtk).unwrap().contains("First"));
    assert!(!f.path("personal-config-must-stay-absent").exists());
}

#[test]
fn f9_one_shot_readonly_inspection_never_migrates_or_creates_missing_parents() {
    let f = Fixture::new();
    let source = f.tc();
    for store in [
        f.path("absent.toml"),
        f.path("absent-parent/nested/hotlist.toml"),
    ] {
        let before = tree(f.root.path());
        let out = f.import("tc", &source, &store, &["--dry-run"]);
        success(&out);
        assert_eq!(tree(f.root.path()), before);
    }
    for legacy in [
        "version = 1\n[[entry]]\nname = \"Legacy\"\npath = \"/legacy\"\n",
        "not valid TOML = [",
    ] {
        let store = f.write("legacy.toml", legacy);
        let before = tree(f.root.path());
        failure(
            &f.import("tc", &source, &store, &["--dry-run"]),
            "store_load_failed",
        );
        assert_eq!(tree(f.root.path()), before);
    }
    f.write("connections.toml","[[connection]]\nnickname = \"legacy\"\nkind = \"sftp\"\nhost = \"host\"\nusername = \"user\"\n");
    let before = tree(f.root.path());
    failure(
        &f.import("tc", &source, &f.path("missing/store.toml"), &["--dry-run"]),
        "store_load_failed",
    );
    assert_eq!(tree(f.root.path()), before);
}

#[test]
fn f9_one_shot_expected_bindings_fail_before_any_write_and_select_excludes_last() {
    let f = Fixture::new();
    let source = f.tc();
    let store = f.path("hotlist.toml");
    let dry = f.import("tc", &source, &store, &["--dry-run"]);
    success(&dry);
    let summary = record(&dry, "import-summary");
    let rows = records(&dry, "import-candidate");
    let old_source = fs::read(&source).unwrap();
    fs::write(
        &source,
        format!("{}\n; changed\n", String::from_utf8_lossy(&old_source)),
    )
    .unwrap();
    let before = tree(f.root.path());
    failure(
        &f.import(
            "tc",
            &source,
            &store,
            &["--expect-digest", summary["digest"].as_str().unwrap()],
        ),
        "digest_conflict",
    );
    assert_eq!(tree(f.root.path()), before);
    fs::write(&source, old_source).unwrap();
    let selected = rows[1]["id"].as_str().unwrap();
    success(&f.import("tc", &source, &store, &["--select", selected]));
    let before = tree(f.root.path());
    failure(
        &f.import(
            "tc",
            &source,
            &store,
            &[
                "--expect-revision",
                summary["store_revision"].as_str().unwrap(),
            ],
        ),
        "revision_conflict",
    );
    assert_eq!(tree(f.root.path()), before);
    assert_eq!(
        FavoriteStore::at(&store).load().unwrap().entries()[0].name,
        "Second"
    );
    let fresh = f.path("selected.toml");
    let both = format!(
        "{},{}",
        rows[1]["id"].as_str().unwrap(),
        rows[0]["id"].as_str().unwrap()
    );
    success(&f.import(
        "tc",
        &source,
        &fresh,
        &["--select", &both, "--exclude", selected],
    ));
    assert_eq!(
        FavoriteStore::at(&fresh).load().unwrap().entries()[0].name,
        "First"
    );
    let empty = f.path("empty/none.toml");
    let before = tree(f.root.path());
    let out = f.import("tc", &source, &empty, &["--select", "", "--dry-run"]);
    success(&out);
    assert!(records(&out, "import-candidate")
        .iter()
        .all(|r| r["selected"] == false));
    assert_eq!(tree(f.root.path()), before);
    failure(
        &f.import("tc", &source, &empty, &["--select", ""]),
        "nothing_selected",
    );
    assert_eq!(tree(f.root.path()), before);
    let all = f.path("all.toml");
    success(&f.import(
        "tc",
        &source,
        &all,
        &["--select-all", "--exclude", selected],
    ));
    assert_eq!(
        FavoriteStore::at(all).load().unwrap().entries()[0].name,
        "First"
    );
}

#[test]
fn f9_one_shot_credential_markers_never_escape_parser_options_or_rejected_rows() {
    const SECRET: &str = "synthetic_CLI_credential_marker_4_2";
    let f = Fixture::new();
    let source = f.tc();
    let store = f.path("missing/store.toml");
    for args in [
        vec!["--from", SECRET],
        vec!["--encoding", SECRET],
        vec!["--set-var", SECRET],
        vec!["--set-var", &format!("ROOT=sftp://u:{SECRET}@host/")],
        vec!["--select", SECRET],
        vec!["--expect-digest", SECRET],
        vec!["--expect-revision", SECRET],
        vec!["--select", SECRET, "--select-all"],
        vec!["--unknown", SECRET],
    ] {
        let before = tree(f.root.path());
        let out = f.import("tc", &source, &store, &args);
        failure(&out, "invalid_options");
        assert!(!text(&out).contains(SECRET), "{}", text(&out));
        assert_eq!(tree(f.root.path()), before);
    }
    for args in [vec!["--format", SECRET], vec!["--unknown", SECRET]] {
        let out = f.export("quickthorn", &f.path("out"), &store, &args);
        failure(&out, "invalid_options");
        assert!(!text(&out).contains(SECRET));
    }
    let encoded = SECRET
        .bytes()
        .map(|b| format!("%{b:02X}"))
        .collect::<String>();
    let unsafe_source = f.write(
        "unsafe.ini",
        format!("[DirMenu]\nmenu1={SECRET}\ncmd1=cd sftp://u:{encoded}@host/private\n"),
    );
    let out = f.import("tc", &unsafe_source, &store, &["--dry-run"]);
    success(&out);
    assert!(!text(&out).contains(SECRET));
    assert!(!text(&out).contains(&encoded));
    assert_eq!(
        records(&out, "import-candidate")[0]["reason"],
        "credentials"
    );
    for args in [
        ["hotlist", "import", "--help"],
        ["hotlist", "export", "--help"],
    ] {
        let out = f.command().args(args).output().unwrap();
        success(&out);
        assert!(text(&out).contains("--store"));
    }
    let unrelated = f
        .command()
        .args(["ls", "--unknown", SECRET])
        .output()
        .unwrap();
    assert!(!unrelated.status.success());
    assert!(text(&unrelated).contains("Usage:"));
}

#[test]
fn f9_one_shot_tc_dc_uri_percent_decoding_ignores_native_override_41() {
    let f = Fixture::new();
    f.write("connections.toml","version = 1\n[[connection]]\nid = \"c0123456789abcdef\"\nnickname = \"Fixture\"\nkind = \"sftp\"\nhost = \"example.invalid\"\nusername = \"user\"\nport = 22\nremote_root = \"/\"\n");
    for (from,name,source) in [("tc","uri.ini","[DirMenu]\nmenu1=Encoded\ncmd1=cd sftp://user@example.invalid/%41%42\n"),("dc","uri.xml","<DirectoryHotList><HotDir Name=\"Encoded\" Path=\"sftp://user@example.invalid/%41%42\"/></DirectoryHotList>")] {
        let source=f.write(name,source); let store=f.path(&format!("{from}.toml")); let out=f.import(from,&source,&store,&["--set-var","41=wrong"]); success(&out);
        let saved=FavoriteStore::at(store).load().unwrap(); let target=saved.entries()[0].folder_target().unwrap();
        let value=serde_json::to_value(target).unwrap(); assert_eq!(value["kind"],"saved_connection"); assert_eq!(value["connection_id"],"c0123456789abcdef");
        assert_eq!(value["relative_path"],"AB");
    }
}

#[test]
fn f9_one_shot_export_refuses_overwrite_and_store_owned_destinations() {
    let f = Fixture::new();
    let source = f.tc();
    let store = f.path("hotlist.toml");
    success(&f.import("tc", &source, &store, &[]));
    let destination = f.write("existing.toml", b"untouched");
    let before = tree(f.root.path());
    failure(
        &f.export("quickthorn", &destination, &store, &[]),
        "destination_exists",
    );
    assert_eq!(tree(f.root.path()), before);
    success(&f.export("quickthorn", &destination, &store, &["--overwrite"]));
    assert!(fs::read_to_string(&destination)
        .unwrap()
        .contains("quickthorn-favorites"));
    for destination in [
        &store,
        &f.path("hotlist.toml.lock"),
        &f.path("connections.toml"),
    ] {
        let before = tree(f.root.path());
        failure(
            &f.export("quickthorn", destination, &store, &["--overwrite"]),
            "forbidden_destination",
        );
        assert_eq!(tree(f.root.path()), before);
    }
}

#[test]
fn f9_one_shot_raw_clap_rejections_redact_the_actual_rejected_value() {
    let f = Fixture::new();
    const SECRET: &str = "synthetic_raw_parser_credential_marker_4_2";
    for (args, field) in [
        (vec!["hotlist", "import", "--from", SECRET], "source_path"),
        (vec!["hotlist", "export", "--format", SECRET], "destination"),
        (vec!["hotlist", "import", SECRET], "source_path"),
        (
            vec![
                "hotlist",
                "import",
                "--from",
                "tc",
                "--select",
                SECRET,
                "--select-all",
            ],
            "selection",
        ),
        (
            vec!["hotlist", "import", "--from", "tc", "--expect-revision"],
            "expected_revision",
        ),
    ] {
        let out = f.command().args(args).output().unwrap();
        assert!(
            !text(&out).contains(SECRET),
            "raw parser diagnostic leaked a rejected credential marker: {}",
            text(&out)
        );
        failure(&out, "invalid_options");
        assert!(
            text(&out).contains(&format!("\"field\":\"{field}\"")),
            "{}",
            text(&out)
        );
    }
}

#[test]
fn f9_one_shot_emits_every_bounded_page_and_forwards_repeated_variables() {
    let f = Fixture::new();
    let count = quickthorn_api::FAVORITES_IMPORT_MAX_LEN as usize + 5;
    let mut source = String::from("[DirMenu]\n");
    for index in 1..=count {
        source.push_str(&format!(
            "menu{index}=Entry {index}\ncmd{index}=cd %ROOT%/%LEAF%/entry{index}\n"
        ));
    }
    let source = f.write("many.ini", source);
    let store = f.path("many.toml");
    let root = format!("ROOT={}", f.root.path().display());
    let before = tree(f.root.path());
    let out = f.import(
        "tc",
        &source,
        &store,
        &["--dry-run", "--set-var", &root, "--set-var", "LEAF=tail"],
    );
    success(&out);
    assert_eq!(tree(f.root.path()), before);
    let rows = records(&out, "import-candidate");
    assert_eq!(rows.len(), count);
    assert_eq!(record(&out, "import-summary")["total"], rows.len());
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["label"], format!("Entry {}", index + 1));
        assert_eq!(row["status"], "new");
    }
    let out = f.import(
        "tc",
        &source,
        &store,
        &["--set-var", &root, "--set-var", "LEAF=tail"],
    );
    success(&out);
    let saved = FavoriteStore::at(&store).load().unwrap();
    assert_eq!(saved.entries().len(), rows.len());
    for (index, row) in saved.entries().iter().enumerate() {
        let target = quickthorn_core::favorite_local_path(row.folder_target().unwrap()).unwrap();
        assert!(target
            .display()
            .ends_with(&format!("/tail/entry{}", index + 1)));
    }
    assert!(
        !f.path("tail").exists(),
        "import must not access or create imported targets"
    );
}
