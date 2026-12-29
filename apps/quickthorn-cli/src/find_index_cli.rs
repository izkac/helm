use std::fmt::Write as _;
#[cfg(feature = "dev-fixtures")]
use std::path::Path;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use quickthorn_api::{FindIndexFreshness, FindResult, FindRoot, FindSource, Query, QueryResult};
use quickthorn_core::{handle_query, Workspace};
use quickthorn_platform::drives::DriveCache;

use crate::{canonicalize_to_vpath, exact_text, open_workspace_pair_with_drives, CliError};

#[derive(Debug, Default, Args)]
pub struct FindOutput {
    /// Print one JSON result.
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Inject a JSON system name-index fixture.
    #[cfg(feature = "dev-fixtures")]
    #[arg(long, global = true, value_name = "FILE")]
    name_index_fixture: Option<PathBuf>,
}

impl FindOutput {
    pub(crate) fn configure_workspace(&self, workspace: &mut Workspace) -> Result<(), CliError> {
        #[cfg(not(feature = "dev-fixtures"))]
        let _ = workspace;
        #[cfg(feature = "dev-fixtures")]
        if let Some(path) = self.name_index_fixture.as_deref() {
            inject_fixture(workspace, path)?;
        }
        Ok(())
    }
}

#[derive(Debug, Subcommand)]
pub enum FindAction {
    /// Report system name-index availability and coverage for the requested folders.
    IndexStatus {
        /// Local folder to check. Repeat for multiple folders.
        #[arg(long)]
        root: Vec<PathBuf>,
        /// Bypass the cached availability probe.
        #[arg(long)]
        refresh: bool,
    },
}

#[cfg(feature = "dev-fixtures")]
pub(crate) fn inject_fixture(workspace: &mut Workspace, path: &Path) -> Result<(), CliError> {
    let fixture = std::fs::read_to_string(path)
        .map_err(|error| CliError::Fixture(format!("{}: {error}", path.display())))?;
    let index = quickthorn_testkit::FakeNameIndex::from_json(&fixture)
        .map_err(|error| CliError::Fixture(format!("{}: {error}", path.display())))?;
    workspace.set_name_index(std::sync::Arc::new(index));
    Ok(())
}

pub(crate) fn run_status(
    roots: &[PathBuf],
    refresh: bool,
    output: &FindOutput,
) -> Result<String, CliError> {
    use std::path::Path;

    let wire_roots = roots
        .iter()
        .map(|path| {
            Ok(FindRoot {
                path: exact_text(&canonicalize_to_vpath(path)?)?,
                remote: None,
            })
        })
        .collect::<Result<_, CliError>>()?;
    let start = roots
        .first()
        .map_or_else(|| Path::new("."), PathBuf::as_path);
    let (mut workspace, context) =
        open_workspace_pair_with_drives(start, DriveCache::native(), None)?;
    output.configure_workspace(&mut workspace)?;
    let answer = handle_query(
        Some(&mut workspace),
        &context.registry,
        &context.keymap,
        Query::FindIndexStatus {
            roots: wire_roots,
            refresh,
        },
    )
    .map_err(|error| CliError::api_output(error, output.json))?;
    let QueryResult::FindIndexStatus(status) = answer else {
        unreachable!("FindIndexStatus query returned {answer:?}");
    };
    if output.json {
        let json =
            serde_json::to_string(&status).map_err(|error| CliError::Msg(error.to_string()))?;
        return Ok(format!("{json}\n"));
    }
    let mut text = crate::json_record("probe", &status.probe)?;
    text.push_str(&crate::json_record("roots", &status.roots)?);
    Ok(text)
}

pub(crate) fn describe_sources(find: &FindResult) -> Result<String, CliError> {
    let mut summary = String::new();
    if let Some(query) = &find.query {
        for (root, status) in query.roots.iter().zip(&find.coverage.roots) {
            let _ = writeln!(
                summary,
                "source: {}\t{}",
                crate::escape_cli_controls(&root.path.text),
                describe_source(status)?,
            );
        }
    }
    Ok(summary)
}

pub(super) fn describe_source(root: &quickthorn_api::FindRootStatus) -> Result<String, CliError> {
    let mut label = match &root.source {
        FindSource::Walk => "walk".to_owned(),
        FindSource::Index {
            backend,
            freshness,
            omissions,
            stale_entries,
            limited,
        } => {
            let backend = wire_token(backend)?;
            let freshness = match freshness {
                FindIndexFreshness::Live => "live".to_owned(),
                FindIndexFreshness::AsOf { unix_ms } => {
                    format!("as of {unix_ms} ms since Unix epoch")
                }
            };
            let limit = if *limited {
                ", candidate limit reached"
            } else {
                ""
            };
            let mut label =
                format!("index ({backend}, {freshness}, stale entries: {stale_entries}{limit})");
            for omission in omissions {
                let _ = write!(label, ". {}", crate::escape_cli_controls(omission));
            }
            label
        }
    };
    if let Some(reason) = &root.fallback_reason {
        let _ = write!(label, " ({})", wire_token(reason)?);
    }
    Ok(label)
}

fn wire_token(value: &impl serde::Serialize) -> Result<String, CliError> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|error| CliError::Msg(error.to_string()))
}
