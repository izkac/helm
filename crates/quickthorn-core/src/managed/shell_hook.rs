use std::path::Path;

use quickthorn_api::{ManagedShellHookAction, ManagedShellHookReport, ManagedShellHookShell};
use quickthorn_platform::shell_hook::{
    has_block, install_block, remove_block, render_block_with_cli, OsShellProfileStore,
    ShellHookError, ShellHookKind, ShellProfileStore,
};

use super::config::{invalid, PORTABLE};
use super::profiles;
use super::{ManagedError, ManagedStore};

fn to_platform_shell(shell: ManagedShellHookShell) -> ShellHookKind {
    match shell {
        ManagedShellHookShell::Pwsh => ShellHookKind::Pwsh,
        ManagedShellHookShell::Powershell => ShellHookKind::WindowsPowerShell,
        ManagedShellHookShell::Bash => ShellHookKind::Bash,
        ManagedShellHookShell::Zsh => ShellHookKind::Zsh,
        ManagedShellHookShell::Fish => ShellHookKind::Fish,
    }
}

fn map_hook_error(file: &Path, error: ShellHookError) -> ManagedError {
    invalid(
        file,
        "shell_hook",
        error.to_string(),
        "check the profile path or remove malformed Quickthorn markers and retry",
    )
}

impl ManagedStore {
    /// Preview, install, or remove the reversible Quickthorn shell-hook block in a user profile.
    pub fn shell_hook(
        &self,
        shell: ManagedShellHookShell,
        action: ManagedShellHookAction,
        profile_override: Option<&Path>,
        dry_run: bool,
    ) -> Result<ManagedShellHookReport, ManagedError> {
        self.shell_hook_with_store(
            &OsShellProfileStore::new(),
            shell,
            action,
            profile_override,
            dry_run,
        )
    }

    pub fn shell_hook_with_store(
        &self,
        store: &dyn ShellProfileStore,
        shell: ManagedShellHookShell,
        action: ManagedShellHookAction,
        profile_override: Option<&Path>,
        dry_run: bool,
    ) -> Result<ManagedShellHookReport, ManagedError> {
        let file = self.dir.join(PORTABLE);
        let config = self.config()?.effective;
        let advisory_only_tools = profiles::advisory_only_tools(&config);
        let kind = to_platform_shell(shell);
        let cli = quickthorn_platform::scheduler::resolve_cli_executable().ok();
        let snippet = render_block_with_cli(kind, cli.as_deref());
        let profile_path = match profile_override {
            Some(path) => path.to_path_buf(),
            None => store
                .default_profile_path(kind)
                .map_err(|error| map_hook_error(&file, error))?,
        };
        let existing = store
            .read_profile(&profile_path)
            .map_err(|error| map_hook_error(&file, error))?;
        let existing_bytes = existing.as_deref().unwrap_or(&[]);

        match action {
            ManagedShellHookAction::Print => {
                let installed =
                    has_block(existing_bytes).map_err(|error| map_hook_error(&file, error))?;
                Ok(ManagedShellHookReport {
                    shell,
                    action,
                    profile_path: profile_path.display().to_string(),
                    installed,
                    changed: false,
                    dry_run: true,
                    snippet,
                    advisory_only_tools,
                })
            }
            ManagedShellHookAction::Install => {
                let (next_bytes, changed) = install_block(existing_bytes, &snippet)
                    .map_err(|error| map_hook_error(&file, error))?;
                if !dry_run && (changed || existing.is_none()) {
                    store
                        .write_profile_atomic(&profile_path, &next_bytes)
                        .map_err(|error| map_hook_error(&file, error))?;
                }
                Ok(ManagedShellHookReport {
                    shell,
                    action,
                    profile_path: profile_path.display().to_string(),
                    installed: if dry_run {
                        has_block(existing_bytes).map_err(|error| map_hook_error(&file, error))?
                    } else {
                        true
                    },
                    changed: changed || existing.is_none(),
                    dry_run,
                    snippet,
                    advisory_only_tools,
                })
            }
            ManagedShellHookAction::Remove => {
                let (next_bytes, changed) =
                    remove_block(existing_bytes).map_err(|error| map_hook_error(&file, error))?;
                if !dry_run && changed {
                    store
                        .write_profile_atomic(&profile_path, &next_bytes)
                        .map_err(|error| map_hook_error(&file, error))?;
                }
                Ok(ManagedShellHookReport {
                    shell,
                    action,
                    profile_path: profile_path.display().to_string(),
                    installed: if dry_run {
                        has_block(existing_bytes).map_err(|error| map_hook_error(&file, error))?
                    } else {
                        false
                    },
                    changed,
                    dry_run,
                    snippet,
                    advisory_only_tools,
                })
            }
        }
    }
}
