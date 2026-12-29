//! Keyboard-driven dialogs for Change Attributes (`file.change_attributes`),
//! Split File (`file.split`), and Combine Files (`file.combine`).

use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_api::{
    ChangeAttributesArgs, CombineFilesArgs, LocationCapabilities, SplitFileArgs, SplitManifestKind,
    VPathRepr,
};

pub(super) const MIN_SPLIT_PART_SIZE_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone)]
pub(super) struct ChangeAttributesDialog {
    pub(super) capabilities: LocationCapabilities,
    pub(super) target_summary: String,
    pub(super) set_now: bool,
    pub(super) mtime_input: String,
    pub(super) atime_input: String,
    pub(super) reference_path_input: String,
    pub(super) read_only: Option<bool>,
    pub(super) hidden: Option<bool>,
    pub(super) archive: Option<bool>,
    pub(super) posix_mode_input: String,
    pub(super) recursive: bool,
    pub(super) focused: usize,
    pub(super) error: Option<String>,
}

impl ChangeAttributesDialog {
    const FIELD_COUNT: usize = 9;

    fn any_supported(&self) -> bool {
        self.capabilities.set_mtime
            || self.capabilities.set_windows_attrs
            || self.capabilities.set_posix_mode
    }

    fn cycle_tristate(value: &mut Option<bool>) {
        *value = match *value {
            None => Some(true),
            Some(true) => Some(false),
            Some(false) => None,
        };
    }

    fn tristate_label(value: Option<bool>) -> &'static str {
        match value {
            None => "Unchanged",
            Some(true) => "Set",
            Some(false) => "Clear",
        }
    }

    fn build_args(&self) -> Result<ChangeAttributesArgs, String> {
        if !self.any_supported() {
            return Err("This location does not support changing file attributes.".to_owned());
        }

        let mut args = ChangeAttributesArgs::default();
        let mut has_change = false;

        let mtime_trimmed = self.mtime_input.trim();
        let atime_trimmed = self.atime_input.trim();
        let ref_trimmed = self.reference_path_input.trim();
        let has_explicit_time = !mtime_trimmed.is_empty() || !atime_trimmed.is_empty();
        let has_reference = !ref_trimmed.is_empty();

        if self.set_now && (has_explicit_time || has_reference) {
            return Err(
                "Choose 'Set time to now', custom timestamps, or a reference file — not a combination."
                    .to_owned(),
            );
        }
        if has_reference && has_explicit_time {
            return Err(
                "Choose either a reference file path or explicit mtime/atime, not both.".to_owned(),
            );
        }

        if self.set_now {
            if !self.capabilities.set_mtime {
                return Err("Changing timestamps is not supported on this location.".to_owned());
            }
            args.set_now = true;
            has_change = true;
        } else if has_reference {
            if !self.capabilities.set_mtime {
                return Err("Changing timestamps is not supported on this location.".to_owned());
            }
            args.reference_path = Some(VPathRepr::new(ref_trimmed));
            has_change = true;
        } else if has_explicit_time {
            if !self.capabilities.set_mtime {
                return Err("Changing timestamps is not supported on this location.".to_owned());
            }
            if !mtime_trimmed.is_empty() {
                args.mtime = Some(parse_mtime_seconds(mtime_trimmed)?);
            }
            if !atime_trimmed.is_empty() {
                args.atime = Some(parse_mtime_seconds(atime_trimmed)?);
            }
            has_change = true;
        }

        if self.read_only.is_some() || self.hidden.is_some() || self.archive.is_some() {
            if !self.capabilities.set_windows_attrs {
                return Err(
                    "Windows file attributes are not supported on this location.".to_owned(),
                );
            }
            args.read_only = self.read_only;
            args.hidden = self.hidden;
            args.archive = self.archive;
            has_change = true;
        }

        let posix_trimmed = self.posix_mode_input.trim();
        if !posix_trimmed.is_empty() {
            if !self.capabilities.set_posix_mode {
                return Err("POSIX mode bits are not supported on this location.".to_owned());
            }
            let mode = parse_posix_mode(posix_trimmed)?;
            args.posix_mode = Some(mode);
            has_change = true;
        }

        if !has_change {
            return Err("Choose at least one attribute or timestamp change to apply.".to_owned());
        }

        args.recursive = self.recursive;
        Ok(args)
    }
}

#[derive(Debug, Clone)]
pub(super) struct SplitFileDialog {
    pub(super) source_summary: String,
    pub(super) destination_dir: String,
    pub(super) part_size_input: String,
    pub(super) manifest: SplitManifestKind,
    pub(super) focused: usize,
    pub(super) error: Option<String>,
}

impl SplitFileDialog {
    const FIELD_COUNT: usize = 3;

    fn cycle_manifest(&mut self, forward: bool) {
        self.manifest = match (self.manifest, forward) {
            (SplitManifestKind::None, true) | (SplitManifestKind::Sha256, false) => {
                SplitManifestKind::Crc
            }
            (SplitManifestKind::Crc, true) | (SplitManifestKind::None, false) => {
                SplitManifestKind::Sha256
            }
            (SplitManifestKind::Sha256, true) | (SplitManifestKind::Crc, false) => {
                SplitManifestKind::None
            }
        };
    }

    fn manifest_label(kind: SplitManifestKind) -> &'static str {
        match kind {
            SplitManifestKind::None => "None",
            SplitManifestKind::Crc => "CRC (.crc)",
            SplitManifestKind::Sha256 => "SHA-256 (.sha256)",
        }
    }

    fn build_args(&self) -> Result<SplitFileArgs, String> {
        let part_size_bytes = parse_byte_size(&self.part_size_input)?;
        if part_size_bytes < MIN_SPLIT_PART_SIZE_BYTES {
            return Err("Part size must be at least 64 KiB (65,536 bytes).".to_owned());
        }
        let dest = self.destination_dir.trim();
        Ok(SplitFileArgs {
            source: None,
            destination_dir: (!dest.is_empty()).then(|| VPathRepr::new(dest)),
            part_size_bytes,
            manifest: self.manifest,
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct CombineFilesDialog {
    pub(super) input_summary: String,
    pub(super) destination_input: String,
    pub(super) verify_manifest: bool,
    pub(super) focused: usize,
    pub(super) error: Option<String>,
}

impl CombineFilesDialog {
    const FIELD_COUNT: usize = 2;

    fn build_args(&self) -> CombineFilesArgs {
        let dest = self.destination_input.trim();
        CombineFilesArgs {
            starter: None,
            parts: Vec::new(),
            destination: (!dest.is_empty()).then(|| VPathRepr::new(dest)),
            verify_manifest: self.verify_manifest,
        }
    }
}

/// Parse a positive byte size with optional case-insensitive binary suffix
/// (`B`, `K`/`KB`/`KiB`, `M`/`MB`/`MiB`, `G`/`GB`/`GiB`), matching `quickthorn-cli`.
pub(super) fn parse_byte_size(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Part size cannot be empty.".to_owned());
    }
    let digit_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_end == 0 {
        return Err(format!(
            "Part size must start with a positive integer, got `{raw}`."
        ));
    }
    let number: u64 = trimmed[..digit_end]
        .parse()
        .map_err(|_| format!("Part size numeric prefix overflows u64: `{raw}`."))?;
    if number == 0 {
        return Err("Part size must be greater than zero.".to_owned());
    }
    let suffix = trimmed[digit_end..].trim().to_ascii_lowercase();
    let multiplier: u64 = match suffix.as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1024,
        "m" | "mb" | "mib" => 1024 * 1024,
        "g" | "gb" | "gib" => 1024 * 1024 * 1024,
        _ => {
            return Err(format!(
                "Unknown size suffix `{}` (use bytes or K/KiB/M/MiB/G/GiB).",
                trimmed[digit_end..].trim()
            ));
        }
    };
    number
        .checked_mul(multiplier)
        .ok_or_else(|| format!("Part size `{raw}` overflows u64."))
}

/// Parse Unix epoch seconds or a UTC ISO-8601 date-time (`YYYY-MM-DD[T| ]HH:MM[:SS][Z]`).
pub(super) fn parse_mtime_seconds(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Timestamp cannot be empty.".to_owned());
    }
    if let Ok(seconds) = trimmed.parse::<i64>() {
        return Ok(seconds);
    }
    if let Some(seconds) = parse_iso_utc(trimmed) {
        return Ok(seconds);
    }
    Err("Enter a valid timestamp (Unix epoch seconds or YYYY-MM-DDTHH:MM:SSZ).".to_owned())
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Parse ISO-8601 date/time (`YYYY-MM-DD`, `YYYY-MM-DD[T| ]HH:MM[:SS][Z|±HH:MM]`).
/// Offset-less timestamps are interpreted as UTC, matching Desktop `parseMtimeSeconds`.
fn parse_iso_utc(raw: &str) -> Option<i64> {
    let (body, offset_seconds): (&str, i64) =
        if let Some(stripped) = raw.strip_suffix('Z').or_else(|| raw.strip_suffix('z')) {
            (stripped, 0)
        } else if raw.len() >= 16 {
            let tail = &raw[raw.len() - 6..];
            let bytes = tail.as_bytes();
            if (bytes[0] == b'+' || bytes[0] == b'-')
                && bytes[3] == b':'
                && bytes[1].is_ascii_digit()
                && bytes[2].is_ascii_digit()
                && bytes[4].is_ascii_digit()
                && bytes[5].is_ascii_digit()
            {
                let sign: i64 = if bytes[0] == b'-' { -1 } else { 1 };
                let oh: u32 = tail[1..3].parse().ok()?;
                let om: u32 = tail[4..6].parse().ok()?;
                if oh > 23 || om > 59 {
                    return None;
                }
                (
                    &raw[..raw.len() - 6],
                    sign * (i64::from(oh) * 3600 + i64::from(om) * 60),
                )
            } else {
                (raw, 0)
            }
        } else {
            (raw, 0)
        };

    let (date_part, time_part) = match body.split_once('T').or_else(|| body.split_once(' ')) {
        Some((d, t)) => (d, Some(t)),
        None => (body, None),
    };
    let mut date_iter = date_part.split('-');
    let year_str = date_iter.next()?;
    let month_str = date_iter.next()?;
    let day_str = date_iter.next()?;
    if date_iter.next().is_some()
        || year_str.len() != 4
        || month_str.len() != 2
        || day_str.len() != 2
    {
        return None;
    }
    let year: i64 = year_str.parse().ok()?;
    let month: u32 = month_str.parse().ok()?;
    let day: u32 = day_str.parse().ok()?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let (hour, minute, second) = match time_part {
        Some(t) => {
            let mut time_iter = t.split(':');
            let h_str = time_iter.next()?;
            let m_str = time_iter.next()?;
            if h_str.len() != 2 || m_str.len() != 2 {
                return None;
            }
            let hour: u32 = h_str.parse().ok()?;
            let minute: u32 = m_str.parse().ok()?;
            let second: u32 = match time_iter.next() {
                Some(sec) => {
                    if sec.len() != 2 {
                        return None;
                    }
                    sec.parse().ok()?
                }
                None => 0,
            };
            if time_iter.next().is_some() || hour > 23 || minute > 59 || second > 59 {
                return None;
            }
            (hour, minute, second)
        }
        None => (0, 0, 0),
    };
    // Howard Hinnant's civil-from-days inverse (days since 1970-01-01).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let utc = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))?;
    utc.checked_sub(offset_seconds)
}

/// Parse an octal POSIX mode (`0644`, `755`, `0o4755`) in `0..=0o7777`.
pub(super) fn parse_posix_mode(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
        .unwrap_or(trimmed);
    if digits.is_empty() || digits.len() > 4 || !digits.bytes().all(|b| (b'0'..=b'7').contains(&b))
    {
        return Err("Enter a valid octal mode between 0000 and 7777 (e.g. 0644).".to_owned());
    }
    let mode = u32::from_str_radix(digits, 8)
        .map_err(|_| "Enter a valid octal mode between 0000 and 7777 (e.g. 0644).".to_owned())?;
    if mode > 0o7777 {
        return Err("POSIX mode must be at most 7777.".to_owned());
    }
    Ok(mode)
}

/// Strip a canonical numeric split-part suffix (`.001`..`.999`, `.1000`..),
/// matching `quickthorn-core` / `quickthorn-cli` (KF8: 3+ digits with no extra leading zeros).
pub(super) fn derive_combine_stem(name: &str) -> Option<&str> {
    let dot = name.rfind('.')?;
    if dot == 0 {
        return None;
    }
    let stem = &name[..dot];
    let ext = &name[dot + 1..];
    let valid_part = ext.len() >= 3
        && ext.bytes().all(|b| b.is_ascii_digit())
        && ext
            .parse::<u64>()
            .ok()
            .is_some_and(|idx| idx > 0 && format!("{idx:03}") == ext);
    valid_part.then_some(stem)
}

/// Prefill `<other_folder>/<derived_stem>` only when no items are explicitly
/// selected (`selected_count == 0`, so core uses the cursor row) and the cursor
/// row is a canonical split part. Whenever any selection exists (`selected_count > 0`)
/// or the cursor is not a canonical part, return empty so `destination` is omitted
/// and core derives `<other_pane>/<stem>` from `chosen_paths()`.
fn default_combine_destination(
    other_folder: Option<&str>,
    first_name: Option<&str>,
    selected_count: usize,
) -> String {
    if selected_count > 0 {
        return String::new();
    }
    let stem = first_name.and_then(derive_combine_stem);
    match (other_folder, stem) {
        (Some(folder), Some(stem)) => {
            let trimmed = folder.trim_end_matches('/');
            if trimmed.is_empty() {
                format!("/{stem}")
            } else {
                format!("{trimmed}/{stem}")
            }
        }
        _ => String::new(),
    }
}

impl App {
    fn active_selection_and_cursor_summary(&self) -> (usize, Option<String>, Option<String>) {
        self.shell.with_workspace(|ws, reg, km| {
            let active_side = ws.active_side();
            let other_side = match active_side {
                PaneSide::Left => PaneSide::Right,
                PaneSide::Right => PaneSide::Left,
            };
            let other_folder = ws
                .column(other_side)
                .active()
                .file()
                .ok()
                .map(|file| file.path().display());

            let (tab_id, cursor) = {
                let active_tab = ws.column(active_side).active();
                (
                    active_tab.id(),
                    active_tab
                        .file()
                        .ok()
                        .and_then(|file| file.cursor_view_index()),
                )
            };
            let selected_count =
                match handle_query(Some(ws), reg, km, Query::SelectionSummary { tab: tab_id }) {
                    Ok(QueryResult::SelectionSummary(summary)) => summary.selected_count as usize,
                    _ => 0,
                };

            let cursor_name = cursor.and_then(|cursor| {
                match handle_query(
                    Some(ws),
                    reg,
                    km,
                    Query::ListWindow {
                        tab: tab_id,
                        offset: cursor,
                        len: 1,
                    },
                ) {
                    Ok(QueryResult::Window(window)) => {
                        window.rows.first().map(|row| row.name.clone())
                    }
                    _ => None,
                }
            });

            (selected_count, cursor_name, other_folder)
        })
    }

    pub(super) fn open_change_attributes_dialog(&mut self) -> FeedOutcome {
        let capabilities = self.shell.with_workspace(|ws, reg, km| {
            match handle_query(
                Some(ws),
                reg,
                km,
                Query::LocationCapabilities { path: None },
            ) {
                Ok(QueryResult::LocationCapabilities(caps)) => Ok(caps),
                Ok(other) => Err(api_internal(format!(
                    "expected LocationCapabilities, got {other:?}"
                ))),
                Err(err) => Err(err),
            }
        });
        let capabilities = match capabilities {
            Ok(caps) => caps,
            Err(err) => {
                return self.record_outcome(FeedOutcome::Failed {
                    message: format_api_error(&err),
                });
            }
        };
        let (selected_count, cursor_name, _) = self.active_selection_and_cursor_summary();
        let target_summary = if selected_count > 0 {
            format!(
                "{selected_count} selected {}",
                if selected_count == 1 { "item" } else { "items" }
            )
        } else {
            cursor_name.unwrap_or_else(|| "Current selection".to_owned())
        };
        self.change_attributes_dialog = Some(ChangeAttributesDialog {
            capabilities,
            target_summary,
            set_now: false,
            mtime_input: String::new(),
            atime_input: String::new(),
            reference_path_input: String::new(),
            read_only: None,
            hidden: None,
            archive: None,
            posix_mode_input: String::new(),
            recursive: false,
            focused: 0,
            error: None,
        });
        self.mode = UiMode::ChangeAttributes;
        self.record_outcome(FeedOutcome::NeedsName {
            id: "file.change_attributes".to_owned(),
        })
    }

    pub(super) fn open_split_file_dialog(&mut self) -> FeedOutcome {
        let (selected_count, cursor_name, other_folder) =
            self.active_selection_and_cursor_summary();
        let source_summary = if selected_count > 0 {
            format!(
                "{selected_count} selected {}",
                if selected_count == 1 { "file" } else { "files" }
            )
        } else {
            cursor_name.unwrap_or_else(|| "Current file".to_owned())
        };
        self.split_file_dialog = Some(SplitFileDialog {
            source_summary,
            destination_dir: other_folder.unwrap_or_default(),
            part_size_input: "10M".to_owned(),
            manifest: SplitManifestKind::None,
            focused: 0,
            error: None,
        });
        self.mode = UiMode::SplitFile;
        self.record_outcome(FeedOutcome::NeedsName {
            id: "file.split".to_owned(),
        })
    }

    pub(super) fn open_combine_files_dialog(&mut self) -> FeedOutcome {
        let (selected_count, cursor_name, other_folder) =
            self.active_selection_and_cursor_summary();
        let input_summary = if selected_count > 0 {
            format!(
                "{selected_count} selected {}",
                if selected_count == 1 { "part" } else { "parts" }
            )
        } else {
            cursor_name
                .clone()
                .unwrap_or_else(|| "Selected parts".to_owned())
        };
        let destination_input = default_combine_destination(
            other_folder.as_deref(),
            cursor_name.as_deref(),
            selected_count,
        );
        self.combine_files_dialog = Some(CombineFilesDialog {
            input_summary,
            destination_input,
            verify_manifest: true,
            focused: 0,
            error: None,
        });
        self.mode = UiMode::CombineFiles;
        self.record_outcome(FeedOutcome::NeedsName {
            id: "file.combine".to_owned(),
        })
    }

    pub(super) fn handle_change_attributes_key(&mut self, event: KeyEvent) -> FeedOutcome {
        if event.code == KeyCode::Esc {
            self.change_attributes_dialog = None;
            self.mode = UiMode::Normal;
            return FeedOutcome::Ignored;
        }
        if event.code == KeyCode::Enter {
            let built = self
                .change_attributes_dialog
                .as_ref()
                .map(ChangeAttributesDialog::build_args);
            let Some(built) = built else {
                self.mode = UiMode::Normal;
                return FeedOutcome::Ignored;
            };
            match built {
                Ok(args) => match serde_json::to_value(args) {
                    Ok(value) => match self.dispatch_execute("file.change_attributes", value) {
                        Ok(()) => {
                            self.change_attributes_dialog = None;
                            self.mode = UiMode::Normal;
                            return self.record_outcome(FeedOutcome::Executed {
                                id: "file.change_attributes".to_owned(),
                            });
                        }
                        Err(err) => {
                            if let Some(dialog) = self.change_attributes_dialog.as_mut() {
                                dialog.error = Some(format_api_error(&err));
                            }
                            return FeedOutcome::Ignored;
                        }
                    },
                    Err(err) => {
                        if let Some(dialog) = self.change_attributes_dialog.as_mut() {
                            dialog.error = Some(format!("Failed to encode arguments: {err}"));
                        }
                        return FeedOutcome::Ignored;
                    }
                },
                Err(msg) => {
                    if let Some(dialog) = self.change_attributes_dialog.as_mut() {
                        dialog.error = Some(msg);
                    }
                    return FeedOutcome::Ignored;
                }
            }
        }

        let Some(dialog) = self.change_attributes_dialog.as_mut() else {
            self.mode = UiMode::Normal;
            return FeedOutcome::Ignored;
        };

        match event.code {
            KeyCode::Up | KeyCode::BackTab => {
                dialog.focused = if dialog.focused == 0 {
                    ChangeAttributesDialog::FIELD_COUNT - 1
                } else {
                    dialog.focused - 1
                };
            }
            KeyCode::Down | KeyCode::Tab => {
                dialog.focused = (dialog.focused + 1) % ChangeAttributesDialog::FIELD_COUNT;
            }
            KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => {
                dialog.error = None;
                match dialog.focused {
                    1 => dialog.mtime_input.clear(),
                    2 => dialog.atime_input.clear(),
                    3 => dialog.reference_path_input.clear(),
                    7 => dialog.posix_mode_input.clear(),
                    _ => {}
                }
            }
            KeyCode::Backspace => {
                dialog.error = None;
                match dialog.focused {
                    1 if dialog.capabilities.set_mtime => {
                        dialog.mtime_input.pop();
                    }
                    2 if dialog.capabilities.set_mtime => {
                        dialog.atime_input.pop();
                    }
                    3 if dialog.capabilities.set_mtime => {
                        dialog.reference_path_input.pop();
                    }
                    7 if dialog.capabilities.set_posix_mode => {
                        dialog.posix_mode_input.pop();
                    }
                    1..=3 => {
                        dialog.error =
                            Some("Changing timestamps is not supported on this location.".into());
                    }
                    7 => {
                        dialog.error =
                            Some("POSIX mode bits are not supported on this location.".into());
                    }
                    _ => {}
                }
            }
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right
                if matches!(dialog.focused, 0 | 4..=6 | 8) =>
            {
                dialog.error = None;
                match dialog.focused {
                    0 => {
                        if dialog.capabilities.set_mtime {
                            dialog.set_now = !dialog.set_now;
                        } else {
                            dialog.error = Some(
                                "Changing timestamps is not supported on this location.".into(),
                            );
                        }
                    }
                    4 => {
                        if dialog.capabilities.set_windows_attrs {
                            ChangeAttributesDialog::cycle_tristate(&mut dialog.read_only);
                        } else {
                            dialog.error = Some(
                                "Windows file attributes are not supported on this location."
                                    .into(),
                            );
                        }
                    }
                    5 => {
                        if dialog.capabilities.set_windows_attrs {
                            ChangeAttributesDialog::cycle_tristate(&mut dialog.hidden);
                        } else {
                            dialog.error = Some(
                                "Windows file attributes are not supported on this location."
                                    .into(),
                            );
                        }
                    }
                    6 => {
                        if dialog.capabilities.set_windows_attrs {
                            ChangeAttributesDialog::cycle_tristate(&mut dialog.archive);
                        } else {
                            dialog.error = Some(
                                "Windows file attributes are not supported on this location."
                                    .into(),
                            );
                        }
                    }
                    8 => {
                        if dialog.any_supported() {
                            dialog.recursive = !dialog.recursive;
                        } else {
                            dialog.error = Some(
                                "This location does not support changing file attributes.".into(),
                            );
                        }
                    }
                    _ => {}
                }
            }
            KeyCode::Char(ch) if is_text_input(event.modifiers, ch) => {
                dialog.error = None;
                match dialog.focused {
                    1 => {
                        if dialog.capabilities.set_mtime {
                            dialog.mtime_input.push(ch);
                        } else {
                            dialog.error = Some(
                                "Changing timestamps is not supported on this location.".into(),
                            );
                        }
                    }
                    2 => {
                        if dialog.capabilities.set_mtime {
                            dialog.atime_input.push(ch);
                        } else {
                            dialog.error = Some(
                                "Changing timestamps is not supported on this location.".into(),
                            );
                        }
                    }
                    3 => {
                        if dialog.capabilities.set_mtime {
                            dialog.reference_path_input.push(ch);
                        } else {
                            dialog.error = Some(
                                "Changing timestamps is not supported on this location.".into(),
                            );
                        }
                    }
                    7 => {
                        if dialog.capabilities.set_posix_mode {
                            dialog.posix_mode_input.push(ch);
                        } else {
                            dialog.error =
                                Some("POSIX mode bits are not supported on this location.".into());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        FeedOutcome::Ignored
    }

    pub(super) fn handle_split_file_key(&mut self, event: KeyEvent) -> FeedOutcome {
        if event.code == KeyCode::Esc {
            self.split_file_dialog = None;
            self.mode = UiMode::Normal;
            return FeedOutcome::Ignored;
        }
        if event.code == KeyCode::Enter {
            let built = self
                .split_file_dialog
                .as_ref()
                .map(SplitFileDialog::build_args);
            let Some(built) = built else {
                self.mode = UiMode::Normal;
                return FeedOutcome::Ignored;
            };
            match built {
                Ok(args) => match serde_json::to_value(args) {
                    Ok(value) => match self.dispatch_execute("file.split", value) {
                        Ok(()) => {
                            self.split_file_dialog = None;
                            self.mode = UiMode::Normal;
                            return self.record_outcome(FeedOutcome::Executed {
                                id: "file.split".to_owned(),
                            });
                        }
                        Err(err) => {
                            if let Some(dialog) = self.split_file_dialog.as_mut() {
                                dialog.error = Some(format_api_error(&err));
                            }
                            return FeedOutcome::Ignored;
                        }
                    },
                    Err(err) => {
                        if let Some(dialog) = self.split_file_dialog.as_mut() {
                            dialog.error = Some(format!("Failed to encode arguments: {err}"));
                        }
                        return FeedOutcome::Ignored;
                    }
                },
                Err(msg) => {
                    if let Some(dialog) = self.split_file_dialog.as_mut() {
                        dialog.error = Some(msg);
                    }
                    return FeedOutcome::Ignored;
                }
            }
        }

        let Some(dialog) = self.split_file_dialog.as_mut() else {
            self.mode = UiMode::Normal;
            return FeedOutcome::Ignored;
        };

        match event.code {
            KeyCode::Up | KeyCode::BackTab => {
                dialog.focused = if dialog.focused == 0 {
                    SplitFileDialog::FIELD_COUNT - 1
                } else {
                    dialog.focused - 1
                };
            }
            KeyCode::Down | KeyCode::Tab => {
                dialog.focused = (dialog.focused + 1) % SplitFileDialog::FIELD_COUNT;
            }
            KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => {
                dialog.error = None;
                match dialog.focused {
                    0 => dialog.destination_dir.clear(),
                    1 => dialog.part_size_input.clear(),
                    _ => {}
                }
            }
            KeyCode::Backspace => {
                dialog.error = None;
                match dialog.focused {
                    0 => {
                        dialog.destination_dir.pop();
                    }
                    1 => {
                        dialog.part_size_input.pop();
                    }
                    _ => {}
                }
            }
            KeyCode::Char(' ') | KeyCode::Right if dialog.focused == 2 => {
                dialog.error = None;
                dialog.cycle_manifest(true);
            }
            KeyCode::Left if dialog.focused == 2 => {
                dialog.error = None;
                dialog.cycle_manifest(false);
            }
            KeyCode::Char(ch) if is_text_input(event.modifiers, ch) => {
                dialog.error = None;
                match dialog.focused {
                    0 => dialog.destination_dir.push(ch),
                    1 => dialog.part_size_input.push(ch),
                    _ => {}
                }
            }
            _ => {}
        }
        FeedOutcome::Ignored
    }

    pub(super) fn handle_combine_files_key(&mut self, event: KeyEvent) -> FeedOutcome {
        if event.code == KeyCode::Esc {
            self.combine_files_dialog = None;
            self.mode = UiMode::Normal;
            return FeedOutcome::Ignored;
        }
        if event.code == KeyCode::Enter {
            let Some(args) = self
                .combine_files_dialog
                .as_ref()
                .map(CombineFilesDialog::build_args)
            else {
                self.mode = UiMode::Normal;
                return FeedOutcome::Ignored;
            };
            match serde_json::to_value(args) {
                Ok(value) => match self.dispatch_execute("file.combine", value) {
                    Ok(()) => {
                        self.combine_files_dialog = None;
                        self.mode = UiMode::Normal;
                        return self.record_outcome(FeedOutcome::Executed {
                            id: "file.combine".to_owned(),
                        });
                    }
                    Err(err) => {
                        if let Some(dialog) = self.combine_files_dialog.as_mut() {
                            dialog.error = Some(format_api_error(&err));
                        }
                        return FeedOutcome::Ignored;
                    }
                },
                Err(err) => {
                    if let Some(dialog) = self.combine_files_dialog.as_mut() {
                        dialog.error = Some(format!("Failed to encode arguments: {err}"));
                    }
                    return FeedOutcome::Ignored;
                }
            }
        }

        let Some(dialog) = self.combine_files_dialog.as_mut() else {
            self.mode = UiMode::Normal;
            return FeedOutcome::Ignored;
        };

        match event.code {
            KeyCode::Up | KeyCode::BackTab => {
                dialog.focused = if dialog.focused == 0 {
                    CombineFilesDialog::FIELD_COUNT - 1
                } else {
                    dialog.focused - 1
                };
            }
            KeyCode::Down | KeyCode::Tab => {
                dialog.focused = (dialog.focused + 1) % CombineFilesDialog::FIELD_COUNT;
            }
            KeyCode::Char('u') if event.modifiers == KeyModifiers::CONTROL => {
                dialog.error = None;
                if dialog.focused == 0 {
                    dialog.destination_input.clear();
                }
            }
            KeyCode::Backspace => {
                dialog.error = None;
                if dialog.focused == 0 {
                    dialog.destination_input.pop();
                }
            }
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if dialog.focused == 1 => {
                dialog.error = None;
                dialog.verify_manifest = !dialog.verify_manifest;
            }
            KeyCode::Char(ch) if is_text_input(event.modifiers, ch) => {
                dialog.error = None;
                if dialog.focused == 0 {
                    dialog.destination_input.push(ch);
                }
            }
            _ => {}
        }
        FeedOutcome::Ignored
    }

    pub(super) fn draw_attributes_split_dialog(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &TuiTheme,
    ) {
        match self.mode {
            UiMode::ChangeAttributes => {
                if let Some(dialog) = &self.change_attributes_dialog {
                    draw_change_attributes_modal(frame, area, theme, dialog);
                }
            }
            UiMode::SplitFile => {
                if let Some(dialog) = &self.split_file_dialog {
                    draw_split_file_modal(frame, area, theme, dialog);
                }
            }
            UiMode::CombineFiles => {
                if let Some(dialog) = &self.combine_files_dialog {
                    draw_combine_files_modal(frame, area, theme, dialog);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn centered_modal(area: Rect, max_w: u16, max_h: u16) -> Rect {
    let width = area.width.min(max_w);
    let height = area.height.min(max_h);
    Rect::new(
        area.x + area.width.saturating_sub(width) / 2,
        area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

pub(super) fn field_style(focused: bool, supported: bool, theme: &TuiTheme) -> Style {
    if focused {
        theme.cursor
    } else if !supported {
        theme.muted
    } else {
        theme.primary
    }
}

fn draw_change_attributes_modal(
    frame: &mut Frame,
    area: Rect,
    theme: &TuiTheme,
    dialog: &ChangeAttributesDialog,
) {
    if area.width < 24 || area.height < 6 {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Resize to 24x6\nEsc Cancel").style(theme.warning),
            area,
        );
        return;
    }
    let outer = centered_modal(area, 76, 17);
    let block = Block::default()
        .borders(Borders::ALL)
        .title("Change attributes")
        .style(theme.surface);
    let inner = block.inner(outer);
    frame.render_widget(Clear, outer);
    frame.render_widget(block, outer);

    let mtime_tag = if dialog.capabilities.set_mtime {
        ""
    } else {
        " [unsupported on this location]"
    };
    let win_tag = if dialog.capabilities.set_windows_attrs {
        ""
    } else {
        " [unsupported on this location]"
    };
    let posix_tag = if dialog.capabilities.set_posix_mode {
        ""
    } else {
        " [unsupported on this location]"
    };

    let mut lines = vec![Line::from(Span::styled(
        format!(
            "Target: {}",
            crate::presentation::escape(&dialog.target_summary)
        ),
        theme.muted,
    ))];
    if !dialog.any_supported() {
        lines.push(Line::from(Span::styled(
            "Attribute changes are unsupported on this location.",
            theme.warning,
        )));
    }
    lines.push(Line::from(Span::styled(
        format!(
            "  Set time to now: [{}]{mtime_tag}",
            if dialog.set_now { "x" } else { " " }
        ),
        field_style(dialog.focused == 0, dialog.capabilities.set_mtime, theme),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "  Custom mtime:    {}{mtime_tag}",
            crate::presentation::escape(&dialog.mtime_input)
        ),
        field_style(dialog.focused == 1, dialog.capabilities.set_mtime, theme),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "  Custom atime:    {}{mtime_tag}",
            crate::presentation::escape(&dialog.atime_input)
        ),
        field_style(dialog.focused == 2, dialog.capabilities.set_mtime, theme),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "  Reference file:  {}{mtime_tag}",
            crate::presentation::escape(&dialog.reference_path_input)
        ),
        field_style(dialog.focused == 3, dialog.capabilities.set_mtime, theme),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "  Read-only:       {}{win_tag}",
            ChangeAttributesDialog::tristate_label(dialog.read_only)
        ),
        field_style(
            dialog.focused == 4,
            dialog.capabilities.set_windows_attrs,
            theme,
        ),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "  Hidden:          {}{win_tag}",
            ChangeAttributesDialog::tristate_label(dialog.hidden)
        ),
        field_style(
            dialog.focused == 5,
            dialog.capabilities.set_windows_attrs,
            theme,
        ),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "  Archive:         {}{win_tag}",
            ChangeAttributesDialog::tristate_label(dialog.archive)
        ),
        field_style(
            dialog.focused == 6,
            dialog.capabilities.set_windows_attrs,
            theme,
        ),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "  POSIX mode:      {}{posix_tag}",
            crate::presentation::escape(&dialog.posix_mode_input)
        ),
        field_style(
            dialog.focused == 7,
            dialog.capabilities.set_posix_mode,
            theme,
        ),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "  Recursive:       [{}]",
            if dialog.recursive { "x" } else { " " }
        ),
        field_style(dialog.focused == 8, dialog.any_supported(), theme),
    )));
    if let Some(err) = &dialog.error {
        lines.push(Line::from(Span::styled(
            crate::presentation::escape(err),
            theme.failure,
        )));
    }
    lines.push(Line::from(Span::styled(
        "Up/Down/Tab Move | Space Cycle | Enter Apply | Esc Cancel",
        theme.muted,
    )));

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_split_file_modal(
    frame: &mut Frame,
    area: Rect,
    theme: &TuiTheme,
    dialog: &SplitFileDialog,
) {
    if area.width < 24 || area.height < 6 {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Resize to 24x6\nEsc Cancel").style(theme.warning),
            area,
        );
        return;
    }
    let outer = centered_modal(area, 76, 10);
    let block = Block::default()
        .borders(Borders::ALL)
        .title("Split file")
        .style(theme.surface);
    let inner = block.inner(outer);
    frame.render_widget(Clear, outer);
    frame.render_widget(block, outer);

    let mut lines = vec![
        Line::from(Span::styled(
            format!(
                "Source: {}",
                crate::presentation::escape(&dialog.source_summary)
            ),
            theme.muted,
        )),
        Line::from(Span::styled(
            format!(
                "  Destination dir: {}",
                crate::presentation::escape(&dialog.destination_dir)
            ),
            field_style(dialog.focused == 0, true, theme),
        )),
        Line::from(Span::styled(
            format!(
                "  Part size:       {}",
                crate::presentation::escape(&dialog.part_size_input)
            ),
            field_style(dialog.focused == 1, true, theme),
        )),
        Line::from(Span::styled(
            format!(
                "  Manifest:        {}",
                SplitFileDialog::manifest_label(dialog.manifest)
            ),
            field_style(dialog.focused == 2, true, theme),
        )),
    ];
    if let Some(err) = &dialog.error {
        lines.push(Line::from(Span::styled(
            crate::presentation::escape(err),
            theme.failure,
        )));
    }
    lines.push(Line::from(Span::styled(
        "Up/Down/Tab Move | Space Cycle | Ctrl+U Clear | Enter Split | Esc Cancel",
        theme.muted,
    )));

    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_combine_files_modal(
    frame: &mut Frame,
    area: Rect,
    theme: &TuiTheme,
    dialog: &CombineFilesDialog,
) {
    if area.width < 24 || area.height < 6 {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Resize to 24x6\nEsc Cancel").style(theme.warning),
            area,
        );
        return;
    }
    let outer = centered_modal(area, 76, 9);
    let block = Block::default()
        .borders(Borders::ALL)
        .title("Combine files")
        .style(theme.surface);
    let inner = block.inner(outer);
    frame.render_widget(Clear, outer);
    frame.render_widget(block, outer);

    let mut lines = vec![
        Line::from(Span::styled(
            format!(
                "Input: {}",
                crate::presentation::escape(&dialog.input_summary)
            ),
            theme.muted,
        )),
        Line::from(Span::styled(
            format!(
                "  Destination:     {}",
                if dialog.destination_input.is_empty() {
                    "<auto: other pane / derived stem>".to_owned()
                } else {
                    crate::presentation::escape(&dialog.destination_input)
                }
            ),
            field_style(dialog.focused == 0, true, theme),
        )),
        Line::from(Span::styled(
            format!(
                "  Verify manifest: [{}]",
                if dialog.verify_manifest { "x" } else { " " }
            ),
            field_style(dialog.focused == 1, true, theme),
        )),
    ];
    if let Some(err) = &dialog.error {
        lines.push(Line::from(Span::styled(
            crate::presentation::escape(err),
            theme.failure,
        )));
    }
    lines.push(Line::from(Span::styled(
        "Up/Down/Tab Move | Space Toggle | Ctrl+U Clear | Enter Combine | Esc Cancel",
        theme.muted,
    )));

    frame.render_widget(Paragraph::new(lines), inner);
}
