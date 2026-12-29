use quickthorn_api::{
    CapturedFolderPane, PaneSide, TabId, TreeCursorArgs, TreeCursorMove, TreeNodeArgs,
    TreeOpenArgs, TreeOpenTarget,
};
use quickthorn_vfs::{VPath, VfsError};

use crate::command::{CommandId, NoArgs, Registry};
use crate::folder_tree::{FolderTree, TreeViewId, TreeViewStatus};
use crate::{CoreError, Result, Workspace};

pub use quickthorn_api::FolderTreeLayout;

pub(super) fn attach(registry: &mut Registry<Workspace>) -> Result<()> {
    registry.attach_handler(CommandId::new("tree.panel_cycle"), |ws, NoArgs| {
        let next = match ws.folder_tree_layout {
            FolderTreeLayout::Off => FolderTreeLayout::Shared,
            FolderTreeLayout::Shared => FolderTreeLayout::PerPane,
            FolderTreeLayout::PerPane => FolderTreeLayout::Off,
        };
        ws.set_folder_tree_setting(next)
    })?;
    registry.attach_handler(CommandId::new("tree.pane_toggle"), |ws, NoArgs| {
        ws.toggle_in_pane_tree()
    })?;
    registry.attach_handler(CommandId::new("tree.focus"), |ws, NoArgs| {
        let view = ws.active_tab_tree().unwrap_or_else(|| ws.panel_tree_view());
        ws.focus_folder_tree(view)
    })?;
    registry.attach_handler(CommandId::new("tree.unfocus"), |ws, NoArgs| {
        ws.unfocus_folder_tree();
        Ok(())
    })?;
    registry.attach_handler(CommandId::new("tree.cursor"), Workspace::move_tree_cursor)?;
    registry.attach_handler(
        CommandId::new("tree.open"),
        |ws, args: Option<TreeOpenArgs>| ws.open_tree_node(args.unwrap_or_default()),
    )?;
    for (id, apply) in [
        (
            "tree.expand",
            expand as fn(&mut FolderTree, TreeViewId, &VPath),
        ),
        ("tree.collapse", collapse),
        ("tree.reload", FolderTree::reload),
    ] {
        registry.attach_handler(CommandId::new(id), move |ws, args: Option<TreeNodeArgs>| {
            let (tree, view, path) = ws.tree_node(id, args.unwrap_or_default())?;
            apply(tree, view, &path);
            Ok(())
        })?;
    }
    Ok(())
}

impl Workspace {
    pub(crate) fn set_folder_tree_setting(&mut self, layout: FolderTreeLayout) -> Result<()> {
        {
            let _guard = self.favorite_health.settings_gate.try_lock().map_err(|_| {
                CoreError::SettingsIo("another settings update is in progress".into())
            })?;
            let store = crate::dispatch::settings_store(self)?;
            let mut settings = store.load()?;
            settings.ui.folder_tree = layout;
            store.save(&settings)?;
        }
        self.set_folder_tree_layout(layout);
        Ok(())
    }

    pub fn folder_tree_layout(&self) -> FolderTreeLayout {
        self.folder_tree_layout
    }

    /// Applies a layout to live views. The settings path owns persistence.
    pub fn set_folder_tree_layout(&mut self, layout: FolderTreeLayout) {
        if self.folder_tree_layout == layout {
            return;
        }
        let keep_focus = self
            .folder_tree_focus
            .is_some_and(|view| !matches!(view, TreeViewId::Tab(_)));
        self.folder_tree_layout = layout;
        match layout {
            FolderTreeLayout::Off => {}
            FolderTreeLayout::Shared => {
                self.show_following_folder_tree(TreeViewId::Shared);
            }
            FolderTreeLayout::PerPane => {
                for side in [PaneSide::Left, PaneSide::Right] {
                    self.show_following_folder_tree(TreeViewId::Side(side));
                }
            }
        }
        if layout != FolderTreeLayout::Shared {
            self.hide_folder_tree_view(TreeViewId::Shared);
        }
        if layout != FolderTreeLayout::PerPane {
            for side in [PaneSide::Left, PaneSide::Right] {
                self.hide_folder_tree_view(TreeViewId::Side(side));
            }
        }
        if keep_focus && layout != FolderTreeLayout::Off && self.active_tab_tree().is_none() {
            self.set_folder_tree_focus(Some(self.panel_tree_view()));
        }
    }

    pub fn focused_folder_tree(&self) -> Option<TreeViewId> {
        self.folder_tree_focus
    }

    pub(super) fn active_tab_tree(&self) -> Option<TreeViewId> {
        let view = TreeViewId::Tab(self.column(self.active_side()).active().id());
        self.folder_tree.as_ref()?.view(view).map(|_| view)
    }

    fn panel_tree_view(&self) -> TreeViewId {
        match self.folder_tree_layout {
            FolderTreeLayout::Off | FolderTreeLayout::Shared => TreeViewId::Shared,
            FolderTreeLayout::PerPane => TreeViewId::Side(self.active_side()),
        }
    }

    fn focus_folder_tree(&mut self, view: TreeViewId) -> Result<()> {
        self.show_following_folder_tree(view)
            .ok_or(CoreError::FolderTargetStale)?;
        self.set_folder_tree_focus(Some(view));
        Ok(())
    }

    pub(super) fn set_folder_tree_focus(&mut self, focus: Option<TreeViewId>) {
        let previous = std::mem::replace(&mut self.folder_tree_focus, focus);
        if previous == focus {
            return;
        }
        if previous == Some(TreeViewId::Shared) && self.folder_tree_layout == FolderTreeLayout::Off
        {
            self.hide_folder_tree_view(TreeViewId::Shared);
        }
        if let Some(tree) = self.folder_tree.as_ref() {
            for view in previous.into_iter().chain(focus) {
                if tree.view(view).is_some() {
                    tree.invalidate_view(view);
                }
            }
        }
    }

    fn unfocus_folder_tree(&mut self) {
        if matches!(self.folder_tree_focus, Some(TreeViewId::Tab(_))) {
            self.set_folder_tree_focus(None);
            self.set_active_side(self.active_side().other());
        } else {
            self.set_folder_tree_focus(self.active_tab_tree());
        }
    }

    fn toggle_in_pane_tree(&mut self) -> Result<()> {
        let tab = self.column(self.active_side()).active();
        let view = TreeViewId::Tab(tab.id());
        if self
            .folder_tree
            .as_ref()
            .is_some_and(|tree| tree.view(view).is_some())
        {
            self.hide_folder_tree_view(view);
            return Ok(());
        }
        if tab.find_view().is_some() {
            return Err(CoreError::FolderTreeOverFindResults);
        }
        tab.file()?;
        self.focus_folder_tree(view)
    }

    fn command_tree(
        &mut self,
        id: &str,
        view: Option<&str>,
    ) -> Result<(&mut FolderTree, TreeViewId)> {
        let view = match view {
            Some("shared") => TreeViewId::Shared,
            Some("left") => TreeViewId::Side(PaneSide::Left),
            Some("right") => TreeViewId::Side(PaneSide::Right),
            Some(tab) => tab
                .strip_prefix("tab:")
                .and_then(|tab| tab.parse().ok())
                .map(|tab| TreeViewId::Tab(TabId::new(tab)))
                .ok_or_else(|| invalid(id, "Choose shared, left, right or tab:ID"))?,
            None => self
                .folder_tree_focus
                .ok_or_else(|| invalid(id, "Focus a folder tree or choose a view"))?,
        };
        let tree = self.folder_tree_mut().ok_or(CoreError::FolderTargetStale)?;
        let state = tree.view(view).ok_or(CoreError::FolderTargetStale)?;
        match state.status {
            TreeViewStatus::Folder => Ok((tree, view)),
            TreeViewStatus::NoFolderTree => Err(CoreError::NotFileRoute),
            TreeViewStatus::Unavailable(cause) => Err(CoreError::UnavailableRoute {
                cause,
                target: state.followed.display(),
            }),
        }
    }

    fn tree_node(
        &mut self,
        id: &str,
        args: TreeNodeArgs,
    ) -> Result<(&mut FolderTree, TreeViewId, VPath)> {
        let (tree, view) = self.command_tree(id, args.view.as_deref())?;
        let state = tree.view(view).ok_or(CoreError::FolderTargetStale)?;
        let path = match (args.path, args.node) {
            (Some(_), Some(_)) => return Err(invalid(id, "Choose either a node id or a path")),
            (Some(path), None) => {
                VPath::parse(&path).map_err(|error| invalid(id, &error.to_string()))?
            }
            (None, Some(node)) => tree
                .path_for_node(&node)
                .ok_or(CoreError::FolderTargetStale)?,
            (None, None) => state.cursor.clone(),
        };
        tree.check_node_route(&path)?;
        if !tree.contains_visible_path(state, &path) {
            return Err(CoreError::FolderTargetStale);
        }
        Ok((tree, view, path))
    }

    fn open_tree_node(&mut self, args: TreeOpenArgs) -> Result<()> {
        let routing_revision = self.mounts.routing_revision();
        let (tree, view, path) = self.tree_node("tree.open", args.node)?;
        let state = tree.view(view).ok_or(CoreError::FolderTargetStale)?;
        let (pane, tab) = (state.pane, state.tab);
        let in_pane = matches!(view, TreeViewId::Tab(_));
        let capture = if in_pane != matches!(args.target, TreeOpenTarget::Other) {
            self.capture_folder_pane(pane.other())
        } else {
            let generation = self
                .find_tab(tab)
                .ok_or(CoreError::FolderTargetStale)?
                .route_generation();
            CapturedFolderPane {
                pane,
                tab,
                route_generation: generation,
            }
        };
        if let Err(error) = self.activate_captured_folder(&capture, &path, routing_revision) {
            if matches!(
                error,
                CoreError::Vfs(VfsError::NotFound { .. } | VfsError::NotADirectory { .. })
            ) {
                if let Some(tree) = self.folder_tree.as_mut() {
                    tree.mark_missing(&path, error.clone());
                }
            }
            return Err(error);
        }
        if view == TreeViewId::Tab(capture.tab)
            && self
                .find_tab(capture.tab)
                .and_then(|tab| tab.file().ok())
                .is_some_and(|file| file.path() == &path)
        {
            self.hide_folder_tree_view(view);
        }
        if view == TreeViewId::Shared
            && self.folder_tree_layout == FolderTreeLayout::Off
            && self.folder_tree_focus == Some(view)
        {
            self.set_active_side(capture.pane);
        }
        Ok(())
    }

    fn move_tree_cursor(&mut self, args: TreeCursorArgs) -> Result<()> {
        let (tree, view) = self.command_tree("tree.cursor", args.view.as_deref())?;
        let state = tree.view(view).ok_or(CoreError::FolderTargetStale)?;
        if matches!(args.movement, TreeCursorMove::Parent) {
            if let Some(parent) = parent_in_view(&state.root, &state.cursor) {
                tree.set_cursor(view, parent);
            }
            return Ok(());
        }
        let window = tree
            .window(view, 0, 0)
            .ok_or(CoreError::FolderTargetStale)?;
        let last = window.total.saturating_sub(1);
        let page = args.rows.unwrap_or(1).max(1);
        let index = match args.movement {
            TreeCursorMove::Up => window.cursor_index.map_or(0, |row| row.saturating_sub(1)),
            TreeCursorMove::Down => window.cursor_index.map_or(0, |row| row.saturating_add(1)),
            TreeCursorMove::Home => 0,
            TreeCursorMove::End => last,
            TreeCursorMove::PageUp => window
                .cursor_index
                .map_or(0, |row| row.saturating_sub(page)),
            TreeCursorMove::PageDown => window
                .cursor_index
                .map_or(0, |row| row.saturating_add(page)),
            TreeCursorMove::Parent => return Ok(()),
        };
        if let Some(row) = tree
            .window(view, index.min(last), 1)
            .and_then(|window| window.rows.into_iter().next())
        {
            tree.set_cursor(view, row.path);
        }
        Ok(())
    }
}

fn invalid(id: &str, message: &str) -> CoreError {
    CoreError::InvalidArguments {
        id: id.into(),
        message: message.into(),
    }
}

fn parent_in_view(root: &VPath, path: &VPath) -> Option<VPath> {
    let (_, parent) = path.segments().split_last()?;
    parent
        .starts_with(root.segments())
        .then(|| VPath::from_segments(parent.to_vec()))
}

fn expand(tree: &mut FolderTree, view: TreeViewId, path: &VPath) {
    if tree.view(view).is_some_and(|state| state.is_expanded(path)) {
        if let Some(child) = tree.first_visible_child(view, path) {
            tree.set_cursor(view, child);
        }
    } else {
        tree.expand(view, path);
    }
}

fn collapse(tree: &mut FolderTree, view: TreeViewId, path: &VPath) {
    let Some(state) = tree.view(view) else { return };
    if !state.is_expanded(path) {
        if let Some(parent) = parent_in_view(&state.root, path) {
            tree.set_cursor(view, parent);
        }
        return;
    }
    if state.cursor.segments().starts_with(path.segments()) {
        tree.set_cursor(view, path.clone());
    }
    tree.collapse(view, path);
}
