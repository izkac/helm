use quickthorn_api::{FolderTreeResult, PaneRoute};
use quickthorn_vfs::{ProviderKind, VPath};

use crate::folder_tree::{FolderTree, FollowTarget, TreeViewId, TreeViewStatus};
use crate::provider_identity::longest_prefix_location;
use crate::{CoreError, Location, LocationKind, Result, Workspace};

impl Workspace {
    /// Show a tree rooted in the route selected by its view identity.
    pub fn show_following_folder_tree(&mut self, view: TreeViewId) -> Option<&mut FolderTree> {
        let locations = self.folder_tree_locations();
        let target = self.tree_follow_target(view, &locations)?;
        let tree = self.folder_tree.get_or_insert_with(|| {
            FolderTree::new(self.mounts.share(), self.clock.clone())
                .with_events(self.bus.global_sender())
        });
        if tree.workspace_view_ids().next().is_none() {
            tree.set_job_cursor(
                self.engine
                    .as_deref()
                    .map_or(0, quickthorn_ops::Engine::terminal_sequence_cursor),
            );
        }
        tree.set_locations(locations);
        tree.follow(view, target);
        Some(tree)
    }

    pub(crate) fn folder_tree_window(
        &mut self,
        view: TreeViewId,
        offset: usize,
        len: usize,
    ) -> Result<FolderTreeResult> {
        let focused = self.focused_folder_tree() == Some(view);
        self.folder_tree_mut()
            .and_then(|tree| tree.api_window(view, offset, len, focused))
            .ok_or(CoreError::FolderTargetStale)
    }

    pub(super) fn sync_folder_tree_follow(&mut self) {
        self.sync_folder_tree_focus();
        let Some(tree) = self.folder_tree.as_ref() else {
            return;
        };
        if tree.view_ids().next().is_none() {
            if !tree.has_provider_workers() {
                self.folder_tree = None;
            }
            return;
        }
        let views: Vec<_> = tree.workspace_view_ids().collect();
        if views.is_empty() {
            return;
        }
        let locations = self.folder_tree_locations();
        let targets: Vec<_> = views
            .into_iter()
            .map(|id| (id, self.tree_follow_target(id, &locations)))
            .collect();
        if let Some(tree) = self.folder_tree.as_mut() {
            tree.set_locations(locations);
            for (id, target) in targets {
                if let Some(target) = target {
                    tree.follow(id, target);
                } else {
                    tree.hide_view(id);
                }
            }
        }
    }

    pub(super) fn sync_folder_tree_focus(&mut self) {
        let tab_tree = self.active_tab_tree();
        // A focused panel may keep focus on its current tab. Activating a
        // different tab that shows its own tree puts focus in the pane.
        let focus = match self.folder_tree_focus {
            Some(view @ (TreeViewId::Shared | TreeViewId::Side(_))) => {
                let same_tab = self
                    .folder_tree
                    .as_ref()
                    .and_then(|tree| tree.view(view))
                    .is_some_and(|view| view.tab == self.column(self.active_side()).active().id());
                if same_tab {
                    Some(view)
                } else {
                    tab_tree.or(Some(view))
                }
            }
            _ => tab_tree,
        };
        self.set_folder_tree_focus(focus);
    }

    pub(super) fn reconcile_folder_tree(&mut self) {
        let Some(tree) = self.folder_tree.as_mut() else {
            return;
        };
        if tree.workspace_view_ids().next().is_none() {
            return;
        }
        tree.poll();
        for column in [&self.left, &self.right] {
            for tab in column.tabs() {
                if let Ok(file) = tab.file() {
                    tree.reconcile_pane_listing(file.path(), file.session());
                }
            }
        }
        if let Some(engine) = self.engine.as_deref() {
            tree.reconcile_jobs(engine);
        }
    }

    fn tree_follow_target(&self, id: TreeViewId, locations: &[Location]) -> Option<FollowTarget> {
        let (pane, tab) = match id {
            TreeViewId::Shared => {
                let side = self.active_side();
                (side, self.column(side).active())
            }
            TreeViewId::Side(side) => (side, self.column(side).active()),
            TreeViewId::Tab(tab) => (self.find_tab_side(tab)?, self.find_tab(tab)?),
        };
        let (path, status, show_hidden) = if let Ok(file) = tab.file() {
            (
                file.path().clone(),
                TreeViewStatus::Folder,
                file.session().show_hidden(),
            )
        } else if let PaneRoute::Unavailable { path, cause, .. } = tab.route() {
            (
                VPath::parse(path.as_str()).ok()?,
                TreeViewStatus::Unavailable(cause),
                false,
            )
        } else {
            (VPath::root(), TreeViewStatus::NoFolderTree, false)
        };
        // Like the breadcrumb, only a Network or Remote Location supplies the root;
        // match the full path so archives keep their enclosing Location. Otherwise
        // the root is the enclosing mount: `/` on Unix, the drive on Windows, where
        // the breadcrumb's `/` is not a listable folder.
        let (root, label) = longest_prefix_location(locations, &path, |loc| {
            loc.kind != LocationKind::GitWorktree
        })
        .filter(|location| matches!(location.kind, LocationKind::Network | LocationKind::Remote))
        .and_then(|location| {
            let root = VPath::from_os_path(&location.root).ok()?;
            Some((root, location.label.clone()))
        })
        .unwrap_or_else(|| {
            let root = self.folder_tree_mount_root(&path);
            let label = root
                .segments()
                .last()
                .map_or_else(|| "/".into(), |name| name.display());
            (root, label)
        });
        Some(FollowTarget {
            root,
            label,
            path,
            pane,
            tab: tab.id(),
            status,
            show_hidden,
            follows_workspace: true,
        })
    }

    fn folder_tree_mount_root(&self, path: &VPath) -> VPath {
        let mut segments = path.segments();
        loop {
            let probe = VPath::from_segments(segments.to_vec());
            let Ok((provider, relative)) = self.mounts.resolve(&probe) else {
                let Some((_, parent)) = segments.split_last() else {
                    return VPath::root();
                };
                segments = parent;
                continue;
            };
            let depth = segments.len() - relative.segments().len();
            if provider.kind() != ProviderKind::Archive || depth == 0 {
                return VPath::from_segments(segments[..depth].to_vec());
            }
            // An archive is a node inside the tree. Resolve its parent to
            // find the enclosing mount, including through nested archives.
            segments = &segments[..depth - 1];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PaneSide;
    use quickthorn_api::{
        FavoriteMutation, FavoritePlace, FavoritePlaceTarget, FavoriteRecord, HotlistGoArgs,
        PlaceOpenOutcome,
    };
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, ProviderKind};
    use std::sync::Arc;

    #[cfg(windows)]
    #[test]
    fn folder_tree_mount_root_recovers_unc_share_from_an_unresolvable_suffix() {
        let mut mounts =
            MountTable::from_drive_snapshot(&quickthorn_platform::drives::DriveSnapshot {
                entries: vec![],
                errors: vec![],
            });
        let home = VPath::parse("/home").unwrap();
        mounts.mount(
            home.clone(),
            Arc::new(FakeVfs::builder().build().with_kind(ProviderKind::Local)),
        );
        let workspace = Workspace::new(mounts, home.clone(), home).unwrap();
        // UNC resolution validates every component. Resolving the share
        // prefix only constructs a provider, so this needs no live share.
        let route = VPath::parse("/:unc/server/share/bad?/child").unwrap();
        assert!(workspace.mounts.resolve(&route).is_err());
        assert_eq!(
            workspace.folder_tree_mount_root(&route),
            VPath::parse("/:unc/server/share").unwrap()
        );
    }

    fn two_tabs() -> (Workspace, VPath, VPath) {
        let first = VPath::parse("/first").unwrap();
        let second = VPath::parse("/second").unwrap();
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(
                FakeVfs::builder()
                    .dir("/first")
                    .dir("/second")
                    .build()
                    .with_kind(ProviderKind::Local),
            ),
        );
        let mut workspace = Workspace::new(mounts, first.clone(), first.clone()).unwrap();
        workspace.new_tab(PaneSide::Left).unwrap();
        workspace.navigate(PaneSide::Left, second.clone()).unwrap();
        workspace
            .show_following_folder_tree(TreeViewId::Shared)
            .unwrap();
        (workspace, first, second)
    }

    fn followed(workspace: &Workspace) -> &VPath {
        &workspace
            .folder_tree
            .as_ref()
            .unwrap()
            .view(TreeViewId::Shared)
            .unwrap()
            .followed
    }

    #[test]
    fn folder_tree_follows_tab_activation_and_cycling() {
        let (mut workspace, first, second) = two_tabs();
        let side = PaneSide::Left;
        assert_eq!(followed(&workspace), &second);
        workspace.next_tab(side).unwrap();
        assert_eq!(followed(&workspace), &first);
        workspace.prev_tab(side).unwrap();
        assert_eq!(followed(&workspace), &second);
        workspace.set_active_tab(side, 0).unwrap();
        assert_eq!(followed(&workspace), &first);
        let id = workspace.column(side).tabs()[1].id();
        workspace.activate_tab_by_id(id).unwrap();
        assert_eq!(followed(&workspace), &second);
    }

    fn open_pair(workspace: &mut Workspace, destination: &VPath) -> PlaceOpenOutcome {
        use crate::favorites::favorite_local_target;

        let directory = tempfile::tempdir().unwrap();
        let store = crate::FavoriteStore::at(directory.path().join("favorites.toml"));
        let right = workspace
            .column(PaneSide::Right)
            .active()
            .file()
            .unwrap()
            .path();
        let record = FavoriteRecord {
            place: FavoritePlace::Pair {
                left: FavoritePlaceTarget {
                    target: favorite_local_target(destination),
                    view: None,
                },
                right: FavoritePlaceTarget {
                    target: favorite_local_target(right),
                    view: None,
                },
            },
            ..FavoriteRecord::folder("", "Pair", favorite_local_target(destination))
        };
        let (_, mutation) = store
            .mutate(None, FavoriteMutation::Add { record })
            .unwrap();
        workspace.attach_hotlist_store(store).unwrap();
        workspace
            .open_pair_favorite(HotlistGoArgs {
                id: mutation.record_id,
                ..HotlistGoArgs::default()
            })
            .unwrap()
            .left
            .outcome
    }

    #[test]
    fn folder_tree_follows_place_and_new_tab_when_reusing_a_tab() {
        let (mut workspace, first, _) = two_tabs();
        let existing = workspace.column(PaneSide::Left).tabs()[0].id();
        assert_eq!(
            open_pair(&mut workspace, &first),
            PlaceOpenOutcome::Reused { tab: existing }
        );
        assert_eq!(followed(&workspace), &first);
    }

    #[test]
    fn folder_tree_follows_place_and_new_tab_when_undo_reactivates_a_tab() {
        let (mut workspace, first, second) = two_tabs();
        open_pair(&mut workspace, &first);
        workspace
            .show_following_folder_tree(TreeViewId::Shared)
            .unwrap();
        assert_eq!(followed(&workspace), &first);
        workspace.undo_place_open().unwrap();
        assert_eq!(followed(&workspace), &second);
    }

    #[test]
    fn folder_tree_follows_place_and_new_tab_when_appending_a_place() {
        let (mut workspace, first, second) = two_tabs();
        workspace.close_tab(PaneSide::Left, 0).unwrap();
        let PlaceOpenOutcome::Opened { tab } = open_pair(&mut workspace, &first) else {
            panic!("the place should open a new tab");
        };
        assert_eq!(followed(&workspace), &first);
        let view = TreeViewId::Tab(tab);
        workspace.show_following_folder_tree(view).unwrap();

        workspace.undo_place_open().unwrap();
        assert_eq!(followed(&workspace), &second);
        assert!(workspace.folder_tree.as_ref().unwrap().view(view).is_none());
    }

    #[test]
    fn shared_tree_follows_pending_remote_pair_tab() {
        use crate::{favorite_local_target, ConnectionKind, ConnectionStore, FavoriteStore};
        use quickthorn_api::{FavoriteTarget, PairOpenMode, UnavailableCause};
        use quickthorn_platform::drives::{DriveCache, DriveProbe, DriveSnapshot};
        use quickthorn_platform::opener::FakeOpener;

        struct EmptyDrives;
        impl DriveProbe for EmptyDrives {
            fn probe(&self) -> DriveSnapshot {
                DriveSnapshot {
                    entries: vec![],
                    errors: vec![],
                }
            }
        }

        let home = VPath::parse("/home").unwrap();
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(
                FakeVfs::builder()
                    .dir("/home")
                    .build()
                    .with_kind(ProviderKind::Local),
            ),
        );
        let mut workspace = Workspace::new_with_drives(
            mounts,
            home.clone(),
            home.clone(),
            DriveCache::new(Box::new(EmptyDrives)),
        )
        .unwrap();
        workspace.set_system_opener(Arc::new(FakeOpener::new()));

        let dir = tempfile::tempdir().unwrap();
        let connections = ConnectionStore::at(dir.path().join("connections.toml"));
        let connection = connections
            .create(crate::SavedConnection {
                id: String::new(),
                nickname: "Team share".into(),
                kind: ConnectionKind::Smb,
                host: "nas.example".into(),
                port: 445,
                username: String::new(),
                remote_root: None,
                share: Some("Team".into()),
                auto_reconnect: false,
                auth: Default::default(),
            })
            .unwrap();
        workspace.set_connection_store(connections);
        let store = FavoriteStore::at(dir.path().join("favorites.toml"));
        let local = favorite_local_target(&home);
        let record = FavoriteRecord {
            place: FavoritePlace::Pair {
                left: FavoritePlaceTarget {
                    target: FavoriteTarget::SavedConnection {
                        connection_id: connection.id,
                        relative_path: "deep".into(),
                    },
                    view: None,
                },
                right: FavoritePlaceTarget {
                    target: local.clone(),
                    view: None,
                },
            },
            ..FavoriteRecord::folder("", "Remote pair", local)
        };
        let (_, added) = store
            .mutate(None, FavoriteMutation::Add { record })
            .unwrap();
        workspace.attach_hotlist_store(store).unwrap();
        let pane = PaneSide::Left;
        let old_tab = workspace.column(pane).active().id();
        let view = TreeViewId::Shared;
        let tree = workspace.show_following_folder_tree(view).unwrap();
        assert_eq!(tree.view(view).unwrap().followed, home);
        assert_eq!(tree.view(view).unwrap().tab, old_tab);

        let pair = workspace
            .open_pair_favorite(HotlistGoArgs {
                id: added.record_id,
                pair_mode: Some(PairOpenMode::NewTabs),
                ..HotlistGoArgs::default()
            })
            .unwrap();
        let PlaceOpenOutcome::PendingConnection { tab: Some(tab), .. } = pair.left.outcome else {
            panic!("expected a pending remote tab, got {:?}", pair.left.outcome);
        };
        assert_ne!(tab, old_tab);
        assert_eq!(workspace.active_side(), pane);
        let active = workspace.column(pane).active();
        assert_eq!(active.id(), tab);
        let PaneRoute::Unavailable { path, .. } = active.route() else {
            panic!("expected an unavailable route while the connection is pending");
        };
        let state = workspace.folder_tree.as_ref().unwrap().view(view).unwrap();
        assert_eq!(state.tab, tab);
        assert_eq!(state.followed, VPath::parse(path.as_str()).unwrap());
        assert_eq!(
            state.status,
            TreeViewStatus::Unavailable(UnavailableCause::UnreachableHost)
        );
    }

    #[test]
    fn folder_tree_follows_place_and_new_tab_when_duplicating_a_tab() {
        let (mut workspace, _, second) = two_tabs();
        let side = PaneSide::Left;
        let previous = workspace.column(side).active().id();
        workspace.new_tab(side).unwrap();
        let active = workspace.column(side).active().id();
        assert_ne!(active, previous);
        assert_eq!(followed(&workspace), &second);
        let tree = workspace.folder_tree.as_ref().unwrap();
        assert_eq!(tree.view(TreeViewId::Shared).unwrap().tab, active);
    }

    #[test]
    fn folder_tree_follows_remaining_tab_after_close_and_drops_closed_view() {
        let (mut workspace, first, second) = two_tabs();
        let side = PaneSide::Left;
        let index = workspace.column(side).active_index();
        let id = workspace.column(side).active().id();
        let view = TreeViewId::Tab(id);
        workspace.show_folder_tree_view(view, VPath::root(), second, side, id);
        workspace.close_tab(side, index).unwrap();

        let tree = workspace.folder_tree.as_ref().unwrap();
        assert_eq!(followed(&workspace), &first);
        assert!(tree.view(view).is_none());
    }

    #[test]
    fn folder_tree_follows_remaining_tab_after_failed_reopen() {
        use quickthorn_vfs::{DeleteMode, VfsError, VfsProvider};

        let (mut workspace, remaining, removed) = two_tabs();
        let side = PaneSide::Left;
        let original = workspace.column(side).tabs()[0].id();
        workspace.close_active_tab().unwrap();
        workspace
            .mounts
            .delete(&removed, DeleteMode::Single)
            .unwrap();

        let view = TreeViewId::Shared;
        assert!(matches!(
            workspace.reopen_closed_tab(),
            Err(crate::CoreError::Vfs(VfsError::NotFound { path })) if path == removed.display()
        ));
        let column = workspace.column(side);
        assert_eq!(column.tabs().len(), 1);
        assert_eq!(column.active().id(), original);
        let state = workspace.folder_tree.as_ref().unwrap().view(view).unwrap();
        assert_eq!(state.tab, original);
        assert_eq!(state.followed, remaining);
    }

    /// A local mount Location below the breadcrumb start must not root the
    /// tree: like the breadcrumb, only Network and Remote Locations do.
    #[test]
    fn local_mount_location_does_not_root_the_tree() {
        use quickthorn_platform::drives::{
            DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, MediaKind, VolumeKind,
        };

        struct OneMount(std::path::PathBuf);
        impl DriveProbe for OneMount {
            fn probe(&self) -> DriveSnapshot {
                DriveSnapshot {
                    entries: vec![DriveEntry {
                        root: self.0.clone(),
                        label: "data".into(),
                        kind: VolumeKind::Local,
                        media: MediaKind::Unknown,
                        access: DriveAccess::Unknown,
                        total_bytes: None,
                        available_bytes: None,
                        smb_identity: None,
                    }],
                    errors: vec![],
                }
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let data = VPath::from_os_path(dir.path()).unwrap();
        let folder = VPath::parse(&format!("{}/folder", data.display())).unwrap();
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(
                FakeVfs::builder()
                    .dir(&folder.display())
                    .build()
                    .with_kind(ProviderKind::Local),
            ),
        );
        let drives = DriveCache::new(Box::new(OneMount(dir.path().to_path_buf())));
        drives.refresh();
        let mut workspace =
            Workspace::new_with_drives(mounts, folder.clone(), folder.clone(), drives).unwrap();

        let view = TreeViewId::Shared;
        let tree = workspace.show_following_folder_tree(view).unwrap();
        let state = tree.view(view).unwrap();
        assert_eq!(state.followed, folder);
        assert_eq!(state.root, VPath::root());
    }
}
