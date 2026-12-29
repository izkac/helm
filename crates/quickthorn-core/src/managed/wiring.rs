//! Automatic tool wiring: the persistent user environment (stable cache
//! variables, optional system-wide temp), shell-profile hooks and the Claude
//! Code session hook — with status, repair and exact removal.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use quickthorn_api::{
    ManagedWiringAction, ManagedWiringItem, ManagedWiringReport, ManagedWiringRequest,
    ManagedWiringState, ManagedWiringVar,
};
use quickthorn_platform::claude_hook::{self, ClaudeHookState, ClaudeSettingsStore};
use quickthorn_platform::fresh_env::FreshEnvProbe;
use quickthorn_platform::shell_hook::{
    has_block, install_block, remove_block, render_block_with_cli, ShellDetector, ShellHookKind,
    ShellProfileStore,
};
use quickthorn_platform::user_env::{UserEnvStore, UserEnvValue};
use serde::{Deserialize, Serialize};

use super::actions::{ensure_bucket_dir, new_lease_file};
use super::config::{invalid, Config, PORTABLE};
use super::lease::{self, Lease};
use super::profiles;
use super::{now, ManagedError, ManagedStore};

/// Machine-local record of what Quickthorn wrote, beside `managed.local.toml`.
pub const STATE_FILE: &str = "wiring.local.json";
const USER_TEMP: &str = "user-temp";
const ALL_SHELLS: [ShellHookKind; 5] = [
    ShellHookKind::WindowsPowerShell,
    ShellHookKind::Pwsh,
    ShellHookKind::Bash,
    ShellHookKind::Zsh,
    ShellHookKind::Fish,
];

/// Looks up a variable in the environment of the process producing the report.
pub type CurrentEnv = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Every outside system wiring reads or writes, injectable for tests.
pub struct WiringStores {
    pub user_env: Box<dyn UserEnvStore>,
    pub profiles: Box<dyn ShellProfileStore>,
    pub shells: Box<dyn ShellDetector>,
    pub claude: Box<dyn ClaudeSettingsStore>,
    pub probe: Box<dyn FreshEnvProbe>,
    /// `quickthorn-cli` for hooks to call by absolute path.
    pub cli: Option<PathBuf>,
    /// The environment of the process producing the report.
    pub current_env: CurrentEnv,
}

/// Environment variable that routes every store to files under a folder.
pub const SANDBOX_ENV: &str = "QUICKTHORN_WIRING_SANDBOX";

impl WiringStores {
    /// Real stores, or the sandbox when `QUICKTHORN_WIRING_SANDBOX` is set.
    pub fn from_env() -> Self {
        match std::env::var_os(SANDBOX_ENV).filter(|v| !v.is_empty()) {
            Some(root) => Self::sandbox(Path::new(&root)),
            None => Self::os(),
        }
    }

    pub fn os() -> Self {
        Self {
            user_env: quickthorn_platform::user_env::os_user_env_store(),
            profiles: Box::new(quickthorn_platform::shell_hook::OsShellProfileStore::new()),
            shells: Box::new(quickthorn_platform::shell_hook::OsShellDetector),
            claude: Box::new(quickthorn_platform::claude_hook::FileClaudeSettingsStore::user()),
            probe: Box::new(quickthorn_platform::fresh_env::OsFreshEnvProbe),
            cli: quickthorn_platform::scheduler::resolve_cli_executable().ok(),
            current_env: Box::new(|name| std::env::var(name).ok()),
        }
    }

    /// Files under `root`: `user-env.json`, `home/...` profiles and Claude settings.
    pub fn sandbox(root: &Path) -> Self {
        let env_file = root.join("user-env.json");
        let home = root.join("home");
        let mut shells = vec![ShellHookKind::Pwsh, ShellHookKind::Bash];
        if cfg!(windows) {
            shells.insert(0, ShellHookKind::WindowsPowerShell);
        }
        Self {
            user_env: Box::new(quickthorn_platform::user_env::FileUserEnvStore::new(
                &env_file,
            )),
            profiles: Box::new(
                quickthorn_platform::shell_hook::RootedShellProfileStore::new(&home),
            ),
            shells: Box::new(quickthorn_platform::shell_hook::FixedShellDetector(shells)),
            claude: Box::new(
                quickthorn_platform::claude_hook::FileClaudeSettingsStore::at(
                    home.join(".claude").join("settings.json"),
                ),
            ),
            probe: Box::new(quickthorn_platform::fresh_env::FileFreshEnvProbe::new(
                &env_file,
            )),
            cli: quickthorn_platform::scheduler::resolve_cli_executable().ok(),
            current_env: Box::new(|name| std::env::var(name).ok()),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct OwnedVar {
    /// The value Quickthorn wrote.
    pub(super) written: String,
    /// The value before Quickthorn's first write; `None` = the name was unset.
    pub(super) previous: Option<UserEnvValue>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WiringState {
    #[serde(default)]
    system_temp: bool,
    #[serde(default)]
    pub(super) user_env: BTreeMap<String, OwnedVar>,
}

impl WiringState {
    fn load(dir: &Path) -> Result<Self, ManagedError> {
        let path = dir.join(STATE_FILE);
        match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| {
                invalid(
                    &path,
                    "wiring",
                    format!("the wiring record is unreadable: {e}"),
                    "delete the file and run quickthorn-cli managed wiring repair",
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ManagedError::io(&path, "read wiring record", e)),
        }
    }

    fn save(&self, dir: &Path) -> Result<(), ManagedError> {
        let path = dir.join(STATE_FILE);
        if *self == Self::default() {
            return match fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    Err(ManagedError::io(&path, "remove wiring record", e))
                }
                _ => Ok(()),
            };
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| {
            invalid(
                &path,
                "wiring",
                e.to_string(),
                "report this as a Quickthorn bug",
            )
        })?;
        fs::create_dir_all(dir).map_err(|e| ManagedError::io(dir, "create config folder", e))?;
        let temp = path.with_extension("json.tmp");
        fs::write(&temp, bytes)
            .and_then(|()| fs::rename(&temp, &path))
            .map_err(|e| ManagedError::io(&path, "write wiring record", e))
    }
}

fn shell_id(kind: ShellHookKind) -> &'static str {
    match kind {
        ShellHookKind::WindowsPowerShell => "powershell",
        ShellHookKind::Pwsh => "pwsh",
        ShellHookKind::Bash => "bash",
        ShellHookKind::Zsh => "zsh",
        ShellHookKind::Fish => "fish",
    }
}

fn shell_label(kind: ShellHookKind) -> &'static str {
    match kind {
        ShellHookKind::WindowsPowerShell => "Windows PowerShell hook",
        ShellHookKind::Pwsh => "PowerShell 7 hook",
        ShellHookKind::Bash => "Bash hook",
        ShellHookKind::Zsh => "Zsh hook",
        ShellHookKind::Fish => "Fish hook",
    }
}

fn selected(only: &[String], id: &str) -> bool {
    only.is_empty()
        || only.iter().any(|entry| {
            entry == id
                || id
                    .strip_prefix(entry.as_str())
                    .is_some_and(|rest| rest.starts_with(':'))
        })
}

fn same_value(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            if cfg!(windows) {
                a.eq_ignore_ascii_case(b)
            } else {
                a == b
            }
        }
        (None, None) => true,
        _ => false,
    }
}

fn item(
    id: &str,
    label: &str,
    state: ManagedWiringState,
    detail: impl Into<String>,
) -> ManagedWiringItem {
    ManagedWiringItem {
        id: id.into(),
        label: label.into(),
        state,
        previous: None,
        target: None,
        detail: detail.into(),
        fix: None,
        changed: false,
        vars: Vec::new(),
    }
}

/// What the configuration asks for.
#[derive(Clone, Default)]
struct Desired {
    /// Stable variables (and TEMP/TMP when system temp is on).
    vars: BTreeMap<String, String>,
    /// Why the user environment has nothing to write, when that is the case.
    vars_reason: Option<String>,
    /// Why the cache values could not be worked out. Repair then leaves the
    /// values Quickthorn wrote as they are instead of taking them back.
    vars_error: Option<String>,
    /// Why the system-wide temp folder could not be worked out (only when it
    /// is wanted on); repair then leaves TEMP and TMP as they are.
    temp_error: Option<String>,
    user_temp: Option<PathBuf>,
    folders: Vec<PathBuf>,
}

fn session_folder(
    config: &Config,
    file: &Path,
    setting: &str,
    id: Option<&str>,
    bucket: &str,
) -> Option<PathBuf> {
    profiles::session_root_config(config, file, setting, id)
        .ok()
        .and_then(|root| root.allocation_dir(bucket))
}

fn desired(config: &Config, file: &Path, system_temp: bool) -> Desired {
    let (mut vars, vars_reason, vars_error) = match profiles::stable_env(config, file) {
        Ok(vars) if vars.is_empty() => (
            vars,
            Some("no enabled tool profile has a fixed cache folder".to_owned()),
            None,
        ),
        Ok(vars) => (vars, None, None),
        Err(error) => (BTreeMap::new(), None, Some(error.to_string())),
    };
    let tmp = session_folder(
        config,
        file,
        "sessions.root",
        config.sessions.root.as_deref(),
        "tmp",
    );
    let user_temp = system_temp
        .then(|| tmp.as_ref().map(|t| t.join(USER_TEMP)))
        .flatten();
    let mut temp_error = None;
    match user_temp.as_ref().and_then(|p| p.to_str()) {
        Some(path) => {
            vars.insert("TEMP".into(), path.into());
            vars.insert("TMP".into(), path.into());
        }
        None if system_temp => {
            temp_error = Some("the managed temp folder has no path on this machine".to_owned());
        }
        None => {}
    }
    let folders = [
        tmp,
        session_folder(
            config,
            file,
            "sessions.caches",
            config.sessions.caches.as_deref(),
            "cache",
        ),
        session_folder(
            config,
            file,
            "sessions.scratch",
            config.sessions.scratch.as_deref(),
            "scratch",
        ),
    ]
    .into_iter()
    .flatten()
    .fold(Vec::new(), |mut list, path| {
        if !list.contains(&path) {
            list.push(path);
        }
        list
    });
    Desired {
        vars,
        vars_reason,
        vars_error,
        temp_error,
        user_temp,
        folders,
    }
}

/// What one wiring request does.
struct Mode<'a> {
    /// Repair or remove (not status).
    apply: bool,
    /// Apply for real (not a dry run).
    write: bool,
    remove_all: bool,
    only: &'a [String],
}

impl Mode<'_> {
    fn applies_to(&self, id: &str) -> bool {
        self.apply && selected(self.only, id)
    }
}

/// What syncing the user environment did, per item id.
#[derive(Default)]
struct EnvOutcome {
    changed: BTreeMap<String, bool>,
    conflicts: BTreeMap<String, Vec<String>>,
    /// Set when the system-temp choice was applied: whether it was on before.
    temp_was_on: Option<bool>,
    /// Why running programs could not be told about the change.
    broadcast_error: Option<String>,
}

/// A variable newly started programs get, but this process does not have yet.
fn needs_restart(var: &ManagedWiringVar) -> bool {
    var.expected.is_some()
        && same_value(var.persisted.as_deref(), var.expected.as_deref())
        && !same_value(var.current.as_deref(), var.expected.as_deref())
}

impl ManagedStore {
    /// Check, repair or remove the automatic tool wiring.
    pub fn wiring(
        &self,
        request: &ManagedWiringRequest,
        stores: &WiringStores,
    ) -> Result<ManagedWiringReport, ManagedError> {
        // Read the configuration before taking the writer lock: reading takes a
        // shared lock on the same file and would wait for us forever.
        let config = self.config()?.effective;
        let file = self.dir.join(PORTABLE);
        let mode = Mode {
            apply: request.action != ManagedWiringAction::Status,
            write: request.action != ManagedWiringAction::Status && !request.dry_run,
            remove_all: request.action == ManagedWiringAction::Remove,
            only: &request.only,
        };
        let guard = mode.write.then(|| self.lock_writer()).transpose()?;
        let mut state = WiringState::load(&self.dir)?;
        let system_temp = match request.action {
            ManagedWiringAction::Repair => request.system_temp.unwrap_or(state.system_temp),
            ManagedWiringAction::Remove => false,
            ManagedWiringAction::Status => state.system_temp,
        };
        let now_want = desired(&config, &file, state.system_temp);
        let status = Mode {
            apply: false,
            write: false,
            remove_all: false,
            only: &[],
        };
        let before = if mode.apply {
            let mut items = vec![
                cli_item(stores),
                user_env_item(stores, &state, &now_want, false),
                user_env_item(stores, &state, &now_want, true),
            ];
            items.extend(hook_items(stores, &status));
            items.push(folders_entry(&now_want.folders, &file, &status)?);
            items
        } else {
            Vec::new()
        };
        let want = if mode.remove_all {
            Desired::default()
        } else if system_temp == state.system_temp {
            now_want.clone()
        } else {
            desired(&config, &file, system_temp)
        };
        let outcome = sync_environment(stores, &mut state, &want, &mode, system_temp)?;
        if let Some(was_on) = outcome.temp_was_on {
            sync_user_temp(&config, &file, want.user_temp.as_deref(), was_on)?;
        }
        if mode.write {
            state.save(&self.dir)?;
        }
        drop(guard);

        // A dry run changed nothing: show the values as they are, then predict.
        let shown = if mode.remove_all && !mode.write {
            &now_want
        } else {
            &want
        };
        let mut items = vec![
            cli_item(stores),
            user_env_item(stores, &state, shown, false),
            user_env_item(stores, &state, shown, true),
        ];
        items.extend(hook_items(stores, &mode));
        items.push(folders_entry(&want.folders, &file, &mode)?);
        mark_outcome(&mut items, &outcome);
        for entry in &mut items {
            entry.previous = before.iter().find(|b| b.id == entry.id).map(|b| b.state);
            if request.dry_run && entry.changed {
                // Turning system temp off gives TEMP and TMP back: that is `off`.
                let off = mode.remove_all || (entry.id == "system-temp" && !system_temp);
                predict(entry, off);
            }
        }
        let probe = probe_fresh(stores, &mut items, request.dry_run);
        let restart_needed = items.iter().flat_map(|i| &i.vars).any(needs_restart);
        for entry in &mut items {
            if entry.vars.iter().any(needs_restart) {
                entry.detail.push_str(
                    " Programs started before this change (for example T3 Code or your terminal) still use the old values until you restart them.",
                );
            }
        }

        Ok(ManagedWiringReport {
            action: request.action,
            dry_run: request.dry_run,
            items,
            system_temp: if mode.write {
                state.system_temp
            } else {
                system_temp
            },
            cli_path: stores.cli.as_ref().map(|p| p.display().to_string()),
            probe,
            restart_needed,
        })
    }
}

fn user_env_item(
    stores: &WiringStores,
    state: &WiringState,
    want: &Desired,
    temp: bool,
) -> ManagedWiringItem {
    let (id, label) = if temp {
        ("system-temp", "System-wide temp folder")
    } else {
        ("user-env", "Tool cache folders for all programs")
    };
    let target = match stores.user_env.target() {
        Ok(target) => target,
        Err(error) => {
            let mut entry = item(
                id,
                label,
                ManagedWiringState::Unsupported,
                error.to_string(),
            );
            entry.fix = Some("install the shell hook for your terminals instead".into());
            return entry;
        }
    };
    let mut names: Vec<&String> = want
        .vars
        .keys()
        .chain(state.user_env.keys())
        .filter(|name| is_temp(name) == temp)
        .collect();
    names.sort();
    names.dedup();
    let mut vars = Vec::new();
    let mut first_error = None;
    for name in names {
        let persisted = match stores.user_env.get(name) {
            Ok(value) => value.map(|v| v.value),
            Err(error) => {
                first_error.get_or_insert(error.to_string());
                None
            }
        };
        vars.push(ManagedWiringVar {
            name: name.clone(),
            expected: want.vars.get(name).cloned(),
            persisted,
            current: (stores.current_env)(name),
            fresh: None,
        });
    }
    let user_temp_gone =
        temp && state.system_temp && want.user_temp.as_ref().is_some_and(|p| !p.is_dir());
    let mut entry = if let Some(error) = first_error {
        item(id, label, ManagedWiringState::Stale, error)
    } else if let Some(error) = if temp {
        want.temp_error.as_ref()
    } else {
        want.vars_error.as_ref()
    } {
        let mut entry = item(
                id,
                label,
                ManagedWiringState::Stale,
                format!("The folders cannot be worked out ({error}), so the values Quickthorn wrote are left as they are."),
            );
        entry.fix =
            Some("check that the location has a path on this machine, then run repair".into());
        entry
    } else if user_temp_gone {
        item(
            id,
            label,
            ManagedWiringState::Missing,
            "TEMP and TMP point to the managed temp folder, but the folder is gone.",
        )
    } else if temp && !state.system_temp && vars.iter().all(|v| v.expected.is_none()) {
        if vars.is_empty() {
            item(
                id,
                label,
                ManagedWiringState::Off,
                "Off. Programs keep their usual temp folder.",
            )
        } else {
            item(
                id,
                label,
                ManagedWiringState::Stale,
                "Off, but TEMP/TMP still point to the managed folder.",
            )
        }
    } else if vars.is_empty() {
        let reason = want
            .vars_reason
            .clone()
            .unwrap_or_else(|| "nothing to write".into());
        item(
            id,
            label,
            ManagedWiringState::Off,
            format!("Nothing to write: {reason}."),
        )
    } else if vars
        .iter()
        .all(|v| same_value(v.persisted.as_deref(), v.expected.as_deref()))
    {
        item(
            id,
            label,
            ManagedWiringState::Ok,
            if temp {
                "TEMP and TMP point to the managed temp folder for newly started programs."
            } else {
                "Newly started programs, agents included, use the managed cache folders."
            },
        )
    } else if vars.iter().all(|v| v.persisted.is_none()) {
        item(id, label, ManagedWiringState::Missing, "Not written yet.")
    } else {
        item(
            id,
            label,
            ManagedWiringState::Stale,
            "Some values differ from the managed configuration.",
        )
    };
    if entry.state != ManagedWiringState::Ok
        && entry.state != ManagedWiringState::Off
        && entry.fix.is_none()
    {
        entry.fix = Some(if temp {
            "run quickthorn-cli managed wiring repair --system-temp on (or off)".into()
        } else {
            "run quickthorn-cli managed wiring repair".into()
        });
    }
    if temp && state.system_temp {
        entry.detail.push_str(
            " If this drive is missing when you sign in, programs cannot write temp files.",
        );
    }
    entry.target = Some(target);
    entry.vars = vars;
    entry
}

/// Create the `user-temp` folder with a pinned `quickthorn-wiring` lease, so cleanup
/// never plans it; when system temp is turned off, unpin the old one.
fn sync_user_temp(
    config: &Config,
    file: &Path,
    want: Option<&Path>,
    was_on: bool,
) -> Result<(), ManagedError> {
    let (path, pin) = match want {
        Some(path) => (path.to_path_buf(), true),
        None if was_on => {
            match session_folder(
                config,
                file,
                "sessions.root",
                config.sessions.root.as_deref(),
                "tmp",
            ) {
                Some(tmp) if tmp.join(USER_TEMP).is_dir() => (tmp.join(USER_TEMP), false),
                _ => return Ok(()),
            }
        }
        None => return Ok(()),
    };
    if pin {
        if let Some(bucket) = path.parent() {
            ensure_bucket_dir(bucket, file)?;
        }
        fs::create_dir_all(&path).map_err(|e| ManagedError::io(&path, "create temp folder", e))?;
    }
    let lease_path = lease::path_in(&path);
    let previous = lease::read_disk(&lease_path).ok().flatten();
    if previous
        .as_ref()
        .is_some_and(|l| l.pin == pin && l.producer == WIRING_PRODUCER)
    {
        return Ok(());
    }
    let lease = Lease::for_folder(
        previous,
        "tmp".into(),
        Some("System-wide temp folder (Quickthorn tool wiring)".into()),
        path.display().to_string(),
        now(),
    )
    .and_then(|l| l.pinned(pin, WIRING_PRODUCER))
    .map_err(|e| super::actions::lease_error(&lease_path, e))?;
    new_lease_file(&path, &lease)
}

/// Who wrote the `user-temp` lease.
const WIRING_PRODUCER: &str = "quickthorn-wiring";

/// Sync the cache variables and the system-temp choice; broadcast once.
fn sync_environment(
    stores: &WiringStores,
    state: &mut WiringState,
    want: &Desired,
    mode: &Mode,
    system_temp: bool,
) -> Result<EnvOutcome, ManagedError> {
    let mut outcome = EnvOutcome::default();
    // Without the wanted values, "no longer produced" cannot be told apart from
    // "could not be worked out": leave those values as they are.
    let keep = |error: &Option<String>| error.is_some() && !mode.remove_all;
    if mode.applies_to("user-env") && !keep(&want.vars_error) {
        let (did, left) = sync_user_env(stores, state, &want.vars, mode, &|n| !is_temp(n))?;
        outcome.changed.insert("user-env".into(), did);
        outcome.conflicts.insert("user-env".into(), left);
    }
    if mode.applies_to("system-temp") && !keep(&want.temp_error) {
        let (did, left) = sync_user_env(stores, state, &want.vars, mode, &is_temp)?;
        outcome.conflicts.insert("system-temp".into(), left);
        let was_on = state.system_temp;
        if mode.write {
            state.system_temp = system_temp;
            outcome.temp_was_on = Some(was_on);
        }
        let folder_gone = want.user_temp.as_ref().is_some_and(|p| !p.is_dir());
        outcome.changed.insert(
            "system-temp".into(),
            did || was_on != system_temp || folder_gone,
        );
    }
    if mode.write && outcome.changed.values().any(|did| *did) {
        outcome.broadcast_error = stores.user_env.broadcast().err().map(|e| e.to_string());
    }
    Ok(outcome)
}

/// Shell hooks (installed shells, or a block already present) and the Claude hook.
fn hook_items(stores: &WiringStores, mode: &Mode) -> Vec<ManagedWiringItem> {
    let installed = stores.shells.installed();
    let mut items = Vec::new();
    for kind in ALL_SHELLS {
        let detected = installed.contains(&kind);
        let Some(mut entry) = shell_item(stores, kind, detected) else {
            continue;
        };
        if mode.applies_to(&entry.id.clone()) {
            let result = apply_shell(
                stores,
                kind,
                &mut entry,
                mode.remove_all,
                detected,
                mode.write,
            );
            settle(&mut entry, result);
        }
        items.push(entry);
    }
    let mut claude = claude_item(stores);
    if mode.applies_to("claude-hook") {
        let result = apply_claude(stores, &mut claude, mode.remove_all, mode.write);
        settle(&mut claude, result);
    }
    items.push(claude);
    items
}

/// The session folders, created on repair when missing.
fn folders_entry(
    folders: &[PathBuf],
    file: &Path,
    mode: &Mode,
) -> Result<ManagedWiringItem, ManagedError> {
    let mut entry = folders_item(folders, mode.remove_all);
    if mode.remove_all || !mode.applies_to("folders") {
        return Ok(entry);
    }
    let missing: Vec<_> = folders.iter().filter(|p| !p.is_dir()).collect();
    if missing.is_empty() {
        return Ok(entry);
    }
    if mode.write {
        for path in missing {
            ensure_bucket_dir(path, file)?;
        }
        entry = folders_item(folders, false);
    }
    entry.changed = true;
    Ok(entry)
}

/// Copy the environment sync's changes and conflicts onto its items.
fn mark_outcome(items: &mut [ManagedWiringItem], outcome: &EnvOutcome) {
    for entry in items {
        if let Some(did) = outcome.changed.get(&entry.id) {
            entry.changed = *did;
            if let Some(error) = outcome.broadcast_error.as_ref().filter(|_| *did) {
                entry.detail.push_str(&format!(
                    " Running programs were not told about the change ({error}); restart them to pick it up."
                ));
            }
        }
        if let Some(names) = outcome.conflicts.get(&entry.id).filter(|n| !n.is_empty()) {
            entry.state = ManagedWiringState::Conflict;
            entry.detail = format!(
                "Left unchanged because they were edited after Quickthorn wrote them: {}.",
                names.join(", ")
            );
            entry.fix = Some(
                "check these values in your user environment and change them by hand if needed"
                    .into(),
            );
        }
    }
}

/// On a dry run, the state an item would have after the change.
fn predict(entry: &mut ManagedWiringItem, off: bool) {
    if matches!(
        entry.state,
        ManagedWiringState::Conflict | ManagedWiringState::Unsupported
    ) {
        return;
    }
    let (state, detail) = if off {
        (ManagedWiringState::Off, "Would be removed.")
    } else {
        (ManagedWiringState::Ok, "Would be written.")
    };
    entry.state = state;
    entry.detail = detail.into();
    entry.fix = None;
}

/// Fill in what a newly started program sees; returns how that was checked.
fn probe_fresh(stores: &WiringStores, items: &mut [ManagedWiringItem], dry_run: bool) -> String {
    let names: Vec<String> = items
        .iter()
        .flat_map(|i| i.vars.iter().map(|v| v.name.clone()))
        .collect();
    if names.is_empty() || dry_run {
        return "not run".to_owned();
    }
    match stores.probe.probe(&names) {
        Ok(report) => {
            for var in items.iter_mut().flat_map(|i| i.vars.iter_mut()) {
                var.fresh = report.values.get(&var.name).cloned().flatten();
            }
            report.method
        }
        Err(error) => error.to_string(),
    }
}

/// Record an item's outcome. A file Quickthorn cannot change (unreadable, malformed)
/// is reported on that item, so the other items are still wired.
fn settle(entry: &mut ManagedWiringItem, result: Result<bool, ManagedError>) {
    match result {
        Ok(changed) => entry.changed = changed,
        Err(error) => {
            entry.state = ManagedWiringState::Conflict;
            entry.detail = format!("Left unchanged: {error}");
            entry.fix = Some("fix or move the file named here, then run repair again".into());
        }
    }
}

fn is_temp(name: &str) -> bool {
    matches!(name, "TEMP" | "TMP")
}

/// Bring owned user-environment variables (those `filter` accepts) in line with
/// `want`. Returns whether anything changed (or would change) and the owned names
/// left alone because the user edited them after Quickthorn wrote them.
fn sync_user_env(
    stores: &WiringStores,
    state: &mut WiringState,
    want: &BTreeMap<String, String>,
    mode: &Mode,
    filter: &dyn Fn(&str) -> bool,
) -> Result<(bool, Vec<String>), ManagedError> {
    let (write, remove_all) = (mode.write, mode.remove_all);
    let target = match stores.user_env.target() {
        Ok(target) => target,
        Err(_) => return Ok((false, Vec::new())),
    };
    let wiring_error = |error: quickthorn_platform::user_env::UserEnvError| {
        invalid(
            Path::new(&target),
            "user environment",
            error.to_string(),
            "check access to the user environment and retry",
        )
    };
    let mut did = false;
    let mut conflicts = Vec::new();
    // Values the configuration no longer produces: give back what was there.
    let stale: Vec<String> = state
        .user_env
        .keys()
        .filter(|name| filter(name) && (remove_all || !want.contains_key(*name)))
        .cloned()
        .collect();
    for name in stale {
        let Some(owned) = state.user_env.get(&name).cloned() else {
            continue;
        };
        let current = stores.user_env.get(&name).map_err(wiring_error)?;
        let untouched = same_value(
            current.as_ref().map(|v| v.value.as_str()),
            Some(&owned.written),
        );
        if untouched {
            did = true;
            if write {
                match &owned.previous {
                    Some(previous) => stores.user_env.set(&name, previous),
                    None => stores.user_env.delete(&name),
                }
                .map_err(wiring_error)?;
            }
        }
        if !untouched {
            conflicts.push(name.clone());
        }
        if write {
            state.user_env.remove(&name);
        }
    }
    if !remove_all {
        for (name, value) in want.iter().filter(|(n, _)| filter(n)) {
            let current = stores.user_env.get(name).map_err(wiring_error)?;
            if same_value(current.as_ref().map(|v| v.value.as_str()), Some(value)) {
                if write {
                    state
                        .user_env
                        .entry(name.clone())
                        // Already this value before Quickthorn: it is the user's, so
                        // removing gives the same value back.
                        .or_insert_with(|| OwnedVar {
                            written: value.clone(),
                            previous: current.clone(),
                        });
                }
                continue;
            }
            did = true;
            if write {
                let previous = match state.user_env.get(name) {
                    Some(owned) => owned.previous.clone(),
                    None => current,
                };
                stores
                    .user_env
                    .set(name, &UserEnvValue::plain(value.clone()))
                    .map_err(wiring_error)?;
                state.user_env.insert(
                    name.clone(),
                    OwnedVar {
                        written: value.clone(),
                        previous,
                    },
                );
            }
        }
    }
    Ok((did, conflicts))
}

fn cli_item(stores: &WiringStores) -> ManagedWiringItem {
    match &stores.cli {
        Some(path) if path.is_file() => {
            let mut entry = item(
                "quickthorn-cli",
                "quickthorn-cli for hooks",
                ManagedWiringState::Ok,
                "Hooks call quickthorn-cli by this path.",
            );
            entry.target = Some(path.display().to_string());
            entry
        }
        _ => {
            let mut entry = item(
                "quickthorn-cli",
                "quickthorn-cli for hooks",
                ManagedWiringState::Missing,
                "quickthorn-cli was not found beside Quickthorn or on PATH, so hooks will do nothing.",
            );
            entry.fix =
                Some("build or install quickthorn-cli next to Quickthorn, then run repair".into());
            entry
        }
    }
}

fn shell_item(
    stores: &WiringStores,
    kind: ShellHookKind,
    detected: bool,
) -> Option<ManagedWiringItem> {
    let id = format!("shell-hook:{}", shell_id(kind));
    let label = shell_label(kind);
    let path = match stores.profiles.default_profile_path(kind) {
        Ok(path) => path,
        Err(error) => {
            return detected.then(|| {
                item(
                    &id,
                    label,
                    ManagedWiringState::Unsupported,
                    error.to_string(),
                )
            });
        }
    };
    let existing = stores.profiles.read_profile(&path);
    let mut entry = match &existing {
        Err(error) => item(&id, label, ManagedWiringState::Stale, error.to_string()),
        Ok(bytes) => {
            let bytes = bytes.as_deref().unwrap_or_default();
            let present = has_block(bytes).unwrap_or(false);
            if !present && !detected {
                return None;
            }
            let block = render_block_with_cli(kind, stores.cli.as_deref());
            let current = install_block(bytes, &block).is_ok_and(|(_, changed)| !changed);
            match (present, current) {
                (false, _) => item(&id, label, ManagedWiringState::Missing, "Not installed."),
                (true, true) => item(
                    &id,
                    label,
                    ManagedWiringState::Ok,
                    "Terminals of this shell start a managed session.",
                ),
                (true, false) => item(
                    &id,
                    label,
                    ManagedWiringState::Stale,
                    "Installed, but it calls an old quickthorn-cli path.",
                ),
            }
        }
    };
    if entry.state != ManagedWiringState::Ok {
        entry.fix = Some("run quickthorn-cli managed wiring repair".into());
    }
    entry.target = Some(path.display().to_string());
    Some(entry)
}

fn apply_shell(
    stores: &WiringStores,
    kind: ShellHookKind,
    entry: &mut ManagedWiringItem,
    remove: bool,
    detected: bool,
    write: bool,
) -> Result<bool, ManagedError> {
    let Ok(path) = stores.profiles.default_profile_path(kind) else {
        return Ok(false);
    };
    let hook_error = |error: quickthorn_platform::shell_hook::ShellHookError| {
        invalid(
            &path,
            "shell hook",
            error.to_string(),
            "fix the profile file and retry",
        )
    };
    let existing = stores.profiles.read_profile(&path).map_err(hook_error)?;
    let bytes = existing.as_deref().unwrap_or_default();
    let (next, changed) = if remove {
        remove_block(bytes).map_err(hook_error)?
    } else if detected || has_block(bytes).map_err(hook_error)? {
        // An existing block is kept current even when its shell is no longer found.
        install_block(bytes, &render_block_with_cli(kind, stores.cli.as_deref()))
            .map_err(hook_error)?
    } else {
        return Ok(false);
    };
    if changed && write {
        stores
            .profiles
            .write_profile_atomic(&path, &next)
            .map_err(hook_error)?;
        if let Some(fresh) = shell_item(stores, kind, detected) {
            *entry = fresh;
        } else {
            *entry = item(
                &entry.id.clone(),
                shell_label(kind),
                ManagedWiringState::Off,
                "Removed.",
            );
            entry.target = Some(path.display().to_string());
        }
    }
    Ok(changed)
}

const CLAUDE_DETAIL: &str = "Claude Code's Bash tool gets its own managed temp folder per session. Its PowerShell tool on Windows only sees the user environment (cache folders and, if on, the system temp folder).";

fn claude_item(stores: &WiringStores) -> ManagedWiringItem {
    let label = "Claude Code session hook";
    let path = match stores.claude.settings_path() {
        Ok(path) => path,
        Err(error) => {
            return item(
                "claude-hook",
                label,
                ManagedWiringState::Unsupported,
                error.to_string(),
            )
        }
    };
    let path_text = path.display().to_string();
    let cli = stores
        .cli
        .clone()
        .unwrap_or_else(|| PathBuf::from("quickthorn-cli"));
    let state = stores
        .claude
        .read()
        .and_then(|bytes| claude_hook::inspect(&path_text, bytes.as_deref(), &cli));
    let mut entry = match state {
        Ok(ClaudeHookState::Current) => {
            item("claude-hook", label, ManagedWiringState::Ok, CLAUDE_DETAIL)
        }
        Ok(ClaudeHookState::Stale) => item(
            "claude-hook",
            label,
            ManagedWiringState::Stale,
            "Installed, but out of date (for example it calls an old quickthorn-cli path).",
        ),
        Ok(ClaudeHookState::Missing) => item(
            "claude-hook",
            label,
            ManagedWiringState::Missing,
            "Not installed.",
        ),
        Err(error) => item(
            "claude-hook",
            label,
            ManagedWiringState::Conflict,
            error.to_string(),
        ),
    };
    if entry.state != ManagedWiringState::Ok {
        entry.fix = Some("run quickthorn-cli managed wiring repair".into());
    }
    entry.target = Some(path_text);
    entry
}

fn apply_claude(
    stores: &WiringStores,
    entry: &mut ManagedWiringItem,
    remove: bool,
    write: bool,
) -> Result<bool, ManagedError> {
    let Ok(path) = stores.claude.settings_path() else {
        return Ok(false);
    };
    let path_text = path.display().to_string();
    let hook_error = |error: claude_hook::ClaudeHookError| {
        invalid(
            &path,
            "Claude Code hook",
            error.to_string(),
            "fix the settings file and retry",
        )
    };
    let existing = stores.claude.read().map_err(hook_error)?;
    let cli = stores
        .cli
        .clone()
        .unwrap_or_else(|| PathBuf::from("quickthorn-cli"));
    let next = if remove {
        claude_hook::remove(&path_text, existing.as_deref())
    } else {
        claude_hook::install(&path_text, existing.as_deref(), &cli)
    }
    .map_err(hook_error)?;
    let Some(next) = next else { return Ok(false) };
    if write {
        stores.claude.write_atomic(&next).map_err(hook_error)?;
        *entry = claude_item(stores);
        if remove {
            entry.state = ManagedWiringState::Off;
            entry.detail = "Removed.".into();
            entry.fix = None;
        }
    }
    Ok(true)
}

fn folders_item(folders: &[PathBuf], removing: bool) -> ManagedWiringItem {
    let label = "Managed session folders";
    if folders.is_empty() {
        let detail = if removing {
            "Folders are kept; remove locations in Settings."
        } else {
            "No session locations are selected."
        };
        return item("folders", label, ManagedWiringState::Off, detail);
    }
    let missing: Vec<String> = folders
        .iter()
        .filter(|p| !p.is_dir())
        .map(|p| p.display().to_string())
        .collect();
    let mut entry = if missing.is_empty() {
        item(
            "folders",
            label,
            ManagedWiringState::Ok,
            "The temp, cache and scratch folders exist.",
        )
    } else {
        let mut e = item(
            "folders",
            label,
            ManagedWiringState::Missing,
            format!("Missing: {}.", missing.join(", ")),
        );
        e.fix = Some(
            "run quickthorn-cli managed wiring repair, or check that the drive is connected".into(),
        );
        e
    };
    entry.target = folders.first().map(|p| p.display().to_string());
    entry
}
