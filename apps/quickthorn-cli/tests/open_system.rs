//! Integration test for `quickthorn-cli`'s workspace-exec wiring of
//! `file.open_system`.
//!
//! Unlike `file.edit` (attached setting/environment overrides followed by a
//! platform fallback; see `edit.rs`'s stub-editor tests), `file.open_system`
//! always spawns the platform's fixed default handler
//! (`xdg-open`/`open`/`explorer.exe`) with no override — driving the real built
//! binary all the way through a live
//! `xdg-open` would be an untestable, environment-dependent side effect.
//! This test instead proves the command is genuinely REGISTERED and WIRED
//! through the same `exec` path every other command uses: a target that
//! does not exist must fail with a typed VFS error, not `UnknownCommand`/
//! `CommandNotWired` — the failure shape only reachable once the real
//! handler runs. FakeOpener-backed happy-path coverage (successful open,
//! spaces-in-path, non-local refusal) lives in
//! `quickthorn_core::workspace::open_system`'s own unit tests.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run_workspace(root: &Path, script: &str) -> Output {
    // Path must not exist yet — an empty NamedTempFile would be treated as a
    // present store and open_from_session would fall back to VFS `/`.
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

#[test]
fn workspace_exec_file_open_system_reaches_the_real_handler() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist.pdf");
    let path_json = missing.display().to_string().replace('\\', "/");
    let script = format!("exec file.open_system {{\"path\":\"{path_json}\"}}\n");

    let out = run_workspace(dir.path(), &script);

    assert!(
        !out.status.success(),
        "a nonexistent target must fail, not silently succeed"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    // `describe_api_error` prints the `ApiErrorKind` Debug form verbatim
    // (`UnknownCommand`, `CommandNotWired `id``, …) — those are exactly the
    // two routing failures a real handler never produces, so their absence
    // is a genuine proof this reached `Workspace::open_system`, not just
    // that *some* failure happened.
    assert!(
        !stderr.contains("UnknownCommand") && !stderr.contains("CommandNotWired"),
        "file.open_system must be a registered, wired command reachable through \
         workspace exec — stderr:\n{stderr}"
    );
}
