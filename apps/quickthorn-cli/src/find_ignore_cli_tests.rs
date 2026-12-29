use super::*;
use quickthorn_api::{ApiErrorKind, FindCriteriaProblem};
use std::ffi::OsString;

fn find_arguments(args: &[&str]) -> Commands {
    Cli::try_parse_from(args)
        .expect("parse find arguments")
        .command
}

#[test]
fn find_ignore_flag_reaches_core_and_reports_disabled_git() {
    let root = tempfile::tempdir().expect("search root");
    let settings = root.path().join("settings.toml");
    std::fs::write(&settings, "[vcs]\ngit = false\n").expect("write fixture settings");
    let Commands::Find { criteria, .. } = find_arguments(&[
        "quickthorn-cli",
        "find",
        "--skip-ignored",
        "--settings-file",
        settings.to_str().expect("settings path"),
    ]) else {
        panic!("expected find");
    };
    let Err(CliError::Api(error)) = run_find(
        &[root.path().to_owned()],
        "*.txt",
        None,
        FindFilterFlags::default(),
        &criteria,
        0,
        10,
    ) else {
        panic!("expected typed refusal from core");
    };
    assert!(matches!(
        error.kind,
        ApiErrorKind::InvalidFindCriteria { field, problem: FindCriteriaProblem::GitDisabled }
            if field == "skip_git_ignored"
    ));
}

#[test]
fn find_ignore_output_includes_hit_position_and_outside_worktree_coverage() {
    let root = tempfile::tempdir().expect("search root");
    let path = root.path().join("example.txt");
    let prefix = "first line\n  ";
    std::fs::write(&path, format!("{prefix}needle\n")).expect("write hit");
    let roots = [root.path().to_owned()];
    let output = run_find(
        &roots,
        "example.txt",
        Some("needle".into()),
        FindFilterFlags::default(),
        &CliFindCriteria::default(),
        0,
        10,
    )
    .expect("content search");
    let line = prefix.lines().count();
    let column = prefix.lines().last().expect("match line").chars().count() + 1;
    assert!(
        output
            .lines()
            .next()
            .expect("hit")
            .ends_with(&format!("example.txt\t{line}:{column}")),
        "{output}"
    );
    let plain = run_find(
        &roots,
        "example.txt",
        None,
        FindFilterFlags::default(),
        &CliFindCriteria::default(),
        0,
        10,
    )
    .expect("name search");
    assert!(
        plain.lines().next().expect("hit").ends_with("example.txt"),
        "{plain}"
    );

    if std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|r| r.status.success())
    {
        let settings = root.path().join("settings.toml");
        std::fs::write(&settings, "[vcs]\ngit = true\n").expect("write fixture settings");
        let Commands::Find { criteria, .. } = find_arguments(&[
            "quickthorn-cli",
            "find",
            "--skip-ignored",
            "--settings-file",
            settings.to_str().expect("settings path"),
        ]) else {
            panic!("expected find");
        };
        let output = run_find(
            &roots,
            "example.txt",
            None,
            FindFilterFlags::default(),
            &criteria,
            0,
            10,
        )
        .expect("outside-worktree search");
        assert!(
            output.contains("\"git_ignore\":\"outside_worktree\""),
            "{output}"
        );
    }
}

#[test]
fn find_ignore_runs_without_a_platform_settings_directory() {
    run_find_settings_child(&["default"]);
}

#[test]
fn find_ignore_reports_explicit_malformed_settings() {
    run_find_settings_child(&["flag", "env"]);
}

#[test]
fn find_ignore_reports_explicit_missing_settings() {
    run_find_settings_child(&["missing_flag", "missing_env"]);
}

fn run_find_settings_child(modes: &[&str]) {
    let root = tempfile::tempdir().expect("search root");
    std::fs::write(root.path().join("hit.txt"), "hello\n").expect("write fixture");
    std::fs::write(root.path().join("broken.toml"), "[malformed").expect("write invalid settings");
    for &mode in modes {
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"));
        child
            .args([
                "--exact",
                "find_ignore_cli_tests::find_ignore_settings_child",
                "--nocapture",
            ])
            .env("QUICKTHORN_FIND_TEST_ROOT", root.path())
            .env("QUICKTHORN_FIND_TEST_SETTINGS", mode);
        for key in [
            "APPDATA",
            "LOCALAPPDATA",
            "HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "QUICKTHORN_SETTINGS_FILE",
        ] {
            child.env_remove(key);
        }
        if mode == "env" {
            child.env("QUICKTHORN_SETTINGS_FILE", root.path().join("broken.toml"));
        } else if mode == "missing_env" {
            child.env("QUICKTHORN_SETTINGS_FILE", root.path().join("missing.toml"));
        }
        let output = child.output().expect("run isolated Find");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{mode}: {stdout}\n{stderr}"
        );
    }
}

#[test]
fn find_ignore_settings_child() {
    let Some(root) = std::env::var_os("QUICKTHORN_FIND_TEST_ROOT").map(PathBuf::from) else {
        return;
    };
    let mode = std::env::var("QUICKTHORN_FIND_TEST_SETTINGS").expect("settings source");
    let mut args = vec![OsString::from("quickthorn-cli"), OsString::from("find")];
    if mode == "flag" {
        args.extend([
            "--settings-file".into(),
            root.join("broken.toml").into_os_string(),
        ]);
    } else if mode == "missing_flag" {
        args.extend([
            "--settings-file".into(),
            root.join("missing.toml").into_os_string(),
        ]);
    }
    let Commands::Find { criteria, .. } = Cli::try_parse_from(args).expect("parse Find").command
    else {
        panic!("expected Find");
    };
    let result = run_find(
        &[root],
        "hit.txt",
        None,
        FindFilterFlags::default(),
        &criteria,
        0,
        10,
    );
    if mode == "default" {
        assert!(result.expect("headless Find").contains("hit.txt"));
    } else if mode == "missing_flag" || mode == "missing_env" {
        let error = result
            .expect_err("explicit missing settings should fail")
            .to_string();
        assert!(error.contains("missing.toml"), "{error}");
    } else {
        let error = result
            .expect_err("explicit malformed settings should fail")
            .to_string();
        assert!(error.contains("broken.toml"), "{error}");
    }
}
