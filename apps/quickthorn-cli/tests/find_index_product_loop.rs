#![cfg(feature = "dev-fixtures")]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use quickthorn_api::{ApiError, ApiErrorKind, FindIndexFallbackReason};
use quickthorn_vfs::VPath;
use serde_json::{json, Value};

const PATTERN: &str = "*.log";
const HITS: &[&str] = &["current.log", "nested/history.log"];
const DELETED: &str = "deleted.log";

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    uncovered: PathBuf,
    available: PathBuf,
    unavailable: PathBuf,
    stores: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("tree");
        let uncovered = dir.path().join("other-root");
        let stores = dir.path().join("stores");
        fs::create_dir_all(root.join("nested")).unwrap();
        fs::create_dir(&uncovered).unwrap();
        fs::create_dir(&stores).unwrap();
        for name in HITS.iter().copied().chain([DELETED, "ignore.txt"]) {
            fs::write(root.join(name), name).unwrap();
        }

        let index_root = plain_path(&root);
        let index_uncovered = plain_path(&uncovered);
        let candidates: Vec<_> = HITS
            .iter()
            .copied()
            .chain([DELETED])
            .map(|name| index_root.join(name))
            .collect();
        let available = dir.path().join("index.json");
        let unavailable = dir.path().join("unavailable.json");
        fs::write(
            &available,
            json!({
                "backend": "everything",
                "coverage": { (index_root.to_str().unwrap()): "covered",
                              (index_uncovered.to_str().unwrap()): "volume_not_indexed" },
                "candidates": candidates
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            &unavailable,
            json!({"backend": "everything", "unavailable": "not_running"}).to_string(),
        )
        .unwrap();
        fs::remove_file(root.join(DELETED)).unwrap();
        Self {
            _dir: dir,
            root,
            uncovered,
            available,
            unavailable,
            stores,
        }
    }

    fn expected_hits(&self) -> BTreeSet<String> {
        HITS.iter()
            .map(|name| vpath(&self.root.join(name)).display())
            .collect()
    }

    fn find(&self, fixture: &Path, mode: &str) -> Output {
        cli()
            .args(["find", "--root"])
            .arg(&self.root)
            .arg("--name-index-fixture")
            .arg(fixture)
            .args(["--index", mode, "--name", PATTERN, "--json"])
            .output()
            .unwrap()
    }

    fn workspace(&self, directives: &str) -> String {
        let mut command = cli();
        command.args(["workspace", "--root"]).arg(&self.root);
        command.arg("--name-index-fixture").arg(&self.available);
        for name in [
            "connections",
            "hotlist",
            "saved-searches",
            "session",
            "settings",
        ] {
            command
                .arg(format!("--{name}-store"))
                .arg(self.stores.join(name));
        }
        let mut child = command
            .arg("--no-auto-reconnect")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(directives.as_bytes())
            .unwrap();
        stdout(child.wait_with_output().unwrap())
    }

    fn status(&self, fixture: &Path) -> Value {
        response(
            cli()
                .args(["find", "index-status", "--refresh", "--json", "--root"])
                .arg(&self.root)
                .arg("--root")
                .arg(&self.uncovered)
                .arg("--name-index-fixture")
                .arg(fixture)
                .output()
                .unwrap(),
        )
    }
}

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn plain_path(path: &Path) -> PathBuf {
    let canonical = fs::canonicalize(path).unwrap();
    #[cfg(windows)]
    {
        let text = canonical.to_str().unwrap();
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{share}"));
        }
        if let Some(disk) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(disk);
        }
    }
    canonical
}

fn vpath(path: &Path) -> VPath {
    VPath::from_os_path(&fs::canonicalize(path).unwrap()).unwrap()
}

fn stdout(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn response(output: Output) -> Value {
    serde_json::from_str(&stdout(output)).unwrap()
}

fn records(output: &str, prefix: &str) -> Vec<Value> {
    output
        .lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .map(|payload| serde_json::from_str(payload).unwrap())
        .collect()
}

fn hit_paths(find: &Value) -> BTreeSet<String> {
    find["window"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn indexed_find_drops_stale_hit_and_retains_source() {
    let fixture = Fixture::new();
    let result = response(fixture.find(&fixture.available, "require"));
    let hits = fixture.expected_hits();
    assert_eq!(hit_paths(&result), hits);
    assert_eq!(result["window"]["total"], hits.len());
    assert_eq!(result["outcome"], "complete_from_index");
    let source = &result["coverage"]["roots"][0]["source"];
    assert_eq!(source["kind"], "index");
    assert_eq!(source["backend"], "everything");
    assert_eq!(source["freshness"]["kind"], "live");
    let stale_entries = [DELETED]
        .iter()
        .filter(|name| !fixture.root.join(name).exists())
        .count();
    assert_eq!(source["stale_entries"], stale_entries);
    assert_eq!(result["scanned"], hits.len() + stale_entries);
    assert_eq!(result["query"]["roots"][0]["source"], *source);
}

#[cfg(windows)]
#[test]
fn plain_candidates_match_the_verbatim_search_root() {
    let fixture = Fixture::new();
    let verbatim = fs::canonicalize(&fixture.root).unwrap();
    let mut index: Value = serde_json::from_slice(&fs::read(&fixture.available).unwrap()).unwrap();
    index["coverage"] = json!({ (verbatim.to_str().unwrap()): "covered" });
    fs::write(&fixture.available, index.to_string()).unwrap();

    let result = response(fixture.find(&fixture.available, "require"));
    assert_eq!(result["outcome"], "complete_from_index");
    assert_eq!(hit_paths(&result), fixture.expected_hits());
}

#[test]
fn auto_fallback_matches_the_folder_walk() {
    let fixture = Fixture::new();
    let auto = response(fixture.find(&fixture.unavailable, "auto"));
    let walk = response(fixture.find(&fixture.unavailable, "off"));
    let hits = fixture.expected_hits();
    assert_eq!(hit_paths(&auto), hits);
    assert_eq!(hit_paths(&auto), hit_paths(&walk));
    assert_eq!(auto["coverage"]["roots"][0]["source"]["kind"], "walk");
    assert_eq!(
        auto["coverage"]["roots"][0]["fallback_reason"],
        "backend_unavailable"
    );
    assert_eq!(
        walk["coverage"]["roots"][0]["fallback_reason"],
        "setting_off"
    );

    let refused = fixture.find(&fixture.unavailable, "require");
    assert_eq!(refused.status.code(), Some(1));
    let error: ApiError = serde_json::from_slice(&refused.stderr).unwrap();
    assert!(matches!(error.kind, ApiErrorKind::IndexUnavailable {
        root, reason: FindIndexFallbackReason::BackendUnavailable
    } if root.path == vpath(&fixture.root).display()));
}

#[test]
fn require_refusal_preserves_index_session_and_feed() {
    let fixture = Fixture::new();
    let saved = cli()
        .args(["settings", "--store"])
        .arg(fixture.stores.join("settings"))
        .args(["set", "find.use_system_index", "auto"])
        .output()
        .unwrap();
    stdout(saved);
    let start = json!({"name": PATTERN});
    let refuse = quickthorn_api::Command::Execute {
        id: "find.start".into(),
        args: json!({"name": PATTERN, "index": "require", "roots": [
            {"path": vpath(&fixture.uncovered).display()}
        ]}),
        binding_chord: None,
    };
    let refusal = serde_json::to_string(&refuse).unwrap();
    let output = fixture.workspace(&format!(
        "exec find.start {start}\n\
         query find-status\n\
         query-api {{\"Find\":{{\"offset\":0,\"len\":50}}}}\n\
         command-refused {refusal}\n\
         query find-status\n\
         query-api {{\"Find\":{{\"offset\":0,\"len\":50}}}}\n\
         exec find.feed_to_listbox\n\
         query window left\n"
    ));
    let refusals = records(&output, "command-refused: ");
    assert_eq!(refusals.len(), 1);
    let error: ApiError = serde_json::from_value(refusals[0].clone()).unwrap();
    assert!(matches!(error.kind, ApiErrorKind::IndexUnavailable {
        root, reason: FindIndexFallbackReason::RootNotCovered
    } if root.path == vpath(&fixture.uncovered).display()));
    let status = records(&output, "find-status: ");
    assert_eq!(status.len(), 2);
    assert_eq!(status[0]["outcome"], "complete_from_index");
    assert_eq!(status[0]["query"]["index"], "auto");
    assert_eq!(status[0], status[1]);
    let result = records(&output, "result: ");
    assert_eq!(result.len(), 2);
    let hits = fixture.expected_hits();
    assert_eq!(hit_paths(&result[0]["Find"]), hits);
    assert_eq!(hit_paths(&result[1]["Find"]), hits);
    let fed: BTreeSet<_> = output
        .lines()
        .filter_map(|line| line.split_once('\t').map(|(name, _)| name.to_owned()))
        .collect();
    assert_eq!(fed, hits);
}

#[test]
fn index_status_reports_availability_coverage_and_fix() {
    let fixture = Fixture::new();
    let available = fixture.status(&fixture.available);
    assert_eq!(available["probe"]["availability"]["kind"], "available");
    assert_eq!(
        available["roots"][0]["root"]["path"],
        vpath(&fixture.root).display()
    );
    assert_eq!(available["roots"][0]["coverage"]["kind"], "covered");
    assert_eq!(
        available["roots"][1]["root"]["path"],
        vpath(&fixture.uncovered).display()
    );
    assert_eq!(
        available["roots"][1]["coverage"]["reason"]["kind"],
        "volume_not_indexed"
    );

    let unavailable = fixture.status(&fixture.unavailable);
    assert_eq!(unavailable["probe"]["backend"], "everything");
    let probe = &unavailable["probe"]["availability"];
    assert_eq!(probe["kind"], "unavailable");
    assert_eq!(probe["reason"], "not_running");
    assert_eq!(
        probe["fix"],
        quickthorn_platform::name_index::UnavailableReason::NotRunning.fix()
    );
    assert_eq!(unavailable["roots"][0]["coverage"]["kind"], "unknown");
}
