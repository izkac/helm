#![allow(clippy::panic, clippy::unwrap_used)]

use std::fs;
use std::process::Command;

use serde_json::Value;

#[test]
fn filtered_verified_copy_publishes_only_matching_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for dir in [
        "proj/notes",
        "proj/node_modules/pkg",
        "proj/artwork",
        "dest",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let kept = ["proj/notes/My Notes.txt"];
    let excluded = ["proj/notes/backup.bak", "proj/artwork/logo.png"];
    let pruned = ["proj/node_modules"];
    for path in kept
        .into_iter()
        .chain(excluded)
        .chain(["proj/node_modules/pkg/index.txt"])
    {
        fs::write(root.join(path), path.as_bytes()).unwrap();
    }
    let result = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(root)
        .env("LOCALAPPDATA", root)
        .env("XDG_DATA_HOME", root)
        .env("HOME", root)
        .env("QUICKTHORN_SETTINGS_FILE", root.join("settings.toml"))
        .args([
            "copy",
            "proj",
            "dest",
            "--settings-store",
            "settings.toml",
            "--wait",
            "--json",
            "--filter",
            r#""My Notes.txt" | *.bak node_modules/"#,
            "--verify",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    for path in kept {
        assert_eq!(
            fs::read(root.join("dest").join(path)).unwrap(),
            fs::read(root.join(path)).unwrap()
        );
    }
    for path in excluded.into_iter().chain(pruned).chain(["proj/artwork"]) {
        assert!(
            !root.join("dest").join(path).exists(),
            "{path} reached destination"
        );
    }
    let result: Value = serde_json::from_slice(&result.stdout).unwrap();
    let transfer = &result["transfer"];
    assert_eq!(transfer["filter_counts"]["files_excluded"], excluded.len());
    assert_eq!(transfer["filter_counts"]["folders_pruned"], pruned.len());
    assert_eq!(transfer["verified_files"], kept.len());
    assert_eq!(transfer["verify_failed_files"], 0);
}

#[test]
fn one_mebibyte_per_second_throttles_four_mebibytes() {
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let payload = vec![0x5a; 4 * 1024 * 1024];
    fs::write(root.join("source.bin"), &payload).unwrap();
    fs::create_dir(root.join("dest")).unwrap();

    let started = Instant::now();
    let result = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(root)
        .env("LOCALAPPDATA", root)
        .env("XDG_DATA_HOME", root)
        .env("HOME", root)
        .env("QUICKTHORN_SETTINGS_FILE", root.join("settings.toml"))
        .args([
            "copy",
            "source.bin",
            "dest",
            "--settings-store",
            "settings.toml",
            "--wait",
            "--json",
            "--speed-limit",
            "1M",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(started.elapsed() >= Duration::from_secs(3));
    assert_eq!(fs::read(root.join("dest/source.bin")).unwrap(), payload);
    let summary: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(summary["bytes_done"], payload.len());
    assert_eq!(summary["effective_speed_limit"], 1024 * 1024);
}

fn workspace_limit_update(
    job_rate: u64,
    update: impl FnOnce(quickthorn_api::JobId) -> Value,
    global_rate: Option<u64>,
) {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;

    use quickthorn_api::{JobState, Phase, QueryResult};
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source.bin");
    let destination = root.join("dest");
    let payload = vec![0x4d; 8 * quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT as usize];
    fs::write(&source, &payload).unwrap();
    fs::create_dir(&destination).unwrap();
    fs::create_dir(root.join("queue")).unwrap();

    let source = quickthorn_vfs::VPath::from_os_path(&source).unwrap();
    let destination_path = quickthorn_vfs::VPath::from_os_path(&destination).unwrap();
    let submit = json!({"SubmitJob": {
        "submission": {"Copy": {
            "sources": [source.display()],
            "destination": destination_path.display(),
            "options": {"speed_limit": job_rate},
        }},
        "conflict": "Fail",
    }});
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .current_dir(root)
        .env("LOCALAPPDATA", root)
        .env("XDG_DATA_HOME", root)
        .env("HOME", root)
        .env("QUICKTHORN_SETTINGS_FILE", root.join("settings.toml"))
        .args([
            "workspace",
            "--root",
            ".",
            "--queue",
            "queue",
            "--settings-store",
            "settings.toml",
            "--session-store",
            "session.toml",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, receive) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if let Some(result) = line.unwrap().strip_prefix("result: ") {
                if send
                    .send(serde_json::from_str::<QueryResult>(result).unwrap())
                    .is_err()
                {
                    break;
                }
            }
        }
    });
    let next = || receive.recv_timeout(Duration::from_secs(30)).unwrap();
    writeln!(input, "command-nowait {submit}").unwrap();
    let QueryResult::JobQueued(id) = next() else {
        panic!("expected a queued copy");
    };
    let detail = json!({"TransferDetail": {"job": id}});
    let job = json!({"Job": {"job": id}});
    loop {
        writeln!(input, "query-api {detail}").unwrap();
        let QueryResult::TransferDetail(before) = next() else {
            panic!("expected live transfer detail");
        };
        assert_eq!(before.effective_speed_limit, Some(job_rate));
        assert_ne!(
            before.phase,
            Phase::Settled,
            "copy must be running when updated"
        );
        if before.waiting_for_speed_limit == Some(true) {
            break;
        }
    }
    let update = update(id);
    write!(
        input,
        "command-nowait {update}\nquery-api {detail}\n\
         command \"SessionFlush\"\nquery-api {job}\n"
    )
    .unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    reader.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let QueryResult::TransferDetail(after) = next() else {
        panic!("expected transfer detail after the update");
    };
    assert_eq!(after.job_speed_limit, global_rate.map(|_| job_rate));
    assert_eq!(after.global_speed_limit, global_rate);
    assert_eq!(after.effective_speed_limit, global_rate);
    if global_rate.is_some() {
        assert_ne!(after.phase, Phase::Settled);
    }
    let QueryResult::Job(Some(completed)) = next() else {
        panic!("expected the completed job");
    };
    assert_eq!(completed.id, id);
    assert_eq!(completed.state, JobState::Completed);
    assert_eq!(completed.progress.bytes_done, payload.len() as u64);
    assert_eq!(fs::read(destination.join("source.bin")).unwrap(), payload);
}

#[test]
fn session_can_turn_off_a_live_job_limit() {
    workspace_limit_update(
        quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT,
        |job| serde_json::json!({"SetJobSpeedLimit": {"job": job, "limit": null}}),
        None,
    );
}

#[test]
fn session_applies_a_lower_global_limit_to_a_live_job() {
    let global_rate = quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT;
    workspace_limit_update(
        global_rate * 2,
        |_| serde_json::json!({"UpdateSettings": {"transfer": {"speed_limit": global_rate}}}),
        Some(global_rate),
    );
}

#[cfg(feature = "dev-fixtures")]
mod gateway {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use quickthorn_api::{Command, JobId, JobState, Query, QueryResult};
    use quickthorn_cli::{execute_workspace_command, query_workspace, CliError};
    use quickthorn_core::Workspace;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, VPath, VfsProvider};
    use serde_json::json;

    fn path(value: &str) -> VPath {
        VPath::parse(value).unwrap()
    }

    fn command(
        ws: &mut Workspace,
        value: serde_json::Value,
    ) -> Result<Option<QueryResult>, CliError> {
        execute_workspace_command(ws, serde_json::from_value::<Command>(value).unwrap())?.finished()
    }

    fn fixture(
        staged_readback: bool,
        payload: &[u8],
    ) -> (tempfile::TempDir, Workspace, Arc<FakeVfs>) {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .dir("/dest")
                .file_with_content("/src/data.bin", payload)
                .with_staged_readback(staged_readback)
                .build(),
        );
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), vfs.clone());
        let mut ws = Workspace::new(mounts, path("/src"), path("/dest")).unwrap();
        let temp = tempfile::tempdir().unwrap();
        ws.set_settings_store(quickthorn_core::SettingsStore::at(
            temp.path().join("settings.toml"),
        ));
        let engine = quickthorn_ops::Engine::open_with_provider_identity(
            vfs.clone(),
            quickthorn_ops::ProviderIdentity::new("fake:cli-transfer-options"),
            quickthorn_ops::Journal::open(temp.path().join("queue.jsonl")).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap();
        ws.attach_engine(Arc::new(engine));
        (temp, ws, vfs)
    }

    fn submit(
        ws: &mut Workspace,
        options: serde_json::Value,
    ) -> Result<Option<QueryResult>, CliError> {
        command(
            ws,
            json!({
                "SubmitJob": {
                    "submission": { "Copy": {
                        "sources": ["/src/data.bin"],
                        "destination": "/dest",
                        "options": options,
                    }},
                    "conflict": "Fail",
                    "error": "Continue",
                }
            }),
        )
    }

    #[test]
    fn verify_refuses_a_destination_without_staged_readback() {
        let (_temp, mut workspace, provider) = fixture(false, b"source contents");
        let error = submit(&mut workspace, json!({"verify": true})).unwrap_err();
        assert!(error.to_string().contains("VerifyUnavailable"), "{error}");
        assert!(
            matches!(query_workspace(&mut workspace, Query::Jobs).unwrap(), QueryResult::Jobs(jobs) if jobs.is_empty())
        );
        assert!(provider.metadata(&path("/dest/data.bin")).is_err());
    }

    #[test]
    fn jobs_errors_reads_the_kind_of_a_failed_verification() {
        let (temp, mut workspace, provider) = fixture(true, b"source contents");
        let target = path("/dest/data.bin");
        provider.schedule(quickthorn_testkit::FaultRule::corrupt_staged_byte(0).on_path(&target));
        let Some(QueryResult::JobQueued(job)) =
            submit(&mut workspace, json!({"verify": true})).unwrap()
        else {
            panic!("expected a queued copy")
        };
        until(|| {
            matches!(
                query_workspace(&mut workspace, Query::Job { job }).unwrap(),
                QueryResult::Job(Some(info)) if info.state.is_terminal()
            )
        });
        assert!(provider.metadata(&target).is_err());
        drop(workspace);

        let result = std::process::Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .current_dir(temp.path())
            .env("LOCALAPPDATA", temp.path())
            .env("XDG_DATA_HOME", temp.path())
            .env("HOME", temp.path())
            .env(
                "QUICKTHORN_SETTINGS_FILE",
                temp.path().join("settings.toml"),
            )
            .args([
                "jobs",
                "errors",
                &job.get().to_string(),
                "--queue",
                ".",
                "--json",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let window: quickthorn_api::JobErrorWindow =
            serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(window.total, 1);
        assert_eq!(
            window.errors[0].kind,
            Some(quickthorn_api::ItemFailureKind::VerifyMismatch)
        );
    }

    fn detail(ws: &mut Workspace, job: JobId) -> quickthorn_api::Observation {
        match query_workspace(ws, Query::TransferDetail { job }).unwrap() {
            QueryResult::TransferDetail(observation) => observation,
            other => panic!("expected transfer detail, got {other:?}"),
        }
    }

    fn until(mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(
                Instant::now() < deadline,
                "transfer did not reach the expected state"
            );
            std::thread::yield_now();
        }
    }

    #[test]
    fn live_job_and_settings_commands_release_a_throttled_worker() {
        let payload = vec![0xa7; 2 * 1024 * 1024];
        let (_temp, mut workspace, provider) = fixture(true, &payload);
        let slow_rate = 64 * 1024;
        let Some(QueryResult::JobQueued(job)) =
            submit(&mut workspace, json!({"speed_limit": slow_rate})).unwrap()
        else {
            panic!("expected a queued copy")
        };
        until(|| detail(&mut workspace, job).waiting_for_speed_limit == Some(true));

        let global_rate = 1024 * 1024;
        command(
            &mut workspace,
            json!({"UpdateSettings": {"transfer": {"speed_limit": global_rate}}}),
        )
        .unwrap();
        assert_eq!(
            detail(&mut workspace, job).global_speed_limit,
            Some(global_rate)
        );
        command(
            &mut workspace,
            json!({"SetJobSpeedLimit": {"job": job, "limit": null}}),
        )
        .unwrap();
        assert_eq!(
            detail(&mut workspace, job).effective_speed_limit,
            Some(global_rate)
        );
        command(
            &mut workspace,
            json!({"UpdateSettings": {"transfer": {"speed_limit": null}}}),
        )
        .unwrap();
        assert_eq!(detail(&mut workspace, job).effective_speed_limit, None);

        until(|| {
            matches!(
                query_workspace(&mut workspace, Query::Job { job }).unwrap(),
                QueryResult::Job(Some(info)) if info.state == JobState::Completed
            )
        });
        assert_eq!(
            provider
                .read(&path("/dest/data.bin"))
                .unwrap()
                .read_to_end()
                .unwrap(),
            payload
        );
    }
}
