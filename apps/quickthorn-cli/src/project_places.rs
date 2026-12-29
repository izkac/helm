//! `quickthorn-cli project-places list` and `check`.
//!
//! `list` discovers the named folder with the same local walk as a pane, and
//! does not read the session cache or `navigation.project_places`. `check`
//! parses one file and does not walk parents.

use std::path::PathBuf;

use clap::Subcommand;
use quickthorn_api::{ApiErrorKind, ProjectPlacesDiagnostic, ProjectPlacesSnapshot};
use quickthorn_core::project_discovery::{discover_project, snapshot_from_discovery};
use quickthorn_core::project_places::parse_places;
use quickthorn_vfs::{MountedProvider, ProviderKind, VPath};
use serde::Serialize;

use crate::{CliApiError, CliError};

#[derive(Debug, Subcommand)]
pub enum ProjectPlacesAction {
    /// Discover project places for a local folder.
    List {
        /// Folder to discover from, including a nested folder inside the project.
        path: PathBuf,
        /// Print one JSON record.
        #[arg(long)]
        json: bool,
    },
    /// Validate one places file without discovering a project root.
    Check {
        /// Path of the places file.
        file: PathBuf,
        /// Print one JSON record.
        #[arg(long)]
        json: bool,
    },
}

pub fn run(action: ProjectPlacesAction) -> Result<(), CliError> {
    match action {
        ProjectPlacesAction::List { path, json } => list(&path, json),
        ProjectPlacesAction::Check { file, json } => check(&file, json),
    }
}

fn list(path: &std::path::Path, json: bool) -> Result<(), CliError> {
    let folder = require_folder(path)?;
    let mounts = MountedProvider::platform_local();
    let kind = mounts
        .provider_kind_at(&folder)
        .unwrap_or(ProviderKind::Unknown);
    let provider = mounts.as_provider();
    let locations: &[quickthorn_core::Location] = &[];
    let discovery = discover_project(provider.as_ref(), &folder, kind, locations);
    let snapshot = snapshot_from_discovery(discovery);
    if json {
        print_record(&snapshot)?;
    } else {
        print_text(&snapshot);
    }
    Ok(())
}

fn check(path: &std::path::Path, json: bool) -> Result<(), CliError> {
    let file = require_file(path)?;
    let bytes = std::fs::read(&file)?;
    let diagnostics = match parse_places(&bytes) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics,
    };
    let status = if diagnostics.is_empty() {
        "valid"
    } else {
        "invalid"
    };
    if json {
        print_record(&CheckRecord {
            status,
            diagnostics: &diagnostics,
        })?;
    } else {
        println!("status: {status}");
        for diagnostic in &diagnostics {
            println!("{}", diagnostic_line(diagnostic));
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(CliError::Msg("project places file is invalid".into()))
    }
}

#[derive(Serialize)]
struct CheckRecord<'a> {
    status: &'a str,
    diagnostics: &'a [ProjectPlacesDiagnostic],
}

fn require_folder(path: &std::path::Path) -> Result<VPath, CliError> {
    let canonical = canonicalize(path)?;
    if !canonical.is_dir() {
        return Err(invalid_path(path, "path is not a folder"));
    }
    vpath(path, &canonical)
}

fn require_file(path: &std::path::Path) -> Result<PathBuf, CliError> {
    let canonical = canonicalize(path)?;
    if !canonical.is_file() {
        return Err(invalid_path(path, "path is not a file"));
    }
    Ok(canonical)
}

fn canonicalize(path: &std::path::Path) -> Result<PathBuf, CliError> {
    std::fs::canonicalize(path).map_err(|error| invalid_path(path, error.to_string()))
}

fn vpath(original: &std::path::Path, canonical: &std::path::Path) -> Result<VPath, CliError> {
    VPath::from_os_path(canonical).map_err(|error| invalid_path(original, error.to_string()))
}

fn invalid_path(path: &std::path::Path, reason: impl Into<String>) -> CliError {
    CliError::Api(CliApiError {
        kind: ApiErrorKind::InvalidPath,
        target: Some(path.display().to_string()),
        reason: reason.into(),
        action: None,
    })
}

fn print_record(value: &impl Serialize) -> Result<(), CliError> {
    let payload = serde_json::to_string(value)
        .map_err(|error| CliError::Msg(format!("could not serialize project places: {error}")))?;
    println!("project-places: {payload}");
    Ok(())
}

fn print_text(snapshot: &ProjectPlacesSnapshot) {
    println!("status: {}", status_name(snapshot.state.status));
    if let Some(root) = &snapshot.state.root {
        println!("root: {}", root.as_str());
    }
    if let Some(file) = &snapshot.state.file {
        println!("file: {}", file.as_str());
    }
    println!("revision: {}", snapshot.state.revision);
    for entry in &snapshot.entries {
        let group = entry.group.as_deref().unwrap_or("-");
        println!(
            "entry: id={} label={} group={} target={} destination={}",
            entry.id.0,
            entry.label,
            group,
            entry.relative_target,
            entry.destination.as_str()
        );
    }
    for diagnostic in &snapshot.state.diagnostics {
        println!("{}", diagnostic_line(diagnostic));
    }
}

fn diagnostic_line(diagnostic: &ProjectPlacesDiagnostic) -> String {
    format!(
        "diagnostic: index={:?} field={:?} line={:?} message={}",
        diagnostic.index, diagnostic.field, diagnostic.line, diagnostic.message
    )
}

fn status_name(status: quickthorn_api::ProjectPlacesStatus) -> &'static str {
    use quickthorn_api::ProjectPlacesStatus::*;
    match status {
        Disabled => "disabled",
        NotApplicable => "not_applicable",
        Pending => "pending",
        None => "none",
        Active => "active",
        Invalid => "invalid",
        Unavailable => "unavailable",
    }
}
