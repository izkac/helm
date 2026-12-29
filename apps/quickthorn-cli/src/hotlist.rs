//! One-shot favorites interchange; source parsing, selection and writes stay in core.
use crate::{Cli, CliError, DispatchContext};
use clap::{
    error::{ContextKind, ErrorKind},
    Parser, Subcommand, ValueEnum,
};
use quickthorn_api::{
    ApiError, ApiErrorKind, Command, FavoritesExportArgs, FavoritesExportFormat,
    FavoritesImportApplyArgs, FavoritesImportOptionField as Field, FavoritesImportOptions,
    FavoritesImportPreviewArgs, FavoritesImportPreviewWindow, FavoritesImportSource,
    FavoritesImportState, FavoritesInterchangeError as Error, Query, QueryResult,
};
use quickthorn_core::{ConnectionStore, Workspace};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    fmt,
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Debug, Subcommand)]
pub enum HotlistAction {
    /// Preview or import a file (Explorer reads Quick Access without FILE).
    #[command(
        after_help = "Examples:\n  quickthorn-cli hotlist import --from tc wincmd.ini --dry-run\n  quickthorn-cli hotlist import --from quickthorn favorites.toml --select-all\nAn explicit --select '' selects nothing; --exclude is applied last."
    )]
    Import {
        /// Source format (tc and dc are aliases for the commander formats).
        #[arg(long, value_enum)]
        from: Source,
        /// Source file; required except for Explorer Quick Access.
        #[arg(value_name = "FILE")]
        file: Option<PathBuf>,
        /// auto, utf-8, utf-16le, windows-1252, or codepage:N.
        #[arg(long, default_value = "auto")]
        encoding: String,
        /// Override one native path variable; repeat for multiple variables.
        #[arg(long, value_name = "NAME=VALUE")]
        set_var: Vec<String>,
        /// Comma-separated candidate IDs; an explicit empty value selects none.
        #[arg(long, value_name = "IDS", conflicts_with = "select_all")]
        select: Option<String>,
        /// Select every selectable candidate instead of the preview defaults.
        #[arg(long)]
        select_all: bool,
        /// Comma-separated candidate IDs to remove from the final selection.
        #[arg(long, value_name = "IDS")]
        exclude: Option<String>,
        /// Print the preview and leave stores, backups and locks unchanged.
        #[arg(long)]
        dry_run: bool,
        /// Require the source digest reported by an earlier dry run.
        #[arg(long)]
        expect_digest: Option<String>,
        /// Require the store revision reported by an earlier dry run.
        #[arg(long)]
        expect_revision: Option<String>,
        /// Favorites TOML path (default: data_dir()/hotlist.toml).
        #[arg(long, value_name = "PATH")]
        store: Option<PathBuf>,
        /// Connections TOML path (default: data_dir()/connections.toml).
        #[arg(long, value_name = "PATH")]
        connections_store: Option<PathBuf>,
    },
    /// Write a portable Quickthorn document or GTK bookmarks atomically.
    Export {
        #[arg(long, value_enum)]
        format: Format,
        #[arg(value_name = "FILE")]
        file: PathBuf,
        #[arg(long)]
        overwrite: bool,
        /// Favorites TOML path (default: data_dir()/hotlist.toml).
        #[arg(long, value_name = "PATH")]
        store: Option<PathBuf>,
        /// Connections TOML path (default: data_dir()/connections.toml).
        #[arg(long, value_name = "PATH")]
        connections_store: Option<PathBuf>,
    },
}
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Source {
    #[value(alias = "tc")]
    TotalCommander,
    #[value(alias = "dc")]
    DoubleCommander,
    Explorer,
    Gtk,
    Quickthorn,
}
impl From<Source> for FavoritesImportSource {
    fn from(source: Source) -> Self {
        match source {
            Source::TotalCommander => Self::TotalCommander,
            Source::DoubleCommander => Self::DoubleCommander,
            Source::Explorer => Self::Explorer,
            Source::Gtk => Self::Gtk,
            Source::Quickthorn => Self::Quickthorn,
        }
    }
}
#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Format {
    Quickthorn,
    Gtk,
}
impl From<Format> for FavoritesExportFormat {
    fn from(format: Format) -> Self {
        match format {
            Format::Quickthorn => Self::Quickthorn,
            Format::Gtk => Self::Gtk,
        }
    }
}

#[derive(Debug)]
pub struct Failure(Error);
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "interchange-error: {}",
            serde_json::to_string(&self.0).map_err(|_| fmt::Error)?
        )
    }
}
impl std::error::Error for Failure {}
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self(error)
    }
}
fn invalid(field: Field) -> Failure {
    Error::InvalidOptions { field }.into()
}
fn api_failure(error: ApiError) -> Failure {
    match error.kind {
        ApiErrorKind::FavoritesInterchange { error } => Failure(*error),
        _ => Error::StoreLoadFailed.into(),
    }
}

/// Clap may echo rejected raw values. Keep its normal help and unrelated command
/// diagnostics, but never render an untrusted hotlist parser diagnostic.
pub(super) fn parse_cli() -> Result<Cli, CliError> {
    let args: Vec<OsString> = std::env::args_os().collect();
    match Cli::try_parse_from(&args) {
        Ok(cli) => Ok(cli),
        Err(error)
            if args.get(1).is_some_and(|arg| arg == "hotlist")
                && !matches!(
                    error.kind(),
                    ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
                ) =>
        {
            Err(invalid(parser_field(&error, &args)).into())
        }
        Err(error) => error.exit(),
    }
}
fn parser_field(error: &clap::Error, args: &[OsString]) -> Field {
    // Inspect only the argument identity; never render its rejected value or
    // Clap's diagnostic, which can contain the complete raw command line.
    let argument = error
        .get(ContextKind::InvalidArg)
        .map(ToString::to_string)
        .unwrap_or_default();
    match argument.split_whitespace().next().unwrap_or_default() {
        "--encoding" => Field::Encoding,
        "--set-var" => Field::Variables,
        "--select" | "--select-all" | "--exclude" => Field::Selection,
        "--expect-revision" => Field::ExpectedRevision,
        "--expect-digest" => Field::ExpectedDigest,
        _ if args.get(2).is_some_and(|arg| arg == "export") => Field::Destination,
        _ => Field::SourcePath,
    }
}
fn absolute(path: PathBuf, field: Field) -> Result<String, Failure> {
    let path = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map_err(|_| invalid(field))?
            .join(path)
    };
    path.into_os_string()
        .into_string()
        .map_err(|_| invalid(field))
}
fn split_ids(value: Option<String>) -> Option<Vec<String>> {
    value.map(|s| {
        if s.is_empty() {
            Vec::new()
        } else {
            s.split(',').map(|id| id.trim().to_owned()).collect()
        }
    })
}
fn open(
    store: Option<PathBuf>,
    connections: Option<PathBuf>,
) -> Result<(Workspace, DispatchContext, tempfile::TempDir), Failure> {
    let store =
        crate::hotlist_store_from_flag(store).map_err(|_| Failure(Error::StoreLoadFailed))?;
    let connections = match connections {
        Some(path) => ConnectionStore::at(path),
        None => ConnectionStore::open_default().map_err(|_| Failure(Error::StoreLoadFailed))?,
    };
    // Use only an owned empty root and shipped defaults. The dedicated core
    // configuration below inspects both stores before installing their caches;
    // no normal, migrating configuration loader runs in this workspace.
    let root = tempfile::tempdir().map_err(|_| Failure(Error::StoreLoadFailed))?;
    let path =
        crate::canonicalize_to_vpath(root.path()).map_err(|_| Failure(Error::StoreLoadFailed))?;
    let mut ws = Workspace::new(
        quickthorn_vfs::MountTable::platform_local(),
        path.clone(),
        path,
    )
    .map_err(|_| Failure(Error::StoreLoadFailed))?;
    ws.configure_favorites_interchange_stores(store, connections)?;
    let ctx = DispatchContext {
        registry: quickthorn_core::build_registry().map_err(|_| Failure(Error::StoreLoadFailed))?,
        keymap: quickthorn_core::default_keymap().map_err(|_| Failure(Error::StoreLoadFailed))?,
    };
    Ok((ws, ctx, root))
}
fn exec(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    id: &str,
    args: impl Serialize,
) -> Result<QueryResult, Failure> {
    let args = serde_json::to_value(args).map_err(|_| invalid(Field::SourcePath))?;
    crate::dynamic_cli::dispatch(
        ws,
        &ctx.registry,
        Some(&ctx.keymap),
        Command::Execute {
            id: id.into(),
            args,
            binding_chord: None,
        },
    )
    .map_err(api_failure)?
    .ok_or(Failure(Error::StoreLoadFailed))
}
fn page(
    ws: &mut Workspace,
    ctx: &DispatchContext,
    preview: &str,
    offset: u64,
) -> Result<FavoritesImportPreviewWindow, Failure> {
    match quickthorn_core::handle_query(
        Some(ws),
        &ctx.registry,
        &ctx.keymap,
        Query::FavoritesImportPreview {
            preview: preview.into(),
            offset,
            len: quickthorn_api::FAVORITES_IMPORT_MAX_LEN,
            status: None,
        },
    )
    .map_err(api_failure)?
    {
        QueryResult::FavoritesImportPreview(window) => Ok(*window),
        _ => Err(Error::StoreLoadFailed.into()),
    }
}
fn emit(prefix: &str, value: impl Serialize) -> Result<(), Failure> {
    println!(
        "{prefix}: {}",
        serde_json::to_string(&value).map_err(|_| Failure(Error::StoreLoadFailed))?
    );
    Ok(())
}
#[derive(Serialize)]
struct Summary<'a> {
    source: FavoritesImportSource,
    total: u64,
    counts: &'a BTreeMap<quickthorn_api::FavoritesImportStatus, u64>,
    note_counts: &'a BTreeMap<quickthorn_api::FavoritesImportNoteKind, u64>,
    digest: &'a Option<String>,
    store_revision: &'a Option<String>,
    connections_revision: &'a Option<String>,
    options: &'a FavoritesImportOptions,
    limits_exceeded: bool,
    reports: &'a [quickthorn_api::FavoritesImportNote],
}
pub(super) fn run(action: HotlistAction) -> Result<(), CliError> {
    run_inner(action).map_err(Into::into)
}
fn run_inner(action: HotlistAction) -> Result<(), Failure> {
    match action {
        HotlistAction::Import {
            from,
            file,
            encoding,
            set_var,
            select,
            select_all,
            exclude,
            dry_run,
            expect_digest,
            expect_revision,
            store,
            connections_store,
        } => {
            let mut variables = BTreeMap::new();
            for value in set_var {
                let (name, value) = value
                    .split_once('=')
                    .ok_or_else(|| invalid(Field::Variables))?;
                variables.insert(name.into(), value.into());
            }
            let args = FavoritesImportPreviewArgs {
                source: from.into(),
                path: file.map(|p| absolute(p, Field::SourcePath)).transpose()?,
                options: FavoritesImportOptions {
                    encoding,
                    variables,
                },
            };
            let (mut ws, ctx, _root) = open(store, connections_store)?;
            let QueryResult::FavoritesImportStarted(started) =
                exec(&mut ws, &ctx, "hotlist.import.preview", args)?
            else {
                return Err(Error::StoreLoadFailed.into());
            };
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut window = loop {
                let window = page(&mut ws, &ctx, &started.preview, 0)?;
                if window.state != FavoritesImportState::Pending {
                    break window;
                }
                if Instant::now() >= deadline {
                    return Err(Error::Timeout.into());
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            if let Some(error) = window.error.take() {
                return Err(error.into());
            }
            let revision = window
                .store_revision
                .as_deref()
                .ok_or(Failure(Error::StoreLoadFailed))?;
            quickthorn_core::validate_favorites_import_bindings(
                &started.preview,
                expect_revision.as_deref().unwrap_or(revision),
                expect_digest.as_deref(),
            )?;
            if let Some(expected) = expect_digest {
                let current = window
                    .digest
                    .as_deref()
                    .ok_or(Failure(Error::StoreLoadFailed))?;
                if expected != current {
                    return Err(Error::DigestConflict {
                        expected,
                        current: current.into(),
                    }
                    .into());
                }
            }
            let apply = FavoritesImportApplyArgs {
                preview: started.preview,
                expected_revision: expect_revision.unwrap_or_else(|| revision.into()),
                select: split_ids(select),
                select_all,
                exclude: split_ids(exclude).unwrap_or_default(),
            };
            let selection = ws.prepare_favorites_import_selection(&apply)?;
            let selected: HashSet<_> = selection
                .candidates()
                .map(|candidate| candidate.observation().id)
                .collect();
            if !dry_run && selected.is_empty() {
                return Err(Error::NothingSelected.into());
            }
            emit(
                "import-summary",
                Summary {
                    source: window.source,
                    total: window.total,
                    counts: &window.counts,
                    note_counts: &window.note_counts,
                    digest: &window.digest,
                    store_revision: &window.store_revision,
                    connections_revision: &window.connections_revision,
                    options: &window.options,
                    limits_exceeded: window.limits_exceeded,
                    reports: &window.reports,
                },
            )?;
            loop {
                for candidate in &mut window.candidates {
                    candidate.selected = selected.contains(&candidate.id);
                    emit("import-candidate", &candidate)?;
                }
                let next = window.offset + window.candidates.len() as u64;
                if next >= window.total {
                    break;
                }
                window = page(&mut ws, &ctx, &apply.preview, next)?;
            }
            if !dry_run {
                let QueryResult::FavoritesImportApplied(applied) =
                    exec(&mut ws, &ctx, "hotlist.import.apply", apply)?
                else {
                    return Err(Error::StoreLoadFailed.into());
                };
                emit("import-applied", applied)?;
            }
            Ok(())
        }
        HotlistAction::Export {
            format,
            file,
            overwrite,
            store,
            connections_store,
        } => {
            let args = FavoritesExportArgs {
                format: format.into(),
                path: absolute(file, Field::Destination)?,
                overwrite,
            };
            let (mut ws, ctx, _root) = open(store, connections_store)?;
            let QueryResult::FavoritesExported(exported) =
                exec(&mut ws, &ctx, "hotlist.export", args)?
            else {
                return Err(Error::StoreLoadFailed.into());
            };
            emit("export", exported)
        }
    }
}
