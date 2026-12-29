//! Bounded listing window arithmetic for the TUI viewport.
//!
//! Ported from desktop's `panel/window.ts`: `len` depends on viewport size,
//! never on directory size (ADR-0002).

/// Rows fetched above and below the visible viewport.
pub const OVERSCAN_ROWS: u32 = 10;

/// Viewport geometry in terminal rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
    /// Rows visible inside the pane body (below the path header).
    pub visible_rows: u32,
    /// First row index currently pinned at the top of the viewport.
    pub scroll_top: u64,
}

/// A bounded read in the shape of [`quickthorn_api::Query::ListWindow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRequest {
    pub offset: u64,
    pub len: u32,
}

/// Rows needed to cover the viewport, plus one partial row at each edge.
pub fn visible_row_count(viewport: Viewport) -> u32 {
    if viewport.visible_rows == 0 {
        return 0;
    }
    viewport.visible_rows.saturating_add(1)
}

/// Window to request for the current scroll position.
pub fn window_for(viewport: Viewport, total: u64) -> WindowRequest {
    let visible = visible_row_count(viewport);
    let len = visible.saturating_add(OVERSCAN_ROWS.saturating_mul(2));

    if viewport.visible_rows == 0 || total == 0 {
        return WindowRequest { offset: 0, len };
    }

    let desired = viewport.scroll_top.saturating_sub(u64::from(OVERSCAN_ROWS));
    let max_offset = total.saturating_sub(u64::from(len));
    let offset = desired.min(max_offset);
    WindowRequest { offset, len }
}

/// How the cursor arrived where it is — decides which edge gets the spare
/// context row. Derived per draw from the previous frame's cursor position,
/// so every path that moves the cursor (keys, selection advance, restore
/// after rescan) gets consistent treatment without threading command ids
/// through the render path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Travel {
    /// Stepped toward higher indices: park second-from-BOTTOM when the view
    /// has to follow.
    Down,
    /// Stepped toward lower indices: park second-from-TOP.
    Up,
    /// Absolute placement (page keys keep the screen line, Home/End, mouse,
    /// restores): enforce bare visibility only — no margin re-parking.
    Jump,
}

/// Pin the scroll so `cursor` stays visible; relative travel additionally
/// keeps ONE context row beyond the cursor, moving the viewport as little
/// as possible — the same minimum-movement contract the desktop panel
/// documents (a one-row step never scrolls more than one row or opposite
/// to travel; reversing inside the safe region never scrolls).
///
/// Where a listing boundary makes a context row impossible — the top of
/// the list, the final page — the margin shrinks: the viewport clamps to
/// `[0, total-h]` so first/last pages render flush instead of showing
/// blank tails.
pub fn scroll_to_show_cursor(cursor: u64, viewport: Viewport, total: u64, travel: Travel) -> u64 {
    let h = u64::from(viewport.visible_rows.max(1));
    let max_top = total.saturating_sub(h);
    let top = viewport.scroll_top;
    match travel {
        Travel::Jump => {
            if cursor < top {
                cursor.min(max_top)
            } else if cursor >= top.saturating_add(h) {
                cursor
                    .saturating_sub(h.saturating_sub(1))
                    .min(cursor)
                    .min(max_top)
            } else {
                top.min(max_top)
            }
        }
        Travel::Down => {
            if cursor < top {
                cursor.min(max_top)
            } else if cursor >= top.saturating_add(h.saturating_sub(1)) {
                // On/past the last rendered line: park second-from-bottom.
                cursor
                    .saturating_add(2)
                    .saturating_sub(h)
                    .min(cursor)
                    .min(max_top)
            } else {
                top.min(max_top)
            }
        }
        Travel::Up => {
            if cursor <= top {
                // Above the safe region: park second-from-top.
                cursor.saturating_sub(1).min(max_top)
            } else if cursor >= top.saturating_add(h) {
                cursor
                    .saturating_sub(h.saturating_sub(1))
                    .min(cursor)
                    .min(max_top)
            } else {
                top.min(max_top)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_len_is_bounded_by_viewport_not_directory_size() {
        let viewport = Viewport {
            visible_rows: 20,
            scroll_top: 0,
        };
        let small = window_for(viewport, 5);
        let huge = window_for(viewport, 1_000_000);
        assert_eq!(small.len, huge.len);
    }

    #[test]
    fn scroll_follows_cursor_downward() {
        let viewport = Viewport {
            visible_rows: 10,
            scroll_top: 0,
        };
        // Cursor 15 lands on the second-from-bottom line (rel 8); row 16
        // stays visible below it as the context row.
        assert_eq!(scroll_to_show_cursor(15, viewport, 100, Travel::Down), 7);
    }

    #[test]
    fn scroll_follows_cursor_upward() {
        let viewport = Viewport {
            visible_rows: 10,
            scroll_top: 20,
        };
        // Cursor 5 is above the safe region: one spare row above it.
        assert_eq!(scroll_to_show_cursor(5, viewport, 100, Travel::Up), 4);
    }

    #[test]
    fn jumps_keep_bare_visibility_without_margin_re_parking() {
        let viewport = Viewport {
            visible_rows: 10,
            scroll_top: 35,
        };
        // A page key landed the cursor on the very top line of its band
        // (viewport stepped by the same amount): the view must not yank it
        // back a row to manufacture context above.
        assert_eq!(scroll_to_show_cursor(35, viewport, 300, Travel::Jump), 35);
        // End-style landing past the band pins flush at the listing end.
        let home = Viewport {
            visible_rows: 10,
            scroll_top: 0,
        };
        assert_eq!(scroll_to_show_cursor(24, home, 25, Travel::Jump), 15);
        assert_eq!(scroll_to_show_cursor(0, home, 100, Travel::Jump), 0);
    }

    #[test]
    fn one_row_step_inside_the_safe_region_does_not_scroll() {
        let viewport = Viewport {
            visible_rows: 10,
            scroll_top: 10,
        };
        // Safe band is [11..=18] for top=10: steps to either edge keep the view.
        assert_eq!(scroll_to_show_cursor(11, viewport, 100, Travel::Down), 10);
        assert_eq!(scroll_to_show_cursor(18, viewport, 100, Travel::Down), 10);
        // Reaching the last rendered line (19) scrolls exactly one row and
        // parks the cursor at rel 8 with row 20 visible below.
        assert_eq!(scroll_to_show_cursor(19, viewport, 100, Travel::Down), 11);

        // The view has moved to 11; re-check from there.
        let viewport = Viewport {
            visible_rows: 10,
            scroll_top: 11,
        };
        // Reversing back into the safe region does not move the view.
        assert_eq!(scroll_to_show_cursor(18, viewport, 100, Travel::Up), 11);
        assert_eq!(scroll_to_show_cursor(12, viewport, 100, Travel::Up), 11);
    }

    #[test]
    fn the_final_page_renders_flush_with_no_blank_tail() {
        let viewport = Viewport {
            visible_rows: 10,
            scroll_top: 0,
        };
        // Cursor on the true last row: the margin would ask for top=16 but
        // max_top is 15 — the listing end wins over the context row.
        assert_eq!(scroll_to_show_cursor(24, viewport, 25, Travel::Down), 15);
    }

    #[test]
    fn the_top_of_the_list_rests_flush() {
        let viewport = Viewport {
            visible_rows: 10,
            scroll_top: 5,
        };
        assert_eq!(scroll_to_show_cursor(0, viewport, 100, Travel::Up), 0);
    }
}
