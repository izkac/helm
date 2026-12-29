//! P2 product-loop tests for native OS shell context menu routing and
//! isolated `--quickthorn-shell-menu-worker` execution through `quickthorn-cli`.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

#[test]
fn batch_shell_menu_route_reports_exact_local_file_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let session = dir.path().join("session.toml");
    let work = dir.path().join("work");
    std::fs::create_dir(&work).expect("create work dir");
    let file = work.join("report.txt");
    std::fs::write(&file, b"hello").expect("write file");

    let mut child = quickthorn_cli()
        .args([
            "workspace",
            "--root",
            work.to_str().expect("utf8 dir"),
            "--session-store",
            session.to_str().expect("utf8 session"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn quickthorn-cli workspace");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(b"exec select.all\nquery shell-menu-route left\n")
        .expect("write script");
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("wait batch");
    assert!(
        output.status.success(),
        "batch failed: stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|l| l.starts_with("shell-menu-route:"))
        .unwrap_or_else(|| panic!("expected shell-menu-route line in:\n{stdout}"));
    let payload: Value = serde_json::from_str(
        line.strip_prefix("shell-menu-route:")
            .expect("prefix")
            .trim(),
    )
    .expect("valid json");

    if cfg!(windows) {
        assert_eq!(payload["route"], "System");
        assert_eq!(payload["target_kind"], "Items");
        let paths = payload["paths"].as_array().expect("paths array");
        assert_eq!(paths.len(), 1);
        assert!(
            paths[0].as_str().expect("path str").ends_with("report.txt"),
            "unexpected path: {paths:?}"
        );
    } else {
        assert_eq!(payload["route"], "Unavailable");
        assert!(payload["paths"].as_array().expect("paths").is_empty());
    }
}

#[cfg(windows)]
#[test]
fn cli_shell_menu_list_and_run_custom_verb_through_isolated_worker() {
    struct RegCleanup {
        key: String,
    }
    impl Drop for RegCleanup {
        fn drop(&mut self) {
            let _ = Command::new("reg.exe")
                .args(["delete", &self.key, "/f"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let ext = format!(".quickthorntest{}", std::process::id());
    let key = format!(r"HKCU\Software\Classes\{ext}");
    let _cleanup = RegCleanup { key: key.clone() };

    let marker = dir.path().join("marker.txt");
    let target = dir.path().join(format!("sample{ext}"));
    std::fs::write(&target, b"probe").expect("write target");

    let verb = "quickthorn_probe_verb";
    let cmd_key = format!(r"{key}\shell\{verb}\command");
    let cmd_value = format!(r#"cmd.exe /c echo ok > "{}""#, marker.display());
    let status = Command::new("reg.exe")
        .args([
            "add", &cmd_key, "/ve", "/t", "REG_SZ", "/d", &cmd_value, "/f",
        ])
        .status()
        .expect("reg add");
    assert!(status.success(), "failed to register temporary test verb");

    // 1. `quickthorn-cli shell-menu list --json` drives `--quickthorn-shell-menu-worker` and sees our verb.
    let list_out = quickthorn_cli()
        .args([
            "shell-menu",
            "list",
            target.to_str().expect("utf8 path"),
            "--json",
        ])
        .output()
        .expect("run shell-menu list");
    assert!(
        list_out.status.success(),
        "list failed: stderr={}",
        String::from_utf8_lossy(&list_out.stderr)
    );
    let items: Value = serde_json::from_slice(&list_out.stdout).expect("json items");
    let arr = items.as_array().expect("items array");
    assert!(
        arr.iter().any(|item| item["verb"]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case(verb))),
        "expected registered verb '{verb}' in worker list: {arr:?}"
    );

    // 2. `quickthorn-cli shell-menu run --verb delete` delegates back to Quickthorn without deleting the file.
    let del_out = quickthorn_cli()
        .args([
            "shell-menu",
            "run",
            "--verb",
            "delete",
            target.to_str().expect("utf8 path"),
            "--json",
        ])
        .output()
        .expect("run shell-menu delete");
    assert!(
        del_out.status.success(),
        "delete delegate failed: stderr={}",
        String::from_utf8_lossy(&del_out.stderr)
    );
    let del_json: Value = serde_json::from_slice(&del_out.stdout).expect("json outcome");
    assert_eq!(del_json["kind"], "delegate_to_quickthorn");
    assert_eq!(del_json["verb"], "delete");
    assert!(
        target.exists(),
        "delegated delete must not delete file directly"
    );

    // 3. `quickthorn-cli shell-menu run --verb <custom>` executes the verb and writes the marker file.
    let run_out = quickthorn_cli()
        .args([
            "shell-menu",
            "run",
            "--verb",
            verb,
            target.to_str().expect("utf8 path"),
            "--json",
        ])
        .output()
        .expect("run shell-menu verb");
    assert!(
        run_out.status.success(),
        "run failed: stderr={}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !marker.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        marker.exists(),
        "custom shell verb must create marker file at {}",
        marker.display()
    );
}

#[test]
fn settings_context_menu_cli_previews_sets_and_validates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("settings.toml");
    let store_str = store.to_str().expect("utf8 store");

    // Dry-run previews the change without creating or modifying settings.toml.
    let dry = quickthorn_cli()
        .args([
            "settings",
            "--store",
            store_str,
            "--dry-run",
            "--json",
            "set",
            "ui.context_menu",
            "system",
        ])
        .output()
        .expect("dry-run set");
    assert!(
        dry.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(!store.exists(), "dry-run must not write settings.toml");

    // Apply `system`, read back via `get --json`, and verify `show` mentions it.
    let set_sys = quickthorn_cli()
        .args([
            "settings",
            "--store",
            store_str,
            "--json",
            "set",
            "ui.context_menu",
            "system",
        ])
        .output()
        .expect("set system");
    assert!(
        set_sys.status.success(),
        "set failed: {}",
        String::from_utf8_lossy(&set_sys.stderr)
    );

    let got = quickthorn_cli()
        .args([
            "settings",
            "--store",
            store_str,
            "--json",
            "get",
            "ui.context_menu",
        ])
        .output()
        .expect("get ui.context_menu");
    assert!(got.status.success(), "get failed");
    let got_json: Value = serde_json::from_slice(&got.stdout).expect("valid json");
    assert_eq!(got_json["value"], "system");

    let shown = quickthorn_cli()
        .args(["settings", "--store", store_str])
        .output()
        .expect("show settings");
    assert!(shown.status.success());
    assert!(
        String::from_utf8_lossy(&shown.stdout).contains("ui.context_menu=system"),
        "expected ui.context_menu=system in show output"
    );

    // Invalid value is refused with an actionable hint naming the valid choices.
    let bad = quickthorn_cli()
        .args([
            "settings",
            "--store",
            store_str,
            "set",
            "ui.context_menu",
            "finder",
        ])
        .output()
        .expect("set invalid");
    assert!(!bad.status.success(), "invalid value must fail");
    let err_text = String::from_utf8_lossy(&bad.stderr);
    assert!(
        err_text.contains("quickthorn") && err_text.contains("system"),
        "expected valid choices in error: {err_text}"
    );
}
