//! Git sibling worktree picker (`git.open_worktree`) and ordinary-pane
//! Git staging/unstaging confirmation handling (`git-stage-and-worktrees`).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    Command, GitIndexOutcome, GitWorktreeInfo, GitWorktreesAnswer, Query, QueryResult,
};
use ratatui::{
    layout::Rect,
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::{
    format_actionable_api_error, format_api_error, handle_query, App, FeedOutcome, TuiTheme,
};

#[derive(Default)]
pub(super) struct GitWorktreePicker {
    pub(super) input: String,
    pub(super) selected: usize,
    pub(super) worktrees: Vec<GitWorktreeInfo>,
    pub(super) error: Option<String>,
}

impl GitWorktreePicker {
    pub(super) fn filtered(&self) -> Vec<&GitWorktreeInfo> {
        let needle = self.input.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.worktrees.iter().collect();
        }
        self.worktrees
            .iter()
            .filter(|wt| {
                wt.path.to_ascii_lowercase().contains(&needle)
                    || wt
                        .branch
                        .as_deref()
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .contains(&needle)
                    || worktree_state_text(wt)
                        .to_ascii_lowercase()
                        .contains(&needle)
            })
            .collect()
    }
}

fn worktree_state_text(wt: &GitWorktreeInfo) -> String {
    let mut tags = Vec::new();
    if wt.is_main {
        tags.push("main");
    }
    if wt.is_current {
        tags.push("current");
    }
    if wt.bare {
        tags.push("bare");
    }
    if wt.detached {
        tags.push("detached");
    }
    if wt.locked.is_some() {
        tags.push("locked");
    }
    if wt.prunable.is_some() {
        tags.push("prunable");
    }
    if wt.missing {
        tags.push("missing");
    }
    tags.join(", ")
}

impl App {
    /// Open the Git worktree picker populated from `Query::GitWorktrees`.
    pub(super) fn open_git_worktree_picker(&mut self) {
        let answer = self.shell.with_workspace(|ws, registry, keymap| {
            match handle_query(Some(ws), registry, keymap, Query::GitWorktrees) {
                Ok(QueryResult::GitWorktrees(answer)) => answer,
                Ok(_) => GitWorktreesAnswer::Unavailable("Missing worktree response".into()),
                Err(error) => GitWorktreesAnswer::Unavailable(format_api_error(&error)),
            }
        });
        let picker = match answer {
            GitWorktreesAnswer::Ready { worktrees, .. } => GitWorktreePicker {
                worktrees,
                ..GitWorktreePicker::default()
            },
            GitWorktreesAnswer::Disabled => GitWorktreePicker {
                error: Some(
                    "Git integration is off. Turn it on in Settings -> Version control.".into(),
                ),
                ..GitWorktreePicker::default()
            },
            GitWorktreesAnswer::Unavailable(message) => GitWorktreePicker {
                error: Some(message),
                ..GitWorktreePicker::default()
            },
        };
        self.git_worktree = Some(picker);
    }

    pub(super) fn handle_git_worktree_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let Some(mut picker) = self.git_worktree.take() else {
            return FeedOutcome::Ignored;
        };
        if event.code == KeyCode::Esc {
            return FeedOutcome::Ignored;
        }
        let page = usize::from(self.palette_size.get().1.saturating_sub(6)).max(1);
        match event.code {
            KeyCode::Up => {
                picker.selected = picker.selected.saturating_sub(1);
                self.git_worktree = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::Down => {
                let last = picker.filtered().len().saturating_sub(1);
                picker.selected = (picker.selected + 1).min(last);
                self.git_worktree = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::PageUp => {
                picker.selected = picker.selected.saturating_sub(page);
                self.git_worktree = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::PageDown => {
                let last = picker.filtered().len().saturating_sub(1);
                picker.selected = (picker.selected + page).min(last);
                self.git_worktree = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::Backspace => {
                picker.input.pop();
                picker.selected = 0;
                picker.error = None;
                self.git_worktree = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::Char(ch)
                if !event.modifiers.contains(KeyModifiers::CONTROL)
                    && !event.modifiers.contains(KeyModifiers::ALT) =>
            {
                picker.input.push(ch);
                picker.selected = 0;
                picker.error = None;
                self.git_worktree = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::Enter => {
                let chosen = picker.filtered().get(picker.selected).cloned().cloned();
                let Some(wt) = chosen else {
                    picker.error = Some("No worktree selected.".into());
                    self.git_worktree = Some(picker);
                    return FeedOutcome::Ignored;
                };
                if !wt.can_open {
                    picker.error = Some(if wt.missing {
                        format!("Worktree path is missing and cannot be opened: {}", wt.path)
                    } else {
                        format!("Worktree cannot be opened: {}", wt.path)
                    });
                    self.git_worktree = Some(picker);
                    return FeedOutcome::Ignored;
                }
                match self.shell.dispatch_command(Command::OpenGitWorktree {
                    path: wt.path,
                    side: None,
                }) {
                    Ok(Some(QueryResult::GitWorktreeOpened(outcome))) => {
                        if let Some(message) = outcome.message {
                            self.place_notice = Some(message);
                        }
                        self.record_outcome(FeedOutcome::Executed {
                            id: "git.open_worktree".into(),
                        })
                    }
                    Ok(_) => self.record_outcome(FeedOutcome::Executed {
                        id: "git.open_worktree".into(),
                    }),
                    Err(error) => {
                        picker.error = Some(format_api_error(&error));
                        self.git_worktree = Some(picker);
                        FeedOutcome::Ignored
                    }
                }
            }
            _ => {
                self.git_worktree = Some(picker);
                FeedOutcome::Ignored
            }
        }
    }

    pub(super) fn draw_git_worktree(&self, frame: &mut Frame<'_>, area: Rect, theme: &TuiTheme) {
        let Some(picker) = &self.git_worktree else {
            return;
        };
        let mut lines = Vec::new();
        lines.push(format!("Filter worktrees: {}_", picker.input));
        if let Some(error) = &picker.error {
            lines.push(format!("Error: {error}"));
        }
        let filtered = picker.filtered();
        let list_rows = usize::from(area.height.saturating_sub(6)).max(1);
        let selected = picker.selected.min(filtered.len().saturating_sub(1));
        let start = selected.saturating_sub(list_rows.saturating_sub(1));
        if filtered.is_empty() {
            lines.push("No Git worktrees listed.".into());
        } else {
            for (offset, wt) in filtered.iter().skip(start).take(list_rows).enumerate() {
                let idx = start + offset;
                let marker = if idx == selected { ">" } else { " " };
                let branch = if let Some(b) = wt.branch.as_deref() {
                    b.to_string()
                } else if wt.detached {
                    match wt.head.as_deref() {
                        Some(head) if !head.is_empty() => {
                            let short: String = head.chars().take(7).collect();
                            format!("detached {short}")
                        }
                        _ => "detached".to_string(),
                    }
                } else if wt.bare {
                    "bare".to_string()
                } else {
                    "unknown".to_string()
                };
                let state = worktree_state_text(wt);
                let suffix = if state.is_empty() {
                    String::new()
                } else {
                    format!(" [{state}]")
                };
                lines.push(format!("{marker} ({branch}) {}{suffix}", wt.path));
            }
        }
        lines.push("Enter open in opposite pane  Up/Down select  Type filter  Esc close".into());

        let block = Block::default()
            .title(" Open Sibling Git Worktree ")
            .borders(Borders::ALL)
            .style(theme.surface);
        frame.render_widget(Paragraph::new(lines.join("\n")).block(block), area);
    }

    pub(super) fn handle_git_stage_or_worktree_result(
        &mut self,
        id: String,
        result: Result<Option<QueryResult>, quickthorn_api::ApiError>,
    ) -> FeedOutcome {
        match result {
            Ok(Some(QueryResult::GitIndexOutcome(outcome))) => {
                match outcome {
                    GitIndexOutcome::ConfirmationRequired { prompt } => {
                        self.pending_git_stage_confirm = Some(prompt);
                    }
                    GitIndexOutcome::Applied { message, .. }
                    | GitIndexOutcome::Declined { message } => {
                        self.pending_git_stage_confirm = None;
                        self.place_notice = Some(message);
                    }
                }
                self.record_outcome(FeedOutcome::Executed { id })
            }
            Ok(Some(QueryResult::GitWorktreeOpened(outcome))) => {
                self.pending_git_stage_confirm = None;
                if let Some(message) = outcome.message {
                    self.place_notice = Some(message);
                }
                self.record_outcome(FeedOutcome::Executed { id })
            }
            Ok(_) => {
                self.pending_git_stage_confirm = None;
                self.record_outcome(FeedOutcome::Executed { id })
            }
            Err(err) => {
                self.pending_git_stage_confirm = None;
                self.record_outcome(FeedOutcome::Failed {
                    message: format_actionable_api_error(&err),
                })
            }
        }
    }

    pub(super) fn resolve_git_stage_confirm(&mut self, confirmed: bool) -> FeedOutcome {
        let result = self
            .shell
            .dispatch_command(Command::ConfirmGitStage { confirmed });
        self.handle_git_stage_or_worktree_result("git.stage".into(), result)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process;

    use crossterm::event::{KeyCode, KeyEvent};
    use ratatui::{backend::TestBackend, Terminal};

    use super::*;

    fn run_git(dir: &std::path::Path, args: &[&str]) -> String {
        let mut cmd = process::Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(name);
            }
        }
        let out = cmd
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn tui_worktree_picker_opens_sibling_with_root_fallback_and_refuses_missing() {
        let disk = tempfile::tempdir().unwrap();
        let main_dir = disk.path().join("main-repo");
        let linked_dir = disk.path().join("linked-repo");
        fs::create_dir_all(main_dir.join("src/parser")).unwrap();
        run_git(&main_dir, &["init", "-q", "-b", "main", "--template="]);
        fs::write(main_dir.join("src/parser/mod.rs"), "pub fn a() {}\n").unwrap();
        run_git(&main_dir, &["add", "."]);
        run_git(&main_dir, &["commit", "-qm", "init"]);
        let linked_str = linked_dir.to_string_lossy().into_owned();
        run_git(
            &main_dir,
            &["worktree", "add", "-q", "-b", "sibling", &linked_str],
        );

        let nested = main_dir.join("src/parser");
        let mut app = crate::test_support::open_isolated_app_with_settings(
            &nested,
            "version = 1\n[vcs]\ngit = true\n",
        );

        // Remove `src/parser` in linked worktree to trigger visible root fallback.
        fs::remove_dir_all(linked_dir.join("src")).unwrap();

        app.open_git_worktree_picker();
        let picker = app.git_worktree.as_ref().expect("picker open");
        assert_eq!(picker.worktrees.len(), 2);

        // Render once to ensure draw path is panic-free.
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
        terminal
            .draw(|frame| app.draw(frame))
            .expect("draw worktree picker");

        // Move down to linked worktree and press Enter -> opens root with fallback notice.
        app.handle_key(KeyEvent::from(KeyCode::Down));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(app.git_worktree.is_none());
        let notice = app.place_notice.as_deref().unwrap_or("");
        assert!(
            notice.contains("src/parser"),
            "expected fallback notice, got: {notice}"
        );

        // Delete linked worktree -> picker shows missing and refuses Enter.
        fs::remove_dir_all(&linked_dir).unwrap();
        app.open_git_worktree_picker();
        app.handle_key(KeyEvent::from(KeyCode::Down));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        let err = app
            .git_worktree
            .as_ref()
            .and_then(|p| p.error.as_deref())
            .unwrap_or("");
        assert!(
            err.contains("missing"),
            "expected missing refusal, got: {err}"
        );
    }

    #[test]
    fn tui_stage_confirmation_declining_keeps_index_unchanged() {
        let disk = tempfile::tempdir().unwrap();
        let repo = disk.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q", "-b", "main", "--template="]);
        fs::write(repo.join("doc.txt"), "v0\n").unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-qm", "init"]);

        // Create staged + unstaged (`MM`) edits.
        fs::write(repo.join("doc.txt"), "v1-staged\n").unwrap();
        run_git(&repo, &["add", "--", "doc.txt"]);
        fs::write(repo.join("doc.txt"), "v2-unstaged\n").unwrap();

        let mut app = crate::test_support::open_isolated_app_with_settings(
            &repo,
            "version = 1\n[vcs]\ngit = true\n",
        );

        let outcome = app.execute_or_confirm_with_origin(
            "git.stage",
            serde_json::json!({ "paths": ["doc.txt"] }),
            None,
        );
        assert!(matches!(outcome, FeedOutcome::Executed { .. }));
        assert!(app.pending_git_stage_confirm.is_some());

        // Press 'n' to decline -> staged blob stays `v1-staged`.
        app.handle_key(KeyEvent::from(KeyCode::Char('n')));
        assert!(app.pending_git_stage_confirm.is_none());
        assert_eq!(run_git(&repo, &["show", ":doc.txt"]), "v1-staged");
    }

    #[test]
    fn palette_route_open_git_worktree_without_path_opens_picker_and_locations_shows_worktrees() {
        let disk = tempfile::tempdir().unwrap();
        let repo = disk.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q", "-b", "main", "--template="]);
        fs::write(repo.join("README.md"), "hi\n").unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-qm", "init"]);

        let linked_dir = disk.path().join("wt-route");
        run_git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feature/route",
                linked_dir.to_str().unwrap(),
            ],
        );

        let mut app = crate::test_support::open_isolated_app_with_settings(
            &repo,
            "version = 1\n[vcs]\ngit = true\n",
        );

        // Opening the Locations picker populates worktree locations in TUI too.
        app.open_locations_picker(serde_json::json!({ "pane": "left" }))
            .expect("open locations picker");
        let loc_rows = app
            .locations
            .as_ref()
            .expect("locations picker open")
            .rows();
        assert!(
            loc_rows.iter().any(|r| r.group == "Git worktrees"),
            "expected Git worktrees in TUI locations picker, got: {loc_rows:?}"
        );
        app.locations = None;
        app.mode = crate::app::UiMode::Normal;

        // Routing `git.open_worktree` with null args (as palette/keymap does) opens the picker.
        let outcome = app.route_resolved_command_with_origin(
            "git.open_worktree".into(),
            serde_json::Value::Null,
            None,
        );
        assert!(matches!(outcome, FeedOutcome::Executed { .. }));
        let picker = app
            .git_worktree
            .as_ref()
            .expect("palette route must open worktree picker");
        assert_eq!(picker.worktrees.len(), 2);
    }
}
