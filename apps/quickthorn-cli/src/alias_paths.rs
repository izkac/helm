//! One lazy immutable favorites snapshot for the process's content arguments.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use quickthorn_api::{AliasPathError, AliasUnavailableCause, FavoriteTarget};
use quickthorn_core::{parse_alias_path, AliasIndex, FavoriteStore};

use crate::{CliError, Commands};

struct ContentPaths {
    store: Option<PathBuf>,
    snapshot: OnceLock<Result<AliasIndex, AliasPathError>>,
}

impl ContentPaths {
    fn new(store: Option<PathBuf>) -> Self {
        Self {
            store,
            snapshot: OnceLock::new(),
        }
    }

    fn resolve(&self, path: &Path) -> Result<PathBuf, CliError> {
        let Some(parsed) = parse_alias_path(path.as_os_str()) else {
            return Ok(path.to_owned());
        };
        let parsed = parsed.map_err(alias_error)?;
        let snapshot = self.snapshot.get_or_init(|| {
            let store = match &self.store {
                Some(path) => FavoriteStore::at(path),
                None => FavoriteStore::open_default().map_err(|error| {
                    AliasPathError::AliasUnavailable {
                        text: String::new(),
                        cause: AliasUnavailableCause::LoadFailed,
                        diagnostic: Some(error.to_string()),
                    }
                })?,
            };
            store.load_alias_index()
        });
        let index = snapshot.as_ref().map_err(|error| {
            let mut error = error.clone();
            if let AliasPathError::AliasUnavailable { text, .. } = &mut error {
                text.clone_from(&parsed.text);
            }
            alias_error(error)
        })?;
        // The readonly store has durable IDs, but no connection nickname cache.
        // Name that actual identity; do not read another store or connect for it.
        let resolved = index
            .resolve(&parsed, |id| Some(id.to_owned()))
            .map_err(alias_error)?;
        if let FavoriteTarget::SavedConnection { connection_id, .. } = &resolved.target {
            return Err(alias_error(AliasPathError::LocalOnly {
                text: parsed.text,
                alias: resolved.alias,
                connection_id: connection_id.clone(),
                connection_label: connection_id.clone(),
            }));
        }
        let path = quickthorn_core::favorite_local_path(&resolved.target)
            .map_err(quickthorn_core::CoreError::from)?;
        // Project typed native components directly. Display echoes are never paths.
        #[cfg(unix)]
        let (mut native, components) = (PathBuf::from("/"), path.segments());
        #[cfg(windows)]
        let (mut native, components) = {
            let drive = path
                .segments()
                .first()
                .and_then(|name| name.as_os_str().to_str())
                .filter(|drive| drive.len() == 1 && drive.as_bytes()[0].is_ascii_alphabetic())
                .ok_or_else(|| {
                    alias_error(AliasPathError::TargetNeedsRepair {
                        text: parsed.text,
                        favorite_id: resolved.favorite_id,
                        cause: "Choose an absolute local drive folder on this platform".into(),
                    })
                })?;
            (PathBuf::from(format!("{drive}:\\")), &path.segments()[1..])
        };
        for component in components {
            native.push(component.as_os_str());
        }
        Ok(native)
    }

    fn resolve_all(&self, paths: &mut [PathBuf]) -> Result<(), CliError> {
        for path in paths {
            *path = self.resolve(path)?;
        }
        Ok(())
    }
}

pub(super) fn resolve_content_paths(command: &mut Commands) -> Result<(), CliError> {
    let explicit = match command {
        Commands::Workspace { hotlist_store, .. } => hotlist_store.clone(),
        _ => None,
    };
    let paths = ContentPaths::new(
        explicit.or_else(|| std::env::var_os("QUICKTHORN_HOTLIST_FILE").map(PathBuf::from)),
    );
    match command {
        Commands::Ls { path, .. }
        | Commands::Run { path, .. }
        | Commands::Sort { path, .. }
        | Commands::Filter { path, .. }
        | Commands::Watch { path, .. }
        | Commands::View { path, .. }
        | Commands::Edit { path, .. }
        | Commands::Terminal { path, .. }
        | Commands::Workspace { root: path, .. } => {
            *path = paths.resolve(path)?;
            Ok(())
        }
        Commands::Find { root, action, .. } => match action {
            Some(super::find_index_cli::FindAction::IndexStatus { root, .. }) => {
                paths.resolve_all(root)
            }
            None => paths.resolve_all(root),
        },
        Commands::Copy { paths: args, .. }
        | Commands::MoveCmd { paths: args, .. }
        | Commands::MultiRename { paths: args, .. } => paths.resolve_all(args),
        _ => Ok(()),
    }
}

fn alias_error(error: AliasPathError) -> CliError {
    let action = match &error {
        AliasPathError::LocalOnly { .. } => {
            Some("Use quickthorn-cli workspace for saved remote connections.".to_owned())
        }
        _ => None,
    };
    let reason = serde_json::to_string(&error).unwrap_or_else(|_| format!("{error:?}"));
    let mut api =
        quickthorn_api::ApiError::from(quickthorn_core::CoreError::AliasPath(Box::new(error)));
    api.reason = reason;
    if action.is_some() {
        api.action = action;
    }
    CliError::Api(api.into())
}

#[cfg(test)]
#[path = "alias_paths_tests.rs"]
mod tests;
