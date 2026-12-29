use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::{git_with_input, invalid_record, parse, path};

#[derive(Debug, Default)]
pub struct CleanupState {
    pub dirty: bool,
    pub unmerged: bool,
    pub unpushed: bool,
    pub unreachable_head: bool,
    pub worktrees: Vec<PathBuf>,
}

/// Check a working tree with its own .git entry, including gitfiles.
pub fn cleanup_state(tree: &Path, cancel: &AtomicBool) -> io::Result<CleanupState> {
    let run_with_input = |arguments: &[&str], input| {
        let mut args = vec![
            "--no-optional-locks",
            "--no-lazy-fetch",
            "--git-dir=.git",
            "--work-tree=.",
            "-c",
            "core.fsmonitor=false",
        ];
        args.extend_from_slice(arguments);
        git_with_input(tree, &args, cancel, input, None)
    };
    let run = |arguments: &[&str]| run_with_input(arguments, None);
    // Git status can run a clean or process filter for tracked paths.
    let config = run(&["config", "--null", "--list"])?;
    let mut filters = std::collections::BTreeSet::new();
    for record in config.split(|byte| *byte == 0) {
        let mut fields = record.splitn(2, |byte| *byte == b'\n');
        let Some(key) = fields.next().and_then(|key| key.strip_prefix(b"filter.")) else {
            continue;
        };
        let filter = key
            .strip_suffix(b".clean")
            .or_else(|| key.strip_suffix(b".process"));
        if let Some(filter) =
            filter.filter(|_| fields.next().is_some_and(|value| !value.is_empty()))
        {
            filters.insert(filter);
        }
    }
    if !filters.is_empty() {
        let tracked = run(&["ls-files", "-z"])?;
        let attributes = run_with_input(&["check-attr", "-z", "--stdin", "filter"], Some(tracked))?;
        if attributes
            .split(|byte| *byte == 0)
            .skip(2)
            .step_by(3)
            .any(|filter| filters.contains(filter))
        {
            return Err(io::Error::other(
                "A tracked file uses a Git filter that can run an external command.",
            ));
        }
    }

    let output = run(&[
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
        "--ignore-submodules=dirty",
    ])?;
    let status = parse(&output)?;
    let head = output
        .split(|byte| *byte == 0)
        .find_map(|record| record.strip_prefix(b"# branch.oid "))
        .ok_or_else(invalid_record)?;
    let detached = status.branch.as_deref().ok_or_else(invalid_record)? == "(detached)";
    let mut state = CleanupState {
        dirty: !status.changes.is_empty(),
        unmerged: status.changes.iter().any(|change| change.conflict),
        ..Default::default()
    };
    let has_commits = |tip: &str, exclude: &[&str]| -> io::Result<bool> {
        let mut args = vec!["rev-list", "--count", tip, "--not"];
        args.extend_from_slice(exclude);
        let count = run(&args)?;
        let count = std::str::from_utf8(&count).map_err(|_| invalid_record())?;
        Ok(count.trim().parse::<u64>().map_err(|_| invalid_record())? != 0)
    };
    // Other refs may hold local work even when the current branch has no commits.
    state.unpushed = has_commits("--all", &["--remotes"])?;
    state.unreachable_head = detached
        && head != b"(initial)"
        && has_commits("HEAD", &["--branches", "--tags", "--remotes"])?;

    let worktrees = run(&["worktree", "list", "--porcelain", "-z"])?;
    for record in worktrees.split(|byte| *byte == 0) {
        if let Some(name) = record.strip_prefix(b"worktree ") {
            let worktree = path(name)?;
            if !worktree.is_absolute()
                || worktree
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
            {
                return Err(invalid_record());
            }
            state.worktrees.push(worktree);
        }
    }
    if state.worktrees.is_empty() {
        return Err(invalid_record());
    }
    Ok(state)
}

#[cfg(test)]
mod tests;
