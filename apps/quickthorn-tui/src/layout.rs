use quickthorn_api::PaneSide;
use ratatui::layout::Rect;

const DUAL_PANE_MIN_WIDTH: u16 = 80;
const USEFUL_PANE_MIN_WIDTH: u16 = 24;
const USEFUL_CONTENT_MIN_HEIGHT: u16 = 3;
const SEARCH_FORM_ROWS: u16 = 3;

/// Which shell surface owns the main content rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellSurface {
    Browse(PaneSide),
    /// Geometry reserved for task 5's full-screen jobs renderer.
    #[allow(dead_code)]
    Jobs,
}

/// Main content geometry. A minimum-size result deliberately has no pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellContent {
    Dual { left: Rect, right: Rect },
    Single { pane: Rect, side: PaneSide },
    Jobs { area: Rect },
    Minimum { area: Rect },
}

/// Non-overlapping rectangles for one draw pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShellLayout {
    pub content: ShellContent,
    pub quick_filter: Rect,
    pub progress: Rect,
    pub dock: Rect,
    pub status: Rect,
}

/// Final rectangles shared by pane drawing and listing-window sizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PaneLayout {
    pub identity: Rect,
    pub path: Rect,
    pub columns: Rect,
    pub body: Rect,
    pub filter: Rect,
    pub footer: Rect,
}

/// Open job inspection shares the final body with a bounded list only when useful.
pub(crate) fn job_detail_areas(area: Rect) -> (Option<Rect>, Rect) {
    if area.width >= 100 {
        let width = area.width / 3;
        (
            Some(Rect::new(area.x, area.y, width, area.height)),
            Rect::new(
                area.x + width + 1,
                area.y,
                area.width - width - 1,
                area.height,
            ),
        )
    } else if area.width >= 60 && area.height >= 16 {
        let height = 4;
        (
            Some(Rect::new(area.x, area.y, area.width, height)),
            Rect::new(
                area.x,
                area.y + height + 1,
                area.width,
                area.height - height - 1,
            ),
        )
    } else {
        (None, area)
    }
}

pub(crate) fn calculate_pane_layout(area: Rect, editing_filter: bool) -> PaneLayout {
    let identity_rows = u16::from(area.height >= 5);
    let column_rows = u16::from(area.height >= 7);
    let filter_rows = u16::from(editing_filter);
    let identity = Rect::new(area.x, area.y, area.width, identity_rows);
    let path = Rect::new(area.x, identity.bottom(), area.width, 1);
    let columns = Rect::new(area.x, path.bottom(), area.width, column_rows);
    let body = Rect::new(
        area.x,
        columns.bottom(),
        area.width,
        area.height
            .saturating_sub(identity_rows + 1 + column_rows + filter_rows + 1),
    );
    let filter = Rect::new(area.x, body.bottom(), area.width, filter_rows);
    let footer = Rect::new(area.x, filter.bottom(), area.width, 1);
    PaneLayout {
        identity,
        path,
        columns,
        body,
        filter,
        footer,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum SearchWidth {
    Wide,
    Narrow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum SearchContent {
    Workspace {
        width: SearchWidth,
        form: Rect,
        results: Rect,
    },
    Minimum {
        area: Rect,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct SearchLayout {
    pub content: SearchContent,
    pub progress: Rect,
    pub status: Rect,
}

#[allow(dead_code)]
impl SearchLayout {
    /// The only rectangle allowed to determine a bounded find-query length.
    pub(crate) fn result_area(self) -> Option<Rect> {
        match self.content {
            SearchContent::Workspace { results, .. } => Some(results),
            SearchContent::Minimum { .. } => None,
        }
    }

    pub(crate) fn with_extra_action_row(mut self) -> Self {
        if let SearchContent::Workspace { results, .. } = &mut self.content {
            // Keep at least one result row inside the bordered list.
            if results.height > 3 {
                results.height -= 1;
                self.progress.y -= 1;
                self.status.y -= 1;
                self.status.height += 1;
            }
        }
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum ViewerSurface {
    Full,
    Quick { active: PaneSide },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum ViewerContent {
    Full {
        view: Rect,
    },
    QuickWide {
        active_list: Rect,
        active: PaneSide,
        view: Rect,
    },
    QuickNarrow {
        view: Rect,
    },
    Minimum {
        area: Rect,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct ViewerLayout {
    pub content: ViewerContent,
    pub quick_filter: Rect,
    pub progress: Rect,
    pub status: Rect,
}

#[allow(dead_code)]
impl ViewerLayout {
    pub(crate) fn listing_areas(self) -> impl Iterator<Item = Rect> {
        let area = match self.content {
            ViewerContent::QuickWide { active_list, .. } => Some(active_list),
            ViewerContent::Full { .. }
            | ViewerContent::QuickNarrow { .. }
            | ViewerContent::Minimum { .. } => None,
        };
        area.into_iter()
    }

    pub(crate) fn view_area(self) -> Option<Rect> {
        match self.content {
            ViewerContent::Full { view }
            | ViewerContent::QuickWide { view, .. }
            | ViewerContent::QuickNarrow { view } => Some(view),
            ViewerContent::Minimum { .. } => None,
        }
    }
}

impl ShellLayout {
    pub(crate) fn pane_area(self, side: PaneSide) -> Option<Rect> {
        match (self.content, side) {
            (ShellContent::Dual { left, .. }, PaneSide::Left) => Some(left),
            (ShellContent::Dual { right, .. }, PaneSide::Right) => Some(right),
            (
                ShellContent::Single {
                    pane,
                    side: visible,
                },
                side,
            ) if visible == side => Some(pane),
            _ => None,
        }
    }
}

pub(crate) fn calculate_layout(area: Rect, surface: ShellSurface) -> ShellLayout {
    calculate_activity_layout(area, surface, 1)
}

pub(crate) fn calculate_activity_layout(
    area: Rect,
    surface: ShellSurface,
    activity_rows: u16,
) -> ShellLayout {
    calculate_dock_layout(area, surface, activity_rows, false)
}

pub(crate) fn calculate_dock_layout(
    area: Rect,
    surface: ShellSurface,
    activity_rows: u16,
    show_dock: bool,
) -> ShellLayout {
    let activity_rows = activity_rows.clamp(1, 2);
    let dock_rows = u16::from(show_dock);
    let shell_rows = dock_rows
        + match surface {
            ShellSurface::Browse(_) => activity_rows + 1,
            ShellSurface::Jobs => activity_rows + 2,
        };
    let content_height = area.height.saturating_sub(shell_rows);
    if area.width < USEFUL_PANE_MIN_WIDTH || area.height < 6 {
        return ShellLayout {
            content: ShellContent::Minimum { area },
            quick_filter: Rect::default(),
            progress: Rect::default(),
            dock: Rect::default(),
            status: Rect::default(),
        };
    }

    let content_area = Rect::new(area.x, area.y, area.width, content_height);
    let quick_filter = Rect::new(
        area.x,
        content_area.bottom(),
        area.width,
        shell_rows - dock_rows - activity_rows - 1,
    );
    let progress = Rect::new(area.x, quick_filter.bottom(), area.width, activity_rows);
    let dock = Rect::new(area.x, progress.bottom(), area.width, dock_rows);
    let status = Rect::new(area.x, dock.bottom(), area.width, 1);
    let content = match surface {
        ShellSurface::Jobs => ShellContent::Jobs { area: content_area },
        ShellSurface::Browse(active) if area.width < DUAL_PANE_MIN_WIDTH => ShellContent::Single {
            pane: content_area,
            side: active,
        },
        ShellSurface::Browse(_) => {
            let left_width = area.width / 2;
            ShellContent::Dual {
                left: Rect::new(area.x, area.y, left_width, content_height),
                right: Rect::new(
                    area.x + left_width + 1,
                    area.y,
                    area.width - left_width - 1,
                    content_height,
                ),
            }
        }
    };

    ShellLayout {
        content,
        quick_filter,
        progress,
        dock,
        status,
    }
}

/// Full-screen search geometry. Minimum geometry exposes no queryable rows.
#[allow(dead_code)]
pub(crate) fn calculate_search_layout(area: Rect) -> SearchLayout {
    let action_rows = if area.width >= 60 { 2 } else { 4 };
    // Keep a useful result row at the smallest supported height.
    let form_rows = SEARCH_FORM_ROWS + u16::from(area.height > SEARCH_FORM_ROWS + 4 + action_rows);
    let reserved_height = form_rows + 1 + action_rows;
    let results_height = area.height.saturating_sub(reserved_height);
    if area.width < USEFUL_PANE_MIN_WIDTH || results_height <= 2 {
        return SearchLayout {
            content: SearchContent::Minimum { area },
            progress: Rect::default(),
            status: Rect::default(),
        };
    }

    let form = Rect::new(area.x, area.y, area.width, form_rows);
    let results = Rect::new(area.x, form.bottom(), area.width, results_height);
    let progress = Rect::new(area.x, results.bottom(), area.width, 1);
    let status = Rect::new(area.x, progress.bottom(), area.width, action_rows);
    SearchLayout {
        content: SearchContent::Workspace {
            width: if area.width < DUAL_PANE_MIN_WIDTH {
                SearchWidth::Narrow
            } else {
                SearchWidth::Wide
            },
            form,
            results,
        },
        progress,
        status,
    }
}

/// Geometry reserved for the viewer input/draw wiring in the next work groups.
#[allow(dead_code)]
pub(crate) fn calculate_viewer_layout(area: Rect, surface: ViewerSurface) -> ViewerLayout {
    calculate_viewer_activity_layout(area, surface, 1)
}

pub(crate) fn calculate_viewer_activity_layout(
    area: Rect,
    surface: ViewerSurface,
    activity_rows: u16,
) -> ViewerLayout {
    let activity_rows = activity_rows.clamp(1, 2);
    let content_height = area.height.saturating_sub(2 + activity_rows);
    if area.width < USEFUL_PANE_MIN_WIDTH || content_height < USEFUL_CONTENT_MIN_HEIGHT {
        return ViewerLayout {
            content: ViewerContent::Minimum { area },
            quick_filter: Rect::default(),
            progress: Rect::default(),
            status: Rect::default(),
        };
    }

    let content_area = Rect::new(area.x, area.y, area.width, content_height);
    let quick_filter = Rect::new(area.x, content_area.bottom(), area.width, 1);
    let progress = Rect::new(area.x, quick_filter.bottom(), area.width, activity_rows);
    let status = Rect::new(area.x, progress.bottom(), area.width, 1);
    let content = match surface {
        ViewerSurface::Full => ViewerContent::Full { view: content_area },
        ViewerSurface::Quick { .. } if area.width < DUAL_PANE_MIN_WIDTH => {
            ViewerContent::QuickNarrow { view: content_area }
        }
        ViewerSurface::Quick { active } => {
            let left_width = area.width / 2;
            let left = Rect::new(area.x, area.y, left_width, content_height);
            let right = Rect::new(
                area.x + left_width,
                area.y,
                area.width - left_width,
                content_height,
            );
            let (active_list, view) = match active {
                PaneSide::Left => (left, right),
                PaneSide::Right => (right, left),
            };
            ViewerContent::QuickWide {
                active_list,
                active,
                view,
            }
        }
    };

    ViewerLayout {
        content,
        quick_filter,
        progress,
        status,
    }
}

#[cfg(test)]
mod tests {
    use quickthorn_api::PaneSide;
    use quickthorn_api::ThemeChoice;
    use ratatui::layout::Rect;

    use crate::theme::TuiTheme;

    use super::{
        calculate_layout, calculate_pane_layout, calculate_search_layout, calculate_viewer_layout,
        SearchContent, SearchWidth, ShellContent, ShellLayout, ShellSurface, ViewerContent,
        ViewerSurface,
    };

    fn pane_areas(layout: ShellLayout) -> impl Iterator<Item = Rect> {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .filter_map(move |side| layout.pane_area(side))
    }

    #[test]
    fn workspace_geometry_idle_chrome_preserves_rows_at_all_supported_sizes() {
        for (width, height) in [(120, 36), (80, 24), (60, 20), (24, 6)] {
            let area = Rect::new(3, 2, width, height);
            let layout = calculate_layout(area, ShellSurface::Browse(PaneSide::Right));
            let panes: Vec<_> = pane_areas(layout).collect();
            assert_eq!(panes.len(), if width >= 80 { 2 } else { 1 });
            assert_eq!(layout.quick_filter.height, 0, "idle filter consumes no row");
            assert_eq!(layout.progress.height, 1);
            assert_eq!(layout.status.height, 1);
            for pane in panes {
                assert_eq!(
                    pane.height,
                    height - layout.progress.height - layout.status.height
                );
                assert_eq!(pane.bottom(), layout.progress.y);
                let pane_layout = calculate_pane_layout(pane, false);
                assert!(
                    pane_layout.body.height > 0,
                    "browse needs at least one file row"
                );
                for editing_filter in [false, true] {
                    let p = calculate_pane_layout(pane, editing_filter);
                    let parts = [p.identity, p.path, p.columns, p.body, p.filter, p.footer];
                    for part in parts {
                        assert_eq!(part.x, pane.x);
                        assert_eq!(part.width, pane.width);
                        assert!(part.y >= pane.y && part.bottom() <= pane.bottom());
                    }
                    assert!(parts.windows(2).all(|pair| pair[0].bottom() == pair[1].y));
                    assert_eq!(p.footer.bottom(), pane.bottom());
                    assert!(p.body.height > 0);
                }
                if (width, height) == (80, 24) {
                    assert!(pane_layout.body.height >= 15);
                }
            }
            assert_eq!(layout.progress.bottom(), layout.status.y);
            assert_eq!(layout.status.bottom(), area.bottom());
        }
        for area in [
            Rect::new(0, 0, 23, 6),
            Rect::new(0, 0, 24, 5),
            Rect::default(),
        ] {
            let layout = calculate_layout(area, ShellSurface::Browse(PaneSide::Left));
            assert!(matches!(layout.content, ShellContent::Minimum { .. }));
            assert_eq!(pane_areas(layout).count(), 0);
        }
    }

    #[test]
    fn responsive_layout_covers_wide_narrow_jobs_and_minimum_surfaces() {
        for area in [Rect::new(0, 0, 80, 24), Rect::new(0, 0, 120, 36)] {
            let layout = calculate_layout(area, ShellSurface::Browse(PaneSide::Left));
            let ShellContent::Dual { left, right } = layout.content else {
                panic!("width {} must render both panes", area.width);
            };
            assert_eq!(left.width + 1 + right.width, area.width);
            assert_eq!(left.height, right.height);
            assert!(left.height > 2, "pane must have a nonzero inner viewport");
            assert_eq!(layout.quick_filter.y, left.bottom());
            assert_eq!(layout.progress.y, layout.quick_filter.bottom());
            assert_eq!(layout.status.y, layout.progress.bottom());
            assert_eq!(layout.status.bottom(), area.bottom());
        }

        let narrow = calculate_layout(
            Rect::new(0, 0, 60, 20),
            ShellSurface::Browse(PaneSide::Right),
        );
        assert_eq!(
            narrow.content,
            ShellContent::Single {
                pane: Rect::new(0, 0, 60, 20 - narrow.progress.height - narrow.status.height),
                side: PaneSide::Right,
            }
        );

        let jobs = calculate_layout(Rect::new(0, 0, 80, 24), ShellSurface::Jobs);
        assert_eq!(
            jobs.content,
            ShellContent::Jobs {
                area: Rect::new(0, 0, 80, 21),
            }
        );

        let minimum =
            calculate_layout(Rect::new(0, 0, 20, 5), ShellSurface::Browse(PaneSide::Left));
        assert_eq!(
            minimum.content,
            ShellContent::Minimum {
                area: Rect::new(0, 0, 20, 5),
            }
        );
        assert!(pane_areas(minimum).next().is_none());

        let too_short =
            calculate_layout(Rect::new(0, 0, 80, 5), ShellSurface::Browse(PaneSide::Left));
        assert!(matches!(too_short.content, ShellContent::Minimum { .. }));
        assert!(pane_areas(too_short).next().is_none());
    }

    #[test]
    fn viewer_geometry_covers_full_wide_and_narrow_presentations() {
        let wide_area = Rect::new(3, 2, 100, 30);
        let content_height = wide_area.height - 3;
        let full = calculate_viewer_layout(wide_area, ViewerSurface::Full);
        assert_eq!(
            full.content,
            ViewerContent::Full {
                view: Rect::new(wide_area.x, wide_area.y, wide_area.width, content_height),
            }
        );
        assert_eq!(full.view_area(), Some(Rect::new(3, 2, 100, content_height)));
        assert!(full.listing_areas().next().is_none());

        let wide_left = calculate_viewer_layout(
            wide_area,
            ViewerSurface::Quick {
                active: PaneSide::Left,
            },
        );
        let ViewerContent::QuickWide {
            active_list,
            active,
            view,
        } = wide_left.content
        else {
            panic!("wide quick view must retain one list and replace its inactive peer");
        };
        assert_eq!(active, PaneSide::Left);
        assert_eq!(
            active_list,
            Rect::new(3, 2, wide_area.width / 2, content_height)
        );
        assert_eq!(view.x, active_list.right());
        assert_eq!(active_list.width + view.width, wide_area.width);

        let wide_right = calculate_viewer_layout(
            wide_area,
            ViewerSurface::Quick {
                active: PaneSide::Right,
            },
        );
        let ViewerContent::QuickWide {
            active_list,
            active,
            view,
        } = wide_right.content
        else {
            panic!("wide quick view must retain one list and replace its inactive peer");
        };
        assert_eq!(active, PaneSide::Right);
        assert_eq!(view.x, wide_area.x);
        assert_eq!(active_list.x, view.right());

        let narrow_area = Rect::new(0, 0, wide_area.width - 21, 20);
        let narrow = calculate_viewer_layout(
            narrow_area,
            ViewerSurface::Quick {
                active: PaneSide::Right,
            },
        );
        assert_eq!(
            narrow.content,
            ViewerContent::QuickNarrow {
                view: Rect::new(0, 0, narrow_area.width, narrow_area.height - 3),
            }
        );
        assert!(narrow.listing_areas().next().is_none());
    }

    #[test]
    fn viewer_geometry_minimum_has_no_listing_or_view_query_area() {
        for area in [Rect::new(0, 0, 23, 20), Rect::new(0, 0, 80, 5)] {
            for surface in [
                ViewerSurface::Full,
                ViewerSurface::Quick {
                    active: PaneSide::Left,
                },
            ] {
                let layout = calculate_viewer_layout(area, surface);
                assert_eq!(layout.content, ViewerContent::Minimum { area });
                assert!(layout.listing_areas().next().is_none());
                assert_eq!(layout.view_area(), None);
            }
        }
    }

    #[test]
    fn search_geometry_reserves_form_results_progress_and_status_at_wide_and_narrow_sizes() {
        let wide = Rect::new(3, 2, 100, 30);
        let narrow = Rect::new(4, 1, 79, 22);
        let themes = [
            ThemeChoice::System,
            ThemeChoice::Dark,
            ThemeChoice::Light,
            ThemeChoice::NightQuickthorn,
        ];

        for choice in themes {
            let theme = TuiTheme::from_choice(choice);
            assert_ne!(theme.cursor, theme.failure);
            assert_ne!(theme.warning, theme.success);

            for (area, expected_width) in [(wide, SearchWidth::Wide), (narrow, SearchWidth::Narrow)]
            {
                let layout = calculate_search_layout(area);
                let SearchContent::Workspace {
                    width,
                    form,
                    results,
                } = layout.content
                else {
                    panic!("fixture must form a search workspace");
                };
                assert_eq!(width, expected_width);
                assert_eq!(form.x, area.x);
                assert_eq!(form.y, area.y);
                assert_eq!(form.width, area.width);
                assert_eq!(results.x, area.x);
                assert_eq!(results.y, form.bottom());
                assert_eq!(results.width, area.width);
                assert!(results.height > 0);
                assert_eq!(layout.progress.y, results.bottom());
                assert_eq!(layout.status.y, layout.progress.bottom());
                assert_eq!(layout.status.bottom(), area.bottom());
                assert_eq!(layout.result_area(), Some(results));
            }
        }
    }

    #[test]
    fn search_minimum_geometry_has_no_queryable_result_area() {
        let usable = Rect::new(0, 0, 80, 20);
        let too_narrow = Rect::new(0, 0, 23, usable.height);
        let form_and_shell_rows = usable.height
            - calculate_search_layout(usable)
                .result_area()
                .expect("usable fixture has results")
                .height;
        let too_short = Rect::new(0, 0, usable.width, form_and_shell_rows);

        for area in [too_narrow, too_short] {
            let layout = calculate_search_layout(area);
            assert_eq!(layout.content, SearchContent::Minimum { area });
            assert_eq!(layout.result_area(), None);
        }
    }

    #[test]
    fn search_requires_one_inner_result_row_and_minimum_message_height_is_truthful() {
        for height in [5, 6, 7, 8, 9, 10] {
            let area = Rect::new(0, 0, 24, height);
            let layout = calculate_search_layout(area);
            assert_eq!(layout.content, SearchContent::Minimum { area });
            assert_eq!(layout.result_area(), None);
        }

        let first_usable = Rect::new(0, 0, 24, 11);
        let results = calculate_search_layout(first_usable)
            .result_area()
            .expect("height 11 has one bordered inner result row");
        assert_eq!(results.height, 3);
        assert_eq!(results.height.saturating_sub(2), 1);
    }
}
