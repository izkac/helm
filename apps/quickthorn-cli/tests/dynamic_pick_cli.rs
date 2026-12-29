//! Task 4.6: standalone readers resolve canonical aliases before content work.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use quickthorn_api::{FavoriteMutation, FavoriteRecord, FavoriteTarget};
use std::process::Command;
#[test]
fn standalone_dynamic_alias_ls_find_and_copy_keep_literal_children_and_readonly_store() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("base");
    std::fs::create_dir(&base).unwrap();
    let literal = base.join("{yyyy}");
    std::fs::create_dir(&literal).unwrap();
    std::fs::write(literal.join("payload.txt"), b"exact dynamic alias payload").unwrap();
    let dest = dir.path().join("dest");
    std::fs::create_dir(&dest).unwrap();
    let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
    for (alias, var) in [("source", "PICK_CLI_SOURCE"), ("dest", "PICK_CLI_DEST")] {
        let mut r = FavoriteRecord::folder(
            "",
            alias,
            FavoriteTarget::Template {
                template: format!("{{env:{var}}}"),
            },
        );
        r.alias = Some(alias.into());
        store
            .mutate(None, FavoriteMutation::Add { record: r })
            .unwrap();
    }
    let bytes = std::fs::read(store.path()).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(args)
            .env("QUICKTHORN_HOTLIST_FILE", store.path())
            .env("PICK_CLI_SOURCE", &base)
            .env("PICK_CLI_DEST", &dest)
            .output()
            .unwrap()
    };
    let ls = run(&["ls", "@source/{yyyy}"]);
    assert!(
        ls.status.success(),
        "{}",
        String::from_utf8_lossy(&ls.stderr)
    );
    assert!(String::from_utf8_lossy(&ls.stdout).contains("payload.txt"));
    let find = run(&["find", "--root", "@source/{yyyy}", "--name", "*.txt"]);
    assert!(
        find.status.success(),
        "{}",
        String::from_utf8_lossy(&find.stderr)
    );
    assert!(String::from_utf8_lossy(&find.stdout).contains("payload.txt"));
    let copy = run(&["copy", "@source/{yyyy}/payload.txt", "@dest"]);
    assert!(
        copy.status.success(),
        "{}",
        String::from_utf8_lossy(&copy.stderr)
    );
    assert_eq!(
        std::fs::read(dest.join("payload.txt")).unwrap(),
        b"exact dynamic alias payload"
    );
    assert_eq!(std::fs::read(store.path()).unwrap(), bytes);
}

#[test]
fn live_cli_filesystem_reference_resolves_composes_and_commits_exact_destination() {
    use serde_json::{json, Value};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let docs = root.join("docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(root.join(".git"), b"gitdir: fixture").unwrap();
    std::fs::write(docs.join("proof.txt"), b"reference commit proof").unwrap();
    let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut record = FavoriteRecord::folder(
        "",
        "repo",
        FavoriteTarget::Template {
            template: "{repo}".into(),
        },
    );
    record.alias = Some("repo".into());
    let (_, mutation) = store
        .mutate(None, FavoriteMutation::Add { record })
        .unwrap();
    let id = mutation.record_id.unwrap();
    let original = std::fs::read(store.path()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
        .arg(&root)
        .arg("--hotlist-store")
        .arg(store.path())
        .arg("--session-store")
        .arg(dir.path().join("session.toml"))
        .arg("--suggestions-store")
        .arg(dir.path().join("suggestions.toml"))
        .arg("--connections-store")
        .arg(dir.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(dir.path().join("settings.toml"))
        .arg("--saved-searches-store")
        .arg(dir.path().join("searches.json"))
        .arg("--no-auto-reconnect")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut errors = child.stderr.take().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut issue = |line: String| -> Value {
        writeln!(input, "{line}").unwrap();
        input.flush().unwrap();
        loop {
            let mut row = String::new();
            if output.read_line(&mut row).unwrap() == 0 {
                let mut error = String::new();
                errors.read_to_string(&mut error).unwrap();
                panic!("child ended for {line}: {error}");
            }
            if let Some(v) = row.strip_prefix("result: ") {
                break serde_json::from_str(v).unwrap();
            }
        }
    };
    let context = issue(format!(
        "query-api {}",
        json!({"FolderContext":{"pane":"left"}})
    ))["FolderContext"]
        .clone();
    let initial = issue(format!("query-api {}", json!("Workspace")));
    issue(format!(
        "query-api {}",
        json!({"ResolveFavoriteTarget":{"query":{"source":{"kind":"favorite","id":id},"context":context,"intent":"cli-explicit","generation":1,"allow_filesystem":true}}})
    ));
    let resolved = loop {
        let r = issue(format!(
            "query-api {}",
            json!({"FavoriteTargetResolution":{"intent":"cli-explicit","generation":1}})
        ));
        if r["FavoriteTargetResolution"]["status"] != "pending" {
            break r;
        }
    };
    assert_eq!(
        resolved["FavoriteTargetResolution"]["outcome"]["kind"], "resolved",
        "{resolved}"
    );
    let reference = json!({"intent":"cli-explicit","generation":1});
    let r = issue(format!(
        "command {}",
        json!({"Execute":{"id":"folders.resolve","args":{"path":"@repo/docs/","dynamic_resolution":reference}}})
    ));
    let alias = &r["FolderDestination"]["alias"];
    let expected = quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&docs).unwrap(),
    );
    assert_eq!(alias["target"], json!(expected));
    assert_eq!(alias["dynamic_resolution"], reference);
    assert_eq!(
        initial,
        issue(format!("query-api {}", json!("Workspace"))),
        "explicit query and compose leave panes unchanged"
    );
    let fence = json!({"text":alias["text"],"store_revision":alias["store_revision"],"target":alias["target"],"bare":alias["bare"],"directory_intent":alias["directory_intent"],"dynamic_resolution":reference});
    issue(format!(
        "command {}",
        json!({"Execute":{"id":"folders.open","args":{"intent":"cli-reference-open","context":context,"destination":{"target":expected},"alias_expectation":fence}}})
    ));
    loop {
        let r = issue(format!(
            "query-api {}",
            json!({"FolderOpen":{"intent":"cli-reference-open"}})
        ));
        if r["FolderOpen"]["status"] != "pending" {
            assert_eq!(r["FolderOpen"]["status"], "opened", "{r}");
            break;
        }
    }
    let listing = issue(format!(
        "query-api {}",
        json!({"ListWindow":{"tab":context["source"]["tab"],"offset":0,"len":20}})
    ));
    assert!(
        listing["Window"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "proof.txt"),
        "actual destination listing: {listing}"
    );
    writeln!(input, "quit").unwrap();
    drop(input);
    let end = child.wait_with_output().unwrap();
    assert!(
        end.status.success(),
        "{}",
        String::from_utf8_lossy(&end.stderr)
    );
    assert_eq!(std::fs::read(store.path()).unwrap(), original);
}
