use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Args;
use quickthorn_api::{CompareFilesArgs, DiffRows, DiffStatus, Query, QueryResult};
use quickthorn_core::PaneSide;
use quickthorn_vfs::{VPath, VfsName};

use crate::{
    canonicalize_to_vpath, describe_api_error, handle_query, open_workspace_pair, CliError,
};

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Left file or archive path.
    left: PathBuf,
    /// Right file or archive path.
    right: PathBuf,
    /// Relative path of a file inside the left archive.
    #[arg(long)]
    left_member: Option<String>,
    /// Relative path of a file inside the right archive.
    #[arg(long)]
    right_member: Option<String>,
    /// Ignore Unicode whitespace within each text line.
    #[arg(long)]
    ignore_whitespace: bool,
    /// Compare text using Unicode lowercase.
    #[arg(long)]
    ignore_case: bool,
    /// Lower the per-file text limit from 32 MiB.
    #[arg(long)]
    text_limit_bytes: Option<u32>,
    /// Zero-based text row or absolute byte offset in binary mode.
    #[arg(long, default_value_t = 0)]
    offset: u64,
    /// Maximum rows to display (clamped to 32).
    #[arg(long, default_value_t = quickthorn_api::MAX_DIFF_WINDOW_ROWS)]
    len: u32,
    /// Print the bounded API result as JSON.
    #[arg(long)]
    json: bool,
}

impl DiffArgs {
    pub(crate) fn run(self) -> Result<String, CliError> {
        let left = canonicalize_to_vpath(&self.left)?;
        let right = canonicalize_to_vpath(&self.right)?;
        let left_file = with_member(&left, self.left_member.as_deref())?;
        let right_file = with_member(&right, self.right_member.as_deref())?;
        let root = self
            .left
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let (mut ws, ctx) = open_workspace_pair(root)?;
        if self.left_member.is_some() {
            ws.open_archive(PaneSide::Left, left.clone())?;
        }
        if self.right_member.is_some() && (self.left_member.is_none() || left != right) {
            ws.open_archive(PaneSide::Right, right)?;
        }
        ws.compare_file_paths(
            [left_file, right_file],
            &CompareFilesArgs {
                ignore_whitespace: self.ignore_whitespace,
                ignore_case: self.ignore_case,
                text_limit_bytes: self.text_limit_bytes,
                ..Default::default()
            },
        )
        .map_err(|error| CliError::Msg(describe_api_error(&error.into())))?;
        let mut retried_window = false;
        loop {
            let result = handle_query(
                Some(&mut ws),
                &ctx.registry,
                &ctx.keymap,
                Query::DiffWindow {
                    offset: self.offset,
                    len: self.len,
                },
            )
            .map_err(|error| CliError::Msg(describe_api_error(&error)))?;
            let QueryResult::DiffWindow(answer) = result else {
                return Err(CliError::Msg("unexpected file comparison result".into()));
            };
            if let Some(error) = answer.error {
                if answer.status == DiffStatus::Ready && !retried_window {
                    retried_window = true;
                    continue;
                }
                return Err(CliError::Msg(describe_api_error(&error)));
            }
            if answer.status == DiffStatus::Comparing || answer.window_pending {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
            if answer.status != DiffStatus::Ready {
                return Err(CliError::Msg("file comparison stopped".into()));
            }
            return if self.json {
                serde_json::to_string_pretty(&answer)
                    .map_err(|error| CliError::Msg(error.to_string()))
            } else {
                Ok(format_window(answer))
            };
        }
    }
}

fn with_member(path: &VPath, member: Option<&str>) -> Result<VPath, CliError> {
    let mut result = path.clone();
    if let Some(member) = member {
        for name in member.split('/') {
            if name.is_empty() || name == "." || name == ".." || name.contains('\\') {
                return Err(CliError::Msg(
                    "archive members need a relative path with '/' separators".into(),
                ));
            }
            result.push(VfsName::from(name));
        }
    }
    Ok(result)
}

fn format_window(answer: quickthorn_api::DiffWindowAnswer) -> String {
    use std::fmt::Write;

    let mut out = format!("{} | {}\n", answer.left.as_str(), answer.right.as_str());
    match answer.window {
        Some(DiffRows::Text { rows }) => {
            let _ = writeln!(
                out,
                "{} difference hunks",
                answer.hunk_count.unwrap_or_default()
            );
            for row in rows {
                let left = row
                    .left
                    .map_or_else(String::new, |line| format!("{} {}", line.number, line.text));
                let right = row
                    .right
                    .map_or_else(String::new, |line| format!("{} {}", line.number, line.text));
                let mark = if row.hunk.is_some() { '!' } else { ' ' };
                let _ = writeln!(out, "{mark} {left} | {right}");
            }
        }
        Some(DiffRows::Binary { rows }) => {
            let _ = writeln!(
                out,
                "{} differing bytes ({:?})",
                answer.different_bytes.unwrap_or_default(),
                answer.binary_reason
            );
            for row in rows {
                let _ = writeln!(
                    out,
                    "{:08X} {:02X?} | {:02X?}  {:?}",
                    row.offset, row.left, row.right, row.different_offsets
                );
            }
        }
        None => {}
    }
    out
}
