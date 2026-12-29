#![allow(clippy::panic, clippy::unwrap_used)]

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File, TryLockError};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const USER: &str = "quickthorn-svn-fixture";
const PAGE_SIZE: usize = 2;
const OPEN: &str = r#"{"OpenSvnChanges":{"pane":"left"}}"#;
const REFRESH: &str = r#""RefreshSvnChanges""#;
const CHECK: &str = r#""CheckSvnServer""#;
const MODIFIED: &str = "modified.txt";
const PROPERTY: &str = "property.txt";
const DELETED: &str = "deleted.txt";
const MISSING: &str = "missing.txt";
const LOCKED: &str = "locked.txt";
const OUTDATED: &str = "outdated.txt";
const REMOTE_LOCKED: &str = "remote-locked.txt";
const REMOTE_OWNER: &str = "quickthorn-svn-upstream";
const NEW_FILE: &str = "new file.txt";
const CONFLICT: &str = "nested/conflict.txt";
const EXTERNAL: &str = "vendor";
const EXTERNAL_FILE: &str = "external.txt";
const SWITCHED: &str = "switched";

fn run(command: &mut Command) -> Output {
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("could not run {command:?}: {error}"));
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn executable(name: &str) -> Option<PathBuf> {
    let filename = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(&filename))
        .find(|path| path.is_file());
    if found.is_none() {
        assert!(
            std::env::var_os("QUICKTHORN_REQUIRE_SVN_TESTS").as_deref()
                != Some(std::ffi::OsStr::new("1")),
            "{filename} must be installed and on PATH for the SVN test"
        );
        eprintln!("Skipping real SVN test: {filename} must be installed and on PATH");
    }
    found
}

fn file_url(path: &Path) -> String {
    let native = path.to_str().unwrap().replace('\\', "/");
    let mut url = String::from(if cfg!(windows) { "file:///" } else { "file://" });
    for byte in native.bytes() {
        if byte.is_ascii_alphanumeric() || b"/:-._~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            write!(url, "%{byte:02X}").unwrap();
        }
    }
    url
}

fn wait_until<T>(mut next: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = next() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "SVN did not reach the expected state"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Workspace {
    child: Child,
    input: ChildStdin,
    rows: Receiver<String>,
}

impl Workspace {
    fn start(root: &Path, stores: &Path, svn: Option<&Path>) -> Self {
        fs::create_dir_all(stores).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.args(["workspace", "--root"]).arg(root);
        for (flag, name) in [
            ("--session-store", "session.toml"),
            ("--settings-store", "settings.toml"),
            ("--connections-store", "connections.toml"),
            ("--hotlist-store", "hotlist.toml"),
            ("--suggestions-store", "suggestions.toml"),
            ("--saved-searches-store", "searches.json"),
        ] {
            command.arg(flag).arg(stores.join(name));
        }
        if let Some(real) = svn {
            let control = stores.parent().unwrap().join("svn-bin");
            command
                .env("PATH", &control)
                .env("QUICKTHORN_TEST_SVN_CONTROL", control)
                .env("QUICKTHORN_TEST_REAL_SVN", real);
        } else {
            command.env("PATH", "");
        }
        let mut child = command
            .args(["--no-auto-reconnect", "--fake-credentials"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, rows) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            input: child.stdin.take().unwrap(),
            child,
            rows,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.input, "{line}").unwrap();
        self.input.flush().unwrap();
    }

    fn query(&mut self, query: Value) -> Value {
        self.send(&format!("query-api {query}"));
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let line = self
                .rows
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            if let Some(result) = line.strip_prefix("result: ") {
                return serde_json::from_str(result).unwrap();
            }
        }
    }

    fn page(&mut self, offset: usize) -> Value {
        self.query(json!({"SvnChanges":{"offset":offset,"limit":PAGE_SIZE}}))["SvnChanges"].clone()
    }

    fn settled(&mut self, offset: usize) -> Value {
        wait_until(|| {
            let page = self.page(offset);
            (page != "Pending" && page["Ready"]["refreshing"] != true).then_some(page)
        })
    }

    fn finish(mut self) {
        self.send("quit");
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn launches(control: &Path) -> Vec<String> {
    match fs::read_to_string(control.join("launches")) {
        Ok(trace) => trace.lines().map(str::to_owned).collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("read SVN launches: {error}"),
    }
}

const PANE_SCAN: &str = "status --xml --ignore-externals --non-interactive --no-auth-cache";
const PANE_IMMEDIATES: &str =
    "status --xml --ignore-externals --no-ignore --depth immediates --non-interactive --no-auth-cache";
const PANE_INFO: &str = "info --xml --depth empty --non-interactive --no-auth-cache";

fn dialog_launches(control: &Path) -> Vec<String> {
    launches(control)
        .into_iter()
        .filter(|command| {
            command != PANE_SCAN && command != PANE_IMMEDIATES && command != PANE_INFO
        })
        .collect()
}

fn page_rows(workspace: &mut Workspace, first: &Value, total: usize) -> Vec<Value> {
    let mut rows = Vec::new();
    for offset in (0..=total).step_by(PAGE_SIZE) {
        let page = if offset == 0 {
            first.clone()
        } else {
            workspace.page(offset)["Ready"].clone()
        };
        assert_eq!(page["total"], total, "{page}");
        assert_eq!(page["generation"], first["generation"]);
        let batch = page["rows"].as_array().unwrap();
        assert_eq!(batch.len(), PAGE_SIZE.min(total - offset));
        rows.extend(batch.iter().cloned());
    }
    assert_eq!(rows.len(), total);
    rows
}

fn relative_path(row: &Value) -> &str {
    row["path"].as_str().unwrap()
}

fn disabled(workspace: &mut Workspace, jump: &Value) {
    for command in [OPEN, REFRESH, CHECK, &jump.to_string()] {
        workspace.send(&format!("command-refused {command}"));
    }
    assert_eq!(workspace.page(0), "Disabled");
}

#[test]
fn workspace_svn_changes_page_jump_server_check_and_toggle() {
    let Some(real_svn) = executable("svn") else {
        return;
    };
    let Some(svnadmin) = executable("svnadmin") else {
        return;
    };
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let control = root.join("svn-bin");
    fs::create_dir(&control).unwrap();
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    run(Command::new(rustc)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/svn_wrapper.rs"))
        .arg("-o")
        .arg(control.join(format!("svn{}", std::env::consts::EXE_SUFFIX))));
    let config = root.join("svn-config");
    let svn = |dir: &Path, args: &[&str]| {
        run(Command::new(&real_svn)
            .current_dir(dir)
            .args(args)
            .args(["--username", USER, "--non-interactive", "--no-auth-cache"])
            .arg("--config-dir")
            .arg(&config));
    };

    let repository = root.join("repo");
    run(Command::new(svnadmin).arg("create").arg(&repository));
    let repository_url = file_url(&repository);
    let trunk_url = format!("{repository_url}/trunk");
    let branch_url = format!("{repository_url}/branch");
    let seed = root.join("seed");
    for dir in ["trunk/nested", "trunk/jump", "trunk/switched", "library"] {
        fs::create_dir_all(seed.join(dir)).unwrap();
    }
    for path in [
        MODIFIED,
        PROPERTY,
        DELETED,
        MISSING,
        LOCKED,
        OUTDATED,
        REMOTE_LOCKED,
    ] {
        fs::write(seed.join("trunk").join(path), "base\n").unwrap();
    }
    fs::write(seed.join("library").join(EXTERNAL_FILE), "base\n").unwrap();
    svn(&seed, &["import", ".", &repository_url, "-m", "seed"]);
    svn(
        root,
        &[
            "copy",
            &format!("{trunk_url}/{SWITCHED}"),
            &branch_url,
            "-m",
            "branch",
        ],
    );
    let wc = root.join("wc");
    let nested = wc.join("nested");
    let destination = wc.join("jump");
    let unversioned = Path::new("jump").join(NEW_FILE);
    svn(root, &["checkout", &trunk_url, wc.to_str().unwrap()]);
    svn(&wc, &["propset", "svn:externals", "^/library vendor", "."]);
    svn(&wc, &["commit", "-m", "external definition"]);
    svn(&wc, &["update"]);
    svn(root, &["checkout", &trunk_url, "upstream"]);
    let upstream = root.join("upstream");
    fs::write(upstream.join(MODIFIED), "upstream edit\n").unwrap();
    fs::write(upstream.join(OUTDATED), "upstream-only edit\n").unwrap();
    fs::write(upstream.join(CONFLICT), "upstream addition\n").unwrap();
    svn(&upstream, &["add", CONFLICT]);
    svn(&upstream, &["commit", "-m", "upstream changes"]);
    run(Command::new(&real_svn)
        .current_dir(&upstream)
        .args([
            "lock",
            REMOTE_LOCKED,
            "-m",
            "upstream lock",
            "--username",
            REMOTE_OWNER,
            "--non-interactive",
            "--no-auth-cache",
        ])
        .arg("--config-dir")
        .arg(&config));

    fs::write(wc.join(CONFLICT), "local addition\n").unwrap();
    svn(&wc, &["add", CONFLICT]);
    svn(&wc, &["update", CONFLICT]);
    svn(&wc, &["switch", &branch_url, SWITCHED]);
    fs::write(wc.join(EXTERNAL).join(EXTERNAL_FILE), "external edit\n").unwrap();
    fs::write(wc.join(MODIFIED), "local edit\n").unwrap();
    svn(&wc, &["propset", "quickthorn:test", "changed", PROPERTY]);
    svn(&wc, &["delete", DELETED]);
    fs::remove_file(wc.join(MISSING)).unwrap();
    fs::write(wc.join(&unversioned), "new\n").unwrap();
    svn(&wc, &["lock", LOCKED, "-m", "fixture lock"]);
    let expected = [
        (PathBuf::from(MODIFIED), ("modified", "none")),
        (PathBuf::from(PROPERTY), ("normal", "modified")),
        (PathBuf::from(DELETED), ("deleted", "none")),
        (PathBuf::from(MISSING), ("missing", "none")),
        (PathBuf::from(LOCKED), ("normal", "none")),
        (unversioned.clone(), ("unversioned", "none")),
        (PathBuf::from(CONFLICT), ("replaced", "none")),
        (PathBuf::from(SWITCHED), ("normal", "none")),
        (PathBuf::from(EXTERNAL), ("external", "none")),
        (
            Path::new(EXTERNAL).join(EXTERNAL_FILE),
            ("modified", "none"),
        ),
    ]
    .into_iter()
    .collect::<BTreeMap<_, _>>();

    let mut workspace = Workspace::start(&nested, &root.join("stores"), Some(&real_svn));
    assert_eq!(
        workspace.query(json!("SvnSettings"))["SvnSettings"],
        json!({"installed":true,"enabled":false})
    );
    disabled(
        &mut workspace,
        &json!({"JumpSvnChange":{"generation":1,"index":0}}),
    );
    assert!(launches(&control).is_empty());
    workspace.send(r#"command {"SetSvnEnabled":{"enabled":true}}"#);
    workspace.send(&format!("command {OPEN}"));
    let first = workspace.settled(0)["Ready"].clone();
    assert_eq!(
        Path::new(first["working_copy_root"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        wc.canonicalize().unwrap()
    );
    assert_eq!(first["repository_url"], trunk_url);
    assert_eq!(first["partial"], false);
    assert_eq!(first["server_check"], "NotRun");
    let rows = page_rows(&mut workspace, &first, expected.len());
    let mut positions = BTreeMap::new();
    let mut actual = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        let path = PathBuf::from(relative_path(row));
        assert!(
            positions.insert(path.clone(), index).is_none(),
            "duplicate {row}"
        );
        actual.insert(
            path,
            (
                row["content"].as_str().unwrap(),
                row["properties"].as_str().unwrap(),
            ),
        );
        assert_eq!(row["server_lock_owner"], Value::Null);
        assert_eq!(row["out_of_date"], Value::Null);
    }
    assert_eq!(actual, expected);
    let row = |path: &str| &rows[positions[Path::new(path)]];
    assert_eq!(row(CONFLICT)["tree_conflicted"], true);
    assert_eq!(row(SWITCHED)["switched"], true);
    assert_eq!(row(EXTERNAL)["external"], true);
    let external_edit = &rows[positions[&Path::new(EXTERNAL).join(EXTERNAL_FILE)]];
    assert_eq!(
        Path::new(external_edit["external_root"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        wc.join(EXTERNAL).canonicalize().unwrap()
    );
    assert_eq!(row(LOCKED)["local_lock"], true);
    let open_launches = dialog_launches(&control);
    assert_eq!(
        open_launches,
        [
            "info --xml --non-interactive --no-auth-cache",
            "info --xml --non-interactive --no-auth-cache",
            "status --xml --non-interactive --no-auth-cache",
        ]
    );

    let jump = json!({"JumpSvnChange":{
        "generation":first["generation"],"index":positions[&unversioned]
    }});
    let before = workspace.query(json!("Workspace"));
    workspace.send(&format!("command {jump}"));
    let after = workspace.query(json!("Workspace"));
    assert_eq!(before["Workspace"]["right"], after["Workspace"]["right"]);
    assert_eq!(
        after["Workspace"]["left"]["tabs"][0]["path"],
        quickthorn_vfs::VPath::from_os_path(&destination.canonicalize().unwrap())
            .unwrap()
            .to_string()
    );
    let tab = &after["Workspace"]["left"]["active_tab"];
    let listing = workspace.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":10}}));
    let cursor = listing["Window"]["cursor_index"].as_u64().unwrap() as usize;
    assert_eq!(listing["Window"]["rows"][cursor]["name"], NEW_FILE);

    let marked = wait_until(|| {
        let window = workspace.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":10}}));
        (window["Window"]["svn"]["state"] == "current").then_some(window)
    });
    let wi = &marked["Window"];
    let index = wi["rows"]
        .as_array()
        .unwrap()
        .iter()
        .position(|row| row["name"] == NEW_FILE)
        .unwrap();
    assert_eq!(wi["svn"]["markers"][index]["change"]["content"], "?");
    assert_eq!(wi["svn"]["branch"], "trunk");
    assert!(wi["svn"]["revision"].as_u64().is_some_and(|rev| rev > 0));
    assert_eq!(wi["svn"]["repository_url"], format!("{trunk_url}/jump"));

    assert!(launches(&control)
        .iter()
        .any(|command| command == PANE_SCAN));
    assert!(launches(&control)
        .iter()
        .any(|command| command == PANE_IMMEDIATES));
    assert!(launches(&control)
        .iter()
        .any(|command| command == PANE_INFO));
    let hold = control.join("hold-status");
    let running_path = control.join("running-status");
    File::create(&running_path).unwrap();
    File::create(&hold).unwrap();
    workspace.send(&format!("command {REFRESH}"));
    wait_until(|| (dialog_launches(&control).len() > open_launches.len() + 1).then_some(()));
    let refreshing = workspace.page(0)["Ready"].clone();
    assert_eq!(refreshing["refreshing"], true);
    assert_eq!(refreshing["rows"], first["rows"]);
    for _ in 0..3 {
        workspace.send(&format!("command {REFRESH}"));
    }
    assert_eq!(workspace.page(0)["Ready"]["refreshing"], true);
    fs::write(wc.join(PROPERTY), "content edit after opening\n").unwrap();
    fs::remove_file(&hold).unwrap();
    let refreshed = workspace.settled(0)["Ready"].clone();
    assert_ne!(refreshed["generation"], first["generation"]);
    let mut refreshed_rows = rows.clone();
    refreshed_rows[positions[Path::new(PROPERTY)]]["content"] = json!("modified");
    assert_eq!(
        page_rows(&mut workspace, &refreshed, expected.len()),
        refreshed_rows
    );
    workspace.send(&format!("command-refused {jump}"));
    let offline_trace = dialog_launches(&control);
    let status = "status --xml --non-interactive --no-auth-cache";
    let info = "info --xml --non-interactive --no-auth-cache";
    assert_eq!(
        offline_trace[open_launches.len()..],
        [info, status, info, status]
    );

    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let started_at = now();
    workspace.send(&format!("command {CHECK}"));
    let checked = workspace.settled(0)["Ready"].clone();
    let checked_at = checked["server_check"]["Done"]["checked_at"]
        .as_u64()
        .unwrap();
    assert!((started_at..=now()).contains(&checked_at));
    let server_only = [
        (OUTDATED, true, Value::Null),
        (REMOTE_LOCKED, false, json!(REMOTE_OWNER)),
    ];
    let server_rows = page_rows(&mut workspace, &checked, expected.len() + server_only.len());
    assert_ne!(checked["generation"], refreshed["generation"]);
    let checked_row = |path| {
        server_rows
            .iter()
            .find(|row| relative_path(row) == path)
            .unwrap()
    };
    for (path, out_of_date, owner) in server_only {
        assert!(!expected.contains_key(Path::new(path)));
        assert_eq!(fs::read_to_string(wc.join(path)).unwrap(), "base\n");
        let row = checked_row(path);
        assert_eq!(row["content"], "normal");
        assert_eq!(row["properties"], "none");
        assert_eq!(row["out_of_date"], out_of_date);
        assert_eq!(row["server_lock_owner"], owner);
        assert_eq!(row["can_jump"], true);
    }
    assert_eq!(checked_row(LOCKED)["server_lock_owner"], USER);
    assert_eq!(checked_row(MODIFIED)["out_of_date"], true);
    let checked_trace = dialog_launches(&control);
    assert_eq!(
        checked_trace[offline_trace.len()..],
        ["status --xml -u --non-interactive --no-auth-cache"]
    );

    File::create(&hold).unwrap();
    workspace.send(&format!("command {REFRESH}"));
    wait_until(|| (dialog_launches(&control).len() > checked_trace.len() + 1).then_some(()));
    let running = File::open(running_path).unwrap();
    assert!(matches!(running.try_lock(), Err(TryLockError::WouldBlock)));
    let before_disable = launches(&control);
    assert_eq!(
        dialog_launches(&control)[checked_trace.len()..],
        [info, status]
    );
    workspace.send(r#"command {"SetSvnEnabled":{"enabled":false}}"#);
    disabled(&mut workspace, &jump);
    wait_until(|| match running.try_lock() {
        Ok(()) => Some(()),
        Err(TryLockError::WouldBlock) => None,
        Err(error) => panic!("could not observe SVN process exit: {error}"),
    });
    assert_eq!(launches(&control).len(), before_disable.len());
    fs::remove_file(&hold).unwrap();
    workspace.send(r#"command {"SetSvnEnabled":{"enabled":true}}"#);
    assert_eq!(workspace.page(0), "Closed");
    workspace.finish();

    let missing_stores = root.join("missing-svn");
    fs::create_dir(&missing_stores).unwrap();
    let settings = missing_stores.join("settings.toml");
    fs::copy(root.join("stores/settings.toml"), &settings).unwrap();
    let mut unavailable = Workspace::start(&nested, &missing_stores, None);
    assert_eq!(
        unavailable.query(json!("SvnSettings"))["SvnSettings"],
        json!({"installed":false,"enabled":true})
    );
    unavailable.send(&format!("command {OPEN}"));
    let absent = unavailable.settled(0);
    assert!(absent["Unavailable"]
        .as_str()
        .unwrap()
        .contains("command line client tools"));
    let session = unavailable.query(json!("Workspace"));
    let tab = &session["Workspace"]["left"]["active_tab"];
    let listing = unavailable.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":10}}));
    let conflict_file = Path::new(CONFLICT).file_name().unwrap().to_str().unwrap();
    assert!(listing["Window"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["name"] == conflict_file));
    unavailable.finish();

    for path in [DELETED, MISSING, SWITCHED, EXTERNAL] {
        assert_eq!(row(path)["can_jump"], false, "{path} is not a file on disk");
    }
}
