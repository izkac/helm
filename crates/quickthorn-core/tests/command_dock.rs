#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::*;
use quickthorn_core::managed::ManagedStore;
use quickthorn_core::{default_keymap, handle_command, handle_query, Workspace};
use quickthorn_platform::shell::{
    FakeShellRun, FakeShellRunner, OutputChunk, OutputStream, RunHandle, ShellGrammar, ShellRunner,
    ShellSpawnError,
};
use quickthorn_platform::terminal::FakeTerminal;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{LocalProvider, MountTable, VPath};

const PANE: PaneSide = PaneSide::Left;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

fn workspace(mounts: MountTable, folder: &str) -> Workspace {
    Workspace::new(mounts, path(folder), path(folder)).expect("fixture workspace")
}

fn local_mounts(dir: &Path) -> MountTable {
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), Arc::new(LocalProvider::new(dir.into())));
    mounts
}

fn local_workspace(dir: &Path, folder: &str) -> Workspace {
    let mut ws = workspace(local_mounts(dir), folder);
    // Fake shell runners and terminal launchers still look up managed auto-env.
    ws.set_managed_store(ManagedStore::at(dir.join("managed")));
    ws
}

fn history_workspace(dir: &Path) -> Workspace {
    let mut ws = local_workspace(dir, "/");
    ws.set_settings_store(quickthorn_core::SettingsStore::at(
        dir.join("settings.toml"),
    ));
    ws
}

fn history(ws: &mut Workspace) -> CmdlineHistoryWindow {
    let QueryResult::CmdlineHistory(history) = query(
        ws,
        Query::CmdlineHistory {
            pane: PANE,
            prefix: None,
            limit: MAX_CMDLINE_HISTORY_ENTRIES,
        },
    ) else {
        panic!("expected history");
    };
    history
}

fn submit(ws: &mut Workspace, line: &str) -> Result<Option<QueryResult>, ApiError> {
    let registry = quickthorn_core::build_registry().unwrap();
    handle_command(
        ws,
        &registry,
        Command::CmdlineSubmit {
            pane: PANE,
            line: line.into(),
            confirmed: false,
        },
    )
}

fn query(ws: &mut Workspace, query: Query) -> QueryResult {
    let registry = quickthorn_core::build_registry().unwrap();
    handle_query(Some(ws), &registry, &default_keymap().unwrap(), query).unwrap()
}

fn run(ws: &mut Workspace, line: &str) -> CmdlineRunId {
    let Some(QueryResult::CmdlineSubmitted(CmdlineSubmitOutcome::RunStarted { run })) =
        submit(ws, line).unwrap()
    else {
        panic!("expected run");
    };
    run
}

fn terminal_state(ws: &mut Workspace, run: CmdlineRunId) -> CmdlineRunState {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let QueryResult::CmdlineRuns(snapshot) = query(ws, Query::CmdlineRuns) else {
            panic!("expected runs");
        };
        let row = snapshot.runs.iter().find(|row| row.run == run).unwrap();
        if row.state != CmdlineRunState::Running {
            return row.state.clone();
        }
        assert!(Instant::now() < deadline, "run did not complete: {row:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn workspace_routes_archive_navigation_and_refuses_nonlocal_shell() {
    let mut mounts = MountTable::new();
    mounts.mount(
        path("/archive.zip"),
        Arc::new(FakeVfs::builder().dir("/").dir("/sub").build()),
    );
    let mut ws = workspace(mounts, "/archive.zip/sub");
    let fake = Arc::new(FakeShellRunner::default());
    ws.set_shell_runner(fake.clone());
    assert_eq!(
        submit(&mut ws, "cd ..").unwrap(),
        Some(QueryResult::CmdlineSubmitted(
            CmdlineSubmitOutcome::Navigated {
                path: "/archive.zip".into()
            }
        ))
    );
    assert_eq!(
        submit(&mut ws, "cd missing").unwrap_err().kind,
        ApiErrorKind::CmdlineNotFound
    );
    assert_eq!(
        submit(&mut ws, "cd -").unwrap(),
        Some(QueryResult::CmdlineSubmitted(
            CmdlineSubmitOutcome::Navigated {
                path: "/archive.zip/sub".into()
            }
        ))
    );
    assert_eq!(
        submit(&mut ws, "dir").unwrap_err().kind,
        ApiErrorKind::CmdlineNoLocalFolder
    );
    assert!(fake.requests().is_empty());
}

#[test]
fn workspace_shell_failure_keeps_one_corrective_action() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = history_workspace(dir.path());
    ws.set_shell_runner(Arc::new(FakeShellRunner::new([
        FakeShellRun::SpawnFailure("fixture OS launch failure".into()),
    ])));
    let id = run(&mut ws, "echo fixture");
    let CmdlineRunState::FailedToStart { error } = terminal_state(&mut ws, id) else {
        panic!("expected a shell launch failure");
    };
    assert_eq!(error.kind, ApiErrorKind::CmdlineShellStartFailed);
    assert!(
        error.reason.contains("fixture OS launch failure"),
        "{error:?}"
    );
    assert!(!error.reason.contains("QUICKTHORN_SHELL"), "{error:?}");
    assert_eq!(
        error.action.as_deref(),
        Some("check [tools] shell or QUICKTHORN_SHELL")
    );
}

#[test]
fn workspace_shell_failure_missing_program_keeps_one_corrective_action() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = history_workspace(dir.path());
    let missing = "helm-fixture-shell-does-not-exist";
    let settings = serde_json::from_value(serde_json::json!({
        "UpdateSettings": { "shell": missing }
    }))
    .unwrap();
    handle_command(
        &mut ws,
        &quickthorn_core::build_registry().unwrap(),
        settings,
    )
    .unwrap();
    let error = submit(&mut ws, "echo fixture").unwrap_err();
    assert_eq!(error.kind, ApiErrorKind::CmdlineShellNotFound);
    assert!(error.reason.contains(missing), "{error:?}");
    assert!(!error.reason.contains("QUICKTHORN_SHELL"), "{error:?}");
    assert_eq!(
        error.action.as_deref(),
        Some("check [tools] shell or QUICKTHORN_SHELL")
    );
}

#[test]
fn workspace_reports_output_and_exit_in_one_clock_interval() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(quickthorn_testkit::TestClock::new(Duration::ZERO));
    let mut ws =
        Workspace::new_with_clock(local_mounts(dir.path()), path("/"), path("/"), clock).unwrap();
    ws.set_managed_store(ManagedStore::at(dir.path().join("managed")));
    let events = ws.subscribe();
    let fake = Arc::new(FakeShellRunner::new([FakeShellRun::Output {
        chunks: vec![
            OutputChunk {
                stream: OutputStream::Stdout,
                bytes: vec![0xc4],
            },
            OutputChunk {
                stream: OutputStream::Stdout,
                bytes: vec![0x8d, b'\n'],
            },
            OutputChunk {
                stream: OutputStream::Stderr,
                bytes: b"warn".to_vec(),
            },
        ],
        exit_code: 3,
    }]));
    ws.set_shell_runner(fake);
    let id = run(&mut ws, "echo hello");
    assert_eq!(
        terminal_state(&mut ws, id),
        CmdlineRunState::Exited { code: 3 }
    );
    let QueryResult::CmdlineOutputWindow(output) = query(
        &mut ws,
        Query::CmdlineOutputWindow {
            run: id,
            offset: 0,
            limit: 20,
        },
    ) else {
        panic!("expected output");
    };
    assert_eq!(output.completed_until, 2);
    assert_eq!(output.lines[0].text, "\u{010d}");
    assert_eq!(output.lines[1].stream, CmdlineOutputStream::Stderr);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut notices = Vec::new();
    while notices.last() != Some(&output.generation) {
        notices.extend(
            events
                .drain()
                .into_iter()
                .filter_map(quickthorn_core::to_api_event)
                .filter_map(|event| match event {
                    Event::CmdlineRunUpdated { run, generation } if run == id => Some(generation),
                    _ => None,
                }),
        );
        assert!(
            Instant::now() < deadline,
            "terminal event was never delivered"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(notices.first(), Some(&1));
    assert!(notices.len() >= 2);
}

#[test]
fn history_and_completion_use_dispatch_and_preserve_private_lines() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = local_workspace(dir.path(), "/");
    let finished = || FakeShellRun::Output {
        chunks: vec![],
        exit_code: 7,
    };
    ws.set_shell_runner(Arc::new(FakeShellRunner::new([finished(), finished()])));
    let file = dir.path().join("cmdline_history.json");
    std::fs::write(&file, b"invalid").unwrap();
    ws.set_settings_store(quickthorn_core::SettingsStore::at(
        dir.path().join("settings.toml"),
    ));
    let history = Query::CmdlineHistory {
        pane: PANE,
        prefix: None,
        limit: 30,
    };
    let QueryResult::CmdlineHistory(before) = query(&mut ws, history.clone()) else {
        panic!()
    };
    assert_eq!(before.warning, Some(CmdlineHistoryWarning::MalformedStore));
    let private = run(&mut ws, " echo private");
    terminal_state(&mut ws, private);
    assert_eq!(std::fs::read(&file).unwrap(), b"invalid");
    let visible = run(&mut ws, "echo visible");
    terminal_state(&mut ws, visible);
    let QueryResult::CmdlineHistory(after) = query(&mut ws, history) else {
        panic!()
    };
    assert_eq!(after.entries[0].line, "echo visible");
    assert_eq!(after.entries[0].last_exit_code, Some(7));
    let QueryResult::CmdlineCompletion(completion) = query(
        &mut ws,
        Query::CmdlineCompletion {
            pane: PANE,
            line: "ECH".into(),
            caret: 3,
        },
    ) else {
        panic!()
    };
    assert_eq!(completion.candidates[0].text, "echo visible");
}

#[test]
fn history_and_completion_recovers_after_a_store_fault() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = history_workspace(dir.path());
    let fake = Arc::new(FakeShellRunner::new([FakeShellRun::Output {
        chunks: vec![],
        exit_code: 7,
    }]));
    ws.set_shell_runner(fake.clone());
    let lock = dir.path().join("cmdline_history.lock");
    std::fs::create_dir(&lock).unwrap();
    let id = run(&mut ws, "echo recover");
    assert_eq!(
        terminal_state(&mut ws, id),
        CmdlineRunState::Exited { code: 7 }
    );
    let degraded = history(&mut ws);
    assert_eq!(
        degraded.entries.len(),
        1,
        "keep the command in this session"
    );
    assert_eq!(degraded.entries[0].line, "echo recover");
    assert_eq!(degraded.entries[0].last_exit_code, Some(7));
    assert_eq!(
        degraded.warning,
        Some(CmdlineHistoryWarning::StoreUnavailable)
    );

    std::fs::remove_dir(&lock).unwrap();
    let QueryResult::CmdlineCompletion(completion) = query(
        &mut ws,
        Query::CmdlineCompletion {
            pane: PANE,
            line: "echo".into(),
            caret: 4,
        },
    ) else {
        panic!("expected completion");
    };
    assert_eq!(completion.candidates[0].text, "echo recover");
    assert!(!dir.path().join("cmdline_history.json").exists());
    assert_eq!(history(&mut ws).warning, None);
    assert_eq!(history(&mut ws).warning, None);
    let persisted = history(&mut history_workspace(dir.path()));
    assert_eq!(persisted.entries, degraded.entries);
    assert_eq!(persisted.entries[0].use_count, 1);
    assert_eq!(fake.requests().len(), 1);
}

#[test]
fn history_and_completion_merge_a_terminal_handoff_and_retry_erasure() {
    let dir = tempfile::tempdir().unwrap();
    let open = || history_workspace(dir.path());
    let lock = dir.path().join("cmdline_history.lock");
    let mut ws = open();
    let mut other = open();
    let launcher = Arc::new(FakeTerminal::default());
    ws.set_terminal_launcher(launcher.clone());
    other.set_terminal_launcher(launcher.clone());
    let registry = quickthorn_core::build_registry().unwrap();
    let handoff = |ws: &mut Workspace, line: &str| {
        assert_eq!(
            handle_command(
                ws,
                &registry,
                Command::CmdlineRunInTerminal {
                    pane: PANE,
                    line: line.into(),
                    confirmed: false,
                },
            )
            .unwrap(),
            Some(QueryResult::CmdlineTerminal(
                CmdlineTerminalOutcome::CommandPassed
            ))
        );
    };
    std::fs::create_dir(&lock).unwrap();
    handoff(&mut ws, " echo private");
    let private = history(&mut ws);
    assert!(private.entries.is_empty());
    assert_eq!(private.warning, None);

    handoff(&mut ws, "echo recover");
    handoff(&mut ws, "echo recover");
    handoff(&mut ws, "echo forget");
    let pending = history(&mut ws);
    assert_eq!(
        pending.warning,
        Some(CmdlineHistoryWarning::StoreUnavailable)
    );
    assert_eq!(pending.entries.len(), 2);
    assert!(pending
        .entries
        .iter()
        .all(|entry| entry.last_exit_code.is_none()));
    let forget = Command::CmdlineHistoryForget {
        line: "echo forget".into(),
    };
    assert!(handle_command(&mut ws, &registry, forget.clone()).is_err());
    assert!(handle_command(&mut ws, &registry, Command::CmdlineHistoryClear).is_err());
    assert_eq!(history(&mut ws), pending);

    std::fs::remove_dir(&lock).unwrap();
    handoff(&mut other, "echo concurrent");
    handoff(&mut other, "echo recover");
    handle_command(&mut ws, &registry, forget).unwrap();
    let recovered = history(&mut open());
    assert_eq!(recovered.warning, None);
    assert_eq!(recovered.entries.len(), 2);
    assert!(recovered
        .entries
        .iter()
        .any(|entry| entry.line == "echo concurrent"));
    assert!(recovered
        .entries
        .iter()
        .any(|entry| entry.line == "echo recover" && entry.use_count == 3));
    assert_eq!(launcher.launched_commands().len(), 6);

    std::fs::remove_file(&lock).unwrap();
    std::fs::create_dir(&lock).unwrap();
    handoff(&mut ws, "echo also clear");
    std::fs::remove_dir(&lock).unwrap();
    handle_command(&mut ws, &registry, Command::CmdlineHistoryClear).unwrap();
    assert!(history(&mut ws).entries.is_empty());
    assert!(history(&mut open()).entries.is_empty());
    assert_eq!(launcher.launched_commands().len(), 7);
    assert!(launcher.launched_envs().iter().all(|env| env.is_empty()));
}

#[test]
fn registry_and_settings_round_trip_through_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("settings.toml");
    std::fs::write(&settings, "[tools]\neditor = 'notepad'\n").unwrap();
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), Arc::new(FakeVfs::builder().dir("/").build()));
    let mut ws = workspace(mounts, "/");
    ws.set_settings_store(quickthorn_core::SettingsStore::at(settings));
    ws.set_keymap_variant(quickthorn_core::KeymapVariant::Terminal);
    assert_eq!(ws.folder_picker_bindings().other, "Ctrl+O");
    let registry = quickthorn_core::build_registry().unwrap();
    assert!(registry
        .enumerate()
        .iter()
        .any(|entry| entry.id.as_str() == "cmdline.focus"));
    let QueryResult::Settings(defaults) = query(&mut ws, Query::Settings) else {
        panic!("expected settings");
    };
    assert!(defaults.ui.command_dock);
    assert_eq!(defaults.tools.shell, None);
    let rejected = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "cmdline.run".into(),
            args: serde_json::json!({ "pane": "left" }),
            binding_chord: None,
        },
    )
    .unwrap_err();
    assert_eq!(rejected.kind, ApiErrorKind::InvalidArguments);
    let cmd: Command = serde_json::from_value(serde_json::json!({
        "UpdateSettings": { "shell": "cmd.exe", "command_dock": false }
    }))
    .unwrap();
    handle_command(&mut ws, &registry, cmd).unwrap();
    let QueryResult::Settings(snapshot) = query(&mut ws, Query::Settings) else {
        panic!()
    };
    assert_eq!(snapshot.tools.shell.as_deref(), Some("cmd.exe"));
    assert_eq!(snapshot.tools.editor, "notepad");
    assert!(!snapshot.ui.command_dock);
}

/// Starts the "echo wait" runs late, as a loaded machine does (Deep checks
/// run 53274675963 failed that way).
struct LateStart(Arc<FakeShellRunner>);

impl ShellRunner for LateStart {
    fn spawn(
        &self,
        shell: &Path,
        grammar: ShellGrammar,
        line: &str,
        cwd: &Path,
    ) -> Result<RunHandle, ShellSpawnError> {
        if line == "echo wait" {
            std::thread::sleep(Duration::from_millis(200));
        }
        self.0.spawn(shell, grammar, line, cwd)
    }
}

#[test]
fn workspace_confirm_stop_evict_and_keep_absolute_completed_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = local_workspace(dir.path(), "/");
    let range = 0..(MAX_CMDLINE_OUTPUT_LINES + 20);
    let bytes = range
        .clone()
        .map(|line| format!("{line}\n"))
        .collect::<String>()
        .into_bytes();
    let fake = Arc::new(FakeShellRunner::new(
        (0..MAX_CMDLINE_RUNS)
            .map(|_| FakeShellRun::Pending { chunks: vec![] })
            .chain([FakeShellRun::Output {
                chunks: vec![OutputChunk {
                    stream: OutputStream::Stdout,
                    bytes,
                }],
                exit_code: 0,
            }]),
    ));
    ws.set_shell_runner(Arc::new(LateStart(fake.clone())));
    assert_eq!(
        submit(&mut ws, "echo keep && rm -rf fixture")
            .unwrap_err()
            .kind,
        ApiErrorKind::CmdlineConfirmationRequired {
            pattern: "rm -rf".into()
        }
    );
    assert!(fake.requests().is_empty());
    let registry = quickthorn_core::build_registry().unwrap();
    let Some(QueryResult::CmdlineSubmitted(CmdlineSubmitOutcome::RunStarted { run: confirmed })) =
        handle_command(&mut ws, &registry, Command::Execute {
            id: "cmdline.run".into(),
            args: serde_json::json!({ "pane": "left", "line": "echo keep && rm -rf fixture", "confirm": true }),
            binding_chord: None,
        }).unwrap() else { panic!("expected confirmed run"); };
    let live: Vec<_> = std::iter::once(confirmed)
        .chain((1..MAX_CMDLINE_RUNS).map(|_| run(&mut ws, "echo wait")))
        .collect();
    assert_eq!(
        submit(&mut ws, "echo overflow").unwrap_err().kind,
        ApiErrorKind::CmdlineTooManyRuns
    );
    // The fake hands out its scripts in the order the run threads start, so
    // all pending runs must have started before the one that finishes.
    let deadline = Instant::now() + Duration::from_secs(30);
    while fake.requests().len() < MAX_CMDLINE_RUNS {
        assert!(Instant::now() < deadline, "the live runs did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    handle_command(&mut ws, &registry, Command::CmdlineStop { run: live[0] }).unwrap();
    assert_eq!(terminal_state(&mut ws, live[0]), CmdlineRunState::Stopped);
    let id = run(&mut ws, "echo tail");
    assert_eq!(
        terminal_state(&mut ws, id),
        CmdlineRunState::Exited { code: 0 }
    );
    let QueryResult::CmdlineOutputWindow(output) = query(
        &mut ws,
        Query::CmdlineOutputWindow {
            run: id,
            offset: 0,
            limit: 1,
        },
    ) else {
        panic!("expected output");
    };
    let first = range.end - MAX_CMDLINE_OUTPUT_LINES;
    assert_eq!(output.offset, u64::from(first));
    assert_eq!(output.first_retained_offset, u64::from(first));
    assert_eq!(output.completed_until, u64::from(range.end));
    assert_eq!(output.lines[0].text, first.to_string());
    assert!(output.dropped_earlier);
    let QueryResult::CmdlineRuns(retained) = query(&mut ws, Query::CmdlineRuns) else {
        panic!()
    };
    assert_eq!(retained.runs.len(), MAX_CMDLINE_RUNS);
    assert!(!retained.runs.iter().any(|row| row.run == live[0]));
}

#[test]
fn history_and_completion_quote_an_argument_without_relisting() {
    // The matching name sorts after the first thousand loaded rows.
    let mut builder = FakeVfs::builder().dir("/");
    for i in 0..1_005 {
        builder = builder.file(&format!("/item-{i:04}"), 1);
    }
    let fs = Arc::new(builder.file("/report final.csv", 2).build());
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), fs.clone());
    let mut ws = workspace(mounts, "/");
    let deadline = Instant::now() + Duration::from_secs(5);
    for side in [PaneSide::Left, PaneSide::Right] {
        let file = ws.column(side).active().file().unwrap();
        while !file.session().is_complete() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
    let count = || fs.call_count(quickthorn_testkit::OpKind::List);
    let before = count();
    let QueryResult::CmdlineCompletion(found) = query(
        &mut ws,
        Query::CmdlineCompletion {
            pane: PANE,
            line: "type repORT".into(),
            caret: 8,
        },
    ) else {
        panic!()
    };
    assert_eq!(found.replace_start..found.replace_end, 5..11);
    assert_eq!(found.candidates.len(), 1);
    assert_eq!(found.candidates[0].label, "report final.csv");
    assert!(matches!(
        found.candidates[0].text.as_str(),
        "'report final.csv'" | "\"report final.csv\""
    ));
    assert_eq!(count(), before);
}

#[test]
fn registry_and_settings_resolve_dock_chords_with_layering() {
    let base = default_keymap().unwrap();
    let terminal = quickthorn_core::default_keymap_with_terminal().unwrap();
    let resolve = |map: &quickthorn_core::Keymap, chord: &str| {
        let quickthorn_core::Resolution::Command { id, .. } =
            map.resolver().feed(chord.parse().unwrap())
        else {
            panic!("missing binding for {chord}");
        };
        id
    };
    for (chord, command) in [
        ("Ctrl+`", "cmdline.focus"),
        ("Ctrl+E", "cmdline.recall_previous"),
        ("Ctrl+Enter", "cmdline.insert_name"),
        ("Ctrl+Shift+Enter", "cmdline.insert_path"),
        ("Alt+F8", "cmdline.history_open"),
        ("Ctrl+X", "file.clipboard_cut"),
    ] {
        assert_eq!(resolve(&base, chord), command);
    }
    assert_eq!(resolve(&terminal, "Ctrl+O"), "cmdline.focus");
}

#[test]
fn workspace_captures_cwd_and_refreshes_the_origin_after_pane_focus_moves() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left");
    std::fs::create_dir(&left).unwrap();
    let clock = Arc::new(quickthorn_testkit::TestClock::new(Duration::ZERO));
    let mut ws =
        Workspace::new_with_clock(local_mounts(dir.path()), path("/left"), path("/"), clock)
            .unwrap();
    ws.set_managed_store(ManagedStore::at(dir.path().join("managed")));
    let events = ws.subscribe();
    let fake = Arc::new(FakeShellRunner::new([FakeShellRun::Pending {
        chunks: vec![],
    }]));
    ws.set_shell_runner(fake.clone());
    let file = ws.column(PANE).active().file().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !file.session().is_complete() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let origin = ws.column(PANE).active().id();
    let generation = file.session().generation();
    let id = run(&mut ws, "echo pending");
    ws.set_active_side(PaneSide::Right);
    std::fs::write(left.join("new.txt"), b"new").unwrap();
    handle_command(
        &mut ws,
        &quickthorn_core::build_registry().unwrap(),
        Command::CmdlineStop { run: id },
    )
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if events.drain().into_iter().filter_map(quickthorn_core::to_api_event).any(|event| matches!(
            event, Event::ListingUpdated { tab, generation: updated, .. } if tab == origin && updated > generation
        )) {
            break;
        }
        assert!(Instant::now() < deadline, "origin tab did not refresh");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(terminal_state(&mut ws, id), CmdlineRunState::Stopped);
    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].cwd,
        ws.vfs_provider().to_os_path(&path("/left")).unwrap()
    );
    assert_eq!(ws.active_side(), PaneSide::Right);
    assert!(ws
        .column(PANE)
        .active()
        .file()
        .unwrap()
        .session()
        .query_window(0, 10)
        .rows
        .iter()
        .any(|row| row.name == "new.txt"));
}

#[test]
fn history_and_completion_merge_writers_rank_folders_and_forget() {
    let dir = tempfile::tempdir().unwrap();
    for folder in ["a", "b"] {
        std::fs::create_dir(dir.path().join(folder)).unwrap();
    }
    let store = quickthorn_core::SettingsStore::at(dir.path().join("settings.toml"));
    let open = |folder| {
        let mut ws = local_workspace(dir.path(), folder);
        ws.set_settings_store(store.clone());
        ws
    };
    let mut a = open("/a");
    let mut b = open("/b");
    let result = |exit_code| FakeShellRun::Output {
        chunks: vec![],
        exit_code,
    };
    a.set_shell_runner(Arc::new(FakeShellRunner::new([result(3), result(5)])));
    b.set_shell_runner(Arc::new(FakeShellRunner::new([result(4)])));
    let first = run(&mut a, "echo alpha");
    let second = run(&mut b, "echo beta");
    assert_eq!(
        terminal_state(&mut a, first),
        CmdlineRunState::Exited { code: 3 }
    );
    assert_eq!(
        terminal_state(&mut b, second),
        CmdlineRunState::Exited { code: 4 }
    );
    let repeated = run(&mut a, "echo alpha");
    assert_eq!(
        terminal_state(&mut a, repeated),
        CmdlineRunState::Exited { code: 5 }
    );

    let mut reopened = open("/b");
    let ranked = Query::CmdlineHistory {
        pane: PANE,
        prefix: Some("ECHO".into()),
        limit: 500,
    };
    let read = |ws: &mut Workspace| {
        let QueryResult::CmdlineHistory(history) = query(ws, ranked.clone()) else {
            panic!()
        };
        history.entries
    };
    let entries = read(&mut reopened);
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.line.as_str())
            .collect::<Vec<_>>(),
        ["echo beta", "echo alpha"]
    );
    assert_eq!(entries[1].use_count, 2);
    assert_eq!(entries[1].last_exit_code, Some(5));

    let registry = quickthorn_core::build_registry().unwrap();
    handle_command(
        &mut reopened,
        &registry,
        Command::CmdlineHistoryForget {
            line: "echo beta".into(),
        },
    )
    .unwrap();
    assert_eq!(read(&mut reopened)[0].line, "echo alpha");
    handle_command(&mut reopened, &registry, Command::CmdlineHistoryClear).unwrap();
    assert!(read(&mut open("/b")).is_empty());
}
