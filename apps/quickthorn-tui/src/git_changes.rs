use std::collections::BTreeSet;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    Command, GitChangesPage, GitDiffKind, GitIndexOutcome, GitMarker, GitScanState,
    GitStageConfirmationPrompt, GitWindow, Query, QueryResult,
};
use ratatui::{
    layout::Rect,
    text::Line,
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::{format_api_error, handle_query, App, FeedOutcome, TuiTheme};

#[derive(Default)]
pub(super) struct GitView {
    selected: usize,
    /// Generation, index and unstaged marker of the row on screen.
    painted_jump: Option<(u64, usize, char)>,
    painted_path: Option<String>,
    marked: BTreeSet<String>,
    pending_stage_confirm: Option<GitStageConfirmationPrompt>,
    notice: Option<String>,
    error: Option<String>,
}

/// F3 compares unstaged edits when the row has them, else staged ones;
/// Shift+F3 the other kind.
fn diff_kind(unstaged: char, other: bool) -> GitDiffKind {
    if (unstaged != '.' && unstaged != '!') != other {
        GitDiffKind::Unstaged
    } else {
        GitDiffKind::Staged
    }
}

impl App {
    pub(super) fn git_settings(
        &self,
    ) -> Option<(bool, bool, bool, quickthorn_api::VcsBadgePosition)> {
        self.shell.with_workspace(|ws, registry, keymap| {
            match handle_query(Some(ws), registry, keymap, Query::GitSettings).ok()? {
                QueryResult::GitSettings {
                    installed,
                    enabled,
                    dim_ignored,
                    badge_position,
                } => Some((installed, enabled, dim_ignored, badge_position)),
                _ => None,
            }
        })
    }

    pub(super) fn installed_git_setting(&self) -> Option<bool> {
        let (installed, enabled, _, _) = self.git_settings()?;
        installed.then_some(enabled)
    }

    pub(super) fn dim_git_ignored(&self) -> bool {
        self.git_settings()
            .is_some_and(|(_, enabled, dim, _)| enabled && dim)
    }

    pub(super) fn vcs_badge_position(&self) -> quickthorn_api::VcsBadgePosition {
        self.git_settings()
            .map_or(quickthorn_api::VcsBadgePosition::Right, |(_, _, _, pos)| {
                pos
            })
    }

    pub(super) fn toggle_git_setting(&mut self) {
        let Some(enabled) = self.git_setting else {
            return;
        };
        match self.git_command(Command::SetGitEnabled { enabled: !enabled }) {
            Ok(()) => self.git_setting = Some(!enabled),
            Err(error) => {
                if let Some(screen) = self.settings.as_mut() {
                    screen.fail_validation(error);
                }
            }
        }
    }

    pub(super) fn git_setting_shortcut(&self) -> Option<&'static str> {
        self.git_setting.map(|enabled| {
            if enabled {
                "Ctrl+G Disable Git · Ctrl+G opens changes in workspace"
            } else {
                "Ctrl+G Enable Git integration"
            }
        })
    }

    fn git_command(&self, command: Command) -> Result<(), String> {
        self.shell
            .dispatch_command(command)
            .map(|_| ())
            .map_err(|error| format_api_error(&error))
    }

    pub(super) fn open_git_view(&mut self) -> bool {
        if !self
            .git_settings()
            .is_some_and(|(_, enabled, _, _)| enabled)
        {
            return false;
        }
        match self.git_command(Command::OpenGitChanges {
            pane: self.active_side.get(),
        }) {
            Ok(()) => self.git_view = Some(GitView::default()),
            Err(error) => self.last_error = Some(error),
        }
        true
    }

    fn git_page(&self, offset: usize, limit: usize) -> GitChangesPage {
        self.shell.with_workspace(|ws, registry, keymap| {
            match handle_query(
                Some(ws),
                registry,
                keymap,
                Query::GitChanges { offset, limit },
            ) {
                Ok(QueryResult::GitChanges(page)) => page,
                Ok(_) => GitChangesPage::Unavailable("Missing Git changes response".into()),
                Err(error) => GitChangesPage::Unavailable(format_api_error(&error)),
            }
        })
    }

    fn git_index_command(&self, command: Command) -> Result<Option<GitIndexOutcome>, String> {
        match self.shell.dispatch_command(command) {
            Ok(Some(QueryResult::GitIndexOutcome(outcome))) => Ok(Some(outcome)),
            Ok(_) => Ok(None),
            Err(error) => Err(format_api_error(&error)),
        }
    }

    fn apply_git_view_index_outcome(view: &mut GitView, outcome: Option<GitIndexOutcome>) {
        match outcome {
            Some(GitIndexOutcome::ConfirmationRequired { prompt }) => {
                view.pending_stage_confirm = Some(prompt);
                view.notice = None;
            }
            Some(GitIndexOutcome::Applied { message, .. }) => {
                view.pending_stage_confirm = None;
                view.marked.clear();
                view.painted_jump = None;
                view.notice = Some(message);
            }
            Some(GitIndexOutcome::Declined { message }) => {
                view.pending_stage_confirm = None;
                view.notice = Some(message);
            }
            None => {}
        }
    }

    pub(super) fn handle_git_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let Some(mut view) = self.git_view.take() else {
            return FeedOutcome::Ignored;
        };
        if view.pending_stage_confirm.is_some() {
            let no_mod = !event
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            let confirmed =
                no_mod && matches!(event.code, KeyCode::Char('y' | 'Y') | KeyCode::Enter);
            let declined = no_mod && matches!(event.code, KeyCode::Char('n' | 'N') | KeyCode::Esc);
            if confirmed || declined {
                match self.git_index_command(Command::ConfirmGitStage { confirmed }) {
                    Ok(outcome) => Self::apply_git_view_index_outcome(&mut view, outcome),
                    Err(error) => {
                        view.pending_stage_confirm = None;
                        view.error = Some(error);
                    }
                }
            }
            self.git_view = Some(view);
            return FeedOutcome::Ignored;
        }
        if event.code == KeyCode::Esc {
            return FeedOutcome::Ignored;
        }
        view.error = None;
        view.notice = None;
        if event.code == KeyCode::Char(' ') {
            if let Some(path) = view.painted_path.clone() {
                if !view.marked.remove(&path) {
                    view.marked.insert(path);
                }
            }
        } else if matches!(event.code, KeyCode::Char('s' | 'S')) {
            let paths = Self::git_view_target_paths(&view);
            if !paths.is_empty() {
                match self.git_index_command(Command::StageGitFiles {
                    paths: Some(paths),
                    confirmed: false,
                }) {
                    Ok(outcome) => Self::apply_git_view_index_outcome(&mut view, outcome),
                    Err(error) => view.error = Some(error),
                }
            }
        } else if matches!(event.code, KeyCode::Char('u' | 'U')) {
            let paths = Self::git_view_target_paths(&view);
            if !paths.is_empty() {
                match self.git_index_command(Command::UnstageGitFiles { paths: Some(paths) }) {
                    Ok(outcome) => Self::apply_git_view_index_outcome(&mut view, outcome),
                    Err(error) => view.error = Some(error),
                }
            }
        } else if event.code == KeyCode::Char('r') {
            view.painted_jump = None;
            if let Err(error) = self.git_command(Command::RefreshGitChanges) {
                view.error = Some(error);
            }
        } else if event.code == KeyCode::Enter {
            if let Some((generation, index, _)) = view.painted_jump.take() {
                match self.git_command(Command::JumpGitChange { generation, index }) {
                    Ok(()) => return FeedOutcome::Ignored,
                    Err(error) => view.error = Some(error),
                }
            }
        } else if event.code == KeyCode::F(3) {
            if let Some((generation, index, unstaged)) = view.painted_jump {
                let kind = diff_kind(unstaged, event.modifiers.contains(KeyModifiers::SHIFT));
                let opened = self
                    .git_command(Command::DiffGitChange {
                        generation,
                        index,
                        kind,
                    })
                    .and_then(|()| {
                        self.open_comparison("compare.files", serde_json::Value::Null)
                            .map_err(|error| format_api_error(&error))
                    });
                match opened {
                    Ok(()) => return FeedOutcome::Ignored,
                    Err(error) => view.error = Some(error),
                }
            }
        } else if let GitChangesPage::Ready { total, .. } = self.git_page(0, 0) {
            let previous = view.selected;
            let page_size = self.git_page_size();
            match event.code {
                KeyCode::Up => view.selected = view.selected.saturating_sub(1),
                KeyCode::Down if view.selected + 1 < total => view.selected += 1,
                KeyCode::PageUp => view.selected = view.selected.saturating_sub(page_size),
                KeyCode::PageDown => {
                    view.selected = (view.selected + page_size).min(total.saturating_sub(1))
                }
                _ => {}
            }
            if previous != view.selected {
                view.painted_jump = None;
            }
        }
        self.git_view = Some(view);
        FeedOutcome::Ignored
    }

    fn git_view_target_paths(view: &GitView) -> Vec<String> {
        if !view.marked.is_empty() {
            return view.marked.iter().cloned().collect();
        }
        view.painted_path.iter().cloned().collect()
    }

    fn git_page_size(&self) -> usize {
        usize::from(self.palette_size.get().1.saturating_sub(7)).clamp(1, 250)
    }

    pub(super) fn draw_git_view(&mut self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let page_size = self.git_page_size();
        let Some(view) = self.git_view.as_ref() else {
            return;
        };
        let mut selected = view.selected;
        let error_message = view.error.clone();
        let notice_message = view.notice.clone();
        let confirm_prompt = view.pending_stage_confirm.clone();
        let marked = view.marked.clone();
        let mut offset = selected / page_size * page_size;
        let mut page = self.git_page(offset, page_size);
        if let GitChangesPage::Ready {
            total,
            refreshing: false,
            ..
        } = &page
        {
            let last = total.saturating_sub(1);
            if selected > last {
                selected = last;
                let last_offset = selected / page_size * page_size;
                if last_offset != offset {
                    offset = last_offset;
                    page = self.git_page(offset, page_size);
                }
                if let Some(view) = &mut self.git_view {
                    view.selected = selected;
                }
            }
        }
        if let Some(view) = self.git_view.as_mut() {
            view.painted_path = match &page {
                GitChangesPage::Ready { rows, .. } => {
                    rows.get(selected - offset).map(|shown| shown.path.clone())
                }
                _ => None,
            };
            view.painted_jump = match &page {
                GitChangesPage::Ready {
                    generation,
                    rows,
                    refreshing: false,
                    error: None,
                    ..
                } if *generation != 0 && area.width > 2 => {
                    let row = selected - offset;
                    rows.get(row)
                        .filter(|shown| {
                            row < usize::from(area.height.saturating_sub(3)) && shown.can_jump
                        })
                        .map(|shown| (*generation, selected, shown.unstaged))
                }
                _ => None,
            };
        }
        let mut lines = match page {
            GitChangesPage::Pending => vec!["Scanning worktree...".into()],
            GitChangesPage::Disabled => vec!["Git integration is disabled.".into()],
            GitChangesPage::Closed => vec!["No worktree selected.".into()],
            GitChangesPage::Unavailable(error) => vec![format!("Git status unavailable: {error}")],
            GitChangesPage::Ready {
                branch,
                total,
                rows,
                refreshing,
                error,
                ..
            } => {
                let mut lines = vec![format!(
                    "{} · {total} changes",
                    branch.as_deref().unwrap_or("Unknown branch")
                )];
                if refreshing {
                    lines.push("Refreshing. Showing the previous scan.".into());
                }
                if let Some(error) = &error {
                    lines.push(format!(
                        "Refresh failed. Showing the previous scan. {error}"
                    ));
                }
                if total == 0 {
                    let clean = if refreshing || error.is_some() {
                        "The previous scan found no changes."
                    } else {
                        "Worktree is clean."
                    };
                    lines.push(clean.into());
                }
                for (index, row) in rows.iter().enumerate() {
                    let cursor = if offset + index == selected { ">" } else { " " };
                    let mark = if marked.contains(&row.path) { "*" } else { " " };
                    let original = row
                        .original
                        .as_ref()
                        .map(|name| format!("{} -> ", name.escape_debug()))
                        .unwrap_or_default();
                    let conflict = if row.conflict { " (conflict)" } else { "" };
                    lines.push(format!(
                        "{cursor}{mark} {} {} {original}{}{conflict}",
                        row.staged,
                        row.unstaged,
                        row.path.escape_debug()
                    ));
                }
                lines
            }
        };
        if let Some(prompt) = confirm_prompt {
            lines.push(format!(
                "Confirm [y/Enter replace staged, n/Esc cancel]: {}",
                prompt.message
            ));
        } else if let Some(notice) = notice_message {
            lines.push(notice);
        }
        lines.push(error_message.unwrap_or_else(|| {
            "Space Mark · S Stage · U Unstage · PgUp/PgDn Page · Enter Jump · F3 Diff · R Refresh · Esc Close".into()
        }));
        frame.render_widget(
            Paragraph::new(lines.join("\n"))
                .style(theme.surface)
                .block(Block::default().borders(Borders::ALL).title("Git Changes")),
            area,
        );
    }
}

impl App {
    /// Quick View's Git diff of the cursor file, when the user chose one with
    /// `git.quick_view_diff`: the title and one line per changed or kept row.
    /// The core reads the pane's status scan, so this never runs Git.
    pub(super) fn quick_view_git_lines(
        &self,
        rows: u16,
        theme: &TuiTheme,
    ) -> Option<(String, Vec<Line<'static>>)> {
        let answer = self.shell.with_workspace(|ws, registry, keymap| {
            handle_query(
                Some(ws),
                registry,
                keymap,
                Query::QuickViewGitDiff {
                    offset: 0,
                    len: u32::from(rows),
                },
            )
        });
        let Ok(QueryResult::QuickViewGitDiff(answer)) = answer else {
            return None;
        };
        let (kind, window) = (answer.kind?, answer.window?);
        let side = match kind {
            GitDiffKind::Staged => "staged",
            GitDiffKind::Unstaged => "unstaged",
        };
        let title = format!(" Quick View Git diff ({side}) ");
        let mut lines = Vec::new();
        if let Some([left, right]) = &window.labels {
            lines.push(Line::styled(
                format!("{} -> {}", left.escape_debug(), right.escape_debug()),
                theme.muted,
            ));
        }
        if let Some(error) = &window.error {
            lines.push(Line::styled(error.reason.clone(), theme.failure));
        } else if window.status == quickthorn_api::DiffStatus::Comparing {
            lines.push(Line::styled("Comparing...", theme.muted));
        } else if window.mode == Some(quickthorn_api::DiffMode::Binary) {
            lines.push(Line::styled("Binary files differ.", theme.muted));
        } else if window.hunk_count == Some(0) {
            lines.push(Line::styled("No differences.", theme.muted));
        }
        if let Some(quickthorn_api::DiffRows::Text { rows }) = &window.window {
            for row in rows {
                let left = row
                    .left
                    .as_ref()
                    .map(|line| line.text.escape_debug().to_string());
                let right = row
                    .right
                    .as_ref()
                    .map(|line| line.text.escape_debug().to_string());
                if row.hunk.is_none() {
                    lines.push(Line::styled(
                        format!("  {}", right.or(left).unwrap_or_default()),
                        theme.primary,
                    ));
                    continue;
                }
                if let Some(left) = left {
                    lines.push(Line::styled(format!("- {left}"), theme.failure));
                }
                if let Some(right) = right {
                    lines.push(Line::styled(format!("+ {right}"), theme.success));
                }
            }
        }
        Some((title, lines))
    }
}

pub(super) fn pane_git_summary(git: &GitWindow) -> String {
    let mut parts = vec![match git.state {
        GitScanState::Pending => "Git pending".into(),
        GitScanState::Current => "Git current".into(),
        GitScanState::Refreshing => "Git refreshing".into(),
        GitScanState::Stale => "Git stale".into(),
        GitScanState::Unavailable => match &git.reason {
            Some(reason) => format!("Git unavailable ({reason})"),
            None => "Git unavailable".into(),
        },
    }];
    if let Some(branch) = &git.branch {
        parts.push(branch.clone());
    } else if let Some(commit) = &git.detached_commit {
        let short: String = commit.chars().take(7).collect();
        parts.push(format!("detached {short}"));
    }
    if let Some(divergence) = git.ahead_behind {
        parts.push(format!(
            "ahead {} behind {}",
            divergence.ahead, divergence.behind
        ));
    }
    if git.state == GitScanState::Stale {
        parts.push("markers may be out of date".into());
    }
    parts.join(" · ")
}

pub(super) fn pane_svn_summary(svn: &quickthorn_api::SvnWindow) -> String {
    let mut parts = vec![match svn.state {
        GitScanState::Pending => "SVN pending".into(),
        GitScanState::Current => "SVN current".into(),
        GitScanState::Refreshing => "SVN refreshing".into(),
        GitScanState::Stale => "SVN stale".into(),
        GitScanState::Unavailable => match &svn.reason {
            Some(reason) => format!("SVN unavailable ({reason})"),
            None => "SVN unavailable".into(),
        },
    }];
    if let Some(branch) = &svn.branch {
        parts.push(branch.clone());
    }
    if let Some(revision) = svn.revision {
        parts.push(format!("r{revision}"));
    }
    if svn.state == GitScanState::Stale {
        parts.push("markers may be out of date".into());
    }
    parts.join(" · ")
}

pub(super) fn pane_git_marker(marker: GitMarker) -> String {
    match marker {
        GitMarker::Change {
            index,
            worktree,
            conflicted,
        } => {
            let letter = |value| if value == '.' { ' ' } else { value };
            if conflicted {
                return "!".into();
            }
            if [index, worktree] == ['?', '?'] {
                return "N".into();
            }
            format!("{}{}", letter(index), letter(worktree))
        }
        GitMarker::Folder {
            changed_descendants,
        } => format!("+{changed_descendants}"),
        GitMarker::Ignored => "I".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temp repo with `notes.txt` committed, edited and staged, then edited
    /// again on disk, opened in an isolated TUI with Git on.
    fn edited_repo() -> (tempfile::TempDir, crate::test_support::IsolatedApp) {
        let disk = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut git = process::Command::new("git");
            for (name, _) in std::env::vars_os() {
                if name.to_string_lossy().starts_with("GIT_") {
                    git.env_remove(name);
                }
            }
            let out = git
                .current_dir(disk.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        git(&["init", "-q", "--template="]);
        fs::write(disk.path().join("notes.txt"), "one\ntwo\n").unwrap();
        git(&["add", "notes.txt"]);
        git(&["commit", "-qm", "create notes"]);
        fs::write(disk.path().join("notes.txt"), "one\nTWO\n").unwrap();
        git(&["add", "notes.txt"]);
        fs::write(disk.path().join("notes.txt"), "one\nTWO\nthree\n").unwrap();
        let app = crate::test_support::open_isolated_app_with_settings(
            disk.path(),
            "version = 1\n[vcs]\ngit = true\n",
        );
        (disk, app)
    }

    fn rendered(app: &mut App, draw: impl FnOnce(&mut App, &mut Frame)) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal.draw(|frame| draw(app, frame)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    fn theme() -> TuiTheme {
        TuiTheme::from_choice(super::super::ThemeChoice::System)
    }

    /// git-quick-view-diff 3.1: F3 on a Git Changes row opens its unstaged
    /// diff, Shift+F3 its staged one, in the labelled comparison screen.
    #[test]
    fn git_f3_opens_the_rows_diff_in_the_comparison_screen() {
        let (_disk, mut app) = edited_repo();
        assert!(app.open_git_view());
        let deadline = Instant::now() + Duration::from_secs(60);
        while !rendered(&mut app, |app, frame| {
            app.draw_git_view(frame, frame.area(), &theme())
        })
        .contains("notes.txt")
        {
            assert!(Instant::now() < deadline, "Git never listed notes.txt");
            std::thread::sleep(Duration::from_millis(10));
        }
        app.handle_git_key(KeyCode::F(3).into());
        assert!(app.git_view.is_none());
        assert_eq!(app.mode, super::super::UiMode::Comparison);
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            app.refresh_comparison();
            let screen = rendered(&mut app, |app, frame| {
                app.draw_comparison(frame, frame.area(), &theme())
            });
            if screen.contains("On disk: notes.txt") && screen.contains("three") {
                assert!(screen.contains("Staged: notes.txt"), "{screen}");
                break;
            }
            assert!(Instant::now() < deadline, "no unstaged diff: {screen}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// git-quick-view-diff 3.1: `git.quick_view_diff` switches Quick View to
    /// the cursor file's staged diff, then its unstaged one.
    #[test]
    fn quick_view_shows_the_chosen_git_diff() {
        let (_disk, mut app) = edited_repo();
        app.execute_or_confirm("view.quick_toggle", serde_json::Value::Null);
        app.execute_command("cursor.last", serde_json::Value::Null)
            .unwrap();
        let screen = |app: &mut App| rendered(app, |app, frame| app.draw(frame));
        let deadline = Instant::now() + Duration::from_secs(60);
        // The pane's Git scan has to know the file before a diff is offered.
        while app
            .execute_command("git.quick_view_diff", serde_json::Value::Null)
            .is_err()
        {
            assert!(Instant::now() < deadline, "no Git diff offered");
            let _ = screen(&mut app);
            std::thread::sleep(Duration::from_millis(10));
        }
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let shown = screen(&mut app);
            if shown.contains("Quick View Git diff (staged)") && shown.contains("+ TWO") {
                assert!(shown.contains("- two"), "{shown}");
                break;
            }
            assert!(Instant::now() < deadline, "no staged diff: {shown}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// git-quick-view-diff 3.1: `git.file_history` opens the history screen
    /// for the cursor file; B blames 40 lines on request only.
    #[test]
    fn file_history_screen_lists_commits_and_blames_on_request() {
        let (_disk, mut app) = edited_repo();
        app.execute_command("cursor.last", serde_json::Value::Null)
            .unwrap();
        app.execute_or_confirm("git.file_history", serde_json::Value::Null);
        assert!(app.git_history.is_some(), "the history screen opens");
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let screen = rendered(&mut app, |app, frame| {
                app.draw_git_history(frame, frame.area(), &theme())
            });
            if screen.contains("create notes") {
                assert!(screen.contains("notes.txt · 1 commit"), "{screen}");
                assert!(!screen.contains("Blame of"), "{screen}");
                break;
            }
            assert!(Instant::now() < deadline, "no history: {screen}");
            std::thread::sleep(Duration::from_millis(10));
        }
        app.handle_git_history_key(KeyCode::Char('b').into());
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let screen = rendered(&mut app, |app, frame| {
                app.draw_git_history(frame, frame.area(), &theme())
            });
            if screen.contains("Blame of notes.txt, lines 1-40") {
                assert!(screen.contains("uncommitted"), "{screen}");
                break;
            }
            assert!(Instant::now() < deadline, "no blame: {screen}");
            std::thread::sleep(Duration::from_millis(10));
        }
        app.handle_git_history_key(KeyCode::Esc.into());
        assert!(app.git_history.is_none());
    }

    /// git-quick-view-diff group 3 review: blame shows each line's date,
    /// scrolls when the screen is shorter than the window, and Enter does not
    /// act on the commit list it covers.
    #[test]
    fn history_blame_shows_dates_scrolls_and_covers_the_list_keys() {
        let (_disk, mut app) = edited_repo();
        app.execute_command("cursor.last", serde_json::Value::Null)
            .unwrap();
        app.execute_or_confirm("git.file_history", serde_json::Value::Null);
        // Three rows of blame on a six-row screen: one line at a time.
        let short_screen = |app: &mut App| {
            rendered(app, |app, frame| {
                app.draw_git_history(frame, Rect::new(0, 0, 100, 6), &theme())
            })
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        while !short_screen(&mut app).contains("create notes") {
            assert!(Instant::now() < deadline, "no history");
            std::thread::sleep(Duration::from_millis(10));
        }
        app.handle_git_history_key(KeyCode::Char('b').into());
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let screen = short_screen(&mut app);
            if screen.contains("showing 1-1") {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs();
                let today = super::super::trash_route::format_deleted_at_compact(Some(
                    i64::try_from(now).unwrap(),
                ));
                assert!(screen.contains(&today), "{screen}");
                break;
            }
            assert!(
                Instant::now() < deadline,
                "no blame: {}",
                short_screen(&mut app)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        app.handle_git_history_key(KeyCode::Down.into());
        assert!(short_screen(&mut app).contains("showing 2-2"));
        app.handle_git_history_key(KeyCode::Enter.into());
        assert!(app.git_history.is_some(), "Enter stays on the blame");
        app.handle_git_history_key(KeyCode::Char('c').into());
        assert!(short_screen(&mut app).contains("create notes"));
    }
    use ratatui::{backend::TestBackend, Terminal};
    use std::{
        fs, process,
        time::{Duration, Instant},
    };

    #[test]
    fn git_enter_uses_the_painted_revision_even_if_a_new_scan_has_finished() {
        let disk = tempfile::tempdir().unwrap();
        fs::create_dir(disk.path().join("old")).unwrap();
        fs::create_dir(disk.path().join("new")).unwrap();
        let mut git = process::Command::new("git");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                git.env_remove(name);
            }
        }
        let init = git
            .current_dir(disk.path())
            .args(["init", "--template="])
            .output()
            .unwrap();
        assert!(init.status.success());
        fs::write(disk.path().join("old/first"), "old").unwrap();
        let mut app = crate::test_support::open_isolated_app_with_settings(
            disk.path(),
            "version = 1\n[vcs]\ngit = true\n",
        );
        assert!(app.open_git_view());
        let wait_for = |app: &App, path: &str| {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                if let GitChangesPage::Ready {
                    refreshing: false,
                    rows,
                    ..
                } = app.git_page(0, 1)
                {
                    if rows.first().is_some_and(|row| row.path == path) {
                        return;
                    }
                }
                assert!(Instant::now() < deadline, "Git never produced {path}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for(&app, "old/first");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|frame| {
                app.draw_git_view(
                    frame,
                    frame.area(),
                    &TuiTheme::from_choice(super::super::ThemeChoice::System),
                )
            })
            .unwrap();

        app.handle_git_key(KeyCode::Char('r').into());
        app.handle_git_key(KeyCode::Enter.into());
        assert!(app
            .git_view
            .as_ref()
            .is_some_and(|view| view.error.is_none()));

        wait_for(&app, "old/first");
        terminal
            .draw(|frame| {
                app.draw_git_view(
                    frame,
                    frame.area(),
                    &TuiTheme::from_choice(super::super::ThemeChoice::System),
                )
            })
            .unwrap();
        fs::remove_file(disk.path().join("old/first")).unwrap();
        fs::write(disk.path().join("new/second"), "new").unwrap();
        app.git_command(Command::RefreshGitChanges).unwrap();
        wait_for(&app, "new/second");
        let before = app.workspace_snapshot().unwrap();
        app.handle_git_key(KeyCode::Enter.into());
        assert!(app.git_view.is_some());
        assert_eq!(app.workspace_snapshot().unwrap().left, before.left);
        terminal
            .draw(|frame| {
                app.draw_git_view(
                    frame,
                    frame.area(),
                    &TuiTheme::from_choice(super::super::ThemeChoice::System),
                )
            })
            .unwrap();
        app.handle_git_key(KeyCode::Enter.into());
        assert!(app.git_view.is_none());
        assert_ne!(app.workspace_snapshot().unwrap().left, before.left);
    }
}
