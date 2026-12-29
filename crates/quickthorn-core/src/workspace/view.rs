//! Active [`ViewerSession`] on [`Workspace`]: open / close / mode /
//! goto / window queries (Phase 6 internal viewer).

use quickthorn_vfs::VPath;

use crate::error::{CoreError, Result};
use crate::find::FindHit;
use crate::viewer::{
    DocumentPreview, HexWindow, ImageInfo, MarkdownPreview, NavigationState, ResolvedMode,
    SearchCriteria, TableWindow, TextSnapshot, TextWindow, ViewerMode, ViewerOpenOptions,
    ViewerSession,
};

use super::Workspace;

impl Workspace {
    /// Whether an existing PDF request still needs to settle.
    pub fn pdf_preview_pending(&mut self) -> bool {
        let full = self
            .viewer_session
            .as_mut()
            .is_some_and(ViewerSession::pdf_preview_pending);
        let quick = self
            .quick_view_session
            .as_mut()
            .is_some_and(ViewerSession::pdf_preview_pending);
        full || quick
    }

    pub(crate) fn document_viewer_mut(
        &mut self,
        target: quickthorn_api::ViewTarget,
    ) -> Result<&mut ViewerSession> {
        let viewer = match target {
            quickthorn_api::ViewTarget::View => &mut self.viewer_session,
            quickthorn_api::ViewTarget::QuickView => {
                if !self.quick_view_enabled() {
                    return Err(CoreError::QuickViewDisabled);
                }
                if self.quick_view_session().is_none() {
                    self.apply_pending_session_rebinds();
                }
                &mut self.quick_view_session
            }
        };
        viewer.as_mut().ok_or(CoreError::NoViewerSession)
    }

    /// Borrow the active viewer session, if any.
    pub fn viewer_session(&self) -> Option<&ViewerSession> {
        self.viewer_session.as_ref()
    }

    /// Window offset last set by [`Self::goto_view`] (defaults to 0 on open).
    pub fn viewer_offset(&self) -> u64 {
        self.viewer_offset
    }

    /// `view.open`: replace any prior session with a new one for `path`.
    ///
    /// `path` omitted → active pane cursor file ([`Self::cursor_path`]).
    /// Directories are refused by [`ViewerSession::open`].
    ///
    /// An omitted `mode` uses text mode for a line target, and otherwise
    /// uses the attached settings store's configured default. A caller
    /// cannot ask to jump to an explicit line in hex mode.
    pub fn open_view(
        &mut self,
        path: Option<VPath>,
        mode: Option<ViewerMode>,
        line: Option<u64>,
    ) -> Result<()> {
        self.open_view_at(path, mode, line, None)
    }

    pub(super) fn open_view_at(
        &mut self,
        path: Option<VPath>,
        mode: Option<ViewerMode>,
        line: Option<u64>,
        find_hit: Option<FindHit>,
    ) -> Result<()> {
        self.active_tab().file()?;
        let explicit_line = line.is_some();
        if explicit_line && mode == Some(ViewerMode::Hex) {
            return Err(CoreError::InvalidArguments {
                id: "view.open".into(),
                message: "line requires text mode and cannot be used with hex mode".into(),
            });
        }
        let from_find_dialog = find_hit.is_some();
        let (path, line) = match (find_hit, path) {
            (Some(hit), _) => (hit.path, line.or(hit.match_line)),
            (None, Some(path)) => (path, line),
            (None, None) => {
                let line = line.or_else(|| {
                    self.active_find_cursor_hit()
                        .flatten()
                        .and_then(|hit| hit.match_line)
                });
                (self.cursor_path()?, line)
            }
        };
        let mounted = if from_find_dialog || line.is_some() || self.active_tab_in_find_mode() {
            self.ensure_archive_chain_mounted(&path)?
        } else {
            Vec::new()
        };
        let mode = match mode {
            Some(mode) => mode,
            None if line.is_some() => ViewerMode::Text,
            None => self.configured_default_viewer_mode(),
        };
        let opened = (|| {
            let mut session = ViewerSession::open(
                self.vfs_provider(),
                path,
                ViewerOpenOptions {
                    mode,
                    ..ViewerOpenOptions::default()
                },
            )?;
            let mut offset = 0;
            if let Some(line) =
                line.filter(|_| explicit_line || session.mode() == ResolvedMode::Text)
            {
                match session.goto_line(line) {
                    Ok(navigation) => offset = navigation.target_line,
                    // A stale Find hit opens at the start of the current file.
                    Err(CoreError::ViewerLineOutOfRange { .. }) if !explicit_line => {}
                    Err(error) => return Err(error),
                }
            }
            Ok((session, offset))
        })();
        let (session, offset) = match opened {
            Ok(pair) => pair,
            Err(error) => {
                self.rollback_archive_mounts(&mounted);
                return Err(error);
            }
        };
        self.viewer_session = Some(session);
        self.git_history.forget_viewed();
        self.viewer_offset = offset;
        Ok(())
    }

    /// `[viewer] default_mode` from the workspace's ATTACHED settings store,
    /// mapped onto [`ViewerMode`] — never a global default path (see this
    /// module's sibling reads, e.g. `edit.rs`'s `file.edit`, for why). No
    /// store attached, or an unreadable/corrupt file, soft-fails to
    /// [`ViewerMode::Auto`] (today's behavior, unchanged) — `view.open` is
    /// not the surface that exists to report a broken settings file;
    /// `Query::Settings` is.
    pub(super) fn configured_default_viewer_mode(&self) -> ViewerMode {
        self.settings_store()
            .and_then(|store| store.load().ok())
            .map(|settings| match settings.viewer.default_mode {
                crate::ViewerDefaultMode::Auto => ViewerMode::Auto,
                crate::ViewerDefaultMode::Text => ViewerMode::Text,
                crate::ViewerDefaultMode::Hex => ViewerMode::Hex,
            })
            .unwrap_or(ViewerMode::Auto)
    }

    /// `view.close`: drop the active session. Error when none.
    pub fn close_view(&mut self) -> Result<()> {
        if self.viewer_session.take().is_none() {
            return Err(CoreError::NoViewerSession);
        }
        // The temporary file of a "view at commit" goes with its viewer.
        self.git_history.forget_viewed();
        self.viewer_offset = 0;
        self.prune_unused_archive_mounts();
        Ok(())
    }

    /// `view.set_mode`: switch display mode on the open session.
    pub fn set_view_mode(&mut self, mode: ViewerMode) -> Result<()> {
        let session = self
            .viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.set_mode(mode)
    }

    /// `view.goto`: set the scripting window offset (text line / hex row index).
    pub fn goto_view(&mut self, offset: u64) -> Result<()> {
        if self.viewer_session.is_none() {
            return Err(CoreError::NoViewerSession);
        }
        self.viewer_offset = offset;
        Ok(())
    }

    /// Bounded text window over the active viewer (CLI / e2e surface).
    pub fn query_view_text_window(&mut self, offset: u64, len: u32) -> Result<TextWindow> {
        let session = self
            .viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.query_text_window(offset, len)
    }

    /// Structured Markdown for the active viewer or a raw-text fallback reason.
    pub fn query_view_markdown_preview(&self) -> Result<DocumentPreview<MarkdownPreview>> {
        self.viewer_session
            .as_ref()
            .ok_or(CoreError::NoViewerSession)?
            .query_markdown_preview()
    }

    /// Delimited records and columns from the active viewer.
    pub fn query_view_table_window(
        &mut self,
        row_offset: u64,
        row_len: u32,
        column_offset: u32,
        column_len: u32,
    ) -> Result<DocumentPreview<TableWindow>> {
        self.viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .query_table_window(row_offset, row_len, column_offset, column_len)
    }

    pub(crate) fn query_view_text_snapshot(
        &mut self,
        offset: u64,
        len: u32,
    ) -> Result<TextSnapshot> {
        let session = self
            .viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.query_text_snapshot(offset, len)
    }

    /// Bounded hex window over the active viewer.
    pub fn query_view_hex_window(&mut self, offset: u64, len: u32) -> Result<HexWindow> {
        let session = self
            .viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.query_hex_window(offset, len)
    }

    /// Image metadata (+ optional preview) for the active viewer.
    pub fn query_view_image_info(&mut self) -> Result<Option<ImageInfo>> {
        let session = self
            .viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?;
        session.image_info()
    }

    pub fn start_view_search(
        &mut self,
        criteria: SearchCriteria,
        anchor_line: Option<u64>,
    ) -> Result<()> {
        self.viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .start_search(criteria, anchor_line)
    }

    pub fn search_view_next(&mut self, wrap: bool) -> Result<()> {
        self.viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .search_next(wrap)
    }

    pub fn search_view_previous(&mut self, wrap: bool) -> Result<()> {
        self.viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .search_previous(wrap)
    }

    pub fn clear_view_search(&mut self) -> Result<()> {
        self.viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .clear_search();
        Ok(())
    }

    pub fn goto_view_line(&mut self, line: u64) -> Result<NavigationState> {
        self.viewer_session
            .as_mut()
            .ok_or(CoreError::NoViewerSession)?
            .goto_line(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::PaneSide;
    use crate::viewer::ResolvedMode;
    use crate::workspace::commands::build_registry;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::MountTable;
    use serde_json::json;
    use std::sync::Arc;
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

    #[test]
    fn open_with_path_activates_viewer_and_text_window() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "hello\nworld\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.open", json!({ "path": "/notes.txt" }))
            .expect("view.open");

        assert!(ws.viewer_session().is_some());
        assert_eq!(
            ws.viewer_session().expect("session").mode(),
            ResolvedMode::Text
        );
        let window = ws.query_view_text_window(0, 10).expect("text");
        assert_eq!(window.lines.len(), 2);
        assert_eq!(window.lines[0].text, "hello");
        assert_eq!(window.lines[1].text, "world");
    }

    #[test]
    fn open_without_path_uses_active_cursor_file() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/cursor.txt", "from-cursor\n")
            .file_with_content("/other.txt", "other\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "cursor.txt");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.open", json!({}))
            .expect("view.open from cursor");

        assert_eq!(
            ws.viewer_session().expect("session").path(),
            &vp("/cursor.txt")
        );
        let window = ws.query_view_text_window(0, 5).expect("text");
        assert_eq!(window.lines[0].text, "from-cursor");
    }

    #[test]
    fn open_with_null_args_matches_f3_keymap_chord() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "f3\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        set_cursor_named(&mut ws, "notes.txt");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.open", serde_json::Value::Null)
            .expect("F3-style null args");

        assert_eq!(
            ws.viewer_session().expect("session").path(),
            &vp("/notes.txt")
        );
    }

    #[test]
    fn open_directory_is_refused() {
        let vfs = FakeVfs::builder().dir("/").dir("/docs").build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        let err = registry
            .dispatch(&mut ws, "view.open", json!({ "path": "/docs" }))
            .expect_err("directory");
        assert!(
            matches!(
                err,
                CoreError::Vfs(quickthorn_vfs::VfsError::IsADirectory { .. })
            ),
            "got {err:?}"
        );
        assert!(ws.viewer_session().is_none());
    }

    #[test]
    fn close_clears_session_and_queries_fail() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/a.txt", "x\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.open", json!({ "path": "/a.txt" }))
            .expect("open");
        registry
            .dispatch(&mut ws, "view.close", json!(null))
            .expect("close");

        assert!(ws.viewer_session().is_none());
        let err = ws.query_view_text_window(0, 1).expect_err("no session");
        assert!(matches!(err, CoreError::NoViewerSession));
    }

    #[test]
    fn set_mode_to_hex_then_hex_window() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/bin.dat", b"ABC".as_slice())
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.open", json!({ "path": "/bin.dat" }))
            .expect("open");
        registry
            .dispatch(&mut ws, "view.set_mode", json!({ "mode": "hex" }))
            .expect("set_mode");

        assert_eq!(
            ws.viewer_session().expect("session").mode(),
            ResolvedMode::Hex
        );
        let window = ws.query_view_hex_window(0, 1).expect("hex");
        assert_eq!(window.rows.len(), 1);
        assert!(window.rows[0].ascii.contains('A'));
    }

    #[test]
    fn goto_and_window_paging() {
        let body = (0..20)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/many.txt", body)
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.open", json!({ "path": "/many.txt" }))
            .expect("open");

        let page0 = ws.query_view_text_window(0, 5).expect("page0");
        assert_eq!(page0.lines.len(), 5);
        assert_eq!(page0.lines[0].text, "line0");
        assert_eq!(page0.lines[4].text, "line4");

        registry
            .dispatch(&mut ws, "view.goto", json!({ "offset": 5 }))
            .expect("goto");
        assert_eq!(ws.viewer_offset(), 5);

        let page1 = ws
            .query_view_text_window(ws.viewer_offset(), 5)
            .expect("page1");
        assert_eq!(page1.lines.len(), 5);
        assert_eq!(page1.lines[0].text, "line5");
        assert_eq!(page1.lines[4].text, "line9");
    }

    #[test]
    fn close_set_mode_goto_without_session_are_typed_errors() {
        let vfs = FakeVfs::builder().dir("/").build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        for (id, args) in [
            ("view.close", json!(null)),
            ("view.set_mode", json!({ "mode": "text" })),
            ("view.goto", json!({ "offset": 0 })),
        ] {
            let err = registry
                .dispatch(&mut ws, id, args)
                .expect_err("no session");
            assert!(
                matches!(err, CoreError::NoViewerSession),
                "{id}: got {err:?}"
            );
        }
    }

    /// internal-viewer spec: no `mode` on `view.open` opens in the
    /// configured `[viewer] default_mode` — a text file forced to Hex is a
    /// discriminating fixture (Auto detection would have picked Text for
    /// this content, so landing on Hex proves the configured value actually
    /// won, not just that resolution ran).
    #[test]
    fn open_without_mode_applies_the_configured_default_mode() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "hello\nworld\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let settings = crate::Settings {
            viewer: crate::ViewerSettings {
                default_mode: crate::ViewerDefaultMode::Hex,
                wrap_f3: false,
                wrap_quick_view: false,
                maximized_f3: false,
            },
            ..Default::default()
        };
        settings_store.save(&settings).expect("seed settings");
        ws.set_settings_store(settings_store);

        let registry = build_registry().expect("registry");
        registry
            .dispatch(&mut ws, "view.open", json!({ "path": "/notes.txt" }))
            .expect("view.open with no mode");

        assert_eq!(
            ws.viewer_session().expect("session").mode(),
            ResolvedMode::Hex,
            "absent mode must apply the configured default, not auto-detect"
        );
    }

    /// An explicit mode on the command always wins over the configured
    /// default — fixture picks a configured default (Hex) that differs from
    /// the explicit mode (Text) so a passing assertion proves the explicit
    /// choice actually won.
    #[test]
    fn open_with_explicit_mode_wins_over_the_configured_default() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "hello\nworld\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");

        let settings_dir = tempfile::tempdir().expect("settings dir");
        let settings_store = crate::SettingsStore::at(settings_dir.path().join("settings.toml"));
        let settings = crate::Settings {
            viewer: crate::ViewerSettings {
                default_mode: crate::ViewerDefaultMode::Hex,
                wrap_f3: false,
                wrap_quick_view: false,
                maximized_f3: false,
            },
            ..Default::default()
        };
        settings_store.save(&settings).expect("seed settings");
        ws.set_settings_store(settings_store);

        let registry = build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "view.open",
                json!({ "path": "/notes.txt", "mode": "text" }),
            )
            .expect("view.open with explicit mode");

        assert_eq!(
            ws.viewer_session().expect("session").mode(),
            ResolvedMode::Text,
            "an explicit mode must win over the configured default"
        );
    }

    /// No settings store attached keeps today's automatic detection —
    /// absent configuration is not the same as a configured Auto.
    #[test]
    fn open_without_mode_and_no_settings_store_keeps_automatic_detection() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/notes.txt", "hello\nworld\n")
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(&mut ws, "view.open", json!({ "path": "/notes.txt" }))
            .expect("view.open with no mode, no store");

        assert_eq!(
            ws.viewer_session().expect("session").mode(),
            ResolvedMode::Text,
            "no settings store attached must keep automatic detection"
        );
    }

    #[test]
    fn open_with_explicit_hex_mode() {
        let vfs = FakeVfs::builder()
            .dir("/")
            .file_with_content("/x.bin", b"Hi".as_slice())
            .build();
        let mut ws = workspace(vfs, "/", "/");
        let registry = build_registry().expect("registry");

        registry
            .dispatch(
                &mut ws,
                "view.open",
                json!({ "path": "/x.bin", "mode": "hex" }),
            )
            .expect("open hex");
        assert_eq!(
            ws.viewer_session().expect("session").mode(),
            ResolvedMode::Hex
        );
    }
}
