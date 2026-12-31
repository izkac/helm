//! Workspace callers for explicit input and caller-owned group preparation.
use super::*;
use quickthorn_api::{
    FavoriteMutation, FavoritePlace, FavoriteRecord, FavoriteTarget, NativeVariablePolicy,
};

#[cfg(feature = "dev-fixtures")]
pub(super) fn parse_local_date(text: &str) -> Result<quickthorn_core::LocalDate, String> {
    let invalid = || "invalid local date; use a real YYYY-MM-DD date".to_owned();
    let bytes = text.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return Err(invalid());
    }
    quickthorn_core::LocalDate::new(
        text[..4].parse().map_err(|_| invalid())?,
        text[5..7].parse().map_err(|_| invalid())?,
        text[8..].parse().map_err(|_| invalid())?,
    )
    .map_err(|_| invalid())
}

#[cfg(feature = "dev-fixtures")]
pub(super) struct FixedCalendar(pub quickthorn_core::LocalDate);
#[cfg(feature = "dev-fixtures")]
impl quickthorn_core::LocalCalendar for FixedCalendar {
    fn snapshot(&self) -> Result<quickthorn_core::LocalDate, quickthorn_core::LocalDateError> {
        Ok(self.0)
    }
}

/// Convert changed entered text only. Loaded sides stay canonical, including
/// literal native-variable spellings deliberately preserved by an earlier editor.
fn prepare_record(
    ws: &Workspace,
    record: &mut FavoriteRecord,
    edit: bool,
    policy: NativeVariablePolicy,
) -> Result<(), CliError> {
    let previous = if edit {
        ws.favorite_window(&record.id)?.entries.into_iter().next()
    } else {
        None
    };
    let mut previews = Vec::new();
    let mut prepare = |target: &mut FavoriteTarget,
                       old: Option<&FavoriteTarget>,
                       side: Option<&str>|
     -> Result<(), CliError> {
        if old == Some(target) {
            return Ok(());
        }
        let (text, scope) = match target {
            FavoriteTarget::Template { template } => {
                (template, quickthorn_core::TemplateScope::Local)
            }
            FavoriteTarget::RemoteTemplate { template, .. } => {
                (template, quickthorn_core::TemplateScope::Remote)
            }
            _ => return Ok(()),
        };
        let input = quickthorn_core::prepare_dynamic_template_input(
            text,
            scope,
            policy,
            ws.env_lookup().as_ref(),
        )
        .map_err(|error| quickthorn_core::CoreError::DynamicTarget {
            error: Box::new(error),
        })?;
        *text = input.template.canonical_text().into();
        previews.push(serde_json::json!({"side":side, "canonical_target":target,
            "class":input.template.class(), "warnings":input.warnings}));
        Ok(())
    };
    match &mut record.place {
        FavoritePlace::Folder(place) => prepare(
            &mut place.target,
            previous
                .as_ref()
                .filter(|p| p.kind == quickthorn_api::FavoriteRecordKind::Folder)
                .map(|p| &p.target),
            None,
        )?,
        FavoritePlace::Pair { left, right } => {
            let pair = previous.as_ref().and_then(|p| p.pair.as_ref());
            prepare(&mut left.target, pair.map(|p| &p.left.target), Some("left"))?;
            prepare(
                &mut right.target,
                pair.map(|p| &p.right.target),
                Some("right"),
            )?;
        }
    }
    // Emit and flush BEFORE preparing or performing the store transaction.
    print!(
        "{}",
        json_record(
            "favorite-input",
            &serde_json::json!({"record":record,"targets":previews})
        )?
    );
    io::stdout().flush()?;
    Ok(())
}

pub(super) fn entered_command(
    ws: &Workspace,
    edit: bool,
    args: serde_json::Value,
) -> Result<Command, CliError> {
    let args = if edit {
        let mut fields: quickthorn_api::FavoriteMutationArgs = serde_json::from_value(args)
            .map_err(|e| CliError::Msg(format!("input-edit expects FavoriteMutationArgs: {e}")))?;
        let FavoriteMutation::Edit { record } = &mut fields.mutation else {
            return Err(CliError::Msg("input-edit requires an Edit mutation".into()));
        };
        prepare_record(ws, record, true, fields.native_variables)?;
        // Already converted by core. Save must not reinterpret the displayed input.
        fields.native_variables = NativeVariablePolicy::Literal;
        serde_json::to_value(fields)
    } else {
        let mut fields: quickthorn_api::HotlistAddArgs = serde_json::from_value(args)
            .map_err(|e| CliError::Msg(format!("input-add expects HotlistAddArgs: {e}")))?;
        if let quickthorn_api::HotlistAddArgs::Fields(fields) = &mut fields {
            if let Some(record) = &mut fields.record {
                prepare_record(ws, record, false, fields.native_variables)?;
                fields.native_variables = NativeVariablePolicy::Literal;
            }
        }
        serde_json::to_value(fields)
    }
    .map_err(|e| CliError::Msg(e.to_string()))?;
    Ok(Command::Execute {
        id: if edit { "hotlist.edit" } else { "hotlist.add" }.into(),
        args,
        binding_chord: None,
    })
}

/// Every group caller knows its identity before preparation. Supplied identities
/// and generations remain exact; only an omitted/null intent gets allocated.
pub(super) fn group_intent(mut command: Command) -> Result<Command, CliError> {
    if let Command::Execute { id, args, .. } = &mut command {
        if id == "hotlist.open_group" {
            if let Some(fields) = args.as_object_mut() {
                if fields.get("intent").is_none_or(serde_json::Value::is_null) {
                    static NEXT: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(1);
                    let n = NEXT
                        .try_update(
                            std::sync::atomic::Ordering::Relaxed,
                            std::sync::atomic::Ordering::Relaxed,
                            |n| n.checked_add(1),
                        )
                        .map_err(|_| CliError::Msg("CLI group intent IDs exhausted".into()))?;
                    fields.insert("intent".into(), serde_json::json!(format!("cli-group-{n}")));
                }
            }
        }
    }
    Ok(command)
}

fn binding_chord(command: &Command) -> Result<Option<String>, ApiError> {
    if let Command::Execute { binding_chord, .. } = command {
        quickthorn_core::normalize_binding_chord(binding_chord.as_deref()).map_err(Into::into)
    } else {
        Ok(None)
    }
}

fn activation_error(mut error: ApiError, id: &str, chord: Option<&str>) -> ApiError {
    if id == "hotlist.go" {
        if let Some(chord) = chord {
            error.reason = format!("Shortcut `{chord}`: {}", error.reason);
            if error.kind == ApiErrorKind::FavoriteNotFound {
                error.action =
                    Some("Open Favorites to choose or repair the shortcut target".into());
            }
        }
    }
    error
}

pub(super) fn project_open_ticket(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
    command: &Command,
) -> Result<Option<quickthorn_core::ProjectPlaceActivation>, ApiError> {
    let Some(args) = quickthorn_core::project_folder_open_args(command) else {
        return Ok(None);
    };
    let Command::Execute { id, args: raw, .. } = command else {
        return Ok(None);
    };
    registry.validate_args(id, raw)?;
    ws.prepare_project_place_activation(args)
        .map_err(ApiError::from)
}

pub(super) fn dispatch(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
    keymap: Option<&Keymap>,
    command: Command,
) -> Result<Option<QueryResult>, ApiError> {
    let chord = binding_chord(&command)?;
    if let Command::Execute { id, args, .. } = &command {
        if let Some(prepared) = ws.prepare_favorite_relocation_command(registry, id, args)? {
            return ws
                .finish_favorite_relocation(prepared.perform())
                .map(|r| Some(QueryResult::FavoriteRelocation(Box::new(r))))
                .map_err(Into::into);
        }
        if let Some(write) = ws.prepare_favorites_interchange_command(registry, id, args)? {
            return ws
                .finish_favorites_interchange_write(write.perform())
                .map(Some)
                .map_err(Into::into);
        }
        if let Some(write) = ws.prepare_favorite_command(registry, id, args)? {
            return ws
                .finish_favorite_write(write.perform())
                .map(|r| Some(QueryResult::FavoriteMutation(r)))
                .map_err(Into::into);
        }
        if let Some(prepared) = ws
            .prepare_favorite_activation_command(registry, id, args)
            .map_err(|error| activation_error(error.into(), id, chord.as_deref()))?
        {
            return ws
                .finish_favorite_activation(prepared.perform())
                .map(Some)
                .map_err(|error| activation_error(error.into(), id, chord.as_deref()));
        }
        if let Some(prepared) = ws.prepare_missing_folder_command(registry, id, args)? {
            return ws
                .finish_missing_folder_preparation(prepared.perform())
                .map(|r| Some(QueryResult::MissingFolderCreation(Box::new(r))))
                .map_err(Into::into);
        }
    }
    let prepared = ws.prepare_pick_command(&command)?;
    let outcome = prepared.map(|p| p.perform());
    ws.finish_pick(outcome, |ws| {
        if let Some(keymap) = keymap {
            quickthorn_core::handle_command_with_keymap(ws, registry, keymap, command)
        } else {
            handle_command(ws, registry, command)
        }
    })?
}

struct PendingGroup {
    intent: String,
    worker: std::thread::JoinHandle<quickthorn_core::FavoriteActivationOutcome>,
}
#[derive(Default)]
pub(super) struct PendingGroups(Vec<PendingGroup>);
impl PendingGroups {
    /// Core preparation reserves one of the shared physical permits before a
    /// thread is started. Finished owners are removed before the next admission.
    pub fn reap(&mut self, ws: &mut Workspace) -> Result<(), CliError> {
        let mut i = 0;
        while i < self.0.len() {
            if self.0[i].worker.is_finished() {
                let outcome = self
                    .0
                    .remove(i)
                    .worker
                    .join()
                    .map_err(|_| CliError::Msg("group preparation worker failed".into()))?;
                // Finish publishes either the real result or its typed failure
                // into GroupOpenStatus. Asynchronous failures are observed there.
                let _ = ws.finish_favorite_activation(outcome);
            } else {
                i += 1;
            }
        }
        Ok(())
    }
    pub fn wait(&mut self, ws: &mut Workspace) -> Result<(), CliError> {
        let deadline = Instant::now() + OPEN_SETTLE;
        while !self.0.is_empty() {
            self.reap(ws)?;
            if self.0.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                return Err(CliError::Msg(
                    "timed out waiting for group preparation; work is still pending".into(),
                ));
            }
            std::thread::sleep(WAIT_SLEEP_TICK);
        }
        Ok(())
    }
    /// Cancel what is left when the script ends. A worker stuck on a drive that
    /// does not answer is left behind, not waited for: its group is cancelled,
    /// so nothing it could still return would be used.
    pub fn cancel(&mut self, ws: &mut Workspace) -> Result<(), CliError> {
        for group in &self.0 {
            ws.cancel_folder_work(&group.intent)?;
        }
        self.reap(ws)
    }
    pub fn execute(
        &mut self,
        ws: &mut Workspace,
        ctx: &DispatchContext,
        command: Command,
        settle: bool,
    ) -> Result<WorkspaceCommandRun, CliError> {
        binding_chord(&command).map_err(CliApiError::from)?;
        let command = group_intent(command)?;
        if !settle {
            if let Command::Execute { id, args, .. } = &command {
                if id == "hotlist.open_group" {
                    if let Some(prepared) =
                        ws.prepare_favorite_activation_command(&ctx.registry, id, args)?
                    {
                        let intent = prepared.intent().to_owned();
                        let generation = prepared.generation();
                        let status = ws.group_open_status(&intent, generation)?;
                        let worker = std::thread::Builder::new()
                            .name("cli-group".into())
                            .spawn(move || prepared.perform())?;
                        self.0.push(PendingGroup { intent, worker });
                        return Ok(WorkspaceCommandRun::Finished(Ok(Some(Box::new(
                            QueryResult::GroupOpenStatus(Box::new(status)),
                        )))));
                    }
                }
            }
        }
        execute_workspace_command_inner(ws, command, settle, Some(ctx))
    }
}

/// Creation can queue the next ordinary Mkdir only after the previous terminal
/// job. Poll the existing owner until it reports a real terminal result.
pub(super) fn settle_creation(
    ws: &mut Workspace,
    result: &mut Option<QueryResult>,
) -> Result<(), CliError> {
    let Some(QueryResult::MissingFolderCreation(value)) = result else {
        return Ok(());
    };
    let deadline = Instant::now() + OPEN_SETTLE;
    while value.status == quickthorn_api::MissingFolderCreationStatus::Pending {
        **value = ws.missing_folder_creation_status(&value.intent)?;
        if Instant::now() >= deadline {
            break;
        } // Preserve pending honestly.
        if value.status == quickthorn_api::MissingFolderCreationStatus::Pending {
            std::thread::sleep(WAIT_SLEEP_TICK);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "dev-fixtures")]
    #[test]
    fn fixed_local_date_parser_checks_gregorian_dates_and_exact_spelling() {
        assert_eq!(
            parse_local_date("2040-02-29").unwrap(),
            quickthorn_core::LocalDate::new(2040, 2, 29).unwrap()
        );
        for text in [
            "2041-02-29",
            "2040-2-29",
            "2040-02-30",
            "2040-00-01",
            "10000-01-01",
            "２０４０-02-29",
        ] {
            assert!(parse_local_date(text).is_err(), "{text}");
        }
    }

    #[test]
    fn workspace_dynamic_directives_decode_the_existing_typed_wire() {
        let query = serde_json::json!({"intent":"exact", "generation":37});
        for (name, expected) in [
            (
                "dynamic-status",
                Query::FavoriteTargetResolution {
                    intent: "exact".into(),
                    generation: 37,
                },
            ),
            (
                "group-status",
                Query::GroupOpenStatus {
                    intent: "exact".into(),
                    generation: 37,
                },
            ),
        ] {
            let Directive::QueryDynamic { query: actual } =
                parse_directive(&format!("query {name} {query}")).unwrap()
            else {
                panic!("wrong directive");
            };
            assert_eq!(actual, expected);
        }
        assert!(matches!(
            parse_directive("input-add null").unwrap(),
            Directive::EnteredFavorite {
                edit: false,
                args: serde_json::Value::Null
            }
        ));
        assert!(
            parse_directive("query dynamic-status {\"intent\":\"missing-generation\"}").is_err()
        );
        assert!(parse_directive("input-edit not-json").is_err());
    }
}
