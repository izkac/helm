use std::io::{self, Write};
use std::path::{Path, PathBuf};

use quickthorn_api::{
    CmdlineRunState, CmdlineSubmitOutcome, CmdlineTerminalOutcome, Command, PaneSide, Query,
    QueryResult,
};
use quickthorn_core::{handle_command, handle_query, Workspace};
use quickthorn_platform::{drives::DriveCache, shell::OutputStream};

use crate::{
    open_workspace_pair_with_drives, settings_store_from_flag, CliApiError, CliError,
    DispatchContext,
};

pub(super) fn run(
    path: &Path,
    yes: bool,
    terminal: bool,
    settings_store: Option<PathBuf>,
    line: String,
) -> Result<i32, CliError> {
    let store = settings_store_from_flag(settings_store)?;
    let (mut workspace, context) =
        open_workspace_pair_with_drives(path, DriveCache::native(), Some(&store))?;
    run_in_workspace(
        &mut workspace,
        &context,
        yes,
        terminal,
        line,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    )
}

fn run_in_workspace(
    workspace: &mut Workspace,
    context: &DispatchContext,
    yes: bool,
    terminal: bool,
    line: String,
    stdout: &mut impl Write,
    stderr: &mut impl Write,
) -> Result<i32, CliError> {
    let pane = PaneSide::Left;
    if terminal {
        let outcome = handle_command(
            workspace,
            &context.registry,
            Command::CmdlineRunInTerminal {
                pane,
                line,
                confirmed: yes,
            },
        )
        .map_err(CliApiError::from)?;
        return match outcome {
            Some(QueryResult::CmdlineTerminal(CmdlineTerminalOutcome::CommandPassed)) => Ok(0),
            Some(QueryResult::CmdlineTerminal(CmdlineTerminalOutcome::OpenedWithoutCommand)) => {
                Err(CliError::Msg(
                    "The terminal opened in the pane folder. To pass a command, choose a supported terminal in [tools] terminal or QUICKTHORN_TERMINAL."
                        .into(),
                ))
            }
            _ => Err(CliError::Msg("missing terminal launch outcome".into())),
        };
    }

    let (outcome, output) = workspace
        .submit_cmdline_with_output(pane, line, yes)
        .map_err(quickthorn_api::ApiError::from)
        .map_err(CliApiError::from)?;
    let run = match outcome {
        CmdlineSubmitOutcome::RunStarted { run } => run,
        CmdlineSubmitOutcome::Navigated { path } => {
            writeln!(stdout, "{}", path.as_str())?;
            stdout.flush()?;
            return Ok(0);
        }
        CmdlineSubmitOutcome::Empty => return Ok(0),
        CmdlineSubmitOutcome::PaletteHandoff { .. } => {
            return Err(CliError::Msg(
                "The command palette is available in Quickthorn's desktop and TUI.".into(),
            ));
        }
    };

    for chunk in output {
        let writer: &mut dyn Write = match chunk.stream {
            OutputStream::Stdout => &mut *stdout,
            OutputStream::Stderr => &mut *stderr,
        };
        writer.write_all(&chunk.bytes)?;
        writer.flush()?;
    }

    let snapshot = handle_query(
        Some(workspace),
        &context.registry,
        &context.keymap,
        Query::CmdlineRuns,
    )
    .map_err(CliApiError::from)?;
    let QueryResult::CmdlineRuns(snapshot) = snapshot else {
        return Err(CliError::Msg("missing command run status".into()));
    };
    match snapshot
        .runs
        .into_iter()
        .find(|row| row.run == run)
        .map(|row| row.state)
    {
        Some(CmdlineRunState::Exited { code }) => Ok(code),
        Some(CmdlineRunState::FailedToStart { error }) => Err(CliApiError::from(error).into()),
        Some(CmdlineRunState::Stopped) => Err(CliError::Msg("command run stopped".into())),
        _ => Err(CliError::Msg("missing final command run status".into())),
    }
}

#[cfg(all(test, feature = "dev-fixtures"))]
mod tests {
    use std::sync::Arc;

    use quickthorn_api::ApiErrorKind;
    use quickthorn_platform::shell::FakeShellRunner;
    use quickthorn_platform::terminal::{FakeTerminal, TerminalError, TerminalLauncher};
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, VPath};

    use super::*;

    #[test]
    fn run_refuses_nonlocal_folder_without_spawning() {
        let mut mounts = MountTable::new();
        let root = VPath::root();
        mounts.mount(root.clone(), Arc::new(FakeVfs::builder().dir("/").build()));
        let mut workspace = Workspace::new(mounts, root.clone(), root).unwrap();
        let runner = Arc::new(FakeShellRunner::default());
        workspace.set_shell_runner(runner.clone());
        let context = DispatchContext::new().unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let error = run_in_workspace(
            &mut workspace,
            &context,
            false,
            false,
            "echo hi".into(),
            &mut stdout,
            &mut stderr,
        )
        .unwrap_err();
        let CliError::Api(error) = error else {
            panic!("expected a typed API refusal, got {error:?}");
        };
        assert_eq!(error.kind, ApiErrorKind::CmdlineNoLocalFolder);
        assert!(runner.requests().is_empty());
        assert!(stdout.is_empty());
        assert!(stderr.is_empty());
    }

    #[test]
    fn run_reports_terminal_opened_without_command() {
        #[derive(Default)]
        struct OpenOnlyTerminal(FakeTerminal);

        impl TerminalLauncher for OpenOnlyTerminal {
            fn launch(&self, program: &Path, cwd: &Path) -> Result<(), TerminalError> {
                self.0.launch(program, cwd)
            }
        }

        let root = tempfile::tempdir().unwrap();
        let store = quickthorn_core::SettingsStore::at(root.path().join("settings.toml"));
        let shell = if cfg!(windows) {
            "powershell.exe"
        } else {
            "/bin/sh"
        };
        std::fs::write(store.path(), format!("[tools]\nshell = {shell:?}\n")).unwrap();
        let (mut workspace, context) =
            open_workspace_pair_with_drives(root.path(), DriveCache::native(), Some(&store))
                .unwrap();
        let launcher = Arc::new(OpenOnlyTerminal::default());
        let runner = Arc::new(FakeShellRunner::default());
        workspace.set_terminal_launcher(launcher.clone());
        workspace.set_shell_runner(runner.clone());

        let error = run_in_workspace(
            &mut workspace,
            &context,
            false,
            true,
            "echo hi".into(),
            &mut io::sink(),
            &mut io::sink(),
        )
        .unwrap_err();
        assert!(error.to_string().contains("QUICKTHORN_TERMINAL"));
        let launched = launcher.0.launched();
        assert_eq!(launched.len(), 1);
        assert_eq!(
            launched[0].1.canonicalize().unwrap(),
            root.path().canonicalize().unwrap()
        );
        assert!(runner.requests().is_empty());
    }
}
