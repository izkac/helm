use std::{fs, path::Path, process::Command};

fn ls(path: &Path, settings: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let mut cli = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    cli.arg("ls").arg(path);
    if cfg!(windows) {
        cli.env("LOCALAPPDATA", settings);
    } else if cfg!(target_os = "macos") {
        cli.env("HOME", settings);
    } else {
        cli.env("XDG_DATA_HOME", settings);
    }
    let output = cli.output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

#[test]
fn git_markers_ls_waits_for_worktree_and_keeps_plain_output_elsewhere() {
    if !Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let repo = fixture.path().join("repo");
    let outside = fixture.path().join("outside");
    let config = fixture.path().join("data");
    let settings = if cfg!(target_os = "macos") {
        config.join("Library").join("Application Support")
    } else {
        config.clone()
    }
    .join("quickthorn")
    .join("settings.toml");
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&outside).unwrap();
    let branch = "markers-fixture";
    let init = Command::new("git")
        .args(["init", "-b", branch])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let file = "untracked.txt";
    for path in [&repo, &outside] {
        fs::write(path.join(file), "fixture").unwrap();
    }
    let plain = ls(&repo, &config).unwrap();
    fs::write(&settings, "version = 1\n[vcs]\ngit = false\n").unwrap();
    assert_eq!(plain, format!("{file}\n"));
    assert_eq!(ls(&repo, &config).unwrap(), plain);
    let plain_outside = ls(&outside, &config).unwrap();
    fs::write(&settings, "version = 1\n[vcs]\ngit = true\n").unwrap();
    assert_eq!(ls(&outside, &config).unwrap(), plain_outside);
    let decorated = ls(&repo, &config).unwrap();
    assert!(
        decorated.lines().next().unwrap().contains(branch),
        "{decorated}"
    );
    assert!(
        decorated.lines().any(|line| line == format!("??\t{file}")),
        "{decorated}"
    );
}
