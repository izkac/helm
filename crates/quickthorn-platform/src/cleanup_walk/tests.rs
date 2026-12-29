use std::fs;
use std::path::Path;

use super::{walk, WalkError};

#[test]
fn walker_reports_nested_links_without_reading_their_targets() {
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("candidate");
    let nested = folder.join("nested");
    let outside = fixture.path().join("outside");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir_all(outside.join(".git")).unwrap();
    fs::write(outside.join("outside-data"), vec![0; 1024]).unwrap();
    fs::write(nested.join("content"), b"three").unwrap();
    fs::write(nested.join(".git"), b"gitdir: relative").unwrap();
    let link = nested.join("link");
    create_link(&link, &outside).unwrap();

    let result = walk(&folder, 10, 64).unwrap();
    assert_eq!(result.bytes, 21);
    assert_eq!(result.git_trees, [nested]);
    assert!(result.newest_modified.is_some());
    assert_eq!(result.confinement_issues.len(), 1);
    assert!(result.confinement_issues[0]
        .contains(&Path::new("nested").join("link").display().to_string()));
}

#[test]
fn walker_reports_both_budget_limits() {
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("candidate");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("content"), b"content").unwrap();
    assert!(matches!(walk(&folder, 0, 100), Err(WalkError::Limit)));
    assert!(matches!(walk(&folder, 3, 6), Err(WalkError::Limit)));
}

#[cfg(windows)]
fn create_link(link: &Path, target: &Path) -> std::io::Result<()> {
    let status = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()?;
    assert!(status.status.success(), "{status:?}");
    Ok(())
}

#[cfg(unix)]
fn create_link(link: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[test]
fn submodule_git_data_inside_dot_git_is_not_a_bare_repository() {
    let bare_layout = |dir: &Path| {
        fs::create_dir_all(dir.join("objects")).unwrap();
        fs::create_dir_all(dir.join("refs")).unwrap();
        fs::write(dir.join("HEAD"), b"ref: refs/heads/main\n").unwrap();
    };
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("candidate");
    let project = folder.join("project");
    // A working tree whose submodule data lives in .git/modules/<name>.
    bare_layout(&project.join(".git"));
    bare_layout(&project.join(".git").join("modules").join("sub"));
    bare_layout(
        &project
            .join(".git")
            .join("modules")
            .join("sub")
            .join("modules")
            .join("inner"),
    );
    fs::create_dir_all(project.join("sub")).unwrap();
    fs::write(
        project.join("sub").join(".git"),
        b"gitdir: ../.git/modules/sub\n",
    )
    .unwrap();

    let result = walk(&folder, 100, 1 << 20).unwrap();
    assert!(!result.git_repository_without_worktree);
    assert_eq!(result.git_trees, [project.clone(), project.join("sub")]);

    // A real bare repository beside it is still found.
    bare_layout(&folder.join("backup.git"));
    assert!(
        walk(&folder, 100, 1 << 20)
            .unwrap()
            .git_repository_without_worktree
    );
}
