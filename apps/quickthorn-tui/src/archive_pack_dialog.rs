//! Terminal options for creating an archive with file.pack.

use super::*;
use archive_dialogs::archive_modal;
use archive_passwords::ArchiveSecret;
use attributes_split::{centered_modal, field_style};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{PackArgs, PackEncryption, PackEncryptionMethod};
use quickthorn_vfs::ArchiveKind;

const PACK: &str = "file.pack";

#[derive(Default)]
pub(super) struct PackDialog {
    name: String,
    encrypt: bool,
    hide_names: bool,
    no_compression: bool,
    password: ArchiveSecret,
    confirm: ArchiveSecret,
    field: usize,
    error: Option<String>,
    binding_chord: Option<String>,
}

impl PackDialog {
    fn encryption_format(&self) -> Option<ArchiveKind> {
        let (_, ext) = self.name.trim().rsplit_once('.')?;
        if ext.eq_ignore_ascii_case("zip") {
            Some(ArchiveKind::Zip)
        } else if ext.eq_ignore_ascii_case("7z") {
            Some(ArchiveKind::SevenZ)
        } else {
            None
        }
    }

    fn can_hide_names(&self) -> bool {
        self.encryption_format() == Some(ArchiveKind::SevenZ)
    }

    fn field_count(&self) -> usize {
        if self.encrypt {
            5
        } else {
            1 + usize::from(self.encryption_format().is_some()) + usize::from(self.is_zip())
        }
    }

    fn is_zip(&self) -> bool {
        self.encryption_format() == Some(ArchiveKind::Zip)
    }

    /// The last field of a ZIP; a 7z has the file names there instead.
    fn compression_field(&self) -> Option<usize> {
        self.is_zip().then_some(if self.encrypt { 4 } else { 2 })
    }

    fn edit(&mut self, event: KeyEvent) {
        let count = self.field_count();
        let on_compression = self.compression_field() == Some(self.field);
        match event.code {
            KeyCode::Up | KeyCode::BackTab => self.field = (self.field + count - 1) % count,
            KeyCode::Down | KeyCode::Tab => self.field = (self.field + 1) % count,
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if on_compression => {
                self.no_compression = !self.no_compression;
            }
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if self.field == 1 => {
                self.encrypt = !self.encrypt;
                if !self.encrypt {
                    self.clear_secrets();
                }
            }
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if self.field == 4 => {
                self.hide_names = !self.hide_names;
            }
            _ => match self.field {
                0 => self.edit_name(event),
                _ if on_compression => {}
                2 => {
                    self.password.edit(event);
                }
                3 => {
                    self.confirm.edit(event);
                }
                _ => {}
            },
        }
        self.error = None;
    }

    fn clear_secrets(&mut self) {
        self.hide_names = false;
        self.password = ArchiveSecret::default();
        self.confirm = ArchiveSecret::default();
    }

    fn edit_name(&mut self, event: KeyEvent) {
        match event.code {
            KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => self.name.clear(),
            KeyCode::Backspace => {
                self.name.pop();
            }
            KeyCode::Char(ch) if is_text_input(event.modifiers, ch) => self.name.push(ch),
            _ => return,
        }
        if self.encryption_format().is_none() {
            self.encrypt = false;
            self.clear_secrets();
        } else if !self.can_hide_names() {
            self.hide_names = false;
        }
        self.no_compression &= self.is_zip();
    }

    fn args(&self) -> Result<PackArgs, &'static str> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Enter an archive name with its extension.");
        }
        if !self.encrypt {
            return Ok(PackArgs {
                name: name.into(),
                encryption: None,
                password: None,
                no_compression: self.no_compression,
            });
        }
        let password = self.password.text();
        if password.is_empty() {
            return Err("Enter a password.");
        }
        if password != self.confirm.text() {
            return Err("Passwords do not match.");
        }

        Ok(PackArgs {
            name: name.into(),
            encryption: Some(PackEncryption {
                method: PackEncryptionMethod::Aes256,
                encrypt_names: self.hide_names,
            }),
            password: self.password.cloned_input(),
            no_compression: self.no_compression,
        })
    }

    pub(super) fn draw(&self, frame: &mut Frame, area: Rect, theme: &TuiTheme) {
        let inner = archive_modal(frame, centered_modal(area, 78, 14), theme, "Pack files");
        let fields = [
            (
                format!("Archive name: {}", presentation::escape(&self.name)),
                true,
            ),
            (
                format!("Encrypt with a password: [{}]", check(self.encrypt)),
                self.encryption_format().is_some(),
            ),
            (format!("Password: {}", self.password.mask()), self.encrypt),
            (
                format!("Confirm password: {}", self.confirm.mask()),
                self.encrypt,
            ),
            (
                format!(
                    "Also hide file names (7z only): [{}]",
                    check(self.hide_names)
                ),
                self.encrypt && self.can_hide_names(),
            ),
        ];
        let mut lines: Vec<_> = fields
            .into_iter()
            .enumerate()
            .map(|(index, (text, available))| {
                let focused = self.field == index && self.compression_field() != Some(index);
                Line::styled(text, field_style(focused, available, theme))
            })
            .collect();
        lines.push(Line::styled(
            format!(
                "Do not compress, larger archive (zip only): [{}]",
                check(self.no_compression)
            ),
            field_style(
                self.compression_field() == Some(self.field),
                self.is_zip(),
                theme,
            ),
        ));
        if self.encryption_format() == Some(ArchiveKind::Zip) {
            lines.push(Line::styled(
                "Windows Explorer cannot open AES-encrypted zip files.",
                theme.muted,
            ));
        }
        if let Some(error) = &self.error {
            lines.push(Line::styled(presentation::escape(error), theme.failure));
        }
        lines.push(Line::styled(
            "Tab Field | Space Toggle | Enter Pack | Esc Cancel",
            theme.muted,
        ));
        frame.render_widget(
            Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }),
            inner,
        );
    }
}

fn check(value: bool) -> char {
    if value {
        'x'
    } else {
        ' '
    }
}

impl App {
    pub(super) fn open_pack_dialog(&mut self, binding_chord: Option<String>) -> FeedOutcome {
        self.pack_dialog = Some(PackDialog {
            binding_chord,
            ..PackDialog::default()
        });
        self.record_outcome(FeedOutcome::NeedsName { id: PACK.into() })
    }

    pub(super) fn handle_pack_key(&mut self, event: KeyEvent) -> FeedOutcome {
        let Some(dialog) = &mut self.pack_dialog else {
            return FeedOutcome::Ignored;
        };
        match event.code {
            KeyCode::Esc => {
                self.pack_dialog = None;
                return FeedOutcome::NameCancelled;
            }
            KeyCode::Enter => {}
            _ => {
                dialog.edit(event);
                return FeedOutcome::Ignored;
            }
        }

        let args = match dialog.args() {
            Ok(args) => args,
            Err(error) => {
                dialog.error = Some(error.into());
                return FeedOutcome::Ignored;
            }
        };
        let result = self.shell.with_workspace_mut(|ws, _| {
            ws.execute_archive_pack(args, dialog.binding_chord.as_deref())
                .map_err(ApiError::from)
        });
        match result {
            Ok(()) => {
                self.pack_dialog = None;
                self.record_outcome(FeedOutcome::Executed { id: PACK.into() })
            }
            Err(error) => {
                if let Some(dialog) = &mut self.pack_dialog {
                    dialog.error = Some(format_actionable_api_error(&error));
                }
                FeedOutcome::Ignored
            }
        }
    }
}
