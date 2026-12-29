//! File history and on-demand blame of the cursor file (`git-quick-view-diff`).
//! Core owns the history pages and the blame request; this screen pages them.

use crossterm::event::{KeyCode, KeyEvent};
use quickthorn_api::{
    Command, GitBlameAnswer, GitFileHistoryPage, Query, QueryResult, MAX_GIT_HISTORY_ROWS,
};
use ratatui::{
    layout::Rect,
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use serde_json::Value;

use super::{format_api_error, handle_query, App, FeedOutcome, TuiTheme};

/// Lines one blame request covers.
const BLAME_WINDOW: u32 = 40;

#[derive(Default)]
pub(super) struct GitHistoryView {
    selected: usize,
    /// The history generation on screen; Enter and F3 name commits of it.
    painted: Option<u64>,
    blame_start: u32,
    /// First blamed line shown, when the window is taller than the screen.
    blame_scroll: usize,
    error: Option<String>,
}

fn short(oid: &str) -> &str {
    &oid[..oid.len().min(8)]
}

impl App {
    /// After `git.file_history` ran: show the history screen.
    pub(super) fn open_git_history_view(&mut self) {
        self.git_history = Some(GitHistoryView {
            blame_start: 1,
            ..GitHistoryView::default()
        });
    }

    fn git_history_page(&self, offset: usize, limit: usize) -> GitFileHistoryPage {
        self.shell.with_workspace(|ws, registry, keymap| {
            match handle_query(
                Some(ws),
                registry,
                keymap,
                Query::GitFileHistory { offset, limit },
            ) {
                Ok(QueryResult::GitFileHistory(page)) => page,
                Ok(_) => GitFileHistoryPage::Unavailable("Missing history response".into()),
                Err(error) => GitFileHistoryPage::Unavailable(format_api_error(&error)),
            }
        })
    }

    fn git_blame(&self) -> GitBlameAnswer {
        self.shell.with_workspace(|ws, registry, keymap| {
            match handle_query(Some(ws), registry, keymap, Query::GitBlame) {
                Ok(QueryResult::GitBlame(answer)) => answer,
                Ok(_) => GitBlameAnswer::Unavailable("Missing blame response".into()),
                Err(error) => GitBlameAnswer::Unavailable(format_api_error(&error)),
            }
        })
    }

    fn history_command(&self, command: Command) -> Result<(), String> {
        self.shell
            .dispatch_command(command)
            .map(|_| ())
            .map_err(|error| format_api_error(&error))
    }

    fn history_page_size(&self) -> usize {
        usize::from(self.palette_size.get().1.saturating_sub(5)).clamp(1, MAX_GIT_HISTORY_ROWS)
    }

    pub(super) fn handle_git_history_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let Some(mut view) = self.git_history.take() else {
            return FeedOutcome::Ignored;
        };
        if event.code == KeyCode::Esc {
            // Blame runs only while someone looks at it.
            let _ = self.history_command(Command::CancelGitBlame);
            return FeedOutcome::Ignored;
        }
        view.error = None;
        let page = self.history_page_size();
        let blamed = match self.git_blame() {
            GitBlameAnswer::Idle | GitBlameAnswer::Disabled => None,
            GitBlameAnswer::Ready { lines, .. } => Some(lines.len()),
            GitBlameAnswer::Pending | GitBlameAnswer::Unavailable(_) => Some(0),
        };
        if let Some(count) = blamed {
            // Blame covers the list: keys scroll it or move its window.
            let last = count.saturating_sub(1);
            let result = match event.code {
                KeyCode::Up => {
                    view.blame_scroll = view.blame_scroll.saturating_sub(1);
                    Ok(())
                }
                KeyCode::Down => {
                    view.blame_scroll = (view.blame_scroll + 1).min(last);
                    Ok(())
                }
                KeyCode::PageUp => {
                    view.blame_scroll = view.blame_scroll.saturating_sub(page);
                    Ok(())
                }
                KeyCode::PageDown => {
                    view.blame_scroll = (view.blame_scroll + page).min(last);
                    Ok(())
                }
                KeyCode::Char('n') => {
                    let start = view.blame_start.saturating_add(BLAME_WINDOW);
                    self.blame_from(&mut view, start)
                }
                KeyCode::Char('p') => {
                    let start = view.blame_start.saturating_sub(BLAME_WINDOW);
                    self.blame_from(&mut view, start)
                }
                KeyCode::Char('c') => self.history_command(Command::CancelGitBlame),
                _ => Ok(()),
            };
            view.error = result.err();
            self.git_history = Some(view);
            return FeedOutcome::Ignored;
        }
        let (total, has_more, loading) = match self.git_history_page(0, 0) {
            GitFileHistoryPage::Ready {
                total,
                has_more,
                loading,
                ..
            } => (total, has_more, loading),
            _ => (0, false, false),
        };
        let at = view.selected;
        let painted = view.painted;
        let result = match event.code {
            KeyCode::Up => {
                view.selected = at.saturating_sub(1);
                Ok(())
            }
            KeyCode::Down if at + 1 < total => {
                view.selected += 1;
                Ok(())
            }
            // At the last loaded commit, Down asks for the next page.
            KeyCode::Down if has_more && !loading => {
                self.history_command(Command::LoadMoreGitFileHistory)
            }
            KeyCode::PageUp => {
                view.selected = at.saturating_sub(page);
                Ok(())
            }
            KeyCode::PageDown => {
                view.selected = (at + page).min(total.saturating_sub(1));
                Ok(())
            }
            KeyCode::Enter if at < total && painted.is_some() => {
                match self.history_command(Command::ViewGitHistoryCommit {
                    generation: painted.unwrap_or_default(),
                    index: at,
                }) {
                    Ok(()) => {
                        self.enter_full_view();
                        return FeedOutcome::Ignored;
                    }
                    Err(error) => Err(error),
                }
            }
            KeyCode::F(3) if at < total && painted.is_some() => {
                let opened = self
                    .history_command(Command::DiffGitHistoryCommit {
                        generation: painted.unwrap_or_default(),
                        index: at,
                    })
                    .and_then(|()| {
                        self.open_comparison("compare.files", Value::Null)
                            .map_err(|error| format_api_error(&error))
                    });
                match opened {
                    // The comparison screen replaces this one.
                    Ok(()) => return FeedOutcome::Ignored,
                    Err(error) => Err(error),
                }
            }
            KeyCode::Char('b') => {
                let start = view.blame_start;
                self.blame_from(&mut view, start)
            }
            _ => Ok(()),
        };
        view.error = result.err();
        self.git_history = Some(view);
        FeedOutcome::Ignored
    }

    fn blame_from(&self, view: &mut GitHistoryView, start: u32) -> Result<(), String> {
        view.blame_start = start.max(1);
        view.blame_scroll = 0;
        self.history_command(Command::BlameGitFile {
            path: None,
            start: view.blame_start,
            end: view.blame_start.saturating_add(BLAME_WINDOW - 1),
        })
    }

    pub(super) fn draw_git_history(&mut self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let Some(view) = self.git_history.as_ref() else {
            return;
        };
        let selected = view.selected;
        let scroll = view.blame_scroll;
        let error_message = view.error.clone();
        let page = usize::from(area.height.saturating_sub(5)).clamp(1, MAX_GIT_HISTORY_ROWS);
        let offset = selected / page * page;
        let mut hint =
            "Enter View at commit · F3 Compare with parent · B Blame 40 lines · Esc Close";
        let mut lines: Vec<String> = match self.git_blame() {
            // Blame replaces the commit list until it is closed with C.
            GitBlameAnswer::Pending => vec!["Blame running... (C to stop)".into()],
            GitBlameAnswer::Unavailable(error) => {
                vec![format!("Blame unavailable: {error} (C to close)")]
            }
            GitBlameAnswer::Ready {
                file,
                start,
                end,
                lines: blamed,
            } => {
                hint = "Up/Down/PgUp/PgDn Scroll · N Next lines · P Previous lines · C Close blame · Esc Close";
                let first = scroll.min(blamed.len().saturating_sub(1));
                let shown = &blamed[first..(first + page).min(blamed.len())];
                let mut lines = vec![format!(
                    "Blame of {}, lines {start}-{end}{}",
                    file.escape_debug(),
                    match (shown.first(), shown.last()) {
                        (Some(top), Some(bottom)) if shown.len() < blamed.len() =>
                            format!(" · showing {}-{}", top.line, bottom.line),
                        _ => String::new(),
                    }
                )];
                for line in shown {
                    let oid = if line.oid.bytes().all(|byte| byte == b'0') {
                        "uncommitted"
                    } else {
                        short(&line.oid)
                    };
                    lines.push(format!(
                        "{:>5} {oid} {} {} · {}",
                        line.line,
                        super::trash_route::format_deleted_at_compact(Some(line.time)),
                        line.author.escape_debug(),
                        line.summary.escape_debug()
                    ));
                }
                lines
            }
            GitBlameAnswer::Idle | GitBlameAnswer::Disabled => {
                let (lines, painted) = self.history_lines(offset, page, selected);
                if let Some(view) = self.git_history.as_mut() {
                    view.painted = painted;
                }
                lines
            }
        };
        lines.push(error_message.unwrap_or_else(|| hint.into()));
        frame.render_widget(
            Paragraph::new(lines.join("\n"))
                .style(theme.surface)
                .block(Block::default().borders(Borders::ALL).title("File History")),
            area,
        );
    }

    /// The commit list, and the generation it shows.
    fn history_lines(
        &self,
        offset: usize,
        page: usize,
        selected: usize,
    ) -> (Vec<String>, Option<u64>) {
        let lines = match self.git_history_page(offset, page) {
            GitFileHistoryPage::Pending => vec!["Reading the history...".into()],
            GitFileHistoryPage::Disabled => vec!["Git integration is disabled.".into()],
            GitFileHistoryPage::Closed => vec!["No file history is open.".into()],
            GitFileHistoryPage::Unavailable(error) => {
                vec![format!("History unavailable: {error}")]
            }
            GitFileHistoryPage::Ready {
                generation,
                file,
                total,
                commits,
                has_more,
                loading,
                error,
                ..
            } => {
                let more = if loading {
                    " · loading more"
                } else if has_more {
                    " · more below"
                } else {
                    ""
                };
                let noun = if total == 1 { "commit" } else { "commits" };
                let mut lines = vec![format!("{} · {total} {noun}{more}", file.escape_debug())];
                if let Some(error) = error {
                    lines.push(format!("Loading more failed: {error}"));
                }
                if total == 0 {
                    lines.push("No commits changed this file.".into());
                }
                for (index, commit) in commits.iter().enumerate() {
                    let cursor = if offset + index == selected { ">" } else { " " };
                    let renamed = if commit.parent_path == commit.path {
                        String::new()
                    } else {
                        format!(
                            " ({} -> {})",
                            commit.parent_path.escape_debug(),
                            commit.path.escape_debug()
                        )
                    };
                    lines.push(format!(
                        "{cursor} {} {} · {}{renamed}",
                        short(&commit.oid),
                        commit.summary.escape_debug(),
                        commit.author.escape_debug(),
                    ));
                }
                return (lines, Some(generation));
            }
        };
        (lines, None)
    }
}
