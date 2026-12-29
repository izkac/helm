use quickthorn_api::{Command, EditSessionSnapshot, Query, QueryResult};
use quickthorn_core::{handle_query, CoreError, Workspace};
use serde_json::json;

use crate::{CliError, Directive, DispatchContext};

pub(super) fn parse_directive(line: &str) -> Result<Directive, CliError> {
    let (keyword, rest) = split_directive(line);
    match keyword {
        "edit-sessions" => parse_query(rest),
        "query" => match split_directive(rest) {
            ("edit-sessions", flags) => parse_query(flags),
            _ => crate::parse_directive(line),
        },
        "edit-session-sync" => parse_action(keyword, "edit_session.sync", rest),
        "edit-session-discard" => parse_action(keyword, "edit_session.discard", rest),
        "edit-session-close" => parse_action(keyword, "edit_session.close", rest),
        "invoke" => crate::parse_directive(&format!("exec {rest}")),
        _ => crate::parse_directive(line),
    }
}

fn split_directive(line: &str) -> (&str, &str) {
    let (keyword, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    (keyword, rest.trim())
}

fn parse_query(rest: &str) -> Result<Directive, CliError> {
    match rest {
        "" => Ok(Directive::QueryEditSessions { json: false }),
        "--json" => Ok(Directive::QueryEditSessions { json: true }),
        _ => Err(CliError::Msg("usage: query edit-sessions [--json]".into())),
    }
}

fn parse_action(keyword: &str, command: &str, rest: &str) -> Result<Directive, CliError> {
    let allows_force = command != "edit_session.discard";
    let usage = || {
        let flags = if allows_force { " [--force]" } else { "" };
        CliError::Msg(format!("usage: {keyword} <id>{flags}"))
    };
    let mut args = rest.split_whitespace();
    let id = args
        .next()
        .filter(|id| !id.starts_with('-'))
        .ok_or_else(usage)?;
    let force = match args.next() {
        None => false,
        Some("--force") if allows_force => true,
        Some(_) => return Err(usage()),
    };
    if args.next().is_some() {
        return Err(usage());
    }
    let args = if allows_force {
        json!({ "id": id, "force": force })
    } else {
        json!({ "id": id })
    };
    Ok(Directive::Exec {
        id: command.to_owned(),
        args,
    })
}

pub(super) fn print_sessions(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    json: bool,
) -> Result<(), CliError> {
    let result = handle_query(Some(ws), &ctx.registry, &ctx.keymap, Query::EditSessions)
        .map_err(|error| CliError::api_output(error, json))?;
    let QueryResult::EditSessions(sessions) = result else {
        return Err(CliError::Msg("Expected an edit-session listing".into()));
    };
    if json {
        let line =
            serde_json::to_string(&sessions).map_err(|error| CliError::Msg(error.to_string()))?;
        println!("{line}");
    } else if sessions.is_empty() {
        println!("No edit sessions.");
    } else {
        for session in &sessions {
            println!("{}", describe_session(session));
        }
    }
    Ok(())
}

fn describe_session(session: &EditSessionSnapshot) -> String {
    format!(
        "edit-session: id={:?} state={:?} dirty={} conflict={} source_path={:?} temp_path={:?} last_error={:?}",
        session.id,
        session.state,
        session.dirty,
        session.conflict,
        session.source_path.as_deref().unwrap_or("-"),
        session.temp_path,
        session.last_error.as_deref().unwrap_or("-"),
    )
}

pub(super) fn settings_command(field: &str, value: &str) -> Result<Option<Command>, CliError> {
    let update = match field {
        "tools.remote_edit_sync_mode" => json!({ "remote_edit_sync_mode": value }),
        "tools.remote_edit_max_bytes" => {
            let bytes = value
                .parse::<i64>()
                .map_err(|_| CoreError::SettingsInvalidChoice {
                    key: field.to_owned(),
                    value: value.to_owned(),
                    expected: "a positive integer".into(),
                })?;
            json!({ "remote_edit_max_bytes": bytes })
        }
        _ => return Ok(None),
    };
    serde_json::from_value(json!({ "UpdateSettings": update }))
        .map(Some)
        .map_err(|error| CliError::Msg(error.to_string()))
}
