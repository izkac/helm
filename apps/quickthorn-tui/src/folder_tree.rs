use quickthorn_api::{
    ApiError, FolderTreeLayout, FolderTreeLoadingPhase, FolderTreeNodeState, FolderTreeResult,
    FolderTreeStatus, FolderTreeView, PaneSide, Query, QueryResult, TreeOpenArgs, TreeOpenTarget,
    WorkspaceSnapshot,
};
use quickthorn_core::handle_query;
use ratatui::{layout::Rect, text::Line, widgets::Paragraph, Frame};

use super::{api_internal, format_actionable_api_error, pane_snapshot, App};
use crate::{
    layout::{ShellContent, ShellLayout},
    presentation,
    theme::TuiTheme,
};

const PANEL_WIDTH: u16 = 18;
const MIN_FILE_WIDTH: u16 = 40;
const MAX_TREE_ROWS: u16 = 256;

#[derive(Clone, Copy)]
pub(super) struct TreeSurface {
    pub view: FolderTreeView,
    pub area: Rect,
    pub in_place: Option<PaneSide>,
}

pub(super) struct TreeSurfaces {
    pub shell: ShellLayout,
    pub panels: [Option<TreeSurface>; 2],
    pub replacements: [Option<TreeSurface>; 2],
    pub hidden_panels: bool,
    pub focused: bool,
}

fn panels_fit(width: u16, layout: FolderTreeLayout) -> bool {
    let columns = if layout == FolderTreeLayout::PerPane {
        2
    } else {
        1
    };
    width >= 2 * MIN_FILE_WIDTH + 1 + columns * (PANEL_WIDTH + 1)
}

impl App {
    pub(super) fn tree_surfaces(
        &mut self,
        mut shell: ShellLayout,
        snapshot: Option<&WorkspaceSnapshot>,
    ) -> TreeSurfaces {
        if let Some(snapshot) = snapshot {
            self.tree_scroll.retain(|view, _| match view {
                FolderTreeView::Tab(id) => [&snapshot.left, &snapshot.right]
                    .into_iter()
                    .any(|pane| pane.tabs.iter().any(|tab| tab.tab == *id)),
                _ => true,
            });
        }
        let (layout, focused, tab_views) = self.shell.with_workspace(|ws, _, _| {
            let layout = ws.folder_tree_layout();
            let focused = ws.focused_folder_tree();
            let tab_views = snapshot.and_then(|snapshot| {
                let tree = ws.folder_tree_mut()?;
                Some([PaneSide::Left, PaneSide::Right].map(|side| {
                    let view = FolderTreeView::Tab(pane_snapshot(snapshot, side).active_tab);
                    tree.view(view).map(|_| view)
                }))
            });
            (layout, focused, tab_views.unwrap_or_default())
        });
        let focused_panel = focused.filter(|view| !matches!(view, FolderTreeView::Tab(_)));
        let wants_panels = layout != FolderTreeLayout::Off || focused_panel.is_some();
        let mut panels = [None, None];
        if let ShellContent::Dual { left, right } = &mut shell.content {
            let width = left.width + 1 + right.width;
            if wants_panels && panels_fit(width, layout) {
                let own_panel = layout == FolderTreeLayout::PerPane;
                let right_reserve = if own_panel { PANEL_WIDTH + 1 } else { 0 };
                let file_width = width - 1 - (PANEL_WIDTH + 1) - right_reserve;
                panels[0] = Some(TreeSurface {
                    view: if own_panel {
                        FolderTreeView::Side(PaneSide::Left)
                    } else {
                        FolderTreeView::Shared
                    },
                    area: Rect::new(left.x, left.y, PANEL_WIDTH, left.height),
                    in_place: None,
                });
                left.x += PANEL_WIDTH + 1;
                left.width = file_width / 2;
                right.x = left.right() + 1;
                if own_panel {
                    panels[1] = Some(TreeSurface {
                        view: FolderTreeView::Side(PaneSide::Right),
                        area: Rect::new(right.x, right.y, PANEL_WIDTH, right.height),
                        in_place: None,
                    });
                }
                right.x += right_reserve;
                right.width = file_width - left.width;
            }
        }
        let hidden_panels = wants_panels && panels[0].is_none();
        let replacements = [PaneSide::Left, PaneSide::Right].map(|side| {
            let active = snapshot.is_some_and(|snapshot| snapshot.active_side == side);
            let tab_view = tab_views[usize::from(side == PaneSide::Right)];
            let view = if hidden_panels && active {
                focused_panel.or(tab_view)
            } else {
                tab_view
            }?;
            Some(TreeSurface {
                view,
                area: shell.pane_area(side)?,
                in_place: Some(side),
            })
        });
        TreeSurfaces {
            shell,
            panels,
            replacements,
            hidden_panels,
            focused: focused.is_some(),
        }
    }

    pub(super) fn tree_is_focused(&self) -> bool {
        self.shell
            .with_workspace(|ws, _, _| ws.focused_folder_tree().is_some())
    }

    pub(super) fn temporary_tree_open_target(&self, args: &serde_json::Value) -> Option<PaneSide> {
        let (width, height) = self.palette_size.get();
        let args: Option<TreeOpenArgs> = serde_json::from_value(args.clone()).ok()?;
        let args = args.unwrap_or_default();
        self.shell.with_workspace(|ws, _, _| {
            let layout = ws.folder_tree_layout();
            if layout == FolderTreeLayout::Off || (height >= 6 && panels_fit(width, layout)) {
                return None;
            }
            let view = match ws.focused_folder_tree()? {
                FolderTreeView::Shared => "shared",
                FolderTreeView::Side(PaneSide::Left) => "left",
                FolderTreeView::Side(PaneSide::Right) => "right",
                FolderTreeView::Tab(_) => return None,
            };
            if args.node.view.as_deref().is_some_and(|id| id != view) {
                return None;
            }
            let side = ws.active_side();
            Some(if args.target == TreeOpenTarget::Other {
                side.other()
            } else {
                side
            })
        })
    }

    fn query_folder_tree(
        &self,
        view: FolderTreeView,
        offset: usize,
        len: usize,
    ) -> Result<FolderTreeResult, ApiError> {
        #[cfg(test)]
        self.bump_query_count(|counts| {
            counts.tree_window += 1;
            counts.tree_rows_requested += len as u32;
        });
        self.shell.with_workspace(|ws, reg, km| {
            match handle_query(Some(ws), reg, km, Query::FolderTree { view, offset, len })? {
                QueryResult::FolderTree(window) => Ok(window),
                other => Err(api_internal(format!("expected FolderTree, got {other:?}"))),
            }
        })
    }

    pub(super) fn draw_folder_tree(
        &mut self,
        frame: &mut Frame,
        surface: TreeSurface,
        theme: &TuiTheme,
    ) {
        let TreeSurface {
            view,
            area,
            in_place,
        } = surface;
        let in_tab = matches!(view, FolderTreeView::Tab(_));
        let title = if in_tab {
            "In-pane Folder Tree"
        } else {
            "Folder Tree"
        };
        let rows = area
            .height
            .saturating_sub(1 + u16::from(in_place.is_some()))
            .min(MAX_TREE_ROWS);
        let len = usize::from(rows);
        let top = *self.tree_scroll.entry(view).or_default();
        let mut result = self.query_folder_tree(view, top, len);
        let next_top = match &result {
            Ok(window) if len > 0 => window.cursor_index.map_or(top, |cursor| {
                // These are the earliest and latest offsets that show the cursor.
                top.clamp(cursor.saturating_sub(len - 1), cursor)
                    .min(window.total)
            }),
            _ => top,
        };
        if next_top != top {
            self.tree_scroll.insert(view, next_top);
            result = self.query_folder_tree(view, next_top, len);
        }
        let focused = result.as_ref().is_ok_and(|result| result.focused);
        if focused {
            self.tree_page_rows.set(rows.max(1));
        }
        let title_style = if focused {
            theme.active_border
        } else {
            theme.muted
        };
        frame.render_widget(
            Paragraph::new(title).style(title_style),
            Rect::new(area.x, area.y, area.width, 1),
        );
        let body = Rect::new(area.x, area.y + 1, area.width, rows);
        let lines = match result {
            Ok(result) => match result.status {
                FolderTreeStatus::Folder => result
                    .rows
                    .iter()
                    .map(|row| {
                        let (marker, style) = match &row.state {
                            FolderTreeNodeState::NotLoaded => ("?".into(), theme.muted),
                            FolderTreeNodeState::Loading { phase } => match phase {
                                FolderTreeLoadingPhase::Streaming => ("~".into(), theme.warning),
                                FolderTreeLoadingPhase::Slow => (":".into(), theme.warning),
                                FolderTreeLoadingPhase::Stalled => {
                                    ("#Stalled Left".into(), theme.warning)
                                }
                            },
                            FolderTreeNodeState::Expanded => ("-".into(), theme.directory),
                            FolderTreeNodeState::Collapsed => ("+".into(), theme.directory),
                            FolderTreeNodeState::NoSubfolders => (".".into(), theme.directory),
                            FolderTreeNodeState::Truncated { omitted } => {
                                (format!("%{omitted}"), theme.warning)
                            }
                            FolderTreeNodeState::Failed { .. } => ("!".into(), theme.failure),
                            FolderTreeNodeState::Unavailable { .. } => ("x".into(), theme.failure),
                        };
                        let cursor = if focused && row.has_cursor { '>' } else { ' ' };
                        let followed = if row.is_followed { '*' } else { ' ' };
                        let width = usize::from(area.width);
                        let indent = row
                            .depth
                            .saturating_mul(2)
                            .min(width / 4)
                            .min(width.saturating_sub(2 + marker.len()));
                        let prefix = format!("{cursor}{followed}{:indent$}{marker}", "");
                        let name_width = width.saturating_sub(prefix.len() + 1);
                        let name = presentation::clip(&row.name, name_width, "");
                        Line::styled(format!("{prefix} {name}"), style)
                    })
                    .collect(),
                FolderTreeStatus::NoFolderTree => {
                    vec![Line::styled("No folder tree", theme.muted)]
                }
                FolderTreeStatus::Unavailable { .. } => {
                    vec![Line::styled("x Unavailable", theme.failure)]
                }
            },
            Err(error) => vec![Line::styled(
                presentation::escape(&format_actionable_api_error(&error)),
                theme.failure,
            )],
        };
        frame.render_widget(Paragraph::new(lines), body);
        if let Some(side) = in_place {
            let target = if in_tab { side.other() } else { side };
            let hint = if !focused {
                "Inactive pane"
            } else if target == PaneSide::Left {
                "Enter opens in Left"
            } else {
                "Enter opens in Right"
            };
            frame.render_widget(
                Paragraph::new(hint).style(theme.muted),
                Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1),
            );
        } else {
            frame.render_widget(
                Paragraph::new(vec![Line::raw("|"); usize::from(area.height)]).style(theme.muted),
                Rect::new(area.right(), area.y, 1, area.height),
            );
        }
    }

    pub(super) fn draw_hidden_tree_hint(&self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let Ok(commands) = self.query_commands(&Query::Commands { query: None }) else {
            return;
        };
        let binding = |id| {
            commands
                .iter()
                .find(|command| command.id == id)
                .and_then(|command| command.bindings.first())
                .map_or("", String::as_str)
        };
        let with_binding = |label: &str, id| {
            let key = binding(id);
            if key.is_empty() {
                label.to_owned()
            } else {
                format!("{key} {label}")
            }
        };
        let tree = with_binding("In-pane tree", "tree.pane_toggle");
        let commands = with_binding("Commands", "palette.open");
        let full = format!("{tree} | {commands}");
        let tree = with_binding("Tree", "tree.pane_toggle");
        let compact = format!("{tree} | Commands");
        let width = usize::from(area.width);
        let hint = if presentation::width(&full) <= width {
            full
        } else if presentation::width(&compact) <= width {
            compact
        } else {
            "Tree | Commands".into()
        };
        frame.render_widget(Paragraph::new(hint).style(theme.muted), area);
    }
}
