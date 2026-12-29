#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn settings(store: &Path, args: &[&str]) -> Output {
    quickthorn_cli()
        .args(["settings", "--store"])
        .arg(store)
        .args(args)
        .output()
        .unwrap()
}

fn success_json(output: Output) -> Value {
    assert!(
        output.status.success(),
        "expected success, stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn vcs_quick_actions_setting_round_trips_independently_of_cli_switches() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    let original = b"version = 1\n[vcs]\ngit = false\nsvn = false\n";
    fs::write(&store, original).unwrap();

    let got = success_json(settings(&store, &["get", "vcs.quick_actions", "--json"]));
    assert_eq!(got["value"], true);

    let preview = success_json(settings(
        &store,
        &["set", "vcs.quick_actions", "false", "--dry-run", "--json"],
    ));
    assert_eq!(
        preview,
        json!({"field": "vcs.quick_actions", "before": true, "value": false, "dry_run": true})
    );
    assert_eq!(fs::read(&store).unwrap(), original);

    let disabled = success_json(settings(
        &store,
        &["set", "vcs.quick_actions", "false", "--json"],
    ));
    assert_eq!(disabled["value"], false);

    let shown = settings(&store, &["show"]);
    assert!(shown.status.success());
    let shown_text = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown_text.contains("vcs.quick_actions=false"),
        "expected vcs.quick_actions=false in show output: {shown_text}"
    );
    assert!(shown_text.contains("vcs.git=false"));
    assert!(shown_text.contains("vcs.svn=false"));

    let reenabled = success_json(settings(
        &store,
        &["set", "vcs.quick_actions", "true", "--json"],
    ));
    assert_eq!(reenabled["value"], true);
}

#[test]
fn vcs_run_dry_run_json_outputs_exact_argv_and_typed_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    fs::write(&store, "version = 1\n[vcs]\ngit = false\nsvn = false\n").unwrap();

    let bin_dir = dir.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let fake_git_gui = bin_dir.join("TortoiseGitProc.exe");
    let fake_svn_gui = bin_dir.join("TortoiseProc.exe");
    fs::write(&fake_git_gui, b"").unwrap();
    fs::write(&fake_svn_gui, b"").unwrap();

    let repo_a = dir.path().join("repo a");
    let nested = repo_a.join("src");
    fs::create_dir_all(repo_a.join(".git")).unwrap();
    fs::create_dir_all(&nested).unwrap();
    let file_a = nested.join("hello & world.txt");
    let file_b = nested.join("second file.txt");
    fs::write(&file_a, "a").unwrap();
    fs::write(&file_b, "b").unwrap();

    let repo_b = dir.path().join("repo b");
    fs::create_dir_all(repo_b.join(".git")).unwrap();
    let file_other = repo_b.join("other.txt");
    fs::write(&file_other, "other").unwrap();

    let svn_wc = dir.path().join("svn wc");
    fs::create_dir_all(svn_wc.join(".svn")).unwrap();
    fs::write(svn_wc.join(".svn").join("wc.db"), b"db").unwrap();
    let svn_file = svn_wc.join("doc.txt");
    fs::write(&svn_file, "svn").unwrap();

    // 1. Single-file Git commit dry-run JSON.
    let commit_out = quickthorn_cli()
        .env("QUICKTHORN_VCS_TORTOISEGIT_PROC", &fake_git_gui)
        .env("QUICKTHORN_VCS_TORTOISESVN_PROC", &fake_svn_gui)
        .args([
            "vcs",
            "run",
            "git",
            "commit",
            "--dry-run",
            "--json",
            "--store",
        ])
        .arg(&store)
        .arg(&file_a)
        .output()
        .unwrap();
    let commit_json = success_json(commit_out);
    assert_eq!(commit_json["dry_run"], true);
    assert_eq!(commit_json["uses_path_file"], false);
    assert_eq!(
        commit_json["executable"],
        fake_git_gui.to_string_lossy().as_ref()
    );
    assert_eq!(commit_json["args"][0], "/command:commit");
    assert_eq!(
        commit_json["args"][1],
        format!(r#"/path:"{}""#, file_a.display())
    );

    // 2. Multi-file Git commit uses /pathfile: + /deletepathfile.
    let multi_out = quickthorn_cli()
        .env("QUICKTHORN_VCS_TORTOISEGIT_PROC", &fake_git_gui)
        .args([
            "vcs",
            "run",
            "git",
            "commit",
            "--dry-run",
            "--json",
            "--store",
        ])
        .arg(&store)
        .arg(&file_a)
        .arg(&file_b)
        .output()
        .unwrap();
    let multi_json = success_json(multi_out);
    assert_eq!(multi_json["uses_path_file"], true);
    assert_eq!(multi_json["args"][0], "/command:commit");
    assert_eq!(multi_json["args"][2], "/deletepathfile");

    // 3. Git pull from nested file targets worktree root.
    let pull_out = quickthorn_cli()
        .env("QUICKTHORN_VCS_TORTOISEGIT_PROC", &fake_git_gui)
        .args([
            "vcs",
            "run",
            "git",
            "pull",
            "--dry-run",
            "--json",
            "--store",
        ])
        .arg(&store)
        .arg(&file_a)
        .output()
        .unwrap();
    let pull_json = success_json(pull_out);
    assert_eq!(pull_json["args"][0], "/command:pull");
    assert_eq!(pull_json["targets"], json!([repo_a.to_string_lossy()]));

    // 4. TortoiseSVN update works even when vcs.svn = false (independent of svn.exe CLI).
    let svn_out = quickthorn_cli()
        .env("QUICKTHORN_VCS_TORTOISESVN_PROC", &fake_svn_gui)
        .args([
            "vcs",
            "run",
            "svn",
            "update",
            "--dry-run",
            "--json",
            "--store",
        ])
        .arg(&store)
        .arg(&svn_file)
        .output()
        .unwrap();
    let svn_json = success_json(svn_out);
    assert_eq!(svn_json["args"][0], "/command:update");
    assert_eq!(
        svn_json["executable"],
        fake_svn_gui.to_string_lossy().as_ref()
    );

    // 5. Mixed repository roots are refused with typed JSON error on stderr.
    let mixed_out = quickthorn_cli()
        .env("QUICKTHORN_VCS_TORTOISEGIT_PROC", &fake_git_gui)
        .args([
            "vcs",
            "run",
            "git",
            "commit",
            "--dry-run",
            "--json",
            "--store",
        ])
        .arg(&store)
        .arg(&file_a)
        .arg(&file_other)
        .output()
        .unwrap();
    assert!(!mixed_out.status.success());
    let mixed_err: Value = serde_json::from_slice(&mixed_out.stderr).unwrap();
    assert!(mixed_err["reason"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase()
        .contains("multiple"));

    // 6. Multi-file diff is refused with typed JSON error.
    let diff_out = quickthorn_cli()
        .env("QUICKTHORN_VCS_TORTOISEGIT_PROC", &fake_git_gui)
        .args([
            "vcs",
            "run",
            "git",
            "diff",
            "--dry-run",
            "--json",
            "--store",
        ])
        .arg(&store)
        .arg(&file_a)
        .arg(&file_b)
        .output()
        .unwrap();
    assert!(!diff_out.status.success());
    let diff_err: Value = serde_json::from_slice(&diff_out.stderr).unwrap();
    assert!(diff_err["reason"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase()
        .contains("single file"));

    // 7. Disabled via vcs.quick_actions = false -> typed JSON refusal naming vcs.quick_actions.
    let _ = success_json(settings(
        &store,
        &["set", "vcs.quick_actions", "false", "--json"],
    ));
    let disabled_out = quickthorn_cli()
        .env("QUICKTHORN_VCS_TORTOISEGIT_PROC", &fake_git_gui)
        .args([
            "vcs",
            "run",
            "git",
            "commit",
            "--dry-run",
            "--json",
            "--store",
        ])
        .arg(&store)
        .arg(&file_a)
        .output()
        .unwrap();
    assert!(!disabled_out.status.success());
    let disabled_err: Value = serde_json::from_slice(&disabled_out.stderr).unwrap();
    assert!(disabled_err["reason"]
        .as_str()
        .unwrap_or_default()
        .contains("vcs.quick_actions"));
}
