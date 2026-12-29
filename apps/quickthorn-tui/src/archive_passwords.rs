//! Terminal archive password entry and retries.

use super::*;
use archive_dialogs::archive_modal;
use attributes_split::{centered_modal, field_style};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    ApiErrorKind, ArchivePasswordDecision, ArchivePasswordInput, ArchivePasswordPurpose,
    ArchivePasswordQuestion, ArchiveUnlockArgs, ParkedDecisions, VPathRepr,
};

#[derive(Default)]
pub(super) struct ArchiveSecret(Option<ArchivePasswordInput>);

impl ArchiveSecret {
    pub(super) fn cloned_input(&self) -> Option<ArchivePasswordInput> {
        self.0.clone()
    }

    pub(super) fn text(&self) -> &str {
        self.0
            .as_ref()
            .map_or("", ArchivePasswordInput::expose_secret)
    }

    pub(super) fn mask(&self) -> String {
        "*".repeat(self.text().chars().count())
    }

    pub(super) fn edit(&mut self, event: KeyEvent) -> bool {
        let text = self.text();
        let replacement = match event.code {
            KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => None,
            KeyCode::Backspace => {
                let Some((last, _)) = text.char_indices().next_back() else {
                    return false;
                };
                Some(ArchivePasswordInput::new(text[..last].to_owned()))
            }
            KeyCode::Char(ch) if is_text_input(event.modifiers, ch) => {
                // Reserve the entire new value before copying. The old input
                // is zeroized when replaced, including a removed character.
                let mut next = String::with_capacity(text.len() + ch.len_utf8());
                next.push_str(text);
                next.push(ch);
                Some(ArchivePasswordInput::new(next))
            }
            _ => return false,
        };
        self.0 = replacement;
        true
    }
}

pub(super) enum ArchiveRetry {
    Execute {
        id: String,
        args: serde_json::Value,
    },
    QuickView {
        offsets: ViewerOffsets,
        target: VPathRepr,
    },
    Job {
        id: JobId,
        generation: u64,
        question: ArchivePasswordQuestion,
    },
}

pub(super) struct ArchivePasswordDialog {
    archive: VPathRepr,
    retry: ArchiveRetry,
    input: ArchiveSecret,
    skip_focused: bool,
    error: Option<String>,
}

impl ArchivePasswordDialog {
    fn new(archive: VPathRepr, retry: ArchiveRetry, error: Option<String>) -> Self {
        Self {
            archive,
            retry,
            input: ArchiveSecret::default(),
            skip_focused: false,
            error,
        }
    }

    fn can_skip(&self) -> bool {
        matches!(&self.retry, ArchiveRetry::Job { question, .. } if question.purpose == ArchivePasswordPurpose::Read)
    }

    pub(super) fn draw(&self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let inner = archive_modal(
            frame,
            centered_modal(area, 76, 11),
            theme,
            "Archive password",
        );
        let archive = self.archive.as_str();
        let name = archive.rsplit('/').next().unwrap_or(archive);
        let mut lines = vec![
            Line::styled(presentation::escape(name), theme.primary),
            Line::styled(
                crate::settings::ARCHIVE_PASSWORD_RETENTION_NOTE,
                theme.muted,
            ),
            Line::styled(
                format!("Password: {}", self.input.mask()),
                field_style(!self.skip_focused, true, theme),
            ),
        ];
        if let ArchiveRetry::Job { id, question, .. } = &self.retry {
            let action = if question.purpose == ArchivePasswordPurpose::Create {
                "Create encrypted archive"
            } else {
                "Read encrypted archive"
            };
            lines.push(Line::styled(
                format!("Job #{id} · {action} · Attempt {}", question.attempt),
                theme.muted,
            ));
        }
        if self.can_skip() {
            lines.push(Line::styled(
                "Skip encrypted files",
                field_style(self.skip_focused, true, theme),
            ));
        }
        if let Some(error) = &self.error {
            lines.push(Line::styled(presentation::escape(error), theme.failure));
        }
        let keys = match self.retry {
            ArchiveRetry::Job { .. } if self.can_skip() => {
                "Tab Select | Enter Confirm | Esc Cancel job"
            }
            ArchiveRetry::Job { .. } => "Enter Confirm | Esc Cancel job",
            _ => "Enter Unlock | Esc Cancel",
        };
        lines.push(Line::styled(keys, theme.muted));
        frame.render_widget(
            Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }),
            inner,
        );
    }
}

impl App {
    pub(super) fn open_archive_password(&mut self, error: &ApiError, retry: ArchiveRetry) -> bool {
        let (archive, rejected) = match &error.kind {
            ApiErrorKind::ArchivePasswordRequired { archive, .. } => (archive, false),
            ApiErrorKind::ArchivePasswordRejected { archive } => (archive, true),
            _ => return false,
        };
        self.archive_password_dialog = Some(ArchivePasswordDialog::new(
            archive.clone(),
            retry,
            rejected.then(|| "Password rejected. Try again.".to_owned()),
        ));
        self.last_error = None;
        true
    }

    pub(super) fn open_job_archive_password(&mut self, job: &JobInfo) -> bool {
        let Some(ParkedDecisions::ArchivePassword(question)) = &job.decisions else {
            return false;
        };
        if job.state != JobState::AwaitingDecision {
            return false;
        }
        self.archive_password_dialog = Some(ArchivePasswordDialog::new(
            question.archive.clone(),
            ArchiveRetry::Job {
                id: job.id,
                generation: job.generation,
                question: question.clone(),
            },
            (question.attempt > 1).then(|| "Password rejected. Try again.".to_owned()),
        ));
        true
    }

    pub(super) fn handle_archive_password_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let Some(dialog) = &mut self.archive_password_dialog else {
            return FeedOutcome::Ignored;
        };
        match event.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down if dialog.can_skip() => {
                dialog.skip_focused = !dialog.skip_focused;
                FeedOutcome::Ignored
            }
            KeyCode::Esc => self.answer_archive_password(ArchivePasswordDecision::Cancel),
            KeyCode::Enter if dialog.skip_focused => {
                self.answer_archive_password(ArchivePasswordDecision::SkipEncrypted)
            }
            KeyCode::Enter => self.answer_archive_password(ArchivePasswordDecision::Retry),
            _ => {
                if !dialog.skip_focused && dialog.input.edit(event) {
                    dialog.error = None;
                }
                FeedOutcome::Ignored
            }
        }
    }

    fn answer_archive_password(&mut self, decision: ArchivePasswordDecision) -> FeedOutcome {
        let Some(mut dialog) = self.archive_password_dialog.take() else {
            return FeedOutcome::Ignored;
        };
        let mut password = dialog.input.0.take();
        if decision == ArchivePasswordDecision::Retry
            && password
                .as_ref()
                .is_none_or(|value| value.expose_secret().is_empty())
        {
            dialog.error = Some("Enter the archive password.".into());
            self.archive_password_dialog = Some(dialog);
            return FeedOutcome::Ignored;
        }

        let answer = match &dialog.retry {
            ArchiveRetry::Job {
                id,
                generation,
                question,
            } => {
                let unlock = match (decision, question.purpose) {
                    (ArchivePasswordDecision::Retry, ArchivePasswordPurpose::Read) => {
                        self.unlock_archive(&dialog.archive, password.take())
                    }
                    _ => Ok(()),
                };
                unlock.and_then(|()| {
                    self.shell
                        .dispatch_command(Command::ResolveArchivePassword {
                            job: *id,
                            decision,
                            expected_generation: Some(*generation),
                            password: (decision == ArchivePasswordDecision::Retry
                                && question.purpose == ArchivePasswordPurpose::Create)
                                .then_some(password)
                                .flatten(),
                        })?;
                    Ok(())
                })
            }
            retry if decision == ArchivePasswordDecision::Cancel => {
                if let ArchiveRetry::QuickView { target, .. } = retry {
                    self.quick_view_password_dismissal = Some(target.clone());
                }
                return FeedOutcome::Ignored;
            }
            _ => self.unlock_archive(&dialog.archive, password),
        };

        if let Err(error) = answer {
            let message = if matches!(error.kind, ApiErrorKind::ArchivePasswordRejected { .. }) {
                "Password rejected. Try again.".into()
            } else {
                format_typed_api_error(&error)
            };
            if decision == ArchivePasswordDecision::Cancel {
                return self.record_outcome(FeedOutcome::Failed { message });
            }
            dialog.error = Some(message);
            self.archive_password_dialog = Some(dialog);
            return FeedOutcome::Ignored;
        }

        match dialog.retry {
            ArchiveRetry::Execute { id, args } => self.execute_or_confirm(&id, args),
            ArchiveRetry::QuickView { offsets, .. } => {
                self.sync_quick_view(offsets);
                FeedOutcome::Ignored
            }
            ArchiveRetry::Job { id, .. } => {
                self.record_outcome(FeedOutcome::ConflictResolved { job: id })
            }
        }
    }

    fn unlock_archive(
        &self,
        archive: &VPathRepr,
        password: Option<ArchivePasswordInput>,
    ) -> Result<(), ApiError> {
        let password =
            password.ok_or_else(|| api_internal("Enter the archive password.".into()))?;
        self.shell.with_workspace_mut(|ws, _| {
            ws.unlock_archive(ArchiveUnlockArgs {
                archive: archive.clone(),
                password,
            })
            .map_err(ApiError::from)
        })
    }
}
