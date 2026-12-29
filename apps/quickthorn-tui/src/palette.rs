use std::num::NonZeroU16;

use quickthorn_api::{CommandInfo, Query};

const MIN_WIDTH: u16 = 28;
const MIN_HEIGHT: u16 = 6;
const CHROME_ROWS: u16 = 4;

#[derive(Debug, Clone, Default)]
pub(crate) struct PaletteState {
    filter: String,
    commands: Vec<CommandInfo>,
    selected: Option<usize>,
    stale_error: Option<String>,
}

impl PaletteState {
    pub(crate) fn filter(&self) -> &str {
        &self.filter
    }

    pub(crate) fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.selected = None;
        self.stale_error = None;
    }

    pub(crate) fn query(&self) -> Query {
        Query::Commands {
            query: (!self.filter.is_empty()).then(|| self.filter.clone()),
        }
    }

    pub(crate) fn apply_result(&mut self, commands: Vec<CommandInfo>) {
        let selected_id = self.selected_id().map(str::to_owned);
        // Frontend plumbing (context-menu tokens, connection-attempt stages)
        // is enumerated by core but is never a user action (UX-16).
        self.commands = commands
            .into_iter()
            .filter(|command| {
                !command.internal
                    && !matches!(
                        command.id.as_str(),
                        "sync.apply"
                            | "sync.preview"
                            | "sync.set_action"
                            | "sync.cancel"
                            | "compare.cancel"
                            | "cmdline.history_forget"
                            | "cmdline.stop"
                    )
            })
            .collect();
        self.selected = selected_id
            .as_deref()
            .and_then(|id| self.commands.iter().position(|command| command.id == id))
            .or((!self.commands.is_empty()).then_some(0));
        self.stale_error = None;
    }

    pub(crate) fn apply_error(&mut self, error: String) {
        self.stale_error = Some(error);
    }

    pub(crate) fn commands(&self) -> &[CommandInfo] {
        &self.commands
    }

    pub(crate) fn selected_id(&self) -> Option<&str> {
        self.selected
            .and_then(|index| self.commands.get(index))
            .map(|command| command.id.as_str())
    }

    pub(crate) fn row_up(&mut self) {
        self.selected = self.selected.map(|index| index.saturating_sub(1));
    }

    pub(crate) fn row_down(&mut self) {
        self.move_down(1);
    }

    pub(crate) fn page_up(&mut self, rows: u16) {
        self.selected = self
            .selected
            .map(|index| index.saturating_sub(usize::from(rows.max(1))));
    }

    pub(crate) fn page_down(&mut self, rows: u16) {
        self.move_down(usize::from(rows.max(1)));
    }

    pub(crate) fn home(&mut self) {
        self.selected = (!self.commands.is_empty()).then_some(0);
    }

    pub(crate) fn end(&mut self) {
        self.selected = self.commands.len().checked_sub(1);
    }

    fn move_down(&mut self, amount: usize) {
        self.selected = self.selected.map(|index| {
            index
                .saturating_add(amount)
                .min(self.commands.len().saturating_sub(1))
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaletteLayout {
    Ready { visible_rows: NonZeroU16 },
    Minimum,
}

impl PaletteLayout {
    pub(crate) fn for_size(width: u16, height: u16) -> Self {
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            return Self::Minimum;
        }
        let rows = height.saturating_sub(CHROME_ROWS);
        match NonZeroU16::new(rows) {
            Some(visible_rows) => Self::Ready { visible_rows },
            None => Self::Minimum,
        }
    }

    pub(crate) fn visible_rows(self) -> Option<NonZeroU16> {
        match self {
            Self::Ready { visible_rows } => Some(visible_rows),
            Self::Minimum => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaletteRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) category: String,
    pub(crate) binding: String,
    pub(crate) selected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaletteProjection {
    pub(crate) rows: Vec<PaletteRow>,
    pub(crate) stale: bool,
    pub(crate) error: Option<String>,
    pub(crate) minimum_size: bool,
}

pub(crate) fn project_palette(state: &PaletteState, layout: PaletteLayout) -> PaletteProjection {
    let Some(visible_rows) = layout.visible_rows() else {
        return PaletteProjection {
            rows: Vec::new(),
            stale: state.stale_error.is_some(),
            error: state.stale_error.clone(),
            minimum_size: true,
        };
    };
    let count = usize::from(visible_rows.get());
    let selected = state.selected.unwrap_or(0);
    let start = selected / count * count;
    let rows = state
        .commands
        .iter()
        .enumerate()
        .skip(start)
        .take(count)
        .map(|(index, command)| {
            let mut bindings = command.bindings.clone();
            bindings.sort();
            PaletteRow {
                id: command.id.clone(),
                title: command.title.clone(),
                category: format!("{:?}", command.category),
                binding: bindings.join(", "),
                selected: state.selected == Some(index),
            }
        })
        .collect();
    PaletteProjection {
        rows,
        stale: state.stale_error.is_some(),
        error: state.stale_error.clone(),
        minimum_size: false,
    }
}

#[cfg(test)]
mod tests {
    use quickthorn_api::{Category, CommandInfo, Query};
    use serde_json::json;

    use super::{project_palette, PaletteLayout, PaletteState};

    fn command(id: &str, title: &str, bindings: &[&str]) -> CommandInfo {
        CommandInfo {
            id: id.into(),
            title: title.into(),
            description: None,
            category: Category::Palette,
            bindings: bindings.iter().map(|binding| (*binding).into()).collect(),
            binding_details: Vec::new(),
            binding_args_schema: None,
            args_schema: json!({"type": "null"}),
            unavailable_reason: None,
            requires_arguments: false,
            internal: false,
            favorites_import_sources: Vec::new(),
        }
    }

    fn fixture() -> Vec<CommandInfo> {
        vec![
            command("file.copy", "Copy", &["F5", "Ctrl+C"]),
            command("file.move", "Move", &["F6"]),
            command("file.delete", "Delete", &["F8"]),
            command("nav.parent", "Parent", &["Backspace"]),
            command("ui.theme", "Theme", &[]),
        ]
    }

    #[test]
    fn task_1_3_filter_builds_a_bounded_commands_query_and_projects_bindings() {
        let mut state = PaletteState::default();
        state.set_filter("cpy".into());
        assert_eq!(
            state.query(),
            Query::Commands {
                query: Some("cpy".into())
            }
        );
        state.apply_result(vec![fixture()[0].clone()]);

        let layout = PaletteLayout::for_size(80, 12);
        let projection = project_palette(&state, layout);
        assert_eq!(projection.rows.len(), 1);
        assert_eq!(projection.rows[0].id, "file.copy");
        assert_eq!(projection.rows[0].binding, "Ctrl+C, F5");
        assert!(projection.rows[0].selected);
        assert!(layout.visible_rows().is_some());
    }

    #[test]
    fn ux_16_internal_plumbing_commands_are_not_listed() {
        let mut plumbing = command("select.context_prepare", "Prepare Context Selection", &[]);
        plumbing.internal = true;
        let mut state = PaletteState::default();
        state.apply_result(vec![plumbing, fixture()[0].clone()]);
        let ids: Vec<&str> = state.commands().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["file.copy"]);
    }

    #[test]
    fn task_1_3_selection_moves_by_row_and_visible_page_and_reconciles() {
        let commands = fixture();
        let mut state = PaletteState::default();
        state.apply_result(commands.clone());
        assert_eq!(state.selected_id(), Some(commands[0].id.as_str()));

        state.row_up();
        assert_eq!(state.selected_id(), Some(commands[0].id.as_str()));
        state.row_down();
        assert_eq!(state.selected_id(), Some(commands[1].id.as_str()));
        state.page_down(2);
        assert_eq!(state.selected_id(), Some(commands[3].id.as_str()));
        state.page_down(2);
        assert_eq!(state.selected_id(), Some(commands[4].id.as_str()));
        state.page_up(2);
        assert_eq!(state.selected_id(), Some(commands[2].id.as_str()));

        state.apply_result(vec![commands[4].clone(), commands[2].clone()]);
        assert_eq!(state.selected_id(), Some(commands[2].id.as_str()));
        state.apply_result(Vec::new());
        assert_eq!(state.selected_id(), None);
    }

    #[test]
    fn task_1_3_failed_refresh_keeps_last_good_rows_marked_stale() {
        let mut state = PaletteState::default();
        state.apply_result(fixture());
        let before = state.commands().to_vec();
        state.apply_error("registry unavailable".into());

        assert_eq!(state.commands(), before.as_slice());
        let projection = project_palette(&state, PaletteLayout::for_size(60, 8));
        assert!(projection.stale);
        assert_eq!(projection.error.as_deref(), Some("registry unavailable"));
        assert!(!projection.rows.is_empty());
    }

    #[test]
    fn task_1_3_resize_bounds_rows_and_minimum_has_no_queryable_window() {
        let mut state = PaletteState::default();
        state.apply_result(fixture());

        let small = PaletteLayout::for_size(40, 7);
        let large = PaletteLayout::for_size(100, 20);
        assert!(
            large.visible_rows().expect("large rows") > small.visible_rows().expect("small rows")
        );
        assert!(
            project_palette(&state, small).rows.len()
                <= usize::from(small.visible_rows().unwrap().get())
        );

        let minimum = PaletteLayout::for_size(20, 3);
        assert!(minimum.visible_rows().is_none());
        let projection = project_palette(&state, minimum);
        assert!(projection.minimum_size);
        assert!(projection.rows.is_empty());
    }
}
