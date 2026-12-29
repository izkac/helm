//! workspace-find-redesign 6.1: the CLI exposes the typed find criteria model
//! — `quickthorn-cli find` flags and workspace `exec find.start` JSON — and the
//! submitted query that `query find-status` / the one-shot `query:` line
//! reports is the criteria core actually resolved. Contradictory criteria
//! fail naming the field.
//!
//! Drives the built binary against a real temp tree; expected hits are
//! computed from the fixture on disk.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// `(relative path, content)`: each non-hit differs from a hit in one
/// respect the criteria test — name case, whole word, depth; `other.txt`
/// has no needle at all (the negative content rule's hit).
const FILES: [(&str, &str); 6] = [
    ("deep/other.txt", "nothing to see"),
    ("alpha.txt", "a needle here"),
    ("Alpha1.txt", "a needle here"),
    ("alpha3.txt", "needles only"),
    ("deep/alpha4.txt", "one needle"),
    ("deep/deeper/alpha5.txt", "one needle"),
];

fn fixture_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (relative, content) in FILES {
        let path = dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, content).expect("file");
    }
    dir
}

/// Hits of: name starts with `alpha` (case-sensitive) AND content has the
/// whole word `needle` AND at most one level below the root.
fn expected_hit_names() -> Vec<String> {
    let mut names: Vec<String> = FILES
        .iter()
        .filter(|(relative, content)| {
            let name = relative.rsplit('/').next().expect("name");
            relative.matches('/').count() <= 1
                && name.starts_with("alpha")
                && content
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|word| word == "needle")
        })
        .map(|(relative, _)| relative.rsplit('/').next().expect("name").to_owned())
        .collect();
    names.sort();
    names
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn run_find(root: &Path, args: &[&str]) -> Output {
    quickthorn_cli()
        .arg("find")
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .expect("quickthorn-cli find runs")
}

/// The one-shot `query:` JSON line and the hit rows' basenames.
fn query_and_hits(stdout: &str) -> (serde_json::Value, Vec<String>) {
    let lines: Vec<&str> = stdout.lines().collect();
    let total = lines
        .iter()
        .position(|line| line.starts_with("total: "))
        .expect("total line");
    let mut hits: Vec<String> = lines[..total]
        .iter()
        .map(|row| {
            let path = row.split('\t').next().expect("row path");
            path.rsplit(['/', '\\'])
                .next()
                .expect("basename")
                .to_owned()
        })
        .collect();
    hits.sort();
    let query = lines
        .iter()
        .find_map(|line| line.strip_prefix("query: "))
        .expect("query line");
    (serde_json::from_str(query).expect("query JSON"), hits)
}

#[test]
fn one_shot_find_flags_reach_core_and_come_back_in_the_submitted_query() {
    let dir = fixture_tree();
    let output = run_find(
        dir.path(),
        &[
            "--name",
            "^alpha",
            "--name-mode",
            "regex",
            "--name-match-case",
            "--content",
            "needle",
            "--content-match-case",
            "--content-whole-word",
            "--hidden",
            "include",
            "--modified-within",
            "30d",
            "--max-depth",
            "1",
        ],
    );
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (query, hits) = query_and_hits(&stdout);

    assert_eq!(hits, expected_hit_names(), "{stdout}");
    assert_eq!(query["name_mode"], "regex", "{query}");
    assert_eq!(query["name_target"], "name");
    assert_eq!(query["name_match_case"], true);
    assert_eq!(query["content_mode"], "contains");
    assert_eq!(query["content_match_case"], true);
    assert_eq!(query["content_whole_word"], true);
    assert_eq!(query["hidden"], "include");
    assert_eq!(
        query["modified"],
        serde_json::json!({ "kind": "within", "amount": 30, "unit": "days" })
    );
    // An explicit `--root` is a custom scope; no pane is involved.
    assert_eq!(query["scope"], "custom");
    let roots = query["roots"].as_array().expect("roots");
    assert_eq!(roots.len(), 1, "{query}");
    let leaf = dir
        .path()
        .file_name()
        .expect("temp dir name")
        .to_string_lossy()
        .into_owned();
    assert!(
        roots[0]["path"]["text"]
            .as_str()
            .is_some_and(|path| path.ends_with(&leaf)),
        "the submitted root is the searched folder: {query}"
    );
}

#[test]
fn one_shot_find_refuses_contradictory_flags_naming_the_field() {
    let dir = fixture_tree();
    let output = run_find(
        dir.path(),
        &["--name", "a", "--regex", "--name-mode", "exact"],
    );
    assert!(!output.status.success(), "contradiction must fail");
    let err = stderr(&output);
    assert!(
        err.contains("InvalidFindCriteria") && err.contains("name_mode") && err.contains("regex"),
        "stderr must name the field and what it contradicts, got:\n{err}"
    );
}

#[test]
fn one_shot_find_negative_content_rule_is_honoured_not_refused() {
    // Name modes (6.4), extension groups and dates (6.5) and — since 6.6 —
    // the negative content rule are honoured: every hit is a fixture file
    // read completely without the needle.
    let dir = fixture_tree();
    let output = run_find(
        dir.path(),
        &["--content", "needle", "--content-mode", "not-contains"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (query, hits) = query_and_hits(&stdout);
    assert_eq!(query["content_mode"], "not_contains", "{stdout}");
    let mut expected: Vec<String> = FILES
        .iter()
        .filter(|(_, content)| !content.to_ascii_lowercase().contains("needle"))
        .map(|(relative, _)| relative.rsplit('/').next().expect("name").to_owned())
        .collect();
    expected.sort();
    assert!(!expected.is_empty(), "fixture sanity");
    assert_eq!(hits, expected, "{stdout}");
}

/// The one-shot rows' paths below the folder `base` (rows are VFS display
/// paths — `/C/…` on Windows — so they are cut after `base`'s own name).
fn rows_below(stdout: &str, base: &Path) -> Vec<String> {
    let leaf = format!(
        "/{}/",
        base.file_name().expect("base name").to_string_lossy()
    );
    let mut rows: Vec<String> = stdout
        .lines()
        .take_while(|line| !line.starts_with("total: "))
        .map(|row| {
            let path = row.split('\t').next().expect("row path").replace('\\', "/");
            let at = path
                .find(&leaf)
                .expect("every row is below the base folder");
            path[at + leaf.len()..].to_owned()
        })
        .collect();
    rows.sort();
    rows
}

/// 6.4 product loop: `--name-mode exact --name-target relative-path` over
/// two real roots matches the path below each root, `/`-separated on every
/// platform — not the name, not a substring, not a deeper `src`.
#[test]
fn one_shot_find_exact_relative_path_matches_below_each_root() {
    const TREE: [&str; 5] = [
        "r1/src/main.rs",
        "r1/main.rs",
        "r1/lib/src/main.rs",
        "r2/src/main.rs",
        "r2/src/main.rs.bak",
    ];
    let dir = tempfile::tempdir().expect("tempdir");
    for relative in TREE {
        let path = dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, "x").expect("file");
    }
    let (r1, r2) = (dir.path().join("r1"), dir.path().join("r2"));
    let output = quickthorn_cli()
        .arg("find")
        .args(["--root".as_ref(), r1.as_os_str()])
        .args(["--root".as_ref(), r2.as_os_str()])
        .args([
            "--name",
            "src/main.rs",
            "--name-mode",
            "exact",
            "--name-target",
            "relative-path",
        ])
        .output()
        .expect("quickthorn-cli find runs");
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected: Vec<String> = TREE
        .iter()
        .filter(|relative| relative.split_once('/').map(|(_, below)| below) == Some("src/main.rs"))
        .map(|relative| (*relative).to_owned())
        .collect();
    assert_eq!(expected.len(), 2, "fixture sanity");
    assert_eq!(rows_below(&stdout, dir.path()), expected, "{stdout}");
    let (query, _) = query_and_hits(&stdout);
    assert_eq!(query["name_mode"], "exact");
    assert_eq!(query["name_target"], "relative_path");
}

/// Every entry under `dir` (files and folders), as absolute OS paths.
fn entries_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut queue = vec![dir.to_path_buf()];
    while let Some(next) = queue.pop() {
        for entry in fs::read_dir(&next).expect("read_dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                queue.push(path.clone());
            }
            found.push(path);
        }
    }
    found
}

/// The `roots:` line of a one-shot find: per-root coverage JSON.
fn root_states(stdout: &str) -> Vec<String> {
    let roots = stdout
        .lines()
        .find_map(|line| line.strip_prefix("roots: "))
        .expect("the one-shot output ends with a roots line");
    let roots: serde_json::Value = serde_json::from_str(roots).expect("roots JSON");
    roots
        .as_array()
        .expect("roots array")
        .iter()
        .map(|root| root["state"].as_str().expect("state").to_owned())
        .collect()
}

/// 6.2 product loop: a parent, its descendant and the parent again search
/// every entry once — no duplicate hit, the total is the tree's entry count.
#[test]
fn one_shot_find_over_a_parent_and_its_descendant_visits_each_entry_once() {
    let dir = fixture_tree();
    let deep = dir.path().join("deep");
    let expected = entries_under(dir.path()).len();
    let output = quickthorn_cli()
        .arg("find")
        .args(["--root".as_ref(), dir.path().as_os_str()])
        .args(["--root".as_ref(), deep.as_os_str()])
        .args(["--root".as_ref(), dir.path().as_os_str()])
        .output()
        .expect("quickthorn-cli find runs");
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);

    let rows: Vec<&str> = stdout
        .lines()
        .take_while(|line| !line.starts_with("total: "))
        .map(|row| row.split('\t').next().expect("row path"))
        .collect();
    let unique: std::collections::HashSet<&&str> = rows.iter().collect();
    assert_eq!(unique.len(), rows.len(), "a hit repeated:\n{stdout}");
    assert_eq!(rows.len(), expected, "{stdout}");
    assert!(stdout.contains(&format!("total: {expected}\n")), "{stdout}");
    assert_eq!(
        root_states(&stdout),
        ["complete", "complete", "duplicate"],
        "{stdout}"
    );
}

/// The spec scenario "Exclusions avoid traversal across overlapping roots"
/// end to end: a parent and its descendant, `node_modules` excluded — every
/// eligible entry is a hit exactly once, nothing inside an excluded folder is
/// one, and each excluded folder is counted once (the descendant's own
/// `node_modules` is not seen twice).
#[test]
fn one_shot_find_overlapping_roots_with_a_folder_exclusion_visit_each_entry_once() {
    let dir = fixture_tree();
    let deep = dir.path().join("deep");
    for folder in [dir.path().join("node_modules"), deep.join("node_modules")] {
        fs::create_dir_all(folder.join("pkg")).expect("node_modules");
        fs::write(folder.join("pkg/index.js"), "needle").expect("module file");
    }
    let excluded = |path: &Path| {
        path.strip_prefix(dir.path())
            .expect("below the root")
            .components()
            .any(|part| part.as_os_str() == "node_modules")
    };
    let entries = entries_under(dir.path());
    let expected = entries.iter().filter(|path| !excluded(path)).count();
    let excluded_folders = entries
        .iter()
        .filter(|path| path.file_name().is_some_and(|name| name == "node_modules"))
        .count() as u64;
    assert_eq!(excluded_folders, 2, "fixture sanity");

    let output = quickthorn_cli()
        .arg("find")
        .args(["--root".as_ref(), dir.path().as_os_str()])
        .args(["--root".as_ref(), deep.as_os_str()])
        .args(["--exclude-folder", "node_modules"])
        .output()
        .expect("quickthorn-cli find runs");
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let rows: Vec<&str> = stdout
        .lines()
        .take_while(|line| !line.starts_with("total: "))
        .map(|row| row.split('\t').next().expect("row path"))
        .collect();
    let unique: std::collections::HashSet<&&str> = rows.iter().collect();
    assert_eq!(unique.len(), rows.len(), "a hit repeated:\n{stdout}");
    assert!(
        rows.iter().all(|row| !row.contains("node_modules")),
        "{stdout}"
    );
    assert_eq!(rows.len(), expected, "{stdout}");
    assert_eq!(root_states(&stdout), ["complete", "complete"], "{stdout}");
    let coverage = stdout
        .lines()
        .find_map(|line| line.strip_prefix("coverage: "))
        .expect("coverage line");
    let coverage: serde_json::Value = serde_json::from_str(coverage).expect("coverage JSON");
    assert_eq!(coverage["excluded_folders"], excluded_folders, "{stdout}");
}

/// An interactive `quickthorn-cli workspace`.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    _store: tempfile::TempDir,
}

impl Session {
    fn open(root: &Path) -> Self {
        let store = tempfile::tempdir().expect("session store dir");
        let mut child = quickthorn_cli()
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--session-store")
            .arg(store.path().join("session.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("quickthorn-cli workspace must spawn");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            _store: store,
        }
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        writeln!(stdin, "{line}").expect("write directive");
        stdin.flush().expect("flush directive");
    }

    fn json(&mut self, directive: &str, prefix: &str) -> serde_json::Value {
        self.send(directive);
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read stdout");
            assert!(
                read > 0,
                "workspace ended before `{prefix}`; stderr:\n{}",
                self.finish().1
            );
            if let Some(json) = line.trim_end().strip_prefix(prefix) {
                return serde_json::from_str(json).expect("answer is JSON");
            }
        }
    }

    fn finish(&mut self) -> (bool, String) {
        drop(self.stdin.take());
        let mut rest = String::new();
        let _ = std::io::Read::read_to_string(&mut self.stdout, &mut rest);
        let status = self.child.wait().expect("workspace exits");
        let mut stderr = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
        }
        (status.success(), stderr)
    }
}

#[test]
fn workspace_review_rust_001_selected_folder_limit_reaches_the_product_entry_point() {
    for count in [16, 17] {
        let dir = tempfile::tempdir().expect("fixture");
        for index in 0..count {
            let folder = dir.path().join(format!("folder{index:02}"));
            fs::create_dir(&folder).expect("folder");
            fs::write(folder.join("needle.txt"), b"hit").expect("file");
        }
        let mut session = Session::open(dir.path());
        session.send("wait");
        session.send("exec select.all");
        session.send(r#"exec find.start {"scope":"selected_folders","name":"needle"}"#);
        if count == 16 {
            session.send("wait");
            let status = session.json("query find-status", "find-status: ");
            assert_eq!(status["total"], 16, "{status}");
            assert_eq!(
                status["query"]["roots"].as_array().expect("roots").len(),
                16
            );
            assert_eq!(status["coverage"]["complete"], true, "{status}");
            let (success, stderr) = session.finish();
            assert!(success, "{stderr}");
        } else {
            let (success, stderr) = session.finish();
            assert!(!success, "17 selected roots must be refused");
            assert!(
                stderr.contains("InvalidFindCriteria")
                    && stderr.contains("roots")
                    && stderr.contains("16"),
                "{stderr}"
            );
        }
    }
}

#[test]
fn workspace_exec_criteria_round_trip_through_find_status_and_contradictions_fail() {
    let dir = fixture_tree();
    let mut session = Session::open(dir.path());
    let args = serde_json::json!({
        "name": "^alpha",
        "name_mode": "regex",
        "name_match_case": true,
        "content": "needle",
        "content_match_case": true,
        "content_whole_word": true,
        "hidden": "include",
        "max_depth": 1,
    });
    session.send(&format!("exec find.start {args}"));
    let status = session.json("query find-status", "find-status: ");
    let query = &status["query"];
    assert_eq!(
        status["total"],
        expected_hit_names().len() as u64,
        "{status}"
    );
    for field in [
        "name_mode",
        "name_match_case",
        "content_match_case",
        "content_whole_word",
        "hidden",
        "max_depth",
    ] {
        assert_eq!(query[field], args[field], "{field} in {query}");
    }
    assert_eq!(query["name"]["text"], "^alpha");
    assert_eq!(query["content"]["text"], "needle");

    session.send(r#"exec find.start {"name":"a","match_case":true,"name_match_case":false}"#);
    let (success, stderr) = session.finish();
    assert!(!success, "a contradiction must be refused");
    assert!(
        stderr.contains("InvalidFindCriteria")
            && stderr.contains("name_match_case")
            && stderr.contains("match_case"),
        "stderr must name the field, got:\n{stderr}"
    );
}

/// `(relative path, is_dir)` of a project tree for the 6.3 product loop.
/// `.hidden` is hidden (a dot name on Unix; the hidden attribute is set on
/// Windows, where only the attribute counts).
const PROJECT: [(&str, bool); 10] = [
    ("node_modules", true),
    ("node_modules/pkg", true),
    ("node_modules/pkg/index.js", false),
    ("src", true),
    ("src/main.js", false),
    ("src/node_modules", true),
    ("src/node_modules/dep.js", false),
    (".hidden", true),
    (".hidden/h.js", false),
    ("top.js", false),
];

fn project_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (relative, is_dir) in PROJECT {
        let path = dir.path().join(relative);
        if is_dir {
            fs::create_dir_all(&path).expect("dir");
        } else {
            fs::write(&path, "x").expect("file");
        }
    }
    #[cfg(windows)]
    {
        let status = Command::new("attrib")
            .arg("+h")
            .arg(dir.path().join(".hidden"))
            .status()
            .expect("attrib runs");
        assert!(status.success(), "attrib +h failed");
    }
    dir
}

/// `*.js` files outside any excluded folder (`node_modules` always; the
/// hidden folder too when `hidden` is excluded), and the excluded folders.
fn project_expectation(exclude_hidden: bool) -> (Vec<String>, u64) {
    let excluded =
        |segment: &str| segment == "node_modules" || (exclude_hidden && segment == ".hidden");
    let mut hits: Vec<String> = PROJECT
        .iter()
        .filter(|(relative, is_dir)| {
            !is_dir && relative.ends_with(".js") && !relative.split('/').any(excluded)
        })
        .map(|(relative, _)| relative.rsplit('/').next().expect("name").to_owned())
        .collect();
    hits.sort();
    let folders = PROJECT
        .iter()
        .filter(|(relative, is_dir)| *is_dir && relative.rsplit('/').next().is_some_and(excluded))
        .count() as u64;
    (hits, folders)
}

/// 6.3 product loop: through workspace `exec find.start`, a folder
/// exclusion prunes `node_modules` at every depth and `hidden: exclude`
/// skips the hidden folder; the counters report both as intentional.
#[test]
fn workspace_exclusions_and_hidden_prune_folders_and_count_them() {
    let dir = project_tree();
    let mut session = Session::open(dir.path());
    for exclude_hidden in [false, true] {
        let args = serde_json::json!({
            "name": "*.js",
            "exclude_folders": ["node_modules"],
            "hidden": if exclude_hidden { "exclude" } else { "include" },
        });
        session.send(&format!("exec find.start {args}"));
        let status = session.json("query find-status", "find-status: ");
        let (expected, excluded_folders) = project_expectation(exclude_hidden);
        assert_eq!(status["total"], expected.len() as u64, "{status}");
        assert_eq!(
            status["coverage"]["excluded_folders"], excluded_folders,
            "{status}"
        );
        assert_eq!(
            status["query"]["exclude_folders"],
            serde_json::json!(["node_modules"])
        );
        let find = session.json(r#"query-api {"Find":{"offset":0,"len":100}}"#, "result: ");
        let mut hits: Vec<String> = find["Find"]["window"]["rows"]
            .as_array()
            .expect("rows")
            .iter()
            .map(|row| {
                row["name"]
                    .as_str()
                    .expect("name")
                    .rsplit(['/', '\\'])
                    .next()
                    .expect("basename")
                    .to_owned()
            })
            .collect();
        hits.sort();
        assert_eq!(hits, expected, "hidden excluded: {exclude_hidden}");
    }
    let (success, stderr) = session.finish();
    assert!(success, "stderr:\n{stderr}");
}

/// The common-project preset fills the visible folder exclusions with the
/// documented list — and only when asked for.
#[test]
fn one_shot_find_common_project_preset_fills_the_folder_exclusions() {
    let dir = project_tree();
    let output = run_find(dir.path(), &["--name", "*.js", "--exclude-common-project"]);
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (query, hits) = query_and_hits(&stdout);
    assert_eq!(
        query["exclude_folders"],
        serde_json::json!(quickthorn_api::FIND_COMMON_PROJECT_EXCLUDED_FOLDERS),
        "{stdout}"
    );
    assert!(
        !hits.iter().any(|hit| hit == "index.js" || hit == "dep.js"),
        "{stdout}"
    );

    let output = run_find(dir.path(), &["--name", "*.js"]);
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let (query, _) = query_and_hits(&String::from_utf8_lossy(&output.stdout));
    assert_eq!(
        query["exclude_folders"],
        serde_json::json!([]),
        "no default exclusions"
    );
}

/// Unix seconds of a UTC civil date at noon (years ≥ 1970), by day count.
fn utc_noon(year: i64, month: u32, day: u32) -> i64 {
    let leap = |y: i64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let mut days: i64 = (1970..year).map(|y| if leap(y) { 366 } else { 365 }).sum();
    for m in 1..month {
        days += match m {
            4 | 6 | 9 | 11 => 30,
            2 if leap(year) => 29,
            2 => 28,
            _ => 31,
        };
    }
    days += i64::from(day) - 1;
    days * 86_400 + 12 * 3_600
}

/// A civil day `(year, month, day)`.
type Day = (i64, u32, u32);

/// `(relative path, modified at noon UTC of that day)` for the 6.5 loop.
/// Noon UTC stays on the same local calendar day in every zone within
/// ±12 hours, so the expectation does not depend on this host's zone.
const DATED: [(&str, Day); 6] = [
    ("photo.JPG", (2026, 1, 15)),
    ("photo2.png", (2026, 1, 10)),
    ("notes.txt", (2026, 1, 15)),
    ("sub/deep.jpeg", (2026, 1, 16)),
    ("old.png", (2019, 6, 1)),
    ("older.txt", (2019, 6, 1)),
];

fn dated_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (relative, (y, m, d)) in DATED {
        let path = dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(&path, "x").expect("file");
        let at = std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(u64::try_from(utc_noon(y, m, d)).expect("post-epoch"));
        fs::File::options()
            .write(true)
            .open(&path)
            .expect("open")
            .set_modified(at)
            .expect("set mtime");
    }
    // A folder named like an image is never a type hit.
    fs::create_dir_all(dir.path().join("album.png")).expect("dir");
    dir
}

/// 6.5 product loop on real disk: the published extension-group table, an
/// extension group ANDed with an inclusive local calendar range (the
/// submitted query records the local zone's id), an older-than age, and a
/// wildcard name mode — each hit set computed from the fixture.
#[test]
fn one_shot_find_extension_groups_and_dates_select_real_files() {
    let dir = dated_tree();

    // The table, as any frontend reads it.
    let mut session = Session::open(dir.path());
    let table = session.json(r#"query-api "FindExtensionGroups""#, "result: ");
    let (success, session_stderr) = session.finish();
    assert!(success, "stderr:\n{session_stderr}");
    let images: Vec<String> = table["FindExtensionGroups"]["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|group| group["id"] == "images")
        .expect("images group")["extensions"]
        .as_array()
        .expect("extensions")
        .iter()
        .map(|extension| extension.as_str().expect("extension").to_owned())
        .collect();
    let is_image = |relative: &str| {
        let name = relative
            .rsplit('/')
            .next()
            .expect("name")
            .to_ascii_lowercase();
        images.iter().any(|extension| {
            name.len() > extension.len() + 1 && name.ends_with(&format!(".{extension}"))
        })
    };
    let pick = |keep: &dyn Fn(&str, Day) -> bool| -> Vec<String> {
        let mut picked: Vec<String> = DATED
            .iter()
            .filter(|(relative, day)| keep(relative, *day))
            .map(|(relative, _)| (*relative).to_owned())
            .collect();
        picked.sort();
        picked
    };

    let output = run_find(
        dir.path(),
        &[
            "--extension-group",
            "images",
            "--modified-from",
            "2026-01-14",
            "--modified-to",
            "2026-01-16",
        ],
    );
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected =
        pick(&|relative, day| is_image(relative) && ((2026, 1, 14)..=(2026, 1, 16)).contains(&day));
    assert_eq!(expected.len(), 2, "fixture sanity: {expected:?}");
    assert_eq!(rows_below(&stdout, dir.path()), expected, "{stdout}");
    let (query, _) = query_and_hits(&stdout);
    assert_eq!(query["extension_groups"], serde_json::json!(["images"]));
    let zone = query["modified"]["timezone"].as_str().expect("zone");
    assert!(
        !zone.is_empty() && zone != "local",
        "the local zone's id is recorded: {query}"
    );

    let output = run_find(
        dir.path(),
        &["--extension-group", "images", "--modified-older-than", "1y"],
    );
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = pick(&|relative, (year, _, _)| is_image(relative) && year < 2025);
    assert_eq!(rows_below(&stdout, dir.path()), expected, "{stdout}");

    let output = run_find(
        dir.path(),
        &[
            "--name",
            "photo*",
            "--name-mode",
            "wildcard",
            "--target",
            "files",
        ],
    );
    assert!(output.status.success(), "stderr:\n{}", stderr(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = pick(&|relative, _| {
        relative
            .rsplit('/')
            .next()
            .is_some_and(|name| name.to_lowercase().starts_with("photo"))
    });
    assert_eq!(rows_below(&stdout, dir.path()), expected, "{stdout}");
}
