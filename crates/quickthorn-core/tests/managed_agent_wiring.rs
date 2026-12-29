#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
//! Automatic tool wiring (user environment, hooks, repair/remove) and inherited
//! session reuse, over file-backed stores in a temp folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use quickthorn_api::{
    ManagedConfigEdit, ManagedFolderCommand, ManagedSessionShell, ManagedWiringAction,
    ManagedWiringReport, ManagedWiringRequest, ManagedWiringState,
};
use quickthorn_core::managed::{ActionResult, ManagedStore, WiringStores, WIRING_STATE_FILE};
use quickthorn_platform::claude_hook::FileClaudeSettingsStore;
use quickthorn_platform::fresh_env::FileFreshEnvProbe;
use quickthorn_platform::shell_hook::{FixedShellDetector, RootedShellProfileStore, ShellHookKind};
use quickthorn_platform::user_env::{FileUserEnvStore, UserEnvKind, UserEnvStore, UserEnvValue};
use serde_json::json;

struct Fixture {
    _tmp: tempfile::TempDir,
    store: ManagedStore,
    cfg: PathBuf,
    unified: PathBuf,
    sandbox: PathBuf,
    cli: PathBuf,
    /// What the "current process" sees.
    current: Arc<Mutex<BTreeMap<String, String>>>,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("cfg");
        let unified = tmp.path().join("unified");
        let sandbox = tmp.path().join("sandbox");
        for dir in [&cfg, &unified, &sandbox] {
            fs::create_dir_all(dir).unwrap();
        }
        let cli = tmp.path().join("bin").join("quickthorn-cli.exe");
        fs::create_dir_all(cli.parent().unwrap()).unwrap();
        fs::write(&cli, b"").unwrap();
        let store = ManagedStore::at(&cfg);
        let edit: ManagedConfigEdit = serde_json::from_value(json!({
            "action": "add-location",
            "draft": {
                "id": "main",
                "mode": "allocate",
                "path": unified.display().to_string(),
                "kinds": ["all"],
                "autoConfigureTools": true
            }
        }))
        .unwrap();
        store.edit_config(edit, false).unwrap();
        Self {
            _tmp: tmp,
            store,
            cfg,
            unified,
            sandbox,
            cli,
            current: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn env_file(&self) -> PathBuf {
        self.sandbox.join("user-env.json")
    }

    fn claude_file(&self) -> PathBuf {
        self.sandbox
            .join("home")
            .join(".claude")
            .join("settings.json")
    }

    fn stores_with_cli(&self, cli: &Path) -> WiringStores {
        let current = Arc::clone(&self.current);
        WiringStores {
            user_env: Box::new(FileUserEnvStore::new(self.env_file())),
            profiles: Box::new(RootedShellProfileStore::new(self.sandbox.join("home"))),
            shells: Box::new(FixedShellDetector(vec![
                ShellHookKind::WindowsPowerShell,
                ShellHookKind::Bash,
            ])),
            claude: Box::new(FileClaudeSettingsStore::at(self.claude_file())),
            probe: Box::new(FileFreshEnvProbe::new(self.env_file())),
            cli: Some(cli.to_path_buf()),
            current_env: Box::new(move |name| current.lock().unwrap().get(name).cloned()),
        }
    }

    fn stores(&self) -> WiringStores {
        self.stores_with_cli(&self.cli)
    }

    fn run(&self, action: ManagedWiringAction, system_temp: Option<bool>) -> ManagedWiringReport {
        self.run_with(&self.stores(), action, system_temp, false, &[])
    }

    fn run_with(
        &self,
        stores: &WiringStores,
        action: ManagedWiringAction,
        system_temp: Option<bool>,
        dry_run: bool,
        only: &[&str],
    ) -> ManagedWiringReport {
        let request = ManagedWiringRequest {
            action,
            dry_run,
            system_temp,
            only: only.iter().map(|s| (*s).to_owned()).collect(),
        };
        self.store.wiring(&request, stores).unwrap()
    }

    fn user_env(&self) -> FileUserEnvStore {
        FileUserEnvStore::new(self.env_file())
    }

    /// Every file under the sandbox and the wiring record, with contents.
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else {
                    out.insert(path.clone(), fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.sandbox, &mut out);
        let record = self.cfg.join(WIRING_STATE_FILE);
        if record.exists() {
            out.insert(record.clone(), fs::read(record).unwrap());
        }
        out
    }
}

fn item<'a>(report: &'a ManagedWiringReport, id: &str) -> &'a quickthorn_api::ManagedWiringItem {
    report
        .items
        .iter()
        .find(|i| i.id == id)
        .unwrap_or_else(|| panic!("no item {id} in {:?}", report.items))
}

fn under(path: &str, root: &Path) -> bool {
    Path::new(path).starts_with(root)
        || Path::new(path).starts_with(fs::canonicalize(root).unwrap_or_default())
        || dunce_like(path).starts_with(&dunce_like(&root.display().to_string()))
}

fn dunce_like(path: &str) -> String {
    path.trim_start_matches(r"\\?\")
        .to_lowercase()
        .replace('\\', "/")
}

#[test]
fn status_reports_missing_and_writes_nothing() {
    let f = Fixture::new();
    let before = f.snapshot();
    let report = f.run(ManagedWiringAction::Status, None);
    assert_eq!(f.snapshot(), before, "status must not write");

    let env = item(&report, "user-env");
    assert_eq!(env.state, ManagedWiringState::Missing);
    let names: Vec<&str> = env.vars.iter().map(|v| v.name.as_str()).collect();
    for name in [
        "SCCACHE_DIR",
        "npm_config_cache",
        "PIP_CACHE_DIR",
        "UV_CACHE_DIR",
    ] {
        assert!(names.contains(&name), "{name} missing from {names:?}");
    }
    assert!(
        !names.contains(&"CARGO_TARGET_DIR"),
        "per-worktree value stays out"
    );
    for var in &env.vars {
        assert!(
            under(var.expected.as_deref().unwrap(), &f.unified),
            "{var:?}"
        );
        assert_eq!(var.persisted, None);
    }
    assert_eq!(item(&report, "system-temp").state, ManagedWiringState::Off);
    assert_eq!(
        item(&report, "shell-hook:powershell").state,
        ManagedWiringState::Missing
    );
    assert_eq!(
        item(&report, "shell-hook:bash").state,
        ManagedWiringState::Missing
    );
    assert!(
        report.items.iter().all(|i| i.id != "shell-hook:zsh"),
        "undetected, not installed"
    );
    assert_eq!(
        item(&report, "claude-hook").state,
        ManagedWiringState::Missing
    );
    assert_eq!(
        item(&report, "quickthorn-cli").state,
        ManagedWiringState::Ok
    );
}

#[test]
fn status_reports_unsupported_user_environment_with_the_shell_hook_fix() {
    let f = Fixture::new();
    let mut stores = f.stores();
    stores.user_env = Box::new(quickthorn_platform::user_env::UnsupportedUserEnvStore);
    let report = f.run_with(&stores, ManagedWiringAction::Repair, None, false, &[]);
    let env = item(&report, "user-env");
    assert_eq!(env.state, ManagedWiringState::Unsupported);
    assert!(env.fix.as_deref().unwrap().contains("shell hook"));
    // The hooks are still installed where the environment cannot be.
    assert_eq!(
        item(&report, "shell-hook:bash").state,
        ManagedWiringState::Ok
    );
}

#[test]
fn repair_wires_everything_and_a_second_repair_changes_nothing() {
    let f = Fixture::new();
    let report = f.run(ManagedWiringAction::Repair, None);
    for id in [
        "user-env",
        "shell-hook:powershell",
        "shell-hook:bash",
        "claude-hook",
        "folders",
    ] {
        let entry = item(&report, id);
        assert_eq!(entry.state, ManagedWiringState::Ok, "{entry:?}");
        assert!(entry.changed, "{id} should report a change");
    }
    let env = item(&report, "user-env");
    for var in &env.vars {
        assert_eq!(var.persisted, var.expected, "{var:?}");
        assert_eq!(var.fresh, var.expected, "fresh probe sees it: {var:?}");
    }
    assert!(
        report.restart_needed,
        "the current process has none of the values"
    );

    let after_first = f.snapshot();
    let second = f.run(ManagedWiringAction::Repair, None);
    assert!(
        second.items.iter().all(|i| !i.changed),
        "{:?}",
        second.items
    );
    assert_eq!(f.snapshot(), after_first, "second repair writes nothing");

    // A process that already sees the values needs no restart.
    {
        let mut current = f.current.lock().unwrap();
        for var in &item(&second, "user-env").vars {
            current.insert(var.name.clone(), var.expected.clone().unwrap());
        }
    }
    assert!(!f.run(ManagedWiringAction::Status, None).restart_needed);
}

#[test]
fn remove_restores_previous_values_and_leaves_user_edits() {
    let f = Fixture::new();
    let env = f.user_env();
    let previous = UserEnvValue {
        value: r"%USERPROFILE%\npm-cache".into(),
        kind: UserEnvKind::Expandable,
    };
    env.set("npm_config_cache", &previous).unwrap();
    let claude_before = json!({"theme": "dark", "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "other"}]}]}});
    fs::create_dir_all(f.claude_file().parent().unwrap()).unwrap();
    fs::write(f.claude_file(), serde_json::to_vec(&claude_before).unwrap()).unwrap();
    let ps_profile = f
        .sandbox
        .join("home/Documents/WindowsPowerShell/Microsoft.PowerShell_profile.ps1");
    fs::create_dir_all(ps_profile.parent().unwrap()).unwrap();
    fs::write(&ps_profile, b"Set-Alias ll ls\r\n").unwrap();

    f.run(ManagedWiringAction::Repair, None);
    assert_ne!(env.get("npm_config_cache").unwrap(), Some(previous.clone()));
    env.set("SCCACHE_DIR", &UserEnvValue::plain("D:/mine"))
        .unwrap();

    let report = f.run(ManagedWiringAction::Remove, None);
    assert_eq!(
        env.get("npm_config_cache").unwrap(),
        Some(previous),
        "restored with its kind"
    );
    assert_eq!(env.get("SCCACHE_DIR").unwrap().unwrap().value, "D:/mine");
    assert_eq!(
        env.get("PIP_CACHE_DIR").unwrap(),
        None,
        "unset before, unset after"
    );
    let entry = item(&report, "user-env");
    assert_eq!(entry.state, ManagedWiringState::Conflict);
    assert!(entry.detail.contains("SCCACHE_DIR"), "{}", entry.detail);

    let claude_after: serde_json::Value =
        serde_json::from_slice(&fs::read(f.claude_file()).unwrap()).unwrap();
    assert_eq!(claude_after, claude_before);
    assert_eq!(fs::read(&ps_profile).unwrap(), b"Set-Alias ll ls\r\n");
    assert!(
        !f.cfg.join(WIRING_STATE_FILE).exists(),
        "nothing left to record"
    );
}

/// One unreadable file must not stop the rest: the item reports it with a fix.
#[test]
fn repair_reports_a_broken_claude_settings_file_and_wires_the_rest() {
    let f = Fixture::new();
    fs::create_dir_all(f.claude_file().parent().unwrap()).unwrap();
    fs::write(f.claude_file(), b"{not json").unwrap();
    let report = f.run(ManagedWiringAction::Repair, None);
    let claude = item(&report, "claude-hook");
    assert_eq!(claude.state, ManagedWiringState::Conflict, "{claude:?}");
    assert!(claude.fix.is_some());
    assert_eq!(fs::read(f.claude_file()).unwrap(), b"{not json");
    assert_eq!(
        item(&report, "shell-hook:bash").state,
        ManagedWiringState::Ok
    );
    assert_eq!(item(&report, "user-env").state, ManagedWiringState::Ok);
}

/// A value the user had already set to exactly the managed folder is theirs:
/// remove keeps it.
#[test]
fn remove_keeps_a_value_the_user_had_set_identically() {
    let f = Fixture::new();
    let status = f.run(ManagedWiringAction::Status, None);
    let pip = item(&status, "user-env")
        .vars
        .iter()
        .find(|v| v.name == "PIP_CACHE_DIR")
        .and_then(|v| v.expected.clone())
        .unwrap();
    let env = f.user_env();
    env.set("PIP_CACHE_DIR", &UserEnvValue::plain(pip.clone()))
        .unwrap();
    f.run(ManagedWiringAction::Repair, None);
    f.run(ManagedWiringAction::Remove, None);
    assert_eq!(
        env.get("PIP_CACHE_DIR").unwrap(),
        Some(UserEnvValue::plain(pip))
    );
}

#[test]
fn repair_turns_system_temp_on_pinned_and_off_restoring_previous_values() {
    let f = Fixture::new();
    let env = f.user_env();
    env.set("TEMP", &UserEnvValue::plain("C:/old-temp"))
        .unwrap();

    let on = f.run(ManagedWiringAction::Repair, Some(true));
    assert!(on.system_temp);
    let temp = item(&on, "system-temp");
    assert_eq!(temp.state, ManagedWiringState::Ok, "{temp:?}");
    let path = env.get("TEMP").unwrap().unwrap().value;
    assert_eq!(env.get("TMP").unwrap().unwrap().value, path);
    assert!(Path::new(&path).ends_with("user-temp"));
    assert!(Path::new(&path).is_dir());
    // Review 02: a pinned lease from quickthorn-wiring, so cleanup never plans it.
    let lease: serde_json::Value =
        serde_json::from_slice(&fs::read(Path::new(&path).join(".quickthorn-lease.json")).unwrap())
            .unwrap();
    assert_eq!(lease["pin"], true, "{lease}");
    assert_eq!(lease["producer"], "quickthorn-wiring", "{lease}");
    let plan = f.store.plan(None, None).unwrap();
    for folder in plan
        .folders
        .iter()
        .filter(|p| dunce_like(&p.path).contains("user-temp"))
    {
        assert_eq!(
            folder.verdict,
            quickthorn_api::ManagedVerdict::Keep,
            "{folder:?}"
        );
    }
    // Repeating with the choice kept changes nothing.
    let again = f.run(ManagedWiringAction::Repair, None);
    assert!(!item(&again, "system-temp").changed);

    let off = f.run(ManagedWiringAction::Repair, Some(false));
    assert!(!off.system_temp);
    assert_eq!(env.get("TEMP").unwrap().unwrap().value, "C:/old-temp");
    assert_eq!(env.get("TMP").unwrap(), None);
    assert_eq!(item(&off, "system-temp").state, ManagedWiringState::Off);
    assert!(
        f.store.config().unwrap().documents.portable.pin.is_empty(),
        "nothing pinned in the configuration"
    );
}

/// The file store, except that telling running programs about a change fails.
struct NoBroadcast(FileUserEnvStore);

impl UserEnvStore for NoBroadcast {
    fn target(&self) -> Result<String, quickthorn_platform::user_env::UserEnvError> {
        self.0.target()
    }
    fn get(
        &self,
        name: &str,
    ) -> Result<Option<UserEnvValue>, quickthorn_platform::user_env::UserEnvError> {
        self.0.get(name)
    }
    fn set(
        &self,
        name: &str,
        value: &UserEnvValue,
    ) -> Result<(), quickthorn_platform::user_env::UserEnvError> {
        self.0.set(name, value)
    }
    fn delete(&self, name: &str) -> Result<(), quickthorn_platform::user_env::UserEnvError> {
        self.0.delete(name)
    }
    fn broadcast(&self) -> Result<(), quickthorn_platform::user_env::UserEnvError> {
        Err(quickthorn_platform::user_env::UserEnvError::Unsupported {
            reason: "no message window".into(),
        })
    }
}

/// Review 02 (minor): a failed change notice is reported, not dropped.
#[test]
fn repair_reports_a_failed_change_notice() {
    let f = Fixture::new();
    let mut stores = f.stores();
    stores.user_env = Box::new(NoBroadcast(f.user_env()));
    let report = f.run_with(&stores, ManagedWiringAction::Repair, None, false, &[]);
    let env = item(&report, "user-env");
    assert!(env.detail.contains("no message window"), "{env:?}");
    assert!(
        f.user_env().get("SCCACHE_DIR").unwrap().is_some(),
        "the values are still written"
    );
}

/// Review 02: a deleted user-temp folder is reported, and repair recreates it.
#[test]
fn status_reports_a_deleted_user_temp_folder_as_missing() {
    let f = Fixture::new();
    f.run(ManagedWiringAction::Repair, Some(true));
    let path = f.user_env().get("TEMP").unwrap().unwrap().value;
    fs::remove_dir_all(&path).unwrap();
    let status = f.run(ManagedWiringAction::Status, None);
    assert_eq!(
        item(&status, "system-temp").state,
        ManagedWiringState::Missing
    );
    let repaired = f.run(ManagedWiringAction::Repair, None);
    let temp = item(&repaired, "system-temp");
    assert_eq!(temp.state, ManagedWiringState::Ok);
    assert!(temp.changed);
    assert!(Path::new(&path).is_dir());
}

/// Review 02: a dry run shows each item's state before and the state it would have.
#[test]
fn remove_dry_run_reports_before_and_after_and_writes_nothing() {
    let f = Fixture::new();
    f.run(ManagedWiringAction::Repair, None);
    let before = f.snapshot();
    let dry = f.run_with(&f.stores(), ManagedWiringAction::Remove, None, true, &[]);
    assert_eq!(f.snapshot(), before, "dry run writes nothing");
    for id in ["user-env", "claude-hook", "shell-hook:bash"] {
        let entry = item(&dry, id);
        assert_eq!(entry.previous, Some(ManagedWiringState::Ok), "{entry:?}");
        assert_eq!(entry.state, ManagedWiringState::Off, "{entry:?}");
        assert!(entry.changed, "{entry:?}");
    }

    let dry = f.run_with(
        &f.stores(),
        ManagedWiringAction::Repair,
        Some(true),
        true,
        &[],
    );
    let temp = item(&dry, "system-temp");
    assert_eq!(temp.previous, Some(ManagedWiringState::Off), "{temp:?}");
    assert_eq!(temp.state, ManagedWiringState::Ok, "{temp:?}");

    let real = f.run(ManagedWiringAction::Remove, None);
    let env = item(&real, "user-env");
    assert_eq!(env.previous, Some(ManagedWiringState::Ok));
    assert_eq!(env.state, ManagedWiringState::Off);
}

/// Review 02: when the cache folders cannot be worked out, repair must not take
/// back the values Quickthorn wrote.
#[test]
fn repair_keeps_owned_values_when_the_cache_folders_cannot_be_worked_out() {
    let f = Fixture::new();
    f.run(ManagedWiringAction::Repair, None);
    let sccache = f.user_env().get("SCCACHE_DIR").unwrap().unwrap();
    let record = fs::read(f.cfg.join(WIRING_STATE_FILE)).unwrap();

    // The location stays selected but has no path on this machine (an unmounted
    // drive, say), so its folders cannot be worked out.
    let edit: ManagedConfigEdit =
        serde_json::from_value(json!({"action": "reset", "setting": "paths.main"})).unwrap();
    f.store.edit_config(edit, false).unwrap();

    let report = f.run(ManagedWiringAction::Repair, None);
    assert_eq!(f.user_env().get("SCCACHE_DIR").unwrap(), Some(sccache));
    assert_eq!(fs::read(f.cfg.join(WIRING_STATE_FILE)).unwrap(), record);
    let env = item(&report, "user-env");
    assert_eq!(env.state, ManagedWiringState::Stale, "{env:?}");
    assert!(!env.changed);
    assert!(env.fix.is_some());
}

#[test]
fn repair_after_disabling_a_profile_gives_its_value_back() {
    let f = Fixture::new();
    f.run(ManagedWiringAction::Repair, None);
    assert!(f.user_env().get("PIP_CACHE_DIR").unwrap().is_some());
    let edit: ManagedConfigEdit =
        serde_json::from_value(json!({"action": "set-profile", "id": "pip", "active": false}))
            .unwrap();
    f.store.edit_config(edit, false).unwrap();
    let report = f.run(ManagedWiringAction::Repair, None);
    assert_eq!(f.user_env().get("PIP_CACHE_DIR").unwrap(), None);
    assert!(item(&report, "user-env").changed);
    assert_eq!(item(&report, "user-env").state, ManagedWiringState::Ok);
}

#[test]
fn repair_fixes_hooks_left_stale_by_a_moved_cli() {
    let f = Fixture::new();
    f.run(ManagedWiringAction::Repair, None);
    let moved = f.sandbox.join("elsewhere").join("quickthorn-cli.exe");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::write(&moved, b"").unwrap();
    let stores = f.stores_with_cli(&moved);
    let status = f.run_with(&stores, ManagedWiringAction::Status, None, false, &[]);
    assert_eq!(
        item(&status, "shell-hook:bash").state,
        ManagedWiringState::Stale
    );
    assert_eq!(
        item(&status, "claude-hook").state,
        ManagedWiringState::Stale
    );
    let repaired = f.run_with(&stores, ManagedWiringAction::Repair, None, false, &[]);
    assert_eq!(
        item(&repaired, "shell-hook:bash").state,
        ManagedWiringState::Ok
    );
    assert_eq!(item(&repaired, "claude-hook").state, ManagedWiringState::Ok);
}

/// Real-machine acceptance (4.3): a PowerShell 7 profile kept an old hook after
/// PowerShell 7 was uninstalled; status said "stale, run repair" but repair
/// skipped undetected shells, so it never became ok.
#[test]
fn repair_updates_a_stale_hook_of_a_shell_no_longer_installed() {
    let f = Fixture::new();
    f.run(ManagedWiringAction::Repair, None);
    let moved = f.sandbox.join("elsewhere").join("quickthorn-cli.exe");
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::write(&moved, b"").unwrap();
    let mut stores = f.stores_with_cli(&moved);
    stores.shells = Box::new(FixedShellDetector(vec![ShellHookKind::WindowsPowerShell]));
    let status = f.run_with(&stores, ManagedWiringAction::Status, None, false, &[]);
    assert_eq!(
        item(&status, "shell-hook:bash").state,
        ManagedWiringState::Stale
    );
    let repaired = f.run_with(&stores, ManagedWiringAction::Repair, None, false, &[]);
    assert_eq!(
        item(&repaired, "shell-hook:bash").state,
        ManagedWiringState::Ok
    );
}

#[test]
fn repair_dry_run_and_only_limit_what_changes() {
    let f = Fixture::new();
    let before = f.snapshot();
    let dry = f.run_with(&f.stores(), ManagedWiringAction::Repair, None, true, &[]);
    assert_eq!(f.snapshot(), before, "dry run writes nothing");
    assert!(item(&dry, "user-env").changed && item(&dry, "claude-hook").changed);

    let only = f.run_with(
        &f.stores(),
        ManagedWiringAction::Repair,
        None,
        false,
        &["claude-hook"],
    );
    assert_eq!(item(&only, "claude-hook").state, ManagedWiringState::Ok);
    assert_eq!(item(&only, "user-env").state, ManagedWiringState::Missing);
    assert!(!f.env_file().exists(), "user environment untouched");

    let shells = f.run_with(
        &f.stores(),
        ManagedWiringAction::Repair,
        None,
        false,
        &["shell-hook"],
    );
    assert_eq!(
        item(&shells, "shell-hook:bash").state,
        ManagedWiringState::Ok
    );
    assert_eq!(
        item(&shells, "shell-hook:powershell").state,
        ManagedWiringState::Ok
    );
}

fn session(store: &ManagedStore, repo: &Path) -> (String, String) {
    let result = store
        .command(
            ManagedFolderCommand::Env {
                shell: ManagedSessionShell::Json,
                repo: Some(repo.display().to_string()),
                producer: Some("test".into()),
                pid: None,
            },
            false,
        )
        .unwrap();
    let ActionResult::Session { output, .. } = result else {
        panic!("expected a session");
    };
    (output.session, output.path)
}

fn session_folders(unified: &Path) -> usize {
    fs::read_dir(unified.join("tmp"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("-session-"))
        .count()
}

#[test]
fn inherited_open_session_is_reused_without_a_new_folder() {
    let f = Fixture::new();
    let repo = f.unified.parent().unwrap().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let (id, path) = session(&f.store, &repo);
    assert_eq!(session_folders(&f.unified), 1);

    let reused = f
        .store
        .reuse_session(
            ManagedSessionShell::Bash,
            Some(&repo.display().to_string()),
            &id,
            Path::new(&path),
        )
        .unwrap()
        .expect("open session is reused");
    let ActionResult::Session { output, script } = reused else {
        panic!("expected a session");
    };
    assert_eq!(output.session, id);
    assert_eq!(output.path, path);
    assert!(
        output.env.contains_key("CARGO_TARGET_DIR"),
        "re-expanded for the repo"
    );
    assert!(script.unwrap().contains("export QUICKTHORN_SESSION_ID="));
    assert_eq!(session_folders(&f.unified), 1, "no new folder");

    // Wrong id, or a folder outside the managed locations: start a new session.
    assert!(f
        .store
        .reuse_session(
            ManagedSessionShell::Json,
            None,
            "deadbeef",
            Path::new(&path)
        )
        .unwrap()
        .is_none());
    assert!(f
        .store
        .reuse_session(ManagedSessionShell::Json, None, &id, &repo)
        .unwrap()
        .is_none());

    // A closed session is not reused.
    f.store
        .command(
            ManagedFolderCommand::Close {
                session: id.clone(),
            },
            false,
        )
        .unwrap();
    assert!(f
        .store
        .reuse_session(ManagedSessionShell::Json, None, &id, Path::new(&path))
        .unwrap()
        .is_none());
}

/// Review 02 round 2: a dry run that turns system temp off predicts `off`, and
/// every item, folders and quickthorn-cli included, carries its state before.
#[test]
fn repair_dry_run_turning_system_temp_off_predicts_off() {
    let f = Fixture::new();
    f.run(ManagedWiringAction::Repair, Some(true));
    let before = f.snapshot();
    let dry = f.run_with(
        &f.stores(),
        ManagedWiringAction::Repair,
        Some(false),
        true,
        &[],
    );
    assert_eq!(f.snapshot(), before, "dry run writes nothing");
    let temp = item(&dry, "system-temp");
    assert_eq!(temp.previous, Some(ManagedWiringState::Ok), "{temp:?}");
    assert_eq!(temp.state, ManagedWiringState::Off, "{temp:?}");
    assert!(temp.changed);
    for id in ["folders", "quickthorn-cli"] {
        assert!(
            item(&dry, id).previous.is_some(),
            "{id}: {:?}",
            item(&dry, id)
        );
    }
}

/// Review 02 round 2: system temp can be turned off even when the cache folders
/// cannot be worked out; the cache values Quickthorn wrote stay as they are.
#[test]
fn repair_turns_system_temp_off_when_the_cache_folders_cannot_be_worked_out() {
    let f = Fixture::new();
    f.run(ManagedWiringAction::Repair, Some(true));
    let sccache = f.user_env().get("SCCACHE_DIR").unwrap().unwrap();
    assert!(f.user_env().get("TEMP").unwrap().is_some());
    let edit: ManagedConfigEdit =
        serde_json::from_value(json!({"action": "reset", "setting": "paths.main"})).unwrap();
    f.store.edit_config(edit, false).unwrap();

    let report = f.run(ManagedWiringAction::Repair, Some(false));
    assert_eq!(f.user_env().get("TEMP").unwrap(), None, "TEMP given back");
    assert_eq!(f.user_env().get("TMP").unwrap(), None, "TMP given back");
    assert_eq!(f.user_env().get("SCCACHE_DIR").unwrap(), Some(sccache));
    assert_eq!(item(&report, "system-temp").state, ManagedWiringState::Off);
    assert_eq!(item(&report, "user-env").state, ManagedWiringState::Stale);
    assert!(!report.system_temp);
}
