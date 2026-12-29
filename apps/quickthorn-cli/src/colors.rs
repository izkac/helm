use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use quickthorn_api::{
    Command, FileColorLoadState, FileColorPreviewResult, FileColorRule, FileColorRulesResult,
    Query, QueryResult,
};
use quickthorn_core::file_colors::{self, FileColorStore};
use quickthorn_core::{handle_command, handle_query, CoreError};
use serde::Serialize;

use crate::{
    content_window_offset, escape_cli_controls, open_workspace_at, open_workspace_pair, CliError,
};

#[derive(Debug, Args)]
pub struct ColorsArgs {
    /// Rules file to use. Defaults to file-colors.toml in Quickthorn's data directory.
    #[arg(long, global = true)]
    file_colors_store: Option<PathBuf>,
    /// Print JSON for scripts.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// List rules in the order Quickthorn tries them.
    List,
    /// Add a rule at the end of the list.
    Add {
        /// Stable rule id. Defaults to an id based on the name.
        #[arg(long)]
        id: Option<String>,
        /// Name shown in File colours settings.
        #[arg(long)]
        name: String,
        /// Palette slot (red, orange, yellow, green, teal, blue, purple, pink, muted).
        #[arg(long)]
        color: String,
        #[command(flatten)]
        conditions: Conditions,
        #[command(flatten)]
        write: WriteOptions,
    },
    /// Change the supplied fields of an existing rule.
    Edit {
        id: String,
        /// Name shown in File colours settings.
        #[arg(long)]
        name: Option<String>,
        /// Palette slot for matching entries.
        #[arg(long)]
        color: Option<String>,
        #[command(flatten)]
        conditions: Conditions,
        #[command(flatten)]
        write: WriteOptions,
    },
    /// Move a rule earlier or later in the list.
    Move {
        id: String,
        /// New position in the rules list, starting at 1.
        #[arg(long)]
        to: usize,
        #[command(flatten)]
        write: WriteOptions,
    },
    /// Turn a rule on.
    Enable {
        id: String,
        #[command(flatten)]
        write: WriteOptions,
    },
    /// Turn a rule off.
    Disable {
        id: String,
        #[command(flatten)]
        write: WriteOptions,
    },
    /// Remove one rule.
    Remove {
        id: String,
        #[command(flatten)]
        write: WriteOptions,
    },
    /// Remove all rules.
    Reset {
        /// Replace a rules file that Quickthorn cannot load.
        #[arg(long)]
        replace: bool,
        #[command(flatten)]
        write: WriteOptions,
    },
    /// Check a rules file without changing it.
    Check { file: PathBuf },
    /// Show which rules apply to a window of a real directory.
    Preview {
        dir: PathBuf,
        /// Use rules from this file for the preview.
        #[arg(long)]
        draft: Option<PathBuf>,
        /// Number of entries to skip.
        #[arg(long, default_value_t = 0)]
        offset: u64,
        /// Maximum entries to preview (0 to 200).
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(..=200))]
        len: u32,
    },
}

#[derive(Debug, Args)]
struct WriteOptions {
    /// Show the proposed rules and check them without saving.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Debug, Args)]
struct Conditions {
    /// Comma-separated whole-name patterns. Use an empty value to clear.
    #[arg(long)]
    names: Option<String>,
    /// One whole-name pattern that may contain commas. Repeat to add more patterns.
    #[arg(long)]
    name_pattern: Vec<String>,
    /// Comma-separated extensions without dots. Use an empty value to clear.
    #[arg(long)]
    extensions: Option<String>,
    /// One extension without a dot that may contain commas. Repeat to add more extensions.
    #[arg(long)]
    extension: Vec<String>,
    /// Match file, dir, symlink, or any.
    #[arg(long)]
    kind: Option<String>,
    /// Match hidden entries (true, false, or any).
    #[arg(long)]
    hidden: Option<String>,
    /// Match read-only entries (true, false, or any).
    #[arg(long)]
    readonly: Option<String>,
    /// Match entries with the system attribute (true, false, or any).
    #[arg(long)]
    system: Option<String>,
    /// Match executable entries (true, false, or any).
    #[arg(long)]
    executable: Option<String>,
    /// Minimum file size, for example 1GiB. Use an empty value to clear.
    #[arg(long)]
    min_size: Option<String>,
    /// File size must be below this value. Use an empty value to clear.
    #[arg(long)]
    max_size: Option<String>,
    /// Modified within this age, for example 1h. Use an empty value to clear.
    #[arg(long)]
    newer_than: Option<String>,
    /// Modified more than this age ago, for example 30d. Use an empty value to clear.
    #[arg(long)]
    older_than: Option<String>,
}

impl Conditions {
    fn apply(
        self,
        store: &FileColorStore,
        index: usize,
        rule: &mut FileColorRule,
        json: bool,
    ) -> Result<(), CliError> {
        let input_error = |error| CliError::api_output(CoreError::from(error).into(), json);
        if self.names.is_some() || !self.name_pattern.is_empty() {
            rule.names = split_patterns(self.names.as_deref().unwrap_or_default());
            rule.names.extend(self.name_pattern);
        }
        if self.extensions.is_some() || !self.extension.is_empty() {
            rule.extensions = split_patterns(self.extensions.as_deref().unwrap_or_default());
            rule.extensions.extend(self.extension);
        }
        if let Some(kind) = self.kind {
            rule.kind = (kind != "any")
                .then(|| store.parse_kind(index, &rule.id, &kind))
                .transpose()
                .map_err(input_error)?;
        }
        for (field, stored, new) in [
            ("hidden", &mut rule.hidden, self.hidden),
            ("readonly", &mut rule.readonly, self.readonly),
            ("system", &mut rule.system, self.system),
            ("executable", &mut rule.executable, self.executable),
        ] {
            if let Some(value) = new {
                *stored = (value != "any")
                    .then(|| store.parse_attribute(index, &rule.id, field, &value))
                    .transpose()
                    .map_err(input_error)?;
            }
        }
        for (stored, new) in [
            (&mut rule.min_size, self.min_size),
            (&mut rule.max_size, self.max_size),
            (&mut rule.newer_than, self.newer_than),
            (&mut rule.older_than, self.older_than),
        ] {
            if let Some(value) = new {
                *stored = (!value.is_empty()).then_some(value);
            }
        }
        Ok(())
    }
}

fn split_patterns(value: &str) -> Vec<String> {
    if value.is_empty() {
        return Vec::new();
    }
    value.split(',').map(str::to_owned).collect()
}

fn new_id(name: &str) -> String {
    let id = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let id = id[..id.len().min(40)].trim_end_matches('-');
    if id.is_empty() {
        "rule".into()
    } else {
        id.into()
    }
}

pub(super) fn store_for_path(path: Option<PathBuf>) -> Result<FileColorStore, CliError> {
    let path = match path {
        Some(path) => path,
        None => file_colors::default_path().map_err(CoreError::from)?,
    };
    Ok(FileColorStore::at(path))
}

pub(super) fn print_json(value: &impl Serialize) -> Result<(), CliError> {
    let json = serde_json::to_string(value).map_err(|error| CliError::Msg(error.to_string()))?;
    println!("{json}");
    Ok(())
}

fn read_file(path: &Path, json: bool) -> Result<FileColorRulesResult, CliError> {
    let snapshot = FileColorStore::at(path)
        .read()
        .map_err(|error| CliError::api_output(CoreError::from(error).into(), json))?;
    let result = FileColorRulesResult::from(&snapshot);
    if result.status == FileColorLoadState::Missing {
        return Err(CliError::Msg(format!(
            "Rules file `{}` does not exist. Check the path and try again.",
            path.display()
        )));
    }
    Ok(result)
}

fn print_rules(rules: &[FileColorRule]) -> Result<(), CliError> {
    if rules.is_empty() {
        println!("No file colour rules.");
    }
    for (index, rule) in rules.iter().enumerate() {
        let fields =
            serde_json::to_value(rule).map_err(|error| CliError::Msg(error.to_string()))?;
        let enabled = if rule.enabled { "on" } else { "off" };
        println!(
            "{}. {} [{}] · {} · {enabled}",
            index + 1,
            rule.name,
            rule.id,
            fields["color"]
        );
        if let Some(fields) = fields.as_object() {
            for (field, value) in fields {
                if !matches!(field.as_str(), "id" | "name" | "color" | "enabled")
                    && !value.is_null()
                {
                    println!("   {} = {value}", field.replace('_', " "));
                }
            }
        }
    }
    Ok(())
}

fn print_snapshot(snapshot: FileColorRulesResult, json: bool) -> Result<(), CliError> {
    if json {
        return print_json(&snapshot);
    }
    if let FileColorLoadState::LoadFailed { message, .. } = snapshot.status {
        println!("{message}");
    }
    print_rules(&snapshot.rules)
}

fn find_rule(rules: &[FileColorRule], id: &str) -> Result<usize, CliError> {
    rules.iter().position(|rule| rule.id == id).ok_or_else(|| {
        CliError::Msg(format!(
            "No rule with id `{}`. Run colors list to see rule ids.",
            escape_cli_controls(id)
        ))
    })
}

pub(super) fn run(args: ColorsArgs) -> Result<(), CliError> {
    let ColorsArgs {
        file_colors_store,
        json,
        action,
    } = args;
    let action = match action {
        Action::Check { file } => return print_snapshot(read_file(&file, json)?, json),
        Action::Preview {
            dir,
            draft,
            offset,
            len,
        } => {
            return preview(
                store_for_path(file_colors_store)?,
                &dir,
                draft.as_deref(),
                offset,
                len,
                json,
            );
        }
        action => action,
    };

    // Rules are workspace-wide. A private empty root lets store commands
    // dispatch without listing the caller's current directory.
    let root = tempfile::tempdir()?;
    let (mut workspace, ctx) = open_workspace_pair(root.path())?;
    let store = store_for_path(file_colors_store)?;
    workspace.set_file_color_store(store.clone());
    let QueryResult::FileColorRules(snapshot) = handle_query(
        Some(&mut workspace),
        &ctx.registry,
        &ctx.keymap,
        Query::FileColorRules,
    )
    .map_err(|error| CliError::api_output(error, json))?
    else {
        unreachable!("FileColorRules query returns the rules snapshot");
    };
    if matches!(action, Action::List) {
        return print_snapshot(snapshot, json);
    }
    match &snapshot.status {
        FileColorLoadState::LoadFailed { path, message }
            if !matches!(action, Action::Reset { replace: true, .. }) =>
        {
            if json {
                let refused = file_colors::FileColorError::ReplaceRequired { path: path.into() };
                return Err(CliError::api_output(CoreError::from(refused).into(), true));
            }
            return Err(CliError::Msg(format!(
                "{message} Use colors reset --replace to replace the broken file."
            )));
        }
        _ => {}
    }

    let mut rules = snapshot.rules;
    let enabling = matches!(action, Action::Enable { .. });
    let input_error = |error| CliError::api_output(CoreError::from(error).into(), json);
    let (write, replace_unloadable) = match action {
        Action::Add {
            id,
            name,
            color,
            conditions,
            write,
        } => {
            let id = id.unwrap_or_else(|| new_id(&name));
            let index = rules.len() + 1;
            let color = store.parse_color(index, &id, &color).map_err(input_error)?;
            let mut rule = FileColorRule {
                id,
                name,
                color,
                enabled: true,
                names: Vec::new(),
                extensions: Vec::new(),
                kind: None,
                hidden: None,
                readonly: None,
                system: None,
                executable: None,
                min_size: None,
                max_size: None,
                newer_than: None,
                older_than: None,
            };
            conditions.apply(&store, index, &mut rule, json)?;
            rules.push(rule);
            (write, false)
        }
        Action::Edit {
            id,
            name,
            color,
            conditions,
            write,
        } => {
            let index = find_rule(&rules, &id)?;
            let rule = &mut rules[index];
            if let Some(name) = name {
                rule.name = name;
            }
            if let Some(color) = color {
                rule.color = store
                    .parse_color(index + 1, &rule.id, &color)
                    .map_err(input_error)?;
            }
            conditions.apply(&store, index + 1, rule, json)?;
            (write, false)
        }
        Action::Move { id, to, write } => {
            let from = find_rule(&rules, &id)?;
            if !(1..=rules.len()).contains(&to) {
                return Err(CliError::Msg(format!(
                    "Choose a rule position from 1 to {}.",
                    rules.len()
                )));
            }
            let rule = rules.remove(from);
            rules.insert(to - 1, rule);
            (write, false)
        }
        Action::Enable { id, write } | Action::Disable { id, write } => {
            let index = find_rule(&rules, &id)?;
            rules[index].enabled = enabling;
            (write, false)
        }
        Action::Remove { id, write } => {
            let index = find_rule(&rules, &id)?;
            rules.remove(index);
            (write, false)
        }
        Action::Reset { replace, write } => {
            rules.clear();
            (write, replace)
        }
        Action::List | Action::Check { .. } | Action::Preview { .. } => unreachable!(),
    };
    let result = handle_command(
        &mut workspace,
        &ctx.registry,
        Command::SetFileColorRules {
            expected_revision: snapshot.revision,
            rules,
            dry_run: write.dry_run,
            replace_unloadable,
        },
    )
    .map_err(|error| CliError::api_output(error, json))?;
    let Some(QueryResult::FileColorRulesSaved(saved)) = result else {
        unreachable!("SetFileColorRules returns the saved or proposed rules");
    };
    if json {
        return print_json(&saved);
    }
    if let Some(stored) = saved.stored {
        println!("Current file colour rules");
        print_rules(&stored.rules)?;
        println!("Proposed file colour rules (valid, not saved)");
    } else {
        println!("Saved file colour rules");
    }
    print_rules(&saved.rules)
}

#[derive(Serialize)]
struct PreviewOutput<'a> {
    #[serde(flatten)]
    preview: &'a FileColorPreviewResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_colors_error: Option<String>,
}

fn preview(
    store: FileColorStore,
    dir: &Path,
    draft: Option<&Path>,
    offset: u64,
    len: u32,
    json: bool,
) -> Result<(), CliError> {
    let (mut workspace, ctx, tab) = open_workspace_at(dir)?;
    workspace.set_file_color_store(store);
    let FileColorRulesResult { rules, status, .. } = match draft {
        Some(path) => read_file(path, json)?,
        None => workspace.file_color_rules().into(),
    };
    let file_colors_error = match status {
        FileColorLoadState::LoadFailed { message, .. } => Some(message),
        FileColorLoadState::Loaded | FileColorLoadState::Missing => None,
    };
    let offset = content_window_offset(&mut workspace, &ctx, tab, offset)?;
    let QueryResult::FileColorPreview(mut preview) = handle_query(
        Some(&mut workspace),
        &ctx.registry,
        &ctx.keymap,
        Query::FileColorPreview {
            rules,
            tab,
            offset,
            len,
        },
    )
    .map_err(|error| CliError::api_output(error, json))?
    else {
        unreachable!("FileColorPreview query returns a preview");
    };
    if let Some(window) = &mut preview.window {
        window.rows.retain(|row| !row.is_parent);
        if json {
            return print_json(&PreviewOutput {
                preview: &preview,
                file_colors_error,
            });
        }
        if let Some(message) = file_colors_error {
            eprintln!("{message}");
        }
        for row in &window.rows {
            let name = escape_cli_controls(&row.name);
            if let Some(color) = &row.file_color {
                println!("{name}\t{}\t{:?}", color.rule_id, color.slot);
            } else {
                println!("{name}");
            }
        }
        return Ok(());
    }
    if json {
        // Same shape as the success output, so scripts read `issues` either way.
        let payload = serde_json::to_string(&serde_json::json!({ "issues": preview.issues }))
            .map_err(|error| CliError::Msg(error.to_string()))?;
        return Err(CliError::Json(payload));
    }
    let message = preview
        .issues
        .iter()
        .map(|issue| format!("{}: {}. {}", issue.field, issue.message, issue.fix))
        .collect::<Vec<_>>()
        .join("\n");
    Err(CliError::Msg(message))
}
