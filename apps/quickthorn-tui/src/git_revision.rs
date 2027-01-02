//! Git revision picker overlay for `git.open_revision` (`git-revision-browse`).
//! Core owns ref discovery (`Query::GitRevisions`) and mounting (`Command::OpenGitRevision`).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    Command, GitRevisionRef, GitRevisionRefKind, GitRevisionsAnswer, Query, QueryResult,
};
use ratatui::{
    layout::Rect,
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::{format_api_error, handle_query, App, FeedOutcome, TuiTheme};

#[derive(Default)]
pub(super) struct GitRevisionPicker {
    pub(super) input: String,
    pub(super) selected: usize,
    pub(super) refs: Vec<GitRevisionRef>,
    pub(super) error: Option<String>,
}

impl GitRevisionPicker {
    pub(super) fn filtered(&self) -> Vec<&GitRevisionRef> {
        let needle = self.input.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.refs.iter().collect();
        }
        self.refs
            .iter()
            .filter(|item| {
                item.name.to_ascii_lowercase().contains(&needle)
                    || item.short_oid.to_ascii_lowercase().contains(&needle)
                    || item.oid.to_ascii_lowercase().starts_with(&needle)
                    || item.summary.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    pub(super) fn chosen_rev(&self) -> Option<String> {
        let filtered = self.filtered();
        if let Some(item) = filtered.get(self.selected) {
            return Some(item.name.clone());
        }
        let typed = self.input.trim();
        if !typed.is_empty() {
            return Some(typed.to_owned());
        }
        None
    }
}

fn kind_tag(kind: GitRevisionRefKind) -> &'static str {
    match kind {
        GitRevisionRefKind::Branch => "branch",
        GitRevisionRefKind::Tag => "tag",
        GitRevisionRefKind::RemoteBranch => "remote",
        GitRevisionRefKind::Commit => "commit",
    }
}

impl App {
    /// Open the Git revision picker populated from `Query::GitRevisions`.
    pub(super) fn open_git_revision_picker(&mut self) {
        let answer = self.shell.with_workspace(|ws, registry, keymap| {
            match handle_query(Some(ws), registry, keymap, Query::GitRevisions) {
                Ok(QueryResult::GitRevisions(answer)) => answer,
                Ok(_) => GitRevisionsAnswer::Unavailable("Missing revision response".into()),
                Err(error) => GitRevisionsAnswer::Unavailable(format_api_error(&error)),
            }
        });
        let picker = match answer {
            GitRevisionsAnswer::Ready { refs, .. } => GitRevisionPicker {
                refs,
                ..GitRevisionPicker::default()
            },
            GitRevisionsAnswer::Disabled => GitRevisionPicker {
                error: Some(
                    "Git integration is off. Turn it on in Settings -> Version control.".into(),
                ),
                ..GitRevisionPicker::default()
            },
            GitRevisionsAnswer::Unavailable(message) => GitRevisionPicker {
                error: Some(message),
                ..GitRevisionPicker::default()
            },
        };
        self.git_revision = Some(picker);
    }

    pub(super) fn handle_git_revision_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let Some(mut picker) = self.git_revision.take() else {
            return FeedOutcome::Ignored;
        };
        if event.code == KeyCode::Esc {
            return FeedOutcome::Ignored;
        }
        let page = usize::from(self.palette_size.get().1.saturating_sub(6)).max(1);
        match event.code {
            KeyCode::Up => {
                picker.selected = picker.selected.saturating_sub(1);
                self.git_revision = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::Down => {
                let last = picker.filtered().len().saturating_sub(1);
                picker.selected = (picker.selected + 1).min(last);
                self.git_revision = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::PageUp => {
                picker.selected = picker.selected.saturating_sub(page);
                self.git_revision = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::PageDown => {
                let last = picker.filtered().len().saturating_sub(1);
                picker.selected = (picker.selected + page).min(last);
                self.git_revision = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::Backspace => {
                picker.input.pop();
                picker.selected = 0;
                picker.error = None;
                self.git_revision = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::Char(ch)
                if !event.modifiers.contains(KeyModifiers::CONTROL)
                    && !event.modifiers.contains(KeyModifiers::ALT) =>
            {
                picker.input.push(ch);
                picker.selected = 0;
                picker.error = None;
                self.git_revision = Some(picker);
                FeedOutcome::Ignored
            }
            KeyCode::Enter => {
                let Some(rev) = picker.chosen_rev() else {
                    picker.error = Some("Enter a Git revision name or commit SHA.".into());
                    self.git_revision = Some(picker);
                    return FeedOutcome::Ignored;
                };
                match self
                    .shell
                    .dispatch_command(Command::OpenGitRevision { rev, side: None })
                {
                    Ok(_) => self.record_outcome(FeedOutcome::Executed {
                        id: "git.open_revision".into(),
                    }),
                    Err(error) => {
                        picker.error = Some(format_api_error(&error));
                        self.git_revision = Some(picker);
                        FeedOutcome::Ignored
                    }
                }
            }
            _ => {
                self.git_revision = Some(picker);
                FeedOutcome::Ignored
            }
        }
    }

    pub(super) fn draw_git_revision(&self, frame: &mut Frame<'_>, area: Rect, theme: &TuiTheme) {
        let Some(picker) = &self.git_revision else {
            return;
        };
        let mut lines = Vec::new();
        lines.push(format!("Revision / filter: {}_", picker.input));
        if let Some(error) = &picker.error {
            lines.push(format!("Error: {error}"));
        }
        let filtered = picker.filtered();
        let list_rows = usize::from(area.height.saturating_sub(6)).max(1);
        let selected = picker.selected.min(filtered.len().saturating_sub(1));
        let start = selected.saturating_sub(list_rows.saturating_sub(1));
        if filtered.is_empty() {
            if picker.input.trim().is_empty() {
                lines.push(
                    "No revisions listed. Type any ref or commit SHA and press Enter.".into(),
                );
            } else {
                lines.push(format!(
                    "Press Enter to open custom revision `{}`",
                    picker.input.trim()
                ));
            }
        } else {
            for (offset, item) in filtered.iter().skip(start).take(list_rows).enumerate() {
                let idx = start + offset;
                let marker = if idx == selected { ">" } else { " " };
                let summary = if item.summary.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", item.summary)
                };
                lines.push(format!(
                    "{marker} [{}] {} ({}){summary}",
                    kind_tag(item.kind),
                    item.name,
                    item.short_oid,
                ));
            }
        }
        lines.push("Enter open  Up/Down select  Type filter or ref/SHA  Esc close".into());

        let block = Block::default()
            .title(" Open Git revision (read-only) ")
            .borders(Borders::ALL)
            .style(theme.surface);
        let paragraph = Paragraph::new(lines.join("\n")).block(block);
        frame.render_widget(paragraph, area);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process;

    use crossterm::event::{KeyCode, KeyEvent};
    use quickthorn_api::{Row, RowEntryKind};
    use ratatui::{backend::TestBackend, Terminal};

    use super::*;
    use crate::app::{format_row, FeedOutcome, ThemeChoice};

    fn tagged_repo() -> (tempfile::TempDir, crate::test_support::IsolatedApp) {
        let disk = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut cmd = process::Command::new("git");
            for (name, _) in std::env::vars_os() {
                if name.to_string_lossy().starts_with("GIT_") {
                    cmd.env_remove(name);
                }
            }
            let out = cmd
                .current_dir(disk.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        git(&["init", "-q", "--template="]);
        fs::write(disk.path().join("notes.txt"), "v1\n").unwrap();
        git(&["add", "notes.txt"]);
        git(&["commit", "-qm", "initial"]);
        git(&["tag", "v1"]);
        fs::write(disk.path().join("notes.txt"), "v2\n").unwrap();
        git(&["add", "notes.txt"]);
        git(&["commit", "-qm", "second"]);
        git(&["tag", "v2"]);
        let app = crate::test_support::open_isolated_app_with_settings(
            disk.path(),
            "version = 1\n[vcs]\ngit = true\n",
        );
        (disk, app)
    }

    fn rendered(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(110, 30)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn revision_picker_opens_tagged_revision_and_renders_read_only_header_and_compare_notice() {
        let (_disk, mut app) = tagged_repo();
        app.execute_or_confirm("git.open_revision", serde_json::Value::Null);
        assert!(
            app.git_revision.is_some(),
            "picker should open on bare command"
        );

        let picker_screen = rendered(&mut app);
        assert!(
            picker_screen.contains("Open Git revision (read-only)"),
            "expected picker title, got:\n{picker_screen}"
        );
        assert!(
            picker_screen.contains("v1"),
            "expected tag v1 in picker, got:\n{picker_screen}"
        );

        // Filter to `v1` and press Enter to open it.
        for ch in "v1".chars() {
            app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
        }
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(
            app.git_revision.is_none(),
            "picker closes after opening revision"
        );

        let pane_screen = rendered(&mut app);
        assert!(
            pane_screen.contains("Git: v1 (") && pane_screen.contains("[RO]"),
            "expected read-only Git header in pane, got:\n{pane_screen}"
        );

        // Comparing the revision pane against the disk pane in the other pane shows the notice.
        // A late file report can change a listing meanwhile. The app then asks to
        // compare again, so do that.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let outcome = loop {
            let outcome = app.execute_or_confirm("panel.compare_dirs", serde_json::Value::Null);
            let again = matches!(&outcome, FeedOutcome::Failed { message }
                if message.contains("Run Compare Directories again"));
            if !again || std::time::Instant::now() > deadline {
                break outcome;
            }
        };
        assert!(
            app.place_notice
                .as_deref()
                .is_some_and(|n| n.contains("Directory Sync")),
            "expected compare notice, got {:?} after {outcome:?}",
            app.place_notice
        );
    }

    #[test]
    fn row_formatter_shows_submodule_and_lfs_badges() {
        let theme = TuiTheme::from_choice(ThemeChoice::System);
        let sub_row = Row {
            name: "vendor".into(),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_parent: false,
            size: 0,
            mtime: None,
            selected: false,
            pending_cut: false,
            match_line: None,
            match_column: None,
            file_color: None,
            dir_size_computed: false,
            dir_size_pending: false,
            entry_token: None,
            content_identity: Some("1234567890abcdef".into()),
            entry_kind: Some(RowEntryKind::GitSubmodule {
                commit: "1234567890abcdef".into(),
                short_commit: "1234567".into(),
            }),
        };
        let sub_text: String = format_row(&sub_row, false, true, &theme)
            .spans
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(sub_text.contains("[sub 1234567]"), "sub row: {sub_text}");

        let lfs_row = Row {
            name: "model.bin".into(),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_parent: false,
            size: 130,
            mtime: None,
            selected: false,
            pending_cut: false,
            match_line: None,
            match_column: None,
            file_color: None,
            dir_size_computed: false,
            dir_size_pending: false,
            entry_token: None,
            content_identity: Some("deadbeef".into()),
            entry_kind: Some(RowEntryKind::GitLfsPointer {
                oid: Some("sha256:deadbeef".into()),
                size: Some(4096),
            }),
        };
        let lfs_text: String = format_row(&lfs_row, false, true, &theme)
            .spans
            .into_iter()
            .map(|s| s.content.into_owned())
            .collect();
        assert!(lfs_text.contains("[LFS]"), "lfs row: {lfs_text}");
    }
}
