//! Quick-view overlay on [`Workspace`]: toggle / sync / window queries
//! (Phase 6c). Independent of the F3 [`super::view`] session.

use crate::error::{CoreError, Result};
use crate::viewer::{
    HexWindow, ImageInfo, NavigationState, SearchCriteria, TextSnapshot, TextWindow,
    ViewerOpenOptions, ViewerSession,
};

use super::quick_view_folder::FolderSummaryJob;
use super::Workspace;

impl Workspace {
    /// Whether quick-view mode is enabled (may have no session on a dir cursor).
    pub fn quick_view_enabled(&self) -> bool {
        self.quick_view_enabled
    }

    /// Borrow the quick-view preview session, if any.
    pub fn quick_view_session(&self) -> Option<&ViewerSession> {
        self.quick_view_session.as_ref()
    }

    pub(crate) fn quick_view_refusal(&self) -> Option<&CoreError> {
        self.quick_view_refusal.as_ref()
    }

    pub(super) fn retry_quick_view_after_unlock(&mut self, unlocked: &quickthorn_vfs::VPath) {
        let archive = match &self.quick_view_refusal {
            Some(CoreError::Vfs(
                quickthorn_vfs::VfsError::ArchivePasswordRequired { archive, .. }
                | quickthorn_vfs::VfsError::ArchivePasswordRejected { archive, .. },
            )) => archive,
            _ => return,
        };
        if archive == unlocked {
            self.sync_quick_view();
        }
    }

    /// Flip quick-view mode; sync on enable, clear session on disable.
    ///
    /// Enabling or disabling MUST NOT destroy either pane's listing session.
    ///
    /// Enabling needs a file route: quick view previews the file under the
    /// active cursor, and a catalogue route has no such file. Refused here,
    /// before the flag moves, rather than turned on with an empty session —
    /// `workspace-session`'s "file-only actions are unavailable on Network and
    /// Server routes". Disabling is deliberately NOT guarded: it only clears
    /// state, and a pane that could not turn the preview back off would trap
    /// whoever walked into a catalogue with quick view on.
    pub fn toggle_quick_view(&mut self) -> Result<()> {
        if !self.quick_view_enabled {
            self.column(self.active_side()).active().file()?;
        }
        self.quick_view_enabled = !self.quick_view_enabled;
        self.sync_quick_view();
        Ok(())
    }

    /// Totals of the folder summary walk for the folder under the cursor
    /// (`Query::QuickViewFolder`). Refused when quick view is off or the
    /// cursor is not on a folder.
    pub fn quick_view_folder_summary(&self) -> Result<quickthorn_api::QuickViewFolderSummary> {
        if !self.quick_view_enabled {
            return Err(CoreError::QuickViewDisabled);
        }
        let job = self
            .quick_view_folder
            .as_ref()
            .ok_or(CoreError::NoViewerSession)?;
        let totals = job.totals();
        Ok(quickthorn_api::QuickViewFolderSummary {
            path: quickthorn_api::VPathRepr::from(job.path().display()),
            files: totals.files,
            folders: totals.folders,
            total_bytes: totals.bytes,
            state: totals.state,
        })
    }

    /// The folder under the active listing cursor, when it is a real
    /// subfolder row (not the `..` parent entry, not a find hit).
    fn cursor_folder_path(&self) -> Option<quickthorn_vfs::VPath> {
        if self.active_find_cursor_hit().is_some() {
            return None;
        }
        let tab = self.column(self.active_side()).active().file().ok()?;
        let row = tab.cursor_row_within_epoch()?;
        if !row.is_dir || row.is_parent {
            return None;
        }
        let mut path = tab.path().clone();
        path.push(quickthorn_vfs::VfsName::from(row.name.as_str()));
        Some(path)
    }

    /// Keep the folder summary walk in step with the cursor: an unchanged
    /// folder keeps its running walk (sync runs on every arrival), another
    /// folder replaces it, anything else drops it — dropping cancels.
    fn sync_quick_view_folder(&mut self) {
        let Some(path) = self.cursor_folder_path() else {
            self.quick_view_folder = None;
            return;
        };
        if self
            .quick_view_folder
            .as_ref()
            .is_some_and(|job| job.path() == &path)
        {
            return;
        }
        self.quick_view_folder = None;
        self.quick_view_folder = Some(FolderSummaryJob::spawn(self.vfs_provider(), path));
    }

    /// Refresh the quick-view session from the active cursor path.
    ///
    /// No-op when disabled (and clears any leftover session). Directory /
    /// unreadable cursor clears the session but leaves
    /// [`Self::quick_view_enabled`] true.
    pub fn sync_quick_view(&mut self) {
        // Cancel an in-flight search before opening the replacement. Opening
        // a remote target may block, so the old worker must stop first.
        self.quick_view_session = None;
        self.quick_view_refusal = None;
        self.quick_git.clear();
        if !self.quick_view_enabled {
            self.quick_view_folder = None;
            return;
        }
        self.sync_quick_view_folder();
        let Ok(path) = self.cursor_path() else {
            return;
        };
        let opened = (|| {
            if self.active_tab_in_find_mode() {
                self.ensure_archive_chain_mounted(&path)?;
            }
            let provider = self.vfs_provider();
            if provider.is_online_only(&path) {
                return Err(CoreError::OnlineOnly);
            }
            ViewerSession::open(provider, path, ViewerOpenOptions::default())
        })();
        match opened {
            Ok(session) => self.quick_view_session = Some(session),
            Err(
                error @ (CoreError::Vfs(
                    quickthorn_vfs::VfsError::ArchivePasswordRequired { .. }
                    | quickthorn_vfs::VfsError::ArchivePasswordRejected { .. },
                )
                | CoreError::OnlineOnly),
            ) => {
                self.quick_view_refusal = Some(error);
            }
            Err(_) => {}
        }
    }

    /// Bounded text window over the quick-view session.
    pub fn query_quick_view_text_window(&mut self, offset: u64, len: u32) -> Result<TextWindow> {
        let session = self
            .quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.query_text_window(offset, len)
    }

    pub(crate) fn query_quick_view_text_snapshot(
        &mut self,
        offset: u64,
        len: u32,
    ) -> Result<TextSnapshot> {
        let session = self
            .quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.query_text_snapshot(offset, len)
    }

    /// Bounded hex window over the quick-view session.
    pub fn query_quick_view_hex_window(&mut self, offset: u64, len: u32) -> Result<HexWindow> {
        let session = self
            .quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.query_hex_window(offset, len)
    }

    /// Image metadata for the quick-view session.
    pub fn query_quick_view_image_info(&mut self) -> Result<Option<ImageInfo>> {
        let session = self
            .quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.image_info()
    }

    pub fn start_quick_view_search(
        &mut self,
        criteria: SearchCriteria,
        anchor_line: Option<u64>,
    ) -> Result<()> {
        self.quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .start_search(criteria, anchor_line)
    }

    pub fn search_quick_view_next(&mut self, wrap: bool) -> Result<()> {
        self.quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .search_next(wrap)
    }

    pub fn search_quick_view_previous(&mut self, wrap: bool) -> Result<()> {
        self.quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .search_previous(wrap)
    }

    pub fn clear_quick_view_search(&mut self) -> Result<()> {
        self.quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .clear_search();
        Ok(())
    }

    pub fn goto_quick_view_line(&mut self, line: u64) -> Result<NavigationState> {
        self.quick_view_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .goto_line(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::PaneSide;
    use crate::viewer::ViewerMode;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{
        Capabilities, ListOptions, ListingStream, Metadata, MountTable, ReadHandle, ReadSource,
        VPath, VfsProvider,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};

    fn vp(s: &str) -> VPath {
        VPath::parse(s).expect("valid test path")
    }

    fn mounts(vfs: FakeVfs) -> MountTable {
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        table
    }

    fn wait_listing(session: &crate::session::ListingSession) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "listing never completed");
    }

    fn workspace(vfs: FakeVfs, left: &str, right: &str) -> Workspace {
        let ws = Workspace::new(mounts(vfs), vp(left), vp(right)).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        ws
    }

    fn set_cursor_named(ws: &mut Workspace, name: &str) {
        let side = ws.active_side();
        let tab = ws.column(side).active();
        let total = tab
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, u32::MAX)
            .total;
        let mut found = None;
        for i in 0..total {
            if let Some(id) = tab.file().expect("file fixture").session().id_at(i) {
                if tab
                    .file()
                    .expect("file fixture")
                    .session()
                    .entry(id)
                    .map(|r| r.name)
                    .as_deref()
                    == Some(name)
                {
                    found = Some(id);
                    break;
                }
            }
        }
        let id = found.unwrap_or_else(|| panic!("entry `{name}` not in listing"));
        ws.column_mut(side)
            .active_mut()
            .file_mut()
            .expect("file fixture")
            .set_cursor(Some(id));
    }

    fn listing_still_answers(ws: &Workspace, side: PaneSide) {
        let window = ws
            .column(side)
            .active()
            .file()
            .expect("file fixture")
            .session()
            .query_window(0, 10);
        assert!(
            window.total > 0,
            "{side:?} listing must still answer window queries"
        );
    }

    #[test]
    fn quick_toggle_on_opens_preview_for_cursor_file() {
        let content_a = "alpha-preview\n";
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/a.txt", content_a)
            .file_with_content("/b.txt", "bravo\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "a.txt");

        assert!(!ws.quick_view_enabled());
        assert!(ws.quick_view_session().is_none());

        ws.toggle_quick_view().expect("toggle on");

        assert!(ws.quick_view_enabled());
        assert_eq!(
            ws.quick_view_session().expect("qv session").path(),
            &vp("/a.txt")
        );
        let window = ws.query_quick_view_text_window(0, 5).expect("qv text");
        assert_eq!(window.lines[0].text, content_a.trim_end());
    }

    /// command-registry: `view.quick_toggle` dispatch flips mode (via
    /// registry handler, not a direct method call).
    #[test]
    fn dispatching_view_quick_toggle_flips_enabled_and_opens_preview() {
        use crate::workspace::commands::build_registry;
        use serde_json::json;

        let content = "qv-via-dispatch\n";
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", content)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "notes.txt");
        let registry = build_registry().expect("registry");

        assert!(!ws.quick_view_enabled());
        registry
            .dispatch(&mut ws, "view.quick_toggle", json!(null))
            .expect("view.quick_toggle on");
        assert!(ws.quick_view_enabled());
        assert_eq!(
            ws.quick_view_session().expect("qv").path(),
            &vp("/notes.txt")
        );
        let window = ws.query_quick_view_text_window(0, 5).expect("qv text");
        assert_eq!(window.lines[0].text, content.trim_end());

        registry
            .dispatch(&mut ws, "view.quick_toggle", json!(null))
            .expect("view.quick_toggle off");
        assert!(!ws.quick_view_enabled());
        assert!(ws.quick_view_session().is_none());
    }

    #[test]
    fn quick_toggle_off_clears_preview_and_keeps_listings() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "hello\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "notes.txt");

        ws.toggle_quick_view().expect("on");
        assert!(ws.quick_view_session().is_some());

        ws.toggle_quick_view().expect("off");

        assert!(!ws.quick_view_enabled());
        assert!(ws.quick_view_session().is_none());
        let err = ws
            .query_quick_view_text_window(0, 1)
            .expect_err("no qv session");
        assert!(matches!(err, CoreError::NoViewerSession));
        listing_still_answers(&ws, PaneSide::Left);
        listing_still_answers(&ws, PaneSide::Right);
    }

    fn wait_folder_summary(ws: &Workspace) -> quickthorn_api::QuickViewFolderSummary {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let summary = ws.quick_view_folder_summary().expect("folder summary");
            if summary.state != quickthorn_api::FolderSummaryState::Counting
                || Instant::now() >= deadline
            {
                return summary;
            }
            std::thread::yield_now();
        }
    }

    /// UX-28: quick view on a folder summarizes it instead of showing
    /// nothing; moving to a file drops the summary, and the folder query
    /// answers through the production dispatch path.
    #[test]
    fn quick_view_on_a_folder_reports_a_recursive_summary() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/docs")
            .file_with_content("/docs/a.txt", "12345")
            .dir("/docs/img")
            .file_with_content("/docs/img/b.png", "123")
            .file_with_content("/readme.txt", "hi\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "docs");
        ws.toggle_quick_view().expect("toggle on dir");

        let summary = wait_folder_summary(&ws);
        assert_eq!(summary.path.as_str(), "/docs");
        assert_eq!(summary.state, quickthorn_api::FolderSummaryState::Complete);
        assert_eq!(
            (summary.files, summary.folders, summary.total_bytes),
            (2, 1, 8)
        );

        let registry = crate::workspace::commands::build_registry().expect("registry");
        let answer = crate::handle_query(
            Some(&mut ws),
            &registry,
            &crate::default_keymap().expect("keymap"),
            quickthorn_api::Query::QuickViewFolder,
        )
        .expect("QuickViewFolder query");
        assert!(matches!(
            answer,
            quickthorn_api::QueryResult::QuickViewFolder(ref wire) if wire.total_bytes == 8
        ));

        set_cursor_named(&mut ws, "readme.txt");
        ws.sync_quick_view();
        assert!(matches!(
            ws.quick_view_folder_summary(),
            Err(CoreError::NoViewerSession)
        ));

        set_cursor_named(&mut ws, "docs");
        ws.sync_quick_view();
        ws.toggle_quick_view().expect("off");
        assert!(matches!(
            ws.quick_view_folder_summary(),
            Err(CoreError::QuickViewDisabled)
        ));
    }

    #[test]
    fn quick_view_directory_cursor_stays_enabled_without_session() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/docs")
            .file_with_content("/readme.txt", "hi\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "docs");

        ws.toggle_quick_view().expect("toggle on dir");

        assert!(ws.quick_view_enabled());
        assert!(
            ws.quick_view_session().is_none(),
            "directory must not open a file preview session"
        );
        let err = ws
            .query_quick_view_text_window(0, 1)
            .expect_err("no preview");
        assert!(matches!(err, CoreError::NoViewerSession));
    }

    #[test]
    fn quick_view_says_a_file_is_online_only_and_reads_nothing_until_f3() {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .file_with_content("/cloud.txt", "far away\n")
                .file_with_content("/here.txt", "near\n")
                .online_only("/cloud.txt")
                .build(),
        );
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::clone(&vfs) as _);
        let mut ws = Workspace::new(table, vp("/"), vp("/")).expect("workspace");
        for side in [PaneSide::Left, PaneSide::Right] {
            wait_listing(ws.column(side).active().file().expect("file").session());
        }
        set_cursor_named(&mut ws, "cloud.txt");
        ws.toggle_quick_view().expect("toggle on");

        assert!(ws.quick_view_session().is_none());
        assert!(matches!(
            ws.quick_view_refusal(),
            Some(CoreError::OnlineOnly)
        ));
        assert_eq!(vfs.call_count(quickthorn_testkit::OpKind::Read), 0);

        // F3 is asked for, so it reads the file.
        let session = ViewerSession::open(
            ws.vfs_provider(),
            vp("/cloud.txt"),
            ViewerOpenOptions::default(),
        );
        assert!(session.is_ok());

        set_cursor_named(&mut ws, "here.txt");
        ws.sync_quick_view();
        assert!(ws.quick_view_session().is_some());
        assert!(ws.quick_view_refusal().is_none());
    }

    #[test]
    fn quick_view_cursor_sync_refreshes_preview_to_new_file() {
        let content_a = "file-A-body\n";
        let content_b = "file-B-body\n";
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/a.txt", content_a)
            .file_with_content("/b.txt", content_b)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "a.txt");
        ws.toggle_quick_view().expect("on");

        let window_a = ws.query_quick_view_text_window(0, 5).expect("a");
        assert_eq!(window_a.lines[0].text, content_a.trim_end());

        set_cursor_named(&mut ws, "b.txt");
        ws.sync_quick_view();

        assert!(ws.quick_view_enabled());
        assert_eq!(ws.quick_view_session().expect("qv").path(), &vp("/b.txt"));
        let window_b = ws.query_quick_view_text_window(0, 5).expect("b");
        assert_eq!(window_b.lines[0].text, content_b.trim_end());
    }

    /// Cursor mutation through the registry must refresh QV without a
    /// manual `sync_quick_view` — the production hook under test.
    #[test]
    fn dispatching_cursor_down_while_quick_view_on_refreshes_preview() {
        use crate::workspace::commands::build_registry;
        use serde_json::json;

        let content_a = "alpha-live-sync\n";
        let content_b = "bravo-live-sync\n";
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/a.txt", content_a)
            .file_with_content("/b.txt", content_b)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "a.txt");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.quick_toggle", json!(null))
            .expect("view.quick_toggle on");
        let window_a = ws.query_quick_view_text_window(0, 5).expect("qv a");
        assert_eq!(window_a.lines[0].text, content_a.trim_end());
        assert_eq!(ws.quick_view_session().expect("qv").path(), &vp("/a.txt"));

        // No manual sync — cursor.down must hook sync_quick_view itself.
        registry
            .dispatch(&mut ws, "cursor.down", json!(null))
            .expect("cursor.down");

        assert!(ws.quick_view_enabled());
        assert_eq!(
            ws.quick_view_session().expect("qv after down").path(),
            &vp("/b.txt")
        );
        let window_b = ws.query_quick_view_text_window(0, 5).expect("qv b");
        assert_eq!(window_b.lines[0].text, content_b.trim_end());
    }

    /// With QV disabled, cursor moves must not open a preview session.
    #[test]
    fn dispatching_cursor_down_while_quick_view_off_leaves_no_session() {
        use crate::workspace::commands::build_registry;
        use serde_json::json;

        let content_a = "stay-off-a\n";
        let content_b = "stay-off-b\n";
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/a.txt", content_a)
            .file_with_content("/b.txt", content_b)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "a.txt");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.quick_toggle", json!(null))
            .expect("qv on");
        assert!(ws.quick_view_session().is_some());
        registry
            .dispatch(&mut ws, "view.quick_toggle", json!(null))
            .expect("qv off");
        assert!(!ws.quick_view_enabled());
        assert!(ws.quick_view_session().is_none());

        registry
            .dispatch(&mut ws, "cursor.down", json!(null))
            .expect("cursor.down while off");

        assert!(!ws.quick_view_enabled());
        assert!(
            ws.quick_view_session().is_none(),
            "cursor move with QV off must not open a preview"
        );
        let err = ws
            .query_quick_view_text_window(0, 1)
            .expect_err("no qv session");
        assert!(matches!(err, CoreError::NoViewerSession));
    }

    /// Regression: `navigate_tab` (via `nav.parent`) clears the cursor but
    /// must also sync quick-view so a stale file preview does not survive.
    #[test]
    fn nav_parent_while_quick_view_on_clears_stale_session() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/docs")
            .file_with_content("/docs/notes.txt", "preview-me\n")
            .build();
        let mut ws = workspace(vfs, "/docs", "/");
        set_cursor_named(&mut ws, "notes.txt");
        ws.toggle_quick_view().expect("qv on");
        assert!(ws.quick_view_enabled());
        assert!(ws.quick_view_session().is_some());

        ws.parent().expect("nav.parent");

        assert!(
            ws.quick_view_enabled(),
            "parent must leave quick-view mode enabled"
        );
        assert!(
            ws.quick_view_session().is_none(),
            "parent must clear the stale quick-view session"
        );
        let err = ws
            .query_quick_view_text_window(0, 1)
            .expect_err("no qv session after parent");
        assert!(matches!(err, CoreError::NoViewerSession));
    }

    #[test]
    fn quick_view_and_f3_viewer_are_independent() {
        let qv_body = "quick-view-file\n";
        let f3_body = "f3-viewer-file\n";
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/qv.txt", qv_body)
            .file_with_content("/f3.txt", f3_body)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "qv.txt");
        ws.toggle_quick_view().expect("qv on");

        ws.open_view(Some(vp("/f3.txt")), Some(ViewerMode::Text), None)
            .expect("f3 open");

        assert!(ws.quick_view_enabled());
        assert!(ws.quick_view_session().is_some());
        assert!(ws.viewer_session().is_some());
        assert_eq!(ws.quick_view_session().expect("qv").path(), &vp("/qv.txt"));
        assert_eq!(ws.viewer_session().expect("f3").path(), &vp("/f3.txt"));

        let qv_window = ws.query_quick_view_text_window(0, 5).expect("qv");
        assert_eq!(qv_window.lines[0].text, qv_body.trim_end());
        let f3_window = ws.query_view_text_window(0, 5).expect("f3");
        assert_eq!(f3_window.lines[0].text, f3_body.trim_end());

        ws.close_view().expect("close f3");

        assert!(ws.viewer_session().is_none());
        assert!(ws.quick_view_enabled());
        assert_eq!(
            ws.quick_view_session()
                .expect("qv survives f3 close")
                .path(),
            &vp("/qv.txt")
        );
        let still = ws.query_quick_view_text_window(0, 5).expect("qv after f3");
        assert_eq!(still.lines[0].text, qv_body.trim_end());
    }

    #[test]
    fn viewer_session_search_workspace_targets_and_quick_retarget_are_independent() {
        let qv_body = "quick needle\n";
        let next_body = "replacement\n";
        let f3_body = "f3 needle\n";
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/qv.txt", qv_body)
            .file_with_content("/next.txt", next_body)
            .file_with_content("/f3.txt", f3_body)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "qv.txt");
        ws.toggle_quick_view().expect("qv on");
        ws.open_view(Some(vp("/f3.txt")), Some(ViewerMode::Text), None)
            .expect("f3 open");

        ws.start_view_search(
            crate::viewer::SearchCriteria {
                needle: "f3".to_owned(),
                match_case: true,
                regex: false,
            },
            None,
        )
        .expect("f3 search");
        ws.start_quick_view_search(
            crate::viewer::SearchCriteria {
                needle: "quick".to_owned(),
                match_case: true,
                regex: false,
            },
            None,
        )
        .expect("qv search");

        let deadline = Instant::now() + Duration::from_secs(5);
        while (ws
            .viewer_session()
            .and_then(ViewerSession::search_state)
            .is_some_and(|state| state.phase == crate::viewer::SearchPhase::Searching)
            || ws
                .quick_view_session()
                .and_then(ViewerSession::search_state)
                .is_some_and(|state| state.phase == crate::viewer::SearchPhase::Searching))
            && Instant::now() < deadline
        {
            std::thread::yield_now();
        }
        assert_eq!(
            ws.viewer_session()
                .and_then(ViewerSession::search_state)
                .expect("f3 state")
                .criteria
                .needle,
            "f3"
        );
        assert_eq!(
            ws.quick_view_session()
                .and_then(ViewerSession::search_state)
                .expect("qv state")
                .criteria
                .needle,
            "quick"
        );

        let f3_before = ws
            .viewer_session()
            .and_then(ViewerSession::navigation_state);
        let quick_navigation = ws.goto_quick_view_line(1).expect("qv goto");
        assert_eq!(quick_navigation.target_line, 0);
        assert_eq!(
            ws.viewer_session()
                .and_then(ViewerSession::navigation_state),
            f3_before
        );

        set_cursor_named(&mut ws, "next.txt");
        ws.sync_quick_view();
        assert_eq!(
            ws.quick_view_session().expect("retargeted").path(),
            &vp("/next.txt")
        );
        assert!(
            ws.quick_view_session()
                .and_then(ViewerSession::search_state)
                .is_none(),
            "retarget has no stale search state"
        );
        assert_eq!(
            ws.viewer_session()
                .and_then(ViewerSession::search_state)
                .expect("f3 survives")
                .criteria
                .needle,
            "f3"
        );
    }

    #[test]
    fn viewer_session_search_quick_retarget_cancels_inflight_a_before_b_open() {
        let inner = Arc::new(
            FakeVfs::builder()
                .dir("/")
                .file_with_content("/a.txt", "xxxxold needle\n")
                .file_with_content("/b.txt", "replacement\n")
                .build(),
        );
        let control = Arc::new(RetargetReadControl::default());
        let provider = Arc::new(RetargetProvider {
            inner,
            control: Arc::clone(&control),
            arm_a_read: AtomicBool::new(false),
        });
        let mut table = MountTable::new();
        table.mount(
            VPath::from_segments(Vec::new()),
            Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>,
        );
        let mut ws = Workspace::new(table, vp("/"), vp("/")).expect("workspace");
        wait_listing(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        wait_listing(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .session(),
        );
        set_cursor_named(&mut ws, "a.txt");
        ws.toggle_quick_view().expect("quick view on A");

        provider.arm_a_read.store(true, Ordering::SeqCst);
        ws.start_quick_view_search(
            crate::viewer::SearchCriteria {
                needle: "old needle".to_owned(),
                match_case: true,
                regex: false,
            },
            None,
        )
        .expect("A search starts");
        control.wait_until_first_read();

        set_cursor_named(&mut ws, "b.txt");
        ws.sync_quick_view();

        assert_eq!(
            ws.quick_view_session().expect("B session").path(),
            &vp("/b.txt")
        );
        assert!(
            ws.quick_view_session()
                .and_then(ViewerSession::search_state)
                .is_none(),
            "A's state cannot land in B"
        );
        assert_eq!(
            control.read_calls(),
            1,
            "A must be cancelled before it can request a second chunk"
        );
    }

    struct RetargetProvider {
        inner: Arc<FakeVfs>,
        control: Arc<RetargetReadControl>,
        arm_a_read: AtomicBool,
    }

    impl VfsProvider for RetargetProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }

        fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            self.inner.list(path, opts)
        }

        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
            if path == &vp("/b.txt") && self.control.first_read_entered() {
                self.control.release_and_wait_for_worker();
            }
            self.inner.metadata(path)
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            let inner = self.inner.read(path)?;
            if path == &vp("/a.txt") && self.arm_a_read.swap(false, Ordering::SeqCst) {
                Ok(ReadHandle::new(Box::new(RetargetReadSource {
                    inner,
                    control: Arc::clone(&self.control),
                    calls: 0,
                })))
            } else {
                Ok(inner)
            }
        }
    }

    struct RetargetReadSource {
        inner: ReadHandle,
        control: Arc<RetargetReadControl>,
        calls: usize,
    }

    impl ReadSource for RetargetReadSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            self.calls += 1;
            self.control.enter_read(self.calls);
            let cap = if self.calls == 1 { 4 } else { buf.len() };
            self.inner.read(&mut buf[..cap])
        }
    }

    impl Drop for RetargetReadSource {
        fn drop(&mut self) {
            self.control.worker_dropped();
        }
    }

    #[derive(Default)]
    struct RetargetReadControl {
        state: Mutex<RetargetReadState>,
        changed: Condvar,
    }

    #[derive(Default)]
    struct RetargetReadState {
        first_read_entered: bool,
        released: bool,
        read_calls: usize,
        worker_dropped: bool,
    }

    impl RetargetReadControl {
        fn enter_read(&self, call: usize) {
            let mut state = lock_or_recover(&self.state);
            state.read_calls = call;
            if call == 1 {
                state.first_read_entered = true;
                self.changed.notify_all();
                while !state.released {
                    state = self
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            } else {
                self.changed.notify_all();
            }
        }

        fn first_read_entered(&self) -> bool {
            lock_or_recover(&self.state).first_read_entered
        }

        fn wait_until_first_read(&self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut state = lock_or_recover(&self.state);
            while !state.first_read_entered {
                let now = Instant::now();
                assert!(now < deadline, "A worker did not enter its blocked read");
                let result = self
                    .changed
                    .wait_timeout(state, deadline.saturating_duration_since(now));
                let (next, _) = result.unwrap_or_else(PoisonError::into_inner);
                state = next;
            }
        }

        fn release_and_wait_for_worker(&self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut state = lock_or_recover(&self.state);
            state.released = true;
            self.changed.notify_all();
            while state.read_calls < 2 && !state.worker_dropped {
                let now = Instant::now();
                assert!(now < deadline, "A worker did not resume after release");
                let result = self
                    .changed
                    .wait_timeout(state, deadline.saturating_duration_since(now));
                let (next, _) = result.unwrap_or_else(PoisonError::into_inner);
                state = next;
            }
        }

        fn worker_dropped(&self) {
            let mut state = lock_or_recover(&self.state);
            state.worker_dropped = true;
            self.changed.notify_all();
        }

        fn read_calls(&self) -> usize {
            lock_or_recover(&self.state).read_calls
        }
    }

    fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
