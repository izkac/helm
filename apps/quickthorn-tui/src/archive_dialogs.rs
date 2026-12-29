//! Terminal prompts for extraction and integrity results.

use super::*;
use attributes_split::{centered_modal, field_style};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{ArchiveIndexStatus, PaneChromeSnapshot, ProviderKind, UnpackArgs, VPathRepr};

const UNPACK: &str = "file.unpack";
const TEST_ARCHIVE: &str = "file.archive_test";

pub(super) struct UnpackDialog {
    default_destination: String,
    destination: String,
    each_subdir: bool,
    preserve_paths: bool,
    filter: String,
    field: usize,
    error: Option<String>,
}

impl UnpackDialog {
    fn new(destination: String) -> Self {
        Self {
            default_destination: destination.clone(),
            destination,
            each_subdir: false,
            preserve_paths: true,
            filter: String::new(),
            field: 0,
            error: None,
        }
    }

    fn args(&self) -> UnpackArgs {
        UnpackArgs {
            dest: (!self.destination.is_empty() && self.destination != self.default_destination)
                .then(|| VPathRepr::new(&self.destination)),
            each_to_separate_subdir: self.each_subdir,
            preserve_paths: self.preserve_paths,
            filter: (!self.filter.is_empty()).then(|| self.filter.clone()),
            conflict_policy: None,
        }
    }

    fn edit(&mut self, event: KeyEvent) {
        match event.code {
            KeyCode::Up | KeyCode::BackTab => self.field = (self.field + 3) % 4,
            KeyCode::Down | KeyCode::Tab => self.field = (self.field + 1) % 4,
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if self.field == 1 => {
                self.each_subdir = !self.each_subdir;
                self.error = None;
            }
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if self.field == 2 => {
                self.preserve_paths = !self.preserve_paths;
                self.error = None;
            }
            _ => self.edit_text(event),
        }
    }

    fn edit_text(&mut self, event: KeyEvent) {
        let input = match self.field {
            0 => &mut self.destination,
            3 => &mut self.filter,
            _ => return,
        };
        match event.code {
            KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => input.clear(),
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(ch) if is_text_input(event.modifiers, ch) => input.push(ch),
            _ => return,
        }
        self.error = None;
    }
}

pub(super) struct ArchiveTestDialog {
    job: JobId,
    result: Option<Vec<String>>,
    scroll: usize,
    last_row: usize,
}

impl App {
    pub(super) fn open_unpack_dialog(&mut self) -> FeedOutcome {
        let destination = self.shell.with_workspace(|ws, _, _| {
            ws.column(ws.active_side().other())
                .active()
                .file()
                .map(|file| file.path().display())
                .unwrap_or_default()
        });
        self.unpack_dialog = Some(UnpackDialog::new(destination));
        self.mode = UiMode::Unpack;
        self.record_outcome(FeedOutcome::NeedsName { id: UNPACK.into() })
    }

    pub(super) fn handle_unpack_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let Some(dialog) = &mut self.unpack_dialog else {
            return FeedOutcome::Ignored;
        };
        match event.code {
            KeyCode::Esc => {
                self.unpack_dialog = None;
                self.mode = UiMode::Normal;
            }
            KeyCode::Enter => return self.submit_unpack(),
            _ => dialog.edit(event),
        }
        FeedOutcome::Ignored
    }

    fn submit_unpack(&mut self) -> FeedOutcome {
        let Some(dialog) = &self.unpack_dialog else {
            return FeedOutcome::Ignored;
        };
        let result = serde_json::to_value(dialog.args())
            .map_err(|error| api_internal(error.to_string()))
            .and_then(|args| self.dispatch_execute(UNPACK, args));
        if let Err(error) = result {
            if let Some(dialog) = &mut self.unpack_dialog {
                dialog.error = Some(format_api_error(&error));
            }
            return FeedOutcome::Ignored;
        }
        self.unpack_dialog = None;
        self.mode = UiMode::Normal;
        self.record_outcome(FeedOutcome::Executed { id: UNPACK.into() })
    }

    pub(super) fn open_archive_test(&mut self, binding_chord: Option<String>) -> FeedOutcome {
        let job = match self.shell.dispatch_command(Command::Execute {
            binding_chord,
            id: TEST_ARCHIVE.into(),
            args: serde_json::Value::Null,
        }) {
            Ok(Some(QueryResult::JobQueued(job))) => job,
            Ok(_) => {
                return self.record_outcome(FeedOutcome::Failed {
                    message: "Archive test did not return a job ID.".into(),
                })
            }
            Err(error) => {
                return self.record_outcome(FeedOutcome::Failed {
                    message: format_api_error(&error),
                })
            }
        };
        self.archive_test_dialog = Some(ArchiveTestDialog {
            job,
            result: None,
            scroll: 0,
            last_row: 0,
        });
        self.mode = UiMode::ArchiveTest;
        self.refresh_archive_test();
        self.record_outcome(FeedOutcome::Executed {
            id: TEST_ARCHIVE.into(),
        })
    }

    pub(super) fn pending_archive_test_job(&self) -> Option<JobId> {
        self.archive_test_dialog
            .as_ref()
            .filter(|dialog| dialog.result.is_none())
            .map(|dialog| dialog.job)
    }

    pub(super) fn refresh_archive_test(&mut self) {
        let Some(job) = self.pending_archive_test_job() else {
            return;
        };
        let result = self
            .archive_test_result(job)
            .unwrap_or_else(|error| Some(vec![presentation::escape(&format_api_error(&error))]));
        if let Some(dialog) = &mut self.archive_test_dialog {
            dialog.result = result;
        }
    }

    fn archive_test_result(&mut self, id: JobId) -> Result<Option<Vec<String>>, ApiError> {
        let job = self
            .query_job(id)?
            .ok_or_else(|| api_internal(format!("Archive test #{id} is no longer available.")))?;
        if !job.state.is_terminal() {
            if self.archive_password_dialog.is_none() {
                self.open_job_archive_password(&job);
            }
            return Ok(None);
        }
        let observation = self.query_transfer_detail(id)?;
        if observation.generation != job.generation
            || observation.phase != quickthorn_api::Phase::Settled
        {
            return Ok(None);
        }
        Ok(Some(match observation.archive_test {
            Some(summary) => crate::queue::archive_test_lines(&summary, job.state),
            None => vec![presentation::escape(&job_detail_text(&job))],
        }))
    }

    pub(super) fn handle_archive_test_key(&mut self, event: KeyEvent) -> FeedOutcome {
        if matches!(event.code, KeyCode::Esc | KeyCode::Enter) {
            self.archive_test_dialog = None;
            self.mode = UiMode::Normal;
        } else if let Some(dialog) = &mut self.archive_test_dialog {
            dialog.scroll = match event.code {
                KeyCode::Up => dialog.scroll.saturating_sub(1),
                KeyCode::Down => dialog.scroll.saturating_add(1).min(dialog.last_row),
                KeyCode::Home => 0,
                KeyCode::End => dialog.last_row,
                _ => dialog.scroll,
            };
        }
        FeedOutcome::Ignored
    }

    pub(super) fn archive_pane_notice(
        &self,
        pane: &PaneChromeSnapshot,
        width: u16,
        theme: &TuiTheme,
    ) -> Option<(String, Style)> {
        if pane.provider_kind != ProviderKind::Archive {
            return None;
        }
        let status = self.shell.with_workspace(|ws, reg, km| {
            std::iter::once(&pane.path)
                .chain(pane.breadcrumbs.iter().rev().map(|crumb| &crumb.target))
                .find_map(|archive| {
                    let result = handle_query(
                        Some(ws),
                        reg,
                        km,
                        Query::ArchiveIndexStatus {
                            archive: archive.clone(),
                        },
                    );
                    match result {
                        Ok(QueryResult::ArchiveIndexStatus(status))
                            if status != ArchiveIndexStatus::NotIndexed =>
                        {
                            Some(status)
                        }
                        _ => None,
                    }
                })
        })?;
        match status {
            ArchiveIndexStatus::Building {
                compressed_read,
                compressed_total,
                members,
            } => {
                let percent = (100 * u128::from(compressed_read))
                    .checked_div(u128::from(compressed_total))
                    .unwrap_or_default();
                Some((
                    format!("Indexing archive… {percent}% · {members} members"),
                    theme.muted,
                ))
            }
            ArchiveIndexStatus::Ready {
                udf_present: true, ..
            } => {
                const FULL: &str = "This image also has a UDF file system that Quickthorn does not read; some files may be missing";
                const SHORT: &str =
                    "Quickthorn skips the UDF file system. Some files may be missing.";
                let width = usize::from(width);
                let notice = if width >= FULL.len() {
                    FULL
                } else if width >= SHORT.len() {
                    SHORT
                } else {
                    "Quickthorn skips UDF. Files may be missing."
                };
                Some((notice.into(), theme.warning))
            }
            _ => None,
        }
    }

    pub(super) fn draw_archive_dialog(&mut self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        match self.mode {
            UiMode::Unpack => {
                if let Some(dialog) = &self.unpack_dialog {
                    draw_unpack(frame, area, theme, dialog);
                }
            }
            UiMode::ArchiveTest => {
                if let Some(dialog) = &mut self.archive_test_dialog {
                    draw_archive_test(frame, area, theme, dialog);
                }
            }
            _ => {}
        }
    }
}

fn draw_unpack(frame: &mut Frame, area: Rect, theme: &TuiTheme, dialog: &UnpackDialog) {
    let inner = archive_modal(
        frame,
        centered_modal(area, 78, 10),
        theme,
        "Unpack archives",
    );
    let destination = if dialog.destination.is_empty() {
        "(other pane)".into()
    } else {
        presentation::escape(&dialog.destination)
    };
    let mut lines: Vec<_> = [
        format!("Destination: {destination}"),
        format!(
            "Each archive in its own subfolder: [{}]",
            check(dialog.each_subdir)
        ),
        format!("Preserve paths: [{}]", check(dialog.preserve_paths)),
        format!("Wildcard filter: {}", presentation::escape(&dialog.filter)),
    ]
    .into_iter()
    .enumerate()
    .map(|(field, text)| Line::styled(text, field_style(dialog.field == field, true, theme)))
    .collect();
    lines.push(Line::styled(
        "Tab Field | Space Toggle | Enter Unpack | Esc Cancel",
        theme.muted,
    ));
    if let Some(error) = &dialog.error {
        lines.push(Line::styled(presentation::escape(error), theme.failure));
    }
    frame.render_widget(
        Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }),
        inner,
    );
}

fn check(value: bool) -> char {
    if value {
        'x'
    } else {
        ' '
    }
}

fn draw_archive_test(
    frame: &mut Frame,
    area: Rect,
    theme: &TuiTheme,
    dialog: &mut ArchiveTestDialog,
) {
    let inner = archive_modal(frame, centered_modal(area, 88, 18), theme, "Test Archive");
    let Some(result) = &dialog.result else {
        frame.render_widget(
            Paragraph::new("Checking archives…").style(theme.primary),
            inner,
        );
        return;
    };
    let rows = result
        .iter()
        .flat_map(|line| line.lines())
        .flat_map(|line| presentation::wrap(line, usize::from(inner.width)))
        .map(Line::from)
        .collect::<Vec<_>>();
    dialog.last_row = rows.len().saturating_sub(usize::from(inner.height));
    dialog.scroll = dialog.scroll.min(dialog.last_row);
    frame.render_widget(
        Paragraph::new(rows.into_iter().skip(dialog.scroll).collect::<Vec<_>>())
            .style(theme.primary),
        inner,
    );
}

pub(super) fn archive_modal(
    frame: &mut Frame,
    area: Rect,
    theme: &TuiTheme,
    title: &'static str,
) -> Rect {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title)
        .style(theme.surface);
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    inner
}
