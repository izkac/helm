//! Headless folder-suggestion management and measurement.
use crate::CliError;
use clap::Subcommand;
use quickthorn_core::suggestions::{
    evaluate::{
        corpus_hash, evaluate_scripted, evaluate_trace, Scenario, TraceVisit, EVALUATOR_VERSION,
    },
    recorded_gate, GateRecord, GateVerdict,
};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

#[derive(Debug, Subcommand)]
pub enum SuggestionsAction {
    /// Print ranked records as JSON lines, followed by one status record.
    List {
        #[arg(long)]
        store: Option<PathBuf>,
        #[arg(long)]
        settings_store: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t = 50)]
        len: u32,
        #[cfg(feature = "dev-fixtures")]
        #[arg(long, value_parser = parse_today)]
        today: Option<i64>,
    },
    /// Forget an exact local path; --exclude also saves a Never suggest pattern.
    Forget {
        path: PathBuf,
        #[arg(long)]
        exclude: bool,
        #[arg(long)]
        store: Option<PathBuf>,
        #[arg(long)]
        settings_store: Option<PathBuf>,
    },
    /// Remove all learned records while keeping suggestions enabled.
    Clear {
        #[arg(long)]
        store: Option<PathBuf>,
        #[arg(long)]
        settings_store: Option<PathBuf>,
    },
    /// Replay local scenarios or an opt-in trace; print aggregates only.
    Evaluate {
        /// Builtin seeded corpus (dev-fixtures) or a directory of JSONL files.
        #[arg(long, value_name = "builtin|DIR")]
        scenarios: Option<String>,
        /// Local trace. With no --scenarios, evaluate only this trace.
        #[arg(long, value_name = "FILE")]
        trace: Option<PathBuf>,
        /// Decay half-life in days (defaults to the registered value).
        #[arg(long, value_name = "D", value_parser = clap::value_parser!(u32).range(1..))]
        half_life: Option<u32>,
        #[arg(long)]
        json: bool,
    },
}

fn invalid(message: &str) -> CliError {
    CliError::Msg(message.into())
}

pub(crate) fn store_error(error: quickthorn_core::suggestions::SuggestionStoreError) -> CliError {
    use quickthorn_core::{suggestions::SuggestionStoreError as E, CoreError as C};
    let error = match error {
        E::LockBusy => C::SuggestionsLockBusy,
        E::Inactive => C::SuggestionsStoreInactive,
        E::InvalidPath => C::SuggestionsInvalidPath,
        E::InvalidPattern { entry } => C::SuggestionsInvalidPattern { entry },
        E::ExclusionLimit { max } => C::SuggestionsExclusionLimit { max },
        E::Io { path, message } => C::SuggestionsIo { path, message },
    };
    CliError::Msg(crate::describe_api_error(&error.into()))
}

pub(crate) fn store_path(explicit: Option<PathBuf>) -> Result<PathBuf, CliError> {
    explicit
        .map(Ok)
        .unwrap_or_else(|| quickthorn_core::suggestions::default_path().map_err(store_error))
}

#[cfg(feature = "dev-fixtures")]
pub(crate) fn parse_today(text: &str) -> Result<i64, String> {
    let invalid = || "expected a valid UTC date YYYY-MM-DD".to_owned();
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
    quickthorn_core::suggestions::SuggestionDay {
        year: text[..4].parse().map_err(|_| invalid())?,
        month: text[5..7].parse().map_err(|_| invalid())?,
        day: text[8..].parse().map_err(|_| invalid())?,
    }
    .to_utc_day()
    .ok_or_else(invalid)
}

fn day_override(#[cfg(feature = "dev-fixtures")] today: Option<i64>) -> Option<i64> {
    #[cfg(feature = "dev-fixtures")]
    {
        today
    }
    #[cfg(not(feature = "dev-fixtures"))]
    {
        None
    }
}

pub(crate) fn attach(
    ws: &mut quickthorn_core::Workspace,
    path: PathBuf,
    settings: quickthorn_core::SettingsStore,
    today: Option<i64>,
    allow_inactive: bool,
) -> Result<bool, CliError> {
    use quickthorn_core::suggestions::*;
    let navigation = settings
        .load()
        .map_err(quickthorn_core::CoreError::from)?
        .navigation;
    let day: std::sync::Arc<dyn UtcDaySource> = match today {
        Some(day) => std::sync::Arc::new(FixedUtcDay(day)),
        None => std::sync::Arc::new(SystemUtcDaySource),
    };
    let diagnostic = ws.attach_suggestions_store_or_diagnose(
        path,
        SuggestionsAttachOptions {
            probe: production_suggestions_probe(settings),
            day,
            clock: std::sync::Arc::new(quickthorn_core::SystemClock),
            trace: trace_path_from_env().map(TraceSink::from_path),
            roots: SuggestionRoots::from_process(),
            background_tick: Some(SUGGESTIONS_BACKGROUND_TICK),
            timings: Default::default(),
        },
    );
    if let Some(diagnostic) = diagnostic {
        // Standalone mutations must still report their typed store failure.
        // Workspace startup and list can expose the inactive observation.
        if !allow_inactive {
            return Err(store_error(diagnostic.reason));
        }
        eprintln!(
            "suggestions: {}: {}; inactive for this process, retry at next start",
            diagnostic.path.display(),
            store_error(diagnostic.reason)
        );
    } else {
        ws.set_suggestion_exclusions(&navigation.suggestion_exclusions)
            .map_err(store_error)?;
    }
    Ok(navigation.suggestions_effective(DEFAULT_FOLDER_SUGGESTIONS))
}

fn management_workspace(
    store: Option<PathBuf>,
    settings: Option<PathBuf>,
    today: Option<i64>,
    allow_inactive: bool,
) -> Result<
    (
        quickthorn_core::Workspace,
        crate::DispatchContext,
        tempfile::TempDir,
        bool,
    ),
    CliError,
> {
    let path = store_path(store)?;
    let settings = crate::settings_store_from_flag(settings)?;
    let (mut ws, ctx, root) = crate::open_settings_workspace(Some(settings.path().to_path_buf()))?;
    let enabled = attach(&mut ws, path, settings, today, allow_inactive)?;
    Ok((ws, ctx, root, enabled))
}

fn local_target(path: &Path) -> Result<quickthorn_api::FavoriteTarget, CliError> {
    if !path.is_absolute() {
        return Err(store_error(
            quickthorn_core::suggestions::SuggestionStoreError::InvalidPath,
        ));
    }
    let path = quickthorn_vfs::VPath::from_os_path(path).map_err(|_| {
        store_error(quickthorn_core::suggestions::SuggestionStoreError::InvalidPath)
    })?;
    Ok(quickthorn_core::favorite_local_target(&path))
}

fn mutate(
    store: Option<PathBuf>,
    settings: Option<PathBuf>,
    id: &str,
    args: Value,
) -> Result<(), CliError> {
    let (mut ws, ctx, _root, _enabled) = management_workspace(store, settings, None, false)?;
    let result = crate::handle_command(
        &mut ws,
        &ctx.registry,
        quickthorn_api::Command::Execute {
            id: id.into(),
            args,
            binding_chord: None,
        },
    )
    .map_err(|error| CliError::Msg(crate::describe_api_error(&error)))?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|error| invalid(&error.to_string()))?
    );
    Ok(())
}

fn query(
    ws: &mut quickthorn_core::Workspace,
    ctx: &crate::DispatchContext,
    offset: u64,
    len: u32,
) -> Result<quickthorn_api::FolderSuggestionsWindow, CliError> {
    let result = crate::handle_query(
        Some(ws),
        &ctx.registry,
        &ctx.keymap,
        quickthorn_api::Query::FolderSuggestions { offset, len },
    )
    .map_err(|error| CliError::Msg(crate::describe_api_error(&error)))?;
    let quickthorn_api::QueryResult::FolderSuggestions(page) = result else {
        unreachable!("folder suggestions query")
    };
    Ok(page)
}

/// A standalone settings save has no attached writer. Prepare a fresh enable
/// before saving; apply destructive transitions only after settings are saved.
pub(crate) struct SettingsChange {
    change: Option<(
        PathBuf,
        quickthorn_core::NavigationSettings,
        quickthorn_core::NavigationSettings,
    )>,
    before_save: Option<quickthorn_core::suggestions::TransitionReport>,
    /// `record_recent_folders` turns off: the recent-folders file to delete
    /// once settings are saved.
    recents_off: Option<PathBuf>,
}

impl SettingsChange {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        ws: &quickthorn_core::Workspace,
        path: Option<PathBuf>,
        recents: Option<bool>,
        enabled: Option<bool>,
        network: Option<bool>,
        removable: Option<bool>,
        exclusions: Option<&[String]>,
    ) -> Result<Self, CliError> {
        let mut result = Self {
            change: None,
            before_save: None,
            recents_off: None,
        };
        if recents.is_none()
            && enabled.is_none()
            && network.is_none()
            && removable.is_none()
            && exclusions.is_none()
        {
            return Ok(result);
        }
        let settings = ws
            .settings_store()
            .ok_or_else(|| invalid("settings store is not attached"))?
            .load()
            .map_err(quickthorn_core::CoreError::from)?;
        let old = settings.navigation;
        let mut new = old.clone();
        if let Some(value) = recents {
            new.record_recent_folders = value;
        }
        if let Some(value) = enabled {
            new.folder_suggestions = Some(value);
        }
        if let Some(value) = network {
            new.suggest_network_folders = value;
        }
        if let Some(value) = removable {
            new.suggest_removable_folders = value;
        }
        if let Some(value) = exclusions {
            new.suggestion_exclusions = value.to_vec();
        }
        let default = quickthorn_core::suggestions::DEFAULT_FOLDER_SUGGESTIONS;
        let recents_off = old.record_recent_folders && !new.record_recent_folders;
        let suggestions_changed = old.suggestions_effective(default)
            != new.suggestions_effective(default)
            || old.suggestion_exclusions != new.suggestion_exclusions
            || old.suggest_network_folders != new.suggest_network_folders
            || old.suggest_removable_folders != new.suggest_removable_folders;
        if !recents_off && !suggestions_changed {
            return Ok(result);
        }
        let path = store_path(path)?;
        if recents_off {
            result.recents_off = Some(quickthorn_core::recent_folders::path_beside(&path));
        }
        if !suggestions_changed {
            return Ok(result);
        }
        if !old.suggestions_effective(default) && new.suggestions_effective(default) {
            result.before_save = Some(
                quickthorn_core::suggestions::apply_suggestion_settings_transition(
                    &path, &old, &new,
                )
                .map_err(store_error)?,
            );
        }
        result.change = Some((path, old, new));
        Ok(result)
    }

    pub(crate) fn finish(
        self,
        saved: Result<Option<quickthorn_api::QueryResult>, CliError>,
    ) -> Result<Option<quickthorn_api::QueryResult>, CliError> {
        if self.change.is_none() && self.recents_off.is_none() {
            return saved;
        }
        if let Err(error) = saved {
            if let (Some((path, old, new)), Some(_)) = (&self.change, &self.before_save) {
                let _ = quickthorn_core::suggestions::apply_suggestion_settings_transition(
                    path, new, old,
                );
            }
            return Err(error);
        }
        let report = match (self.before_save, &self.change) {
            (Some(report), _) => Some(report),
            (None, Some((path, old, new))) => Some(
                quickthorn_core::suggestions::apply_suggestion_settings_transition(path, old, new)
                    .map_err(store_error)?,
            ),
            (None, None) => None,
        };
        let (disabled, purge, fresh) =
            report.map_or((None, None, false), |r| (r.disabled, r.purge, r.fresh));
        let recent_folders = self.recents_off.as_deref().map(clear_recent_folders);
        Ok(Some(
            quickthorn_api::QueryResult::SuggestionSettingsUpdated {
                disabled,
                purge,
                fresh,
                history: None,
                recent_folders,
            },
        ))
    }
}

/// Delete the recent-folders file and its siblings under the store lock. When
/// the lock cannot be taken, the file stays and is reported.
fn clear_recent_folders(path: &Path) -> quickthorn_api::SuggestionSettingsTransition {
    use quickthorn_api::SuggestionSettingsTransition as T;
    let opened = quickthorn_core::recent_folders::RecentWriter::open(
        path.to_path_buf(),
        std::sync::Arc::new(quickthorn_core::SystemClock),
        std::sync::Arc::new(std::thread::sleep),
        Default::default(),
    );
    let remaining = match opened {
        Ok((mut writer, _)) => writer.clear(),
        Err(_) => quickthorn_core::recent_folders::leftover_artifacts(path),
    };
    if remaining.is_empty() {
        T::Deleted {}
    } else {
        T::Remaining { paths: remaining }
    }
}

/// Bound reads before decoding, accept the writer's exact terminal marker,
/// and omit parser/source text from errors to protect folder names.
fn read_trace(path: &Path, gate: &GateRecord) -> Result<Vec<TraceVisit>, CliError> {
    let file = fs::File::open(path)?;
    let mut reader = BufReader::new(file.take(gate.trace.max_bytes.saturating_add(1)));
    let mut events = Vec::new();
    let mut bytes = 0;
    let mut lines = 0;
    let mut ended = false;
    loop {
        let mut line = String::new();
        let count = reader.read_line(&mut line)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        lines += 1;
        if bytes > gate.trace.max_bytes || lines > gate.trace.max_lines {
            return Err(invalid("trace exceeds registered limits"));
        }
        if ended {
            return Err(invalid("trace contains data after the limit marker"));
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line == gate.trace.final_marker_line {
            ended = true;
            continue;
        }
        let event =
            serde_json::from_str(line).map_err(|_| invalid("invalid trace visit format"))?;
        events.push(event);
    }
    Ok(events)
}

#[cfg(feature = "dev-fixtures")]
fn builtin(gate: &GateRecord) -> Result<Vec<Scenario>, CliError> {
    Ok(quickthorn_testkit::suggestions_corpus::generate(gate))
}
#[cfg(not(feature = "dev-fixtures"))]
fn builtin(_gate: &GateRecord) -> Result<Vec<Scenario>, CliError> {
    Err(invalid(
        "builtin corpus requires dev-fixtures; use --scenarios DIR or --trace FILE",
    ))
}

fn scenarios(source: &str, gate: &GateRecord) -> Result<Vec<Scenario>, CliError> {
    if source == "builtin" {
        return builtin(gate);
    }
    let mut paths = fs::read_dir(source)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "jsonl"));
    paths.sort();
    paths
        .iter()
        .enumerate()
        .map(|(i, path)| {
            Ok(Scenario {
                family: format!("scenario-{}", i + 1),
                events: read_trace(path, gate)?,
            })
        })
        .collect()
}

pub fn run(action: SuggestionsAction) -> Result<(), CliError> {
    match action {
        SuggestionsAction::List {
            store,
            settings_store,
            offset,
            len,
            #[cfg(feature = "dev-fixtures")]
            today,
        } => {
            let (mut ws, ctx, _root, enabled) = management_workspace(
                store,
                settings_store,
                day_override(
                    #[cfg(feature = "dev-fixtures")]
                    today,
                ),
                true,
            )?;
            let page = query(&mut ws, &ctx, offset, len)?;
            for record in &page.records {
                println!(
                    "{}",
                    json!({"type":"suggestion", "path":record.display_path,"target":record.target,"visits":record.visits,"last_visit":record.last_visit,"score":record.score})
                );
            }
            println!(
                "{}",
                json!({"type":"status","enabled":enabled,"record_count":page.total,"epoch":page.epoch,"more":page.more,"status":page.status})
            );
            Ok(())
        }
        SuggestionsAction::Forget {
            path,
            exclude,
            store,
            settings_store,
        } => {
            let target = local_target(&path)?;
            mutate(
                store,
                settings_store,
                "folders.forget_suggestion",
                json!({"path":target,"exclude":exclude}),
            )
        }
        SuggestionsAction::Clear {
            store,
            settings_store,
        } => mutate(
            store,
            settings_store,
            "folders.clear_suggestions",
            json!({}),
        ),
        action @ SuggestionsAction::Evaluate { .. } => run_evaluate(action),
    }
}

fn run_evaluate(action: SuggestionsAction) -> Result<(), CliError> {
    let SuggestionsAction::Evaluate {
        scenarios: source,
        trace,
        half_life,
        json: as_json,
    } = action
    else {
        unreachable!("evaluate action")
    };
    let gate = recorded_gate().map_err(|_| invalid("invalid compiled gate record"))?;
    let half_life = half_life.unwrap_or(gate.constants.half_life_days);
    let scripted = if source.is_some() || trace.is_none() {
        let corpus = scenarios(source.as_deref().unwrap_or("builtin"), &gate)?;
        Some(evaluate_scripted(&corpus, half_life, &gate).map_err(|e| invalid(&e.to_string()))?)
    } else {
        None
    };
    let events = trace
        .as_deref()
        .map(|path| read_trace(path, &gate))
        .transpose()?;
    let trace_result = events
        .as_ref()
        .map(|events| evaluate_trace(events, half_life, &gate).map_err(|e| invalid(&e.to_string())))
        .transpose()?;
    let scripted_pass = scripted
        .as_ref()
        .map(|s| s.status == "pass")
        .unwrap_or(gate.scripted.status == GateVerdict::Pass);
    let verdict = if !scripted_pass {
        "fail"
    } else {
        match &trace_result {
            None => "pending",
            Some(result) if result.status == "insufficient" => "pending",
            Some(result) if result.status == "pass" => "pass",
            Some(_) => "fail",
        }
    };
    let hash = scripted
        .as_ref()
        .map(|s| s.corpus_hash.clone())
        .unwrap_or_else(|| {
            corpus_hash(&[Scenario {
                family: "trace".into(),
                events: events.unwrap_or_default(),
            }])
        });
    let report = json!({"verdict":verdict,"half_life_days":half_life,"evaluator_version":EVALUATOR_VERSION,"corpus_hash":hash,"scripted":scripted,"trace":trace_result});
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report)
                .map_err(|_| invalid("unable to encode evaluation aggregates"))?
        );
    } else {
        print_human(&report);
    }
    Ok(())
}

fn print_metrics(label: &str, metrics: &Value) {
    print!("{label}");
    for (key, label) in [("f", "F"), ("r", "R"), ("session_only", "8b")] {
        let m = &metrics[key];
        print!(
            " {label}={:.4} hit@5={:.4} MRR={:.4}",
            m["mean_cost"].as_f64().unwrap_or(0.0),
            m["hit_at_5"].as_f64().unwrap_or(0.0),
            m["mrr"].as_f64().unwrap_or(0.0)
        );
    }
    println!();
}

fn print_human(report: &Value) {
    println!(
        "verdict={} H={} evaluator={} corpus_hash={}",
        report["verdict"].as_str().unwrap_or("pending"),
        report["half_life_days"],
        report["evaluator_version"].as_str().unwrap_or(""),
        report["corpus_hash"].as_str().unwrap_or("")
    );
    if let Some(families) = report["scripted"]["families"].as_array() {
        for family in families {
            print_metrics(
                family["family"].as_str().unwrap_or("scenario"),
                &family["metrics"],
            );
        }
        print_metrics("scripted aggregate", &report["scripted"]["aggregate"]);
        println!(
            "scripted verdict={}",
            report["scripted"]["status"].as_str().unwrap_or("pending")
        );
    }
    if !report["trace"].is_null() {
        let trace = &report["trace"];
        print_metrics("trace aggregate", &trace["metrics"]);
        println!("trace verdict={} days={} tasks={} bootstrap_seed={} resamples={} confidence={} interval={}", trace["status"].as_str().unwrap_or("insufficient"), trace["days"], trace["tasks"], trace["bootstrap_seed"], trace["bootstrap_resamples"], trace["bootstrap_confidence"], trace["mean_difference_interval"]);
    }
}
