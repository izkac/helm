//! Bounded, tab-addressed projection for pane chrome.

use quickthorn_api::{BreadcrumbItem, FindResultsInfo, ListingKind, PaneChromeSnapshot, VPathRepr};
use quickthorn_vfs::{ProviderKind as VfsProviderKind, VPath};

use crate::dispatch::{to_api_sort_direction, to_api_sort_key};
use crate::error::{CoreError, Result};
use crate::provider_identity::{longest_prefix_location, provider_identity};
use crate::LocationKind;

use super::{TabId, Workspace};

impl Workspace {
    /// Favorites affect every file tab's cached chrome. Reuse the existing
    /// tab-addressed invalidation stream; the payload is the real session's
    /// bounded snapshot, and observers recover the annotation by querying.
    pub(super) fn invalidate_saved_folder_chrome(&self) {
        let sender = self.global_event_sender();
        for side in [
            quickthorn_api::PaneSide::Left,
            quickthorn_api::PaneSide::Right,
        ] {
            for tab in self.column(side).tabs() {
                let Ok(file) = tab.file() else {
                    continue;
                };
                let window = file.session().query_window(0, 0);
                let _ = sender.send(super::TaggedEvent::Listing {
                    side,
                    tab: tab.id(),
                    event: super::WorkspaceEvent::Listing(crate::ListingUpdated {
                        generation: window.generation,
                        total: window.total,
                    }),
                });
            }
        }
    }

    /// Project path/provider/sort/filter chrome for exactly `tab`.
    ///
    /// The result is bounded by logical path depth and never reads listing
    /// rows or totals. Addressing a background tab neither activates it nor
    /// changes pane state. Provider refinement reads only an existing drive
    /// snapshot; it never probes or refreshes locations.
    ///
    /// # Errors
    ///
    /// [`CoreError::UnknownTab`] when `tab` is not open in this workspace, or
    /// the existing typed VFS error when the tab's logical path no longer has
    /// a serving mount.
    pub fn pane_chrome(&self, tab: TabId) -> Result<PaneChromeSnapshot> {
        let tab = self.find_tab(tab).ok_or(CoreError::UnknownTab(tab.get()))?;
        let path = tab.file()?.path().clone();
        let tab_id = tab.id();
        // A fed tab that has sorted its results reports that sort (UX-10).
        let fed_sort = self.fed_view_of(tab_id).and_then(|view| view.state.sort);
        let (sort_key, sort_direction) = fed_sort.unwrap_or(tab.file()?.session().display_order());
        let filter = tab.file()?.session().filter();

        // Find-results overlay: report the mode plus the query summary a
        // frontend needs for the badge. `path`/`breadcrumbs` stay the tab's
        // real directory — the listing underneath the overlay — and a stale
        // overlay (session gone) degrades to `Directory` until the next
        // `ListWindow` clears it.
        let find_session = if tab.file()?.find_view().is_some() {
            self.find_session()
        } else {
            None
        };
        let listing_kind = if find_session.is_some() {
            ListingKind::FindResults
        } else {
            ListingKind::Directory
        };
        let find_results = find_session.map(|session| {
            let summary = session.summary();
            // Every submitted root, as the dialog's own rows use them; a
            // session started without `find.start` criteria has just its
            // one walk root.
            let roots: Vec<String> = session
                .submitted()
                .map(|submitted| {
                    submitted
                        .roots
                        .iter()
                        .map(|root| root.path.text.clone())
                        .collect()
                })
                .filter(|roots: &Vec<String>| !roots.is_empty())
                .unwrap_or_else(|| vec![summary.root.clone()]);
            FindResultsInfo {
                root: summary.root.clone(),
                roots,
                pattern: summary.pattern.clone(),
                total: session.query_window(0, 0).total,
                sorted: fed_sort.is_some(),
            }
        });

        // `provider_kind_at` releases the mount-table lock before returning.
        // Location mapping and label refinement therefore run lock-free with
        // respect to VFS routing.
        let base_kind = self.mounts.provider_kind_at(&path)?;
        let locations = self.pane_chrome_locations(base_kind);
        let mut provider = provider_identity(base_kind, &path, &locations);
        let (mut root, mut root_label) = Self::breadcrumb_origin(&path, &locations);
        let git_revision = tab.git_revision().map(|rev| {
            let relative_path =
                super::git_revision::relative_path_from_mount(&rev.mount_point, &path);
            let label = if rev.requested_ref == rev.short_oid || rev.requested_ref == rev.commit_oid
            {
                format!("Git: {} (read-only)", rev.short_oid)
            } else {
                format!("Git: {} ({})", rev.requested_ref, rev.short_oid)
            };
            provider.label = label;
            root = rev.mount_point.clone();
            root_label =
                if rev.requested_ref == rev.short_oid || rev.requested_ref == rev.commit_oid {
                    rev.short_oid.clone()
                } else {
                    format!("{} ({})", rev.requested_ref, rev.short_oid)
                };
            quickthorn_api::GitRevisionHeader {
                requested_ref: rev.requested_ref.clone(),
                commit_oid: rev.commit_oid.clone(),
                short_oid: rev.short_oid.clone(),
                relative_path,
                read_only: true,
            }
        });

        Ok(PaneChromeSnapshot {
            source_id: Some(find_session.map_or_else(
                || tab.file().map(|file| file.session().source_id()),
                |session| Ok(session.source_id()),
            )?),
            path: VPathRepr::from(path.display()),
            breadcrumbs: breadcrumbs(&path, &root, root_label),
            provider_kind: provider.kind,
            provider_label: provider.label,
            capacity: provider.capacity,
            sort_key: to_api_sort_key(sort_key),
            sort_direction: to_api_sort_direction(sort_direction),
            filter,
            saved_folder: self.cached_saved_folder(tab, listing_kind),
            listing_kind,
            find_results,
            git_revision,
        })
    }

    pub(super) fn folder_tree_locations(&self) -> Vec<crate::Location> {
        self.cached_locations_with_access()
            .into_iter()
            .map(|(location, _)| location)
            .collect()
    }

    pub(super) fn pane_chrome_locations(&self, base_kind: VfsProviderKind) -> Vec<crate::Location> {
        match base_kind {
            VfsProviderKind::Local => {
                let mut all = self.cached_drive_locations();
                all.extend(self.remote_locations.values().filter_map(|location| {
                    let share = location.smb_identity.as_ref()?;
                    let space = self.drives.share_capacity(share);
                    Some(crate::Location {
                        total_bytes: space.map(|(total, _)| total),
                        available_bytes: space.map(|(_, available)| available),
                        ..location.clone()
                    })
                }));
                all
            }
            VfsProviderKind::Sftp => self.remote_locations.values().cloned().collect(),
            _ => Vec::new(),
        }
    }

    pub(super) fn breadcrumb_origin(
        path: &VPath,
        locations: &[crate::Location],
    ) -> (VPath, String) {
        longest_prefix_location(locations, path, |_| true)
            .filter(|location| {
                matches!(location.kind, LocationKind::Network | LocationKind::Remote)
            })
            .and_then(|location| {
                let root = VPath::from_os_path(&location.root).ok()?;
                Some((root, location.label.clone()))
            })
            .unwrap_or_else(|| (VPath::root(), "/".into()))
    }
}

fn breadcrumbs(path: &VPath, root: &VPath, label: String) -> Vec<BreadcrumbItem> {
    let mut items = Vec::with_capacity(path.segments().len() + 1);
    items.push(BreadcrumbItem {
        label,
        target: VPathRepr::from(root.display()),
    });

    for depth in root.segments().len() + 1..=path.segments().len() {
        let target = VPath::from_segments(path.segments()[..depth].to_vec());
        items.push(BreadcrumbItem {
            label: path.segments()[depth - 1].display(),
            target: VPathRepr::from(target.display()),
        });
    }
    items
}

#[cfg(test)]
mod saved_folder_tests {
    use super::*;
    use quickthorn_api::{FavoriteRecord, FavoriteTarget, PaneSide};
    use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
    use std::sync::Arc;

    #[test]
    fn saved_chrome_remote_index_uses_connection_id_and_case_and_observes_live_identity() {
        let vp = |text: &str| VPath::parse(text).expect("path");
        let local = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .build()
                .with_kind(VfsProviderKind::Local),
        );
        let mut mounts = quickthorn_vfs::MountTable::new();
        mounts.mount(VPath::root(), local);
        let mut workspace =
            Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
        let remote = Arc::new(
            FakeVfs::builder()
                .dir("/Case")
                .dir("/case")
                .build()
                .with_kind(VfsProviderKind::Sftp),
        );
        for (id, host, root) in [("a", "alpha.test", "/a"), ("b", "beta.test", "/b")] {
            let saved = crate::SavedConnection {
                id: id.into(),
                nickname: "Same display".into(),
                kind: crate::ConnectionKind::Sftp,
                host: host.into(),
                port: 22,
                username: "user".into(),
                remote_root: Some("/".into()),
                share: None,
                auto_reconnect: false,
                auth: Default::default(),
            };
            workspace
                .folder_work
                .connections
                .lock()
                .expect("connections")
                .push(saved.clone());
            workspace
                .register_remote(
                    crate::Location {
                        id: id.into(),
                        label: "Same display".into(),
                        kind: crate::LocationKind::Remote,
                        root: root.into(),
                        total_bytes: None,
                        available_bytes: None,
                        smb_identity: None,
                    },
                    remote.clone(),
                )
                .expect("mount");
            workspace.remote_route_identities.insert(
                id.into(),
                super::super::folder_remotes::saved_identity(&saved, String::new()),
            );
        }
        let directory = tempfile::tempdir().expect("tempdir");
        let store = crate::FavoriteStore::at(directory.path().join("favorites.toml"));
        let make = |id: &str, connection: &str, relative: &str| {
            FavoriteRecord::folder(
                id,
                id,
                FavoriteTarget::SavedConnection {
                    connection_id: connection.into(),
                    relative_path: relative.into(),
                },
            )
        };
        #[derive(serde::Serialize)]
        struct Document {
            version: u32,
            revision: u64,
            favorite: Vec<FavoriteRecord>,
        }
        std::fs::write(
            store.path(),
            toml::to_string(&Document {
                version: 2,
                revision: 1,
                favorite: vec![
                    make("wrong-connection", "b", "Case"),
                    make("right", "a", "Case"),
                    make("lower", "a", "case"),
                ],
            })
            .expect("document"),
        )
        .expect("store");
        workspace
            .attach_hotlist_store(store.clone())
            .expect("attach");
        workspace
            .navigate(PaneSide::Left, vp("/a/Case"))
            .expect("navigate");
        workspace
            .navigate(PaneSide::Right, vp("/a/case"))
            .expect("navigate");
        for side in [PaneSide::Left, PaneSide::Right] {
            let session = workspace
                .column(side)
                .active()
                .file()
                .expect("file")
                .session();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !session.is_complete() && std::time::Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert!(session.is_complete());
        }
        for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
            remote.schedule(FaultRule::delay(op, std::time::Duration::ZERO));
        }
        std::fs::write(store.path(), "broken TOML [").expect("no per-query reread");
        let observe = |workspace: &Workspace, side| {
            serde_json::to_value(
                workspace
                    .pane_chrome(workspace.column(side).active().id())
                    .expect("chrome"),
            )
            .expect("json")["saved_folder"]
                .clone()
        };
        for _ in 0..100 {
            assert_eq!(observe(&workspace, PaneSide::Left)["id"], "right");
            assert_eq!(observe(&workspace, PaneSide::Right)["id"], "lower");
        }
        assert_eq!(
            workspace.favorite_state.index_builds, 1,
            "queries never rebuild the index"
        );
        assert!(remote
            .fault_reports()
            .iter()
            .all(|report| report.calls_seen == 0));
        workspace
            .navigate(PaneSide::Left, vp("/b/Case"))
            .expect("other connection");
        let session = workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !session.is_complete() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
        assert_eq!(
            observe(&workspace, PaneSide::Left)["id"],
            "wrong-connection"
        );
        // Live cache changes must take effect without a favorite revision.
        workspace
            .folder_work
            .connections
            .lock()
            .expect("connections")[1]
            .id = "replacement".into();
        assert!(observe(&workspace, PaneSide::Left).is_null());
        workspace.remote_route_identities.remove("a");
        assert!(
            observe(&workspace, PaneSide::Right).is_null(),
            "nondurable SFTP route"
        );
        // The final navigation has its own real listing; queries do no further work.
        let before = remote.fault_reports();
        for _ in 0..20 {
            assert!(observe(&workspace, PaneSide::Right).is_null());
        }
        assert_eq!(remote.fault_reports(), before);
        assert_eq!(workspace.favorite_state.index_builds, 1);
    }
}
