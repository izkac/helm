use super::*;
use crate::command::PaneSide;
use crate::settings::{SettingsStore, VcsSettings};
use quickthorn_vfs::{MountTable, VPath};
use std::fs;
use std::process::Command;

fn run_git(root: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(name);
        }
    }
    let output = cmd
        .current_dir(root)
        .args([
            "-c",
            "user.name=Quickthorn Test",
            "-c",
            "user.email=quickthorn@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn setup_repo_with_linked_worktree() -> Option<(tempfile::TempDir, PathBuf, PathBuf, PathBuf)> {
    if !quickthorn_vcs::installed() {
        return None;
    }
    let temp = tempfile::tempdir().expect("tempdir");
    let main_repo = temp.path().join("main-repo");
    let linked_repo = temp.path().join("linked-repo");
    let stores = temp.path().join("stores");
    fs::create_dir_all(main_repo.join("src/parser")).expect("mkdir nested");
    fs::create_dir_all(&stores).expect("mkdir stores");

    run_git(&main_repo, &["init", "-q", "-b", "main", "--template="]);
    fs::write(main_repo.join("src/parser/lib.rs"), "pub fn parse() {}\n").expect("write");
    run_git(&main_repo, &["add", "."]);
    run_git(&main_repo, &["commit", "-qm", "initial"]);

    let linked_str = linked_repo.to_string_lossy().into_owned();
    run_git(
        &main_repo,
        &["worktree", "add", "-q", "-b", "feature-wt", &linked_str],
    );
    Some((temp, main_repo, linked_repo, stores))
}

fn workspace_at(left_dir: &Path, right_dir: &Path, stores: &Path, git_enabled: bool) -> Workspace {
    let left_vp =
        VPath::from_os_path(&fs::canonicalize(left_dir).expect("canon left")).expect("vp");
    let right_vp =
        VPath::from_os_path(&fs::canonicalize(right_dir).expect("canon right")).expect("vp");
    let mut ws = Workspace::new(MountTable::platform_local(), left_vp, right_vp).expect("ws");
    let store = SettingsStore::at(stores.join("settings.toml"));
    let settings = crate::settings::Settings {
        vcs: VcsSettings {
            git: git_enabled,
            ..VcsSettings::default()
        },
        ..crate::settings::Settings::default()
    };
    store.save(&settings).expect("save settings");
    ws.set_settings_store(store);
    ws
}

#[test]
fn open_sibling_worktree_opens_same_relative_folder_and_falls_back_to_root() {
    let Some((_temp, main_repo, linked_repo, stores)) = setup_repo_with_linked_worktree() else {
        return;
    };
    let nested = main_repo.join("src/parser");
    let mut ws = workspace_at(&nested, &main_repo, &stores, true);

    let listed = ws.list_git_worktrees();
    let GitWorktreesResult::Ready {
        worktrees,
        current_relative_folder,
        ..
    } = listed
    else {
        panic!("expected Ready, got {listed:?}");
    };
    assert_eq!(current_relative_folder, "src/parser");
    assert_eq!(worktrees.len(), 2);
    assert!(worktrees[0].is_main);
    assert!(worktrees[0].is_current);
    assert!(!worktrees[1].is_main);
    assert!(!worktrees[1].is_current);
    assert_eq!(worktrees[1].branch.as_deref(), Some("feature-wt"));

    // Open linked worktree from `src/parser` -> opposite pane (Right) opens `linked-repo/src/parser`.
    let linked_target = worktrees[1].path.clone();
    let opened = ws
        .open_git_worktree(&linked_target, None)
        .expect("open sibling");
    assert_eq!(opened.side, PaneSide::Right);
    assert!(!opened.fell_back_to_root);
    assert!(opened.message.is_none());
    let right_path = ws.column(PaneSide::Right).active().file().unwrap().path();
    let (provider, rel) = ws.mounts.resolve(right_path).unwrap();
    let right_os = fs::canonicalize(provider.to_os_path(&rel).unwrap()).unwrap();
    assert_eq!(
        right_os,
        fs::canonicalize(linked_repo.join("src/parser")).unwrap()
    );
    // Branches must not change.
    assert_eq!(run_git(&main_repo, &["branch", "--show-current"]), "main");
    assert_eq!(
        run_git(&linked_repo, &["branch", "--show-current"]),
        "feature-wt"
    );

    // Remove `src/parser` in linked worktree -> opens linked root and reports fallback.
    fs::remove_dir_all(linked_repo.join("src")).expect("remove src");
    let fallback = ws
        .open_git_worktree(&linked_target, None)
        .expect("open sibling fallback");
    assert!(fallback.fell_back_to_root);
    assert_eq!(fallback.relative_folder, "src/parser");
    let msg = fallback.message.expect("fallback notice");
    assert!(msg.contains("src/parser"), "{msg}");
    let right_path = ws.column(PaneSide::Right).active().file().unwrap().path();
    let (provider, rel) = ws.mounts.resolve(right_path).unwrap();
    let right_os = fs::canonicalize(provider.to_os_path(&rel).unwrap()).unwrap();
    assert_eq!(right_os, fs::canonicalize(&linked_repo).unwrap());
}

#[test]
fn missing_worktree_cannot_be_opened_and_git_disabled_gates_worktrees() {
    let Some((_temp, main_repo, linked_repo, stores)) = setup_repo_with_linked_worktree() else {
        return;
    };
    let mut disabled = workspace_at(&main_repo, &main_repo, &stores, false);
    assert_eq!(disabled.list_git_worktrees(), GitWorktreesResult::Disabled);
    assert!(disabled
        .open_git_worktree(&linked_repo.to_string_lossy(), None)
        .is_err());
    assert!(disabled
        .list_locations(true)
        .iter()
        .all(|loc| loc.kind != LocationKind::GitWorktree));

    // Delete linked worktree on disk -> listed as missing and cannot be opened.
    fs::remove_dir_all(&linked_repo).expect("remove linked");
    let mut ws = workspace_at(&main_repo, &main_repo, &stores, true);
    let GitWorktreesResult::Ready { worktrees, .. } = ws.list_git_worktrees() else {
        panic!("expected Ready");
    };
    let gone = worktrees
        .iter()
        .find(|wt| !wt.is_main)
        .expect("missing worktree entry");
    assert!(gone.missing);
    assert!(!gone.can_open);
    let err = ws.open_git_worktree(&gone.path, None).unwrap_err();
    assert!(err.to_string().to_lowercase().contains("missing"), "{err}");
}

#[test]
fn worktrees_appear_in_location_picker_and_open_location_respects_missing_state() {
    let Some((_temp, main_repo, linked_repo, stores)) = setup_repo_with_linked_worktree() else {
        return;
    };
    let mut ws = workspace_at(&main_repo, &main_repo, &stores, true);

    let locations = ws.list_locations_with_access(true);
    let wt_locs: Vec<_> = locations
        .iter()
        .filter(|(loc, _)| loc.kind == LocationKind::GitWorktree)
        .collect();
    assert_eq!(
        wt_locs.len(),
        2,
        "expected main + linked worktree locations"
    );
    assert!(wt_locs.iter().any(|(loc, _)| loc.label.contains("main")));
    assert!(wt_locs
        .iter()
        .any(|(loc, _)| loc.label.contains("feature-wt")));
    assert!(wt_locs
        .iter()
        .all(|(_, access)| *access == DriveAccess::Reachable));

    // Cached query sees them without spawning Git.
    let cached = ws.cached_locations_with_access();
    assert_eq!(
        cached
            .iter()
            .filter(|(loc, _)| loc.kind == LocationKind::GitWorktree)
            .count(),
        2
    );

    // Opening the linked worktree via `open_location` navigates the requested pane.
    let linked_loc = wt_locs
        .iter()
        .find(|(loc, _)| loc.label.contains("feature-wt"))
        .expect("linked location")
        .0
        .clone();
    ws.open_location(&linked_loc.id, PaneSide::Right)
        .expect("open worktree location");
    let right_path = ws.column(PaneSide::Right).active().file().unwrap().path();
    let (provider, rel) = ws.mounts.resolve(right_path).unwrap();
    let right_os = fs::canonicalize(provider.to_os_path(&rel).unwrap()).unwrap();
    assert_eq!(right_os, fs::canonicalize(&linked_repo).unwrap());

    // Delete linked worktree -> refreshed location marks it Unavailable and `open_location` refuses.
    fs::remove_dir_all(&linked_repo).expect("remove linked");
    let refreshed = ws.list_locations_with_access(true);
    let gone = refreshed
        .iter()
        .find(|(loc, _)| loc.id == linked_loc.id)
        .expect("missing worktree still listed");
    assert_eq!(gone.1, DriveAccess::Unavailable);
    assert!(gone.0.label.contains("missing"), "{}", gone.0.label);
    assert!(ws.open_location(&linked_loc.id, PaneSide::Right).is_err());
}

#[test]
fn worktree_location_under_network_share_keeps_network_listing_budget() {
    use crate::listing_deadline::{classify_listing_budget, ListingBudgetClass};
    use quickthorn_vfs::ProviderKind as VfsProviderKind;

    let network = Location {
        id: "loc:/mnt/share".into(),
        label: "share".into(),
        kind: LocationKind::Network,
        root: PathBuf::from("/mnt/share"),
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    };
    let worktree = Location {
        id: "git-worktree:/mnt/share/repo".into(),
        label: "repo (main)".into(),
        kind: LocationKind::GitWorktree,
        root: PathBuf::from("/mnt/share/repo"),
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    };
    let nested = VPath::parse("/mnt/share/repo/src").expect("vpath");
    assert_eq!(
        classify_listing_budget(VfsProviderKind::Local, &nested, &[network, worktree]),
        ListingBudgetClass::Network,
        "GitWorktree location must never shadow an enclosing Network share"
    );
}
