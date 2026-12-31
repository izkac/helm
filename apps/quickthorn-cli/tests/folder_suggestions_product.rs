//! Fresh-process product loops: observe both durable bytes and core queries.
#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_core::suggestions::{
    SuggestionDay, SuggestionDocument, SuggestionPath, SystemUtcDaySource, UtcDaySource,
    CORRUPT_FILE_NAME, FILE_NAME,
};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

const TODAY: &str = "2026-11-04";
static SESSION: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    stores: tempfile::TempDir,
    // Real browsable folders must live outside platform temporary roots.
    folders: tempfile::TempDir,
}

fn canonical(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).unwrap())
        .unwrap()
        .display()
}

fn navigate(path: &Path) -> String {
    format!("navigate {}\n", json!(canonical(path)))
}

// Standalone mutation and settings commands load records using the system clock.
fn system_day() -> String {
    let day = SuggestionDay::from_utc_day(SystemUtcDaySource.utc_day()).unwrap();
    toml::value::Datetime::from(day).to_string()
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            stores: tempfile::tempdir().unwrap(),
            folders: tempfile::Builder::new()
                .prefix("quickthorn-suggestions-product-")
                .tempdir_in(env!("CARGO_MANIFEST_DIR"))
                .unwrap(),
        };
        for directory in ["home", "data", "local", "config"] {
            fs::create_dir(fixture.path(directory)).unwrap();
        }
        fixture.settings(true, false, false, &[]);
        fixture.drives(&[(fixture.folders.path(), "local", "fixed")]);
        fixture
    }

    fn path(&self, name: &str) -> PathBuf {
        self.stores.path().join(name)
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.folders.path().join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn settings(&self, enabled: bool, network: bool, removable: bool, exclusions: &[String]) {
        fs::write(self.path("settings.toml"), format!(
            "version = 1\n[navigation]\nrecord_recent_folders = true\nfolder_suggestions = {enabled}\nsuggest_network_folders = {network}\nsuggest_removable_folders = {removable}\nsuggestion_exclusions = {}\n",
            serde_json::to_string(exclusions).unwrap()
        )).unwrap();
    }

    fn drives(&self, roots: &[(&Path, &str, &str)]) {
        let rows: Vec<_> = roots.iter().map(|(root, kind, media)| json!({"root":root,"kind":kind,"media":media,"label":kind,"access":"reachable"})).collect();
        fs::write(self.path("drives.json"), serde_json::to_vec(&rows).unwrap()).unwrap();
    }

    fn binary(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .env_clear()
            .envs(
                ["SystemRoot", "TEMP", "TMP", "TMPDIR", "PATH"]
                    .into_iter()
                    .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
            )
            .env("HOME", self.path("home"))
            .env("USERPROFILE", self.path("home"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("LOCALAPPDATA", self.path("local"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env_remove("QUICKTHORN_SUGGESTIONS_TRACE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn workspace(&self, day: &str) -> Command {
        let mut command = self.binary();
        command
            .arg("workspace")
            .arg("--root")
            .arg(self.folders.path())
            .arg("--suggestions-store")
            .arg(self.path(FILE_NAME))
            .arg("--settings-store")
            .arg(self.path("settings.toml"))
            .arg("--hotlist-store")
            .arg(self.path("hotlist.toml"))
            .arg("--session-store")
            .arg(self.path(&format!(
                "session-{}.toml",
                SESSION.fetch_add(1, Ordering::Relaxed)
            )))
            .arg("--connections-store")
            .arg(self.path("connections.toml"))
            .arg("--saved-searches-store")
            .arg(self.path("searches.json"))
            .arg("--drives-fixture")
            .arg(self.path("drives.json"))
            .arg("--today")
            .arg(day)
            .arg("--no-auto-reconnect")
            .arg("--fake-credentials");
        command
    }

    fn browse(&self, day: &str, script: &str) -> Output {
        run(self.workspace(day), script)
    }

    fn list(&self, day: &str) -> Vec<Value> {
        let mut command = self.binary();
        command
            .args(["suggestions", "list", "--store"])
            .arg(self.path(FILE_NAME))
            .arg("--settings-store")
            .arg(self.path("settings.toml"))
            .arg("--today")
            .arg(day);
        json_lines(&run(command, ""))
    }

    fn mutate(&self, args: &[&str]) -> Output {
        let mut command = self.binary();
        command
            .arg("suggestions")
            .args(args)
            .arg("--store")
            .arg(self.path(FILE_NAME))
            .arg("--settings-store")
            .arg(self.path("settings.toml"));
        run(command, "")
    }

    fn set(&self, field: &str, value: &str) -> Output {
        let mut command = self.binary();
        command
            .arg("settings")
            .arg("--store")
            .arg(self.path("settings.toml"))
            .arg("--suggestions-store")
            .arg(self.path(FILE_NAME))
            .args(["set", field, value]);
        run(command, "")
    }

    fn document(&self) -> SuggestionDocument {
        toml::from_str(&fs::read_to_string(self.path(FILE_NAME)).unwrap()).unwrap()
    }

    fn disk_paths(&self) -> Vec<String> {
        self.document()
            .folder
            .iter()
            .map(|folder| {
                let SuggestionPath::Local { segments } = &folder.path;
                quickthorn_core::favorite_target_display(&quickthorn_api::FavoriteTarget::Local {
                    segments: segments.clone(),
                })
            })
            .collect()
    }

    fn assert_paths(&self, expected: &[&Path]) {
        self.assert_paths_on(TODAY, expected);
    }

    fn assert_paths_on(&self, day: &str, expected: &[&Path]) {
        let mut expected: Vec<_> = expected.iter().map(|path| canonical(path)).collect();
        expected.sort();
        let mut disk = self.disk_paths();
        disk.sort();
        assert_eq!(disk, expected, "physical store contents");
        let listed = self.list(day);
        let mut paths: Vec<_> = listed
            .iter()
            .filter_map(|record| record["path"].as_str().map(str::to_owned))
            .collect();
        paths.sort();
        assert_eq!(paths, expected, "fresh-process list");
        assert_eq!(status(&listed)["record_count"], expected.len());
    }
}

fn checked(output: Output) -> Output {
    assert!(
        output.status.success(),
        "status={} stderr={} stdout={}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    output
}

fn run(mut command: Command, script: &str) -> Output {
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    checked(child.wait_with_output().unwrap())
}

fn json_lines(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn observation(output: &Output) -> quickthorn_api::FolderSuggestionsWindow {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| {
            line.strip_prefix("folder-suggestions: ")
                .map(|json| serde_json::from_str(json).unwrap())
        })
        .expect("workspace observation")
}

fn status(records: &[Value]) -> &Value {
    let statuses: Vec<_> = records
        .iter()
        .filter(|record| record["type"] == "status")
        .collect();
    assert_eq!(statuses.len(), 1);
    statuses[0]
}

#[test]
fn visits_across_processes_and_days_rank_after_unchanged_favorites() {
    let fixture = Fixture::new();
    let a = fixture.folder("alpha");
    let b = fixture.folder("bravo");
    let first = fixture.folder("favorite-z");
    let second = fixture.folder("favorite-a");
    fixture.browse(
        TODAY,
        &format!(
            "{}exec hotlist.add\n{}exec hotlist.add\n",
            navigate(&first),
            navigate(&second)
        ),
    );
    let favorites = fs::read(fixture.path("hotlist.toml")).unwrap();
    // A, B, A, A, with a fresh process for the last visit.
    fixture.browse(
        TODAY,
        &format!("{}{}{}", navigate(&a), navigate(&b), navigate(&a)),
    );
    fixture.browse(TODAY, &navigate(&a));
    let records = fixture.list(TODAY);
    assert_eq!(records[0]["path"], canonical(&a));
    assert_eq!(records[0]["visits"], "3.00");
    let b_record = records
        .iter()
        .find(|record| record["path"] == canonical(&b))
        .unwrap();
    assert_eq!(b_record["visits"], "1.00");
    assert_eq!(records[0]["last_visit"], TODAY);
    let disk = fixture.document();
    assert_eq!(
        disk.folder
            .iter()
            .find(|folder| folder.visits == 3.0)
            .unwrap()
            .last_visit
            .day,
        4
    );

    let queried = fixture.browse(
        TODAY,
        "query folders\nquery folder-suggestions 0 200\nquit\n",
    );
    let page: quickthorn_api::FolderSearchWindow = String::from_utf8_lossy(&queried.stdout)
        .lines()
        .find_map(|line| {
            line.strip_prefix("folders: ")
                .map(|json| serde_json::from_str(json).unwrap())
        })
        .unwrap();
    assert_eq!(page.rows[0].path.as_str(), canonical(&first));
    assert_eq!(page.rows[1].path.as_str(), canonical(&second));
    assert_eq!(page.rows[2].path.as_str(), canonical(&a));
    assert!(page.rows[2].suggested);
    assert_eq!(fs::read(fixture.path("hotlist.toml")).unwrap(), favorites);
    assert_eq!(observation(&queried).records[0].display_path, canonical(&a));

    let later = "2026-11-11";
    let decayed = fixture.list(later);
    assert_eq!(decayed[0]["score"], "1.50");
    fixture.browse(later, &navigate(&a));
    let after = fixture.list(later);
    assert_eq!(after[0]["visits"], "2.50");
    assert_eq!(after[0]["last_visit"], later);
    assert!(fixture
        .document()
        .folder
        .iter()
        .any(|folder| folder.visits == 2.5 && folder.last_visit.day == 11));
}

#[test]
fn eligibility_uses_drive_media_temp_unknown_roots_and_patterns() {
    let fixture = Fixture::new();
    let local = fixture.folder("eligible");
    let network = fixture.folder("network");
    let removable = fixture.folder("removable");
    let unknown = fixture.folder("unknown-root");
    let unknown_media = fixture.folder("unknown-media");
    let private = fixture.folder("private/child");
    let pattern = canonical(private.parent().unwrap());
    let temp = tempfile::tempdir().unwrap();
    fixture.settings(true, false, false, &[pattern]);
    fixture.drives(&[
        (&local, "local", "fixed"),
        (&network, "network", "unknown"),
        (&removable, "local", "removable"),
        (&unknown_media, "local", "unknown"),
        (&private, "local", "fixed"),
        (temp.path(), "local", "fixed"),
    ]);
    let destinations: [&Path; 7] = [
        &local,
        &network,
        &removable,
        &unknown,
        &unknown_media,
        &private,
        temp.path(),
    ];
    let script: String = destinations.into_iter().map(navigate).collect();
    fixture.browse(TODAY, &script);
    fixture.assert_paths(&[&local, &unknown_media]);
    fixture.set("navigation.suggest_network_folders", "true");
    fixture.set("navigation.suggest_removable_folders", "true");
    fixture.browse(TODAY, &script);
    fixture.assert_paths(&[&local, &network, &removable, &unknown_media]);
}

#[test]
fn forget_never_suggest_and_clear_change_disk_and_fresh_queries() {
    let fixture = Fixture::new();
    let day = system_day();
    let a = fixture.folder("alpha");
    let b = fixture.folder("bravo");
    let child = fixture.folder("bravo/child");
    fixture.browse(&day, &format!("{}{}", navigate(&a), navigate(&b)));
    let epoch = fixture.document().epoch;
    fixture.mutate(&["forget", a.to_str().unwrap()]);
    fixture.assert_paths_on(&day, &[&b]);
    assert!(fixture.document().epoch > epoch);
    fixture.browse(&day, &navigate(&a));
    let row = fixture
        .list(&day)
        .into_iter()
        .find(|record| record["path"] == canonical(&a))
        .unwrap();
    assert_eq!(row["visits"], "1.00");
    fixture.mutate(&["forget", b.to_str().unwrap(), "--exclude"]);
    let settings = quickthorn_core::SettingsStore::at(fixture.path("settings.toml"))
        .load()
        .unwrap();
    assert!(settings
        .navigation
        .suggestion_exclusions
        .contains(&canonical(&b)));
    fixture.browse(&day, &format!("{}{}", navigate(&b), navigate(&child)));
    fixture.assert_paths_on(&day, &[&a]);
    let missing = json_lines(&fixture.mutate(&["forget", b.to_str().unwrap()]));
    assert_eq!(missing[0]["ForgetSuggestion"], "not_present");
    let epoch = fixture.document().epoch;
    let cleared = json_lines(&fixture.mutate(&["clear"]));
    assert_eq!(cleared[0]["ClearSuggestions"]["removed"], 1);
    fixture.assert_paths_on(&day, &[]);
    assert!(fixture.document().epoch > epoch);
    assert_eq!(status(&fixture.list(&day))["enabled"], true);
}

#[test]
fn settings_exclusions_purge_existing_records_without_a_workspace() {
    let fixture = Fixture::new();
    let day = system_day();
    let parent = fixture.folder("private");
    let child = fixture.folder("private/child");
    let keep = fixture.folder("keep");
    fixture.browse(
        &day,
        &format!(
            "{}{}{}",
            navigate(&parent),
            navigate(&child),
            navigate(&keep)
        ),
    );
    let epoch = fixture.document().epoch;
    let output = fixture.set(
        "navigation.suggestion_exclusions",
        &json!([canonical(&parent)]).to_string(),
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("completed"));
    fixture.assert_paths_on(&day, &[&keep]);
    assert!(fixture.document().epoch > epoch);
    fixture.browse(&day, &navigate(&child));
    fixture.assert_paths_on(&day, &[&keep]);
}

// Denying delete sharing on Windows permits loads but refuses atomic replacement.
// This reproduces a failed publish without blocking the writer's initial load.
#[cfg(windows)]
#[test]
fn fix_saved_exclusions_hide_and_retry_a_failed_standalone_purge() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = Fixture::new();
    let day = system_day();
    let excluded = fixture.folder("private");
    let child = fixture.folder("private/child");
    let keep = fixture.folder("keep");
    fixture.browse(
        &day,
        &format!(
            "{}{}{}",
            navigate(&excluded),
            navigate(&child),
            navigate(&keep)
        ),
    );
    let before = fs::read(fixture.path(FILE_NAME)).unwrap();
    let blocker = fs::OpenOptions::new()
        .read(true)
        .share_mode(1 | 2) // FILE_SHARE_READ | FILE_SHARE_WRITE; no DELETE.
        .open(fixture.path(FILE_NAME))
        .unwrap();
    let exclusions = json!([canonical(&excluded)]).to_string();
    let saved = fixture.set("navigation.suggestion_exclusions", &exclusions);
    assert!(String::from_utf8_lossy(&saved.stdout).contains("pending"));
    assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), before);
    let settings = quickthorn_core::SettingsStore::at(fixture.path("settings.toml"))
        .load()
        .unwrap();
    assert_eq!(
        settings.navigation.suggestion_exclusions,
        [canonical(&excluded)]
    );

    let listed = fixture.list(&day);
    let paths: Vec<_> = listed
        .iter()
        .filter_map(|row| row["path"].as_str())
        .collect();
    assert_eq!(
        paths,
        [canonical(&keep)],
        "fresh list hides saved exclusions"
    );
    assert_eq!(status(&listed)["record_count"], 1);
    assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), before);
    drop(blocker);

    // No second settings command: attach reconstructs the pending purge.
    let queried = fixture.browse(&day, "query folder-suggestions\nquit\n");
    let page = observation(&queried);
    assert_eq!(page.total, 1);
    assert_eq!(page.records[0].display_path, canonical(&keep));
    fixture.assert_paths_on(&day, &[&keep]);
}

fn hold_suggestions_lock(fixture: &Fixture) -> fs::File {
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(fixture.path(quickthorn_core::suggestions::LOCK_FILE_NAME))
        .unwrap();
    lock.try_lock().unwrap();
    lock
}

#[test]
fn fix_failed_store_attach_keeps_workspace_navigation_usable() {
    for busy in [true, false] {
        let fixture = Fixture::new();
        let learned = fixture.folder("learned");
        let destination = fixture.folder("destination");
        fixture.browse(TODAY, &navigate(&learned));
        let before = fs::read(fixture.path(FILE_NAME)).unwrap();
        let lock_path = fixture.path(quickthorn_core::suggestions::LOCK_FILE_NAME);
        let lock = if busy {
            Some(hold_suggestions_lock(&fixture))
        } else {
            fs::remove_file(&lock_path).unwrap();
            fs::create_dir(&lock_path).unwrap();
            None
        };
        let output = fixture.browse(
            TODAY,
            &format!(
                "{}query path left\nquery folder-suggestions\nquit\n",
                navigate(&destination)
            ),
        );
        assert!(String::from_utf8_lossy(&output.stdout)
            .contains(&format!("path: {}", canonical(&destination))));
        assert!(matches!(
            observation(&output).status,
            quickthorn_api::FolderSuggestionsStatus::NotAttached {}
        ));
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        assert!(
            diagnostic.contains(if busy {
                "SuggestionsLockBusy"
            } else {
                "SuggestionsIo"
            }),
            "{diagnostic}"
        );
        assert!(
            diagnostic.contains(&fixture.path(FILE_NAME).display().to_string()),
            "{diagnostic}"
        );
        assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), before);
        drop(lock);
        if !busy {
            fs::remove_dir(&lock_path).unwrap();
        }
        // An attach failure is inactive only for that process; next start retries.
        fixture.browse(TODAY, &navigate(&destination));
        fixture.assert_paths(&[&learned, &destination]);
    }
}

#[test]
fn fix_standalone_disable_reports_remaining_file_after_saving_off() {
    let fixture = Fixture::new();
    let learned = fixture.folder("learned");
    fixture.browse(TODAY, &navigate(&learned));
    let before = fs::read(fixture.path(FILE_NAME)).unwrap();
    let lock = hold_suggestions_lock(&fixture);
    let output = fixture.set("navigation.folder_suggestions", "false");
    let settings = quickthorn_core::SettingsStore::at(fixture.path("settings.toml"))
        .load()
        .unwrap();
    assert_eq!(settings.navigation.folder_suggestions, Some(false));
    assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), before);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("set: navigation.folder_suggestions=false"),
        "{stdout}"
    );
    let outcome: Value = stdout
        .lines()
        .find_map(|line| {
            line.strip_prefix("suggestions: ")
                .map(|text| serde_json::from_str(text).unwrap())
        })
        .expect("typed transition outcome");
    let disabled = &outcome["SuggestionSettingsUpdated"]["disabled"];
    assert_eq!(disabled["kind"], "remaining");
    assert!(disabled["paths"]
        .as_array()
        .unwrap()
        .contains(&json!(fixture.path(FILE_NAME).display().to_string())));
    drop(lock);
}

#[test]
fn disabling_either_setting_deletes_all_artifacts_and_reenable_is_empty() {
    for field in [
        "navigation.folder_suggestions",
        "navigation.record_recent_folders",
    ] {
        let fixture = Fixture::new();
        let a = fixture.folder("alpha");
        fixture.browse(TODAY, &navigate(&a));
        fixture.assert_paths(&[&a]);
        let backup = fixture.path(CORRUPT_FILE_NAME);
        let temp = fixture.path("folder-suggestions.toml.123-456.tmp");
        fs::write(&backup, "backup").unwrap();
        fs::write(&temp, "partial").unwrap();
        fixture.set(field, "false");
        for path in [fixture.path(FILE_NAME), backup, temp] {
            assert!(!path.exists(), "{}", path.display());
        }
        let listed = fixture.list(TODAY);
        assert_eq!(status(&listed)["enabled"], false);
        assert_eq!(status(&listed)["record_count"], 0);
        fixture.browse(TODAY, &navigate(&a));
        assert!(!fixture.path(FILE_NAME).exists());
        fixture.set(field, "true");
        assert_eq!(status(&fixture.list(TODAY))["record_count"], 0);
        fixture.browse(TODAY, &navigate(&a));
        fixture.assert_paths(&[&a]);
        assert_eq!(fixture.document().folder[0].visits, 1.0);
    }
}

#[test]
fn corrupt_newer_and_backup_failure_allow_browsing_and_preserve_evidence() {
    for mode in ["corrupt", "newer", "backup-failed"] {
        let fixture = Fixture::new();
        let a = fixture.folder("browsable");
        let bytes: &[u8] = if mode == "newer" {
            b"version = 2\nfuture = 'keep every byte'\n"
        } else {
            b"CORRUPT-MARKER { invalid toml"
        };
        fs::write(fixture.path(FILE_NAME), bytes).unwrap();
        if mode == "backup-failed" {
            fs::create_dir(fixture.path(CORRUPT_FILE_NAME)).unwrap();
        }
        let opened = fixture.browse(
            TODAY,
            &format!(
                "query folder-suggestions\n{}query path left\n",
                navigate(&a)
            ),
        );
        assert!(
            String::from_utf8_lossy(&opened.stdout).contains(&format!("path: {}", canonical(&a)))
        );
        let observed = observation(&opened);
        assert_eq!(observed.total, 0);
        match mode {
            "corrupt" => {
                assert!(matches!(
                    observed.status,
                    quickthorn_api::FolderSuggestionsStatus::RecoveredFromCorruption { .. }
                ));
                assert_eq!(fs::read(fixture.path(CORRUPT_FILE_NAME)).unwrap(), bytes);
                fixture.assert_paths(&[&a]);
            }
            "newer" => {
                assert!(matches!(
                    observed.status,
                    quickthorn_api::FolderSuggestionsStatus::InactiveNewerVersion {}
                ));
                assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), bytes);
                assert_eq!(
                    status(&fixture.list(TODAY))["status"]["kind"],
                    "inactive_newer_version"
                );
                fixture.settings(false, false, false, &[]);
                let disabled = fixture.list(TODAY);
                assert_eq!(
                    status(&disabled)["enabled"],
                    false,
                    "effective setting is distinct from a newer-store diagnostic"
                );
                assert_eq!(status(&disabled)["record_count"], 0);
                assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), bytes);
            }
            _ => {
                assert!(matches!(
                    observed.status,
                    quickthorn_api::FolderSuggestionsStatus::InactiveBackupFailed {}
                ));
                assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), bytes);
                assert!(fixture.path(CORRUPT_FILE_NAME).is_dir());
                assert_eq!(
                    status(&fixture.list(TODAY))["status"]["kind"],
                    "inactive_backup_failed"
                );
            }
        }
    }
}

struct Live {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Live {
    fn open(mut command: Command) -> Self {
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
        }
    }

    fn send(&mut self, script: &str) {
        self.input
            .as_mut()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }

    fn observe(&mut self) -> quickthorn_api::FolderSuggestionsWindow {
        self.send("query folder-suggestions\n");
        loop {
            let mut line = String::new();
            assert!(
                self.output.read_line(&mut line).unwrap() > 0,
                "workspace exited before query"
            );
            if let Some(json) = line.strip_prefix("folder-suggestions: ") {
                return serde_json::from_str(json).unwrap();
            }
        }
    }

    fn finish(mut self) {
        self.input.take(); // EOF flush, while keeping stdout drained.
        let mut rest = String::new();
        std::io::Read::read_to_string(&mut self.output, &mut rest).unwrap();
        checked(self.child.wait_with_output().unwrap());
    }
}

#[test]
fn concurrent_workspaces_clear_cannot_resurrect_pending_visits() {
    let fixture = Fixture::new();
    let a = fixture.folder("already-written");
    let b = fixture.folder("pending-in-other-process");
    fixture.browse(TODAY, &navigate(&a));
    let before = fixture.document();
    let mut first = Live::open(fixture.workspace(TODAY));
    let mut second = Live::open(fixture.workspace(TODAY));
    assert_eq!(first.observe().total, before.folder.len() as u64);
    second.send(&navigate(&b));
    // Folder search promotes completed visits, as in the frontend picker.
    // The observation itself only reads the published snapshot.
    second.send("query folders\n");
    // Seeing B is a handshake proving pending state exists before Clear.
    let pending = second.observe();
    assert!(pending
        .records
        .iter()
        .any(|row| row.display_path == canonical(&b)));
    assert_eq!(
        fixture.disk_paths(),
        vec![canonical(&a)],
        "B is still pending, not yet persisted"
    );
    first.send("exec folders.clear_suggestions {}\n");
    let cleared = first.observe();
    assert_eq!(cleared.total, 0);
    assert!(cleared.epoch > before.epoch);
    fixture.assert_paths(&[]);
    first.finish();
    second.finish();
    fixture.assert_paths(&[]);
    assert_eq!(fixture.document().epoch, cleared.epoch);
}

#[test]
fn default_store_and_environment_override_are_used_for_disable() {
    let fixture = Fixture::new();
    let a = fixture.folder("alpha");
    fixture.browse(TODAY, &navigate(&a));
    let learned = fs::read(fixture.path(FILE_NAME)).unwrap();
    let mut command = fixture.binary();
    command
        .env(
            "QUICKTHORN_FOLDER_SUGGESTIONS_FILE",
            fixture.path(FILE_NAME),
        )
        .arg("settings")
        .arg("--store")
        .arg(fixture.path("settings.toml"))
        .args(["set", "navigation.folder_suggestions", "false"]);
    run(command, "");
    assert!(!fixture.path(FILE_NAME).exists());
    assert_eq!(status(&fixture.list(TODAY))["enabled"], false);

    // Without either override, settings and suggestions share platform data_dir.
    #[cfg(windows)]
    let data = fixture.path("local").join("quickthorn");
    #[cfg(target_os = "linux")]
    let data = fixture.path("data").join("quickthorn");
    #[cfg(target_os = "macos")]
    let data = fixture
        .path("home")
        .join("Library/Application Support/quickthorn");
    fs::create_dir_all(&data).unwrap();
    fs::copy(fixture.path("settings.toml"), data.join("settings.toml")).unwrap();
    fs::write(data.join(FILE_NAME), "leftover learned bytes").unwrap();
    let mut command = fixture.binary();
    command.args(["settings", "set", "navigation.folder_suggestions", "true"]);
    run(command, "");
    fs::write(data.join(FILE_NAME), learned).unwrap();
    let mut command = fixture.binary();
    command.args(["settings", "set", "navigation.folder_suggestions", "false"]);
    run(command, "");
    assert!(!data.join(FILE_NAME).exists());
    let mut command = fixture.binary();
    command.args(["suggestions", "list"]);
    assert_eq!(status(&json_lines(&run(command, "")))["enabled"], false);
}

// Group-8 review round 2: an exclusion saved while another process holds the
// store lock must report a pending purge (not an error), and a later attach
// hides and removes the matching records without re-running settings.
#[test]
fn fix_standalone_exclusion_under_held_lock_reports_pending_purge() {
    let fixture = Fixture::new();
    let day = system_day();
    let private = fixture.folder("private");
    let keep = fixture.folder("keep");
    fixture.browse(&day, &format!("{}{}", navigate(&private), navigate(&keep)));
    fixture.assert_paths_on(&day, &[&private, &keep]);
    let before = fs::read(fixture.path(FILE_NAME)).unwrap();
    let lock = hold_suggestions_lock(&fixture);
    let exclusions = json!([canonical(&private)]).to_string();
    let output = fixture.set("navigation.suggestion_exclusions", &exclusions);
    assert!(
        output.status.success(),
        "a saved exclusion is not a failed command: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("set: navigation.suggestion_exclusions="),
        "{stdout}"
    );
    let outcome: Value = stdout
        .lines()
        .find_map(|line| {
            line.strip_prefix("suggestions: ")
                .map(|text| serde_json::from_str(text).unwrap())
        })
        .expect("typed transition outcome");
    assert_eq!(
        outcome["SuggestionSettingsUpdated"]["purge"], "pending",
        "{stdout}"
    );
    let settings = quickthorn_core::SettingsStore::at(fixture.path("settings.toml"))
        .load()
        .unwrap();
    assert!(settings
        .navigation
        .suggestion_exclusions
        .contains(&canonical(&private)));
    assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), before);
    drop(lock);
    fixture.browse(&day, &navigate(&keep));
    fixture.assert_paths_on(&day, &[&keep]);
}

#[cfg(windows)]
#[test]
fn never_suggest_cli_reports_pending_purge_and_saved_exclusion() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::new();
    let day = system_day();
    let private = fixture.folder("private");
    fixture.browse(&day, &navigate(&private));
    let before = fs::read(fixture.path(FILE_NAME)).unwrap();
    let blocker = fs::OpenOptions::new()
        .read(true)
        .share_mode(1 | 2)
        .open(fixture.path(FILE_NAME))
        .unwrap();
    let rows = json_lines(&fixture.mutate(&["forget", private.to_str().unwrap(), "--exclude"]));
    assert_eq!(
        rows[0]["ForgetSuggestion"],
        "forgotten_and_excluded_purge_pending"
    );
    assert_eq!(fs::read(fixture.path(FILE_NAME)).unwrap(), before);
    let settings = quickthorn_core::SettingsStore::at(fixture.path("settings.toml"))
        .load()
        .unwrap();
    assert!(settings
        .navigation
        .suggestion_exclusions
        .contains(&canonical(&private)));
    assert_eq!(status(&fixture.list(&day))["record_count"], 0);
    drop(blocker);
    fixture.browse(&day, "query folder-suggestions\nquit\n");
    fixture.assert_paths_on(&day, &[]);
}

#[test]
fn trace_appends_across_fresh_workspace_processes() {
    let fixture = Fixture::new();
    let first = fixture.folder("first");
    let second = fixture.folder("second");
    let trace = fixture.path("trace.jsonl");
    let mut command = fixture.workspace(TODAY);
    command.env("QUICKTHORN_SUGGESTIONS_TRACE", &trace);
    run(command, &navigate(&first));
    let first_bytes = fs::read(&trace).unwrap();
    let mut command = fixture.workspace(TODAY);
    command.env("QUICKTHORN_SUGGESTIONS_TRACE", &trace);
    run(command, &navigate(&second));
    let bytes = fs::read(&trace).unwrap();
    assert!(bytes.starts_with(&first_bytes));
    let rows: Vec<Value> = std::str::from_utf8(&bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["path"], canonical(&first));
    assert_eq!(rows[1]["path"], canonical(&second));
    assert_ne!(rows[0]["session"], rows[1]["session"]);
    let mut evaluator = fixture.binary();
    evaluator
        .args(["suggestions", "evaluate", "--trace"])
        .arg(&trace)
        .arg("--json");
    let output = run(evaluator, "");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["trace"]["status"], "insufficient");
}
