//! Folder sync with a server that answers only the older question about file
//! IDs (`FileIdInfo` fails there with "The parameter is incorrect").

#![cfg(all(windows, debug_assertions))]
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, Command, Query};
use quickthorn_core::{build_registry, default_keymap, handle_command, handle_query, Workspace};
use quickthorn_platform::fs_no_follow::no_file_ids::{pretend_for_test, Server};
use quickthorn_vfs::{LocalProvider, MountTable, VPath};
use serde_json::{json, Value};

const SHARE: &str = "/remote/smb/nas/share";

fn path(value: &str) -> VPath {
    VPath::parse(value).unwrap()
}

struct Fixture {
    dir: tempfile::TempDir,
    disk: PathBuf,
    share: PathBuf,
    ws: Workspace,
    engine: Arc<quickthorn_ops::Engine>,
}

/// `disk` on the left, the folder `name` of the share `root` on the right.
fn fixture(root: &Path, name: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let (disk, share) = (dir.path().join("disk"), root.join(name));
    std::fs::create_dir(&disk).unwrap();
    std::fs::create_dir(&share).unwrap();
    let mut mounts = MountTable::new();
    mounts.mount(path("/disk"), Arc::new(LocalProvider::new(disk.clone())));
    mounts.mount(path(SHARE), Arc::new(LocalProvider::new(root.into())));
    let mut ws = Workspace::new(mounts, path("/disk"), path(&format!("{SHARE}/{name}"))).unwrap();
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            ws.mounted_provider().as_provider(),
            quickthorn_ops::ProviderIdentity::new("network-sync-test"),
            quickthorn_ops::Journal::open(dir.path().join("queue")).unwrap(),
            |_| {},
        )
        .unwrap(),
    );
    ws.attach_engine(Arc::clone(&engine));
    Fixture {
        dir,
        disk,
        share,
        ws,
        engine,
    }
}

impl Fixture {
    fn execute(&mut self, id: &str, args: Value) -> Result<(), ApiError> {
        handle_command(
            &mut self.ws,
            &build_registry().unwrap(),
            Command::Execute {
                id: id.into(),
                args,
                binding_chord: None,
            },
        )
        .map(|_| ())
    }

    fn wait(&mut self, busy: impl Fn(&Value) -> bool) -> Value {
        let (registry, keymap) = (build_registry().unwrap(), default_keymap().unwrap());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let query: Query =
                serde_json::from_value(json!({"SyncWindow":{"offset":0,"len":256}})).unwrap();
            let answer = handle_query(Some(&mut self.ws), &registry, &keymap, query).unwrap();
            let answer = serde_json::to_value(answer).unwrap()["SyncWindow"].clone();
            if !busy(&answer) {
                return answer;
            }
            assert!(Instant::now() < deadline, "sync did not finish: {answer}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Compare and review; the answer says why when that is refused.
    fn preview(&mut self) -> Value {
        self.execute(
            "sync.start",
            json!({"asymmetric": true, "by_content": true}),
        )
        .unwrap();
        let _ = self.wait(|answer| answer["status"] == "scanning");
        self.execute("sync.preview", Value::Null).unwrap();
        self.wait(|answer| answer["plan_status"] == "preparing")
    }

    fn apply(&mut self, preview: &Value) -> Value {
        self.execute(
            "sync.apply",
            json!({"plan_digest": preview["preview"]["plan_digest"]}),
        )
        .unwrap();
        self.wait(|answer| answer["plan_status"] == "applying")
    }
}

fn write(folder: &Path, files: &[(&str, &[u8])]) {
    for (name, content) in files {
        let file = folder.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
}

/// Every file and folder below `folder`, hidden leftovers included.
fn tree(folder: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    let mut found = Vec::new();
    let mut pending = vec![folder.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(folder).unwrap();
            let name = name.to_string_lossy().replace('\\', "/");
            if path.is_dir() {
                found.push((name, None));
                pending.push(path);
            } else {
                found.push((name, Some(std::fs::read(path).unwrap())));
            }
        }
    }
    found.sort();
    found
}

fn mirror(f: &mut Fixture) {
    let large = vec![5_u8; 9 * 1024 * 1024];
    write(
        &f.disk,
        &[
            ("new.txt", b"new"),
            ("large.bin", &large),
            ("changed.txt", b"after!"),
            ("same.txt", b"same"),
            ("folder/deep/new.txt", b"deep"),
        ],
    );
    write(
        &f.share,
        &[
            ("changed.txt", b"before"),
            ("same.txt", b"same"),
            ("gone.txt", b"gone"),
            ("old/deep/gone.txt", b"gone"),
        ],
    );
    let review = f.preview();
    assert_eq!(review["plan_status"], "previewed", "{review}");
    assert_eq!(review["counts"]["issues"], 0, "{review}");
    let answer = f.apply(&review);
    assert_eq!(answer["plan_error"], Value::Null, "{answer}");
    assert_eq!(tree(&f.share), tree(&f.disk));
    let hidden = |file: &str| {
        use std::os::windows::fs::MetadataExt;
        std::fs::metadata(f.share.join(file))
            .unwrap()
            .file_attributes()
            & 0x2
            != 0
    };
    assert!(tree(&f.share).iter().all(|(name, _)| !hidden(name)));
    // Undo cannot trust the times such a server reports.
    let offered = f.engine.undo_stack_summary();
    assert!(
        !offered
            .iter()
            .any(|step| matches!(step, quickthorn_ops::EngineUndoEntry::Ready(_))),
        "{offered:?}"
    );
}

fn refuses_a_swapped_file(f: &mut Fixture) {
    write(&f.disk, &[("a.txt", b"after!")]);
    write(&f.share, &[("a.txt", b"before")]);
    let review = f.preview();
    assert_eq!(review["plan_status"], "previewed", "{review}");
    assert_eq!(review["preview"]["overwrite_count"], 1, "{review}");
    // Same name and size, but not the file that was reviewed.
    let spare = f.dir.path().join("spare");
    std::fs::rename(f.share.join("a.txt"), f.share.join("kept.txt")).unwrap();
    std::fs::write(&spare, b"theirs").unwrap();
    std::fs::copy(&spare, f.share.join("a.txt")).unwrap();
    let before = tree(&f.share);
    let refused = f
        .execute(
            "sync.apply",
            json!({"plan_digest": review["preview"]["plan_digest"]}),
        )
        .is_err()
        || f.wait(|answer| answer["plan_status"] == "applying")["plan_error"] != Value::Null;
    assert!(refused, "a file nobody reviewed was replaced");
    assert_eq!(tree(&f.share), before);
}

fn share(server: Server) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    pretend_for_test(root.path(), server).unwrap();
    root
}

#[test]
fn a_share_with_old_file_ids_can_be_mirrored() {
    let root = share(Server::WithOldIds);
    mirror(&mut fixture(root.path(), "work"));
}

#[test]
fn a_file_swapped_after_the_review_is_left_alone() {
    let root = share(Server::WithOldIds);
    refuses_a_swapped_file(&mut fixture(root.path(), "work"));
}

#[test]
fn a_share_without_file_ids_says_why_it_cannot_be_synchronized() {
    let root = share(Server::WithoutIds);
    let mut f = fixture(root.path(), "work");
    write(&f.disk, &[("a.txt", b"new")]);
    let answer = f.preview().to_string();
    assert!(
        answer.contains("Synchronization is not possible here"),
        "{answer}"
    );
    assert_eq!(tree(&f.share), []);
}

/// The same on a real server: set `QUICKTHORN_TEST_SHARE` to a share, `\\server\share`.
/// Works only in a new folder `quickthorn-test` there, and removes it.
#[test]
#[ignore = "needs a network share in QUICKTHORN_TEST_SHARE"]
fn a_real_share_can_be_synchronized_too() {
    let root = PathBuf::from(std::env::var_os("QUICKTHORN_TEST_SHARE").unwrap());
    for work in [mirror, refuses_a_swapped_file] {
        let mut f = fixture(&root, "quickthorn-test");
        let share = f.share.clone();
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&mut f)));
        drop(f);
        std::fs::remove_dir_all(share).unwrap();
        if let Err(panic) = done {
            std::panic::resume_unwind(panic);
        }
    }
}
