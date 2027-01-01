use std::path::PathBuf;

use clap::Args;
use quickthorn_api::{AccentAdjustment, ApiError, ApiErrorKind, Command, Query, QueryResult};
use quickthorn_core::{handle_command, handle_query, CoreError, SavedSearchStore, Settings};
use serde_json::{json, Value};

use crate::{
    json_record, open_settings_workspace, run_settings_show, settings_command,
    settings_store_from_flag, suggestions, CliError, SettingsAction,
};

#[derive(Debug, Default, Args)]
pub struct SettingsOutput {
    /// Print JSON. Refusals are printed as JSON to stderr.
    #[arg(long, global = true)]
    json: bool,
    /// Validate and show a settings update without saving it.
    #[arg(long, global = true)]
    dry_run: bool,
}

pub(super) fn run(
    store: Option<PathBuf>,
    saved_searches_store: Option<PathBuf>,
    suggestions_store: Option<PathBuf>,
    action: Option<SettingsAction>,
    output: SettingsOutput,
) -> Result<(), CliError> {
    let text = match action {
        Some(SettingsAction::Get { field }) => {
            let settings = settings_store_from_flag(store)?
                .load()
                .map_err(|error| output.refusal(ApiError::from(CoreError::from(error))))?;
            let value = output.field_value(&settings, &field)?;
            if output.json {
                format!("{}\n", json!({"field": field, "value": value}))
            } else {
                format!("{field}={}\n", value.as_str().unwrap_or(&value.to_string()))
            }
        }
        Some(SettingsAction::Accents { background, accent }) => {
            accents(store, background, accent, &output)?
        }
        Some(SettingsAction::Set { field, value }) => set(
            &field,
            &value,
            store,
            saved_searches_store,
            suggestions_store,
            output,
        )?,
        Some(SettingsAction::Show) | None if output.json => {
            let settings = settings_store_from_flag(store)?
                .load()
                .map_err(|error| output.refusal(ApiError::from(CoreError::from(error))))?;
            format!("{}\n", document(&settings)?)
        }
        Some(SettingsAction::Show) | None => run_settings_show(store)?,
    };
    print!("{text}");
    Ok(())
}

/// `settings accents`: the colors core resolves, without saving anything.
fn accents(
    store: Option<PathBuf>,
    background: Option<String>,
    accent: Option<String>,
    output: &SettingsOutput,
) -> Result<String, CliError> {
    let refuse = |error: CoreError| output.refusal(error.into());
    let stored = settings_store_from_flag(store)?
        .load()
        .map_err(|error| refuse(error.into()))?;
    let background = match background {
        Some(raw) => {
            quickthorn_core::parse_background(&raw).map_err(|error| refuse(error.into()))?
        }
        None => stored.ui.background,
    };
    let accent = accent.unwrap_or(stored.ui.accent);
    let registry =
        quickthorn_core::build_registry().map_err(|error| CliError::Msg(error.to_string()))?;
    let keymap =
        quickthorn_core::default_keymap().map_err(|error| CliError::Msg(error.to_string()))?;
    let query = Query::AccentColors {
        background,
        accent: accent.clone(),
    };
    let colors = match handle_query(None, &registry, &keymap, query)
        .map_err(|error| output.refusal(error))?
    {
        QueryResult::AccentColors(colors) => colors,
        other => unreachable!("Query::AccentColors answers with AccentColors, got {other:?}"),
    };
    // Accepted above, so this only lowercases a custom color.
    let accent = quickthorn_core::parse_accent(&accent).map_err(|error| refuse(error.into()))?;
    if output.json {
        return Ok(format!(
            "{}\n",
            json!({"background": background.as_str(), "accent": accent, "colors": colors})
        ));
    }
    let mut text = format!("accent: {accent}, background: {}\n", background.as_str());
    for (theme, name, roles) in [
        ("light", "Porcelain", &colors.light),
        ("dark", "Carbon", &colors.dark),
        ("night-quickthorn", "Harbor", &colors.night_quickthorn),
    ] {
        if background == quickthorn_api::BackgroundChoice::Modern {
            text.push_str(&format!("\n{name} [{theme}]\n"));
        } else {
            text.push_str(&format!("\n{theme}\n"));
        }
        for (role, color) in [
            ("accent", &roles.accent),
            ("accent_hover", &roles.accent_hover),
            ("accent_ink", &roles.accent_ink),
            ("accent_edge", &roles.accent_edge),
            ("cursor_outline", &roles.cursor_outline),
            ("cursor_bg", &roles.cursor_bg),
        ] {
            text.push_str(&format!("  {role:<15} {color}\n"));
        }
        let adjusted = match roles.adjustment {
            AccentAdjustment::None => None,
            AccentAdjustment::Lighter => Some("made lighter to stay readable"),
            AccentAdjustment::Darker => Some("made darker to stay readable"),
        };
        let notes = [
            adjusted,
            roles
                .close_to_selection
                .then_some("close to the selection color"),
            roles
                .close_to_warning
                .then_some("close to the warning colors"),
        ];
        for note in notes.into_iter().flatten() {
            text.push_str(&format!("  note: {note}\n"));
        }
    }
    Ok(text)
}

pub(super) fn set(
    field: &str,
    value: &str,
    store: Option<PathBuf>,
    saved_searches_store: Option<PathBuf>,
    suggestions_store: Option<PathBuf>,
    output: SettingsOutput,
) -> Result<String, CliError> {
    let command = settings_command(field, value).map_err(|error| {
        output.refusal(match error {
            CliError::Core(error) => error.into(),
            other => invalid_field(field, other.to_string()),
        })
    })?;
    if output.dry_run {
        let (before, after) = settings_store_from_flag(store)?
            .preview_update(command)
            .map_err(|error| output.refusal(error.into()))?;
        let removed = matches!(field, "history.keep_days" | "history.keep_jobs")
            .then(|| preview_history_retention(&after))
            .transpose()
            .map_err(|error| output.refusal(error.into()))?;
        let before = output.field_value(&before, field)?;
        let after = output.field_value(&after, field)?;
        if output.json {
            let mut result =
                json!({"field": field, "before": before, "value": after, "dry_run": true});
            if let Some(removed) = removed {
                result["removed"] = json!(removed);
            }
            return Ok(format!("{result}\n"));
        }
        let mut text = format!(
            "would set: {field}={} -> {}\n",
            before.as_str().unwrap_or(&before.to_string()),
            after.as_str().unwrap_or(&after.to_string())
        );
        if let Some(removed) = removed {
            text.push_str(&format!(
                "would remove {removed} finished jobs from History\n"
            ));
        }
        return Ok(text);
    }

    let (mut ws, ctx, _root) = open_settings_workspace(store)?;
    let (transition, clear_recent_searches) = match &command {
        Command::UpdateSettings {
            record_health,
            record_recent_searches,
            record_recent_folders,
            folder_suggestions,
            suggest_network_folders,
            suggest_removable_folders,
            suggestion_exclusions,
            ..
        } => {
            if record_health.is_some() {
                let favorites = match std::env::var_os("QUICKTHORN_HOTLIST_FILE")
                    .filter(|value| !value.is_empty())
                {
                    Some(path) => quickthorn_core::FavoriteStore::at(PathBuf::from(path)),
                    None => quickthorn_core::FavoriteStore::open_default()
                        .map_err(|error| CliError::Msg(error.to_string()))?,
                };
                ws.attach_hotlist_store(favorites)
                    .map_err(|error| CliError::Msg(error.to_string()))?;
            }
            // Attaching reads nothing. Disabling history clears recent searches.
            if let Some(path) = saved_searches_store {
                ws.attach_saved_search_store(SavedSearchStore::at(path));
            } else if let Ok(store) = SavedSearchStore::open_default() {
                ws.attach_saved_search_store(store);
            }
            let transition = suggestions::SettingsChange::prepare(
                &ws,
                suggestions_store,
                *record_recent_folders,
                *folder_suggestions,
                *suggest_network_folders,
                *suggest_removable_folders,
                suggestion_exclusions.as_deref(),
            )?;
            (Some(transition), *record_recent_searches == Some(false))
        }
        _ => (None, false),
    };
    let result =
        handle_command(&mut ws, &ctx.registry, command).map_err(|error| output.refusal(error));
    let result = match transition {
        Some(transition) => transition.finish(result)?,
        None => result?,
    };
    let (history, suggestions) = match result {
        Some(QueryResult::HistorySettingsUpdated(history)) => (Some(history), None),
        other => (None, other),
    };
    if output.json {
        let settings = ws
            .settings_store()
            .ok_or_else(|| CoreError::SettingsIo("settings store is not attached".to_owned()))?
            .load()
            .map_err(|error| output.refusal(ApiError::from(CoreError::from(error))))?;
        let value = output.field_value(&settings, field)?;
        let mut result = json!({"field": field, "value": value, "dry_run": false});
        if let Some(suggestions) = suggestions {
            result["suggestions"] = json!(suggestions);
        }
        if let Some(history) = history {
            result["apply_on_next_open"] = json!(history.apply_on_next_open);
            if let Some(removed) = history.removed {
                result["removed"] = json!(removed);
            }
        }
        if clear_recent_searches {
            result["recent_searches_cleared"] = json!(true);
        }
        return Ok(format!("{result}\n"));
    }
    let mut text = format!("set: {field}={value}\n");
    if let Some(suggestions) = suggestions {
        text.push_str(&json_record("suggestions", &suggestions)?);
    }
    if let Some(history) = history {
        if history.apply_on_next_open {
            text.push_str("History retention applies on the next queue open.\n");
        } else if let Some(removed) = history.removed {
            text.push_str(&format!("removed {removed} finished jobs from History\n"));
        }
    }
    if clear_recent_searches {
        text.push_str("note: recent searches cleared\n");
    }
    Ok(text)
}

fn preview_history_retention(settings: &Settings) -> Result<u64, CoreError> {
    let policy = settings.history.retention_policy()?;
    let dir = match std::env::var_os("QUICKTHORN_QUEUE_DIR").filter(|value| !value.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => quickthorn_platform::paths::default_queue_dir()
            .map_err(|error| CoreError::Ops(error.to_string()))?,
    };
    quickthorn_ops::Journal::preview_history_retention(dir.join("queue.jsonl"), policy)
        .map_err(|error| CoreError::Ops(format!("could not preview History retention: {error}")))
}

impl SettingsOutput {
    fn field_value(&self, settings: &Settings, field: &str) -> Result<Value, CliError> {
        let document = document(settings)?;
        let value = field
            .split_once('.')
            .and_then(|(section, key)| document.get(section).and_then(|section| section.get(key)));
        match value {
            Some(value) => Ok(value.clone()),
            None if matches!(field, "ui.column_widths" | "tools.shell" | "tools.terminal") => {
                Ok(Value::Null)
            }
            None => Err(self.refusal(invalid_field(
                field,
                format!("Unknown settings field `{field}`"),
            ))),
        }
    }

    fn refusal(&self, mut error: ApiError) -> CliError {
        if error.kind == ApiErrorKind::SettingsInvalidChoice
            && error.target.as_deref() == Some("find.use_system_index")
        {
            error.action = Some("Set find.use_system_index to off or auto.".to_owned());
        }
        CliError::api_output(error, self.json)
    }
}

fn document(settings: &Settings) -> Result<Value, CliError> {
    let mut document = serde_json::to_value(settings.snapshot())
        .map_err(|error| CliError::Msg(error.to_string()))?;
    document["vcs"] = json!(settings.vcs);
    document["tools"]["editor_line_args"] = json!(settings.tools.editor_line_args);
    Ok(document)
}

fn invalid_field(field: &str, reason: String) -> ApiError {
    ApiError {
        kind: ApiErrorKind::InvalidArguments,
        target: Some(field.to_owned()),
        reason,
        action: Some("Use a supported setting and its accepted values.".to_owned()),
    }
}
