//! Shared command capture and off-lock disk work for favorites interchange.
use super::{FavoritesImportWrite, FavoritesImportWriteOutcome, Workspace};
use crate::{favorites_interchange, ConnectionStore, CoreError, FavoriteStore, Registry, Result};
use quickthorn_api::{
    FavoritesExportArgs, FavoritesExported, FavoritesImportSource,
    FavoritesImportSourceAvailability, FavoritesInterchangeError, QueryResult,
};

pub enum FavoritesInterchangeWrite {
    Apply(FavoritesImportWrite),
    Export {
        store: FavoriteStore,
        connections: Option<ConnectionStore>,
        args: FavoritesExportArgs,
    },
}
pub enum FavoritesInterchangeWriteOutcome {
    Apply(std::result::Result<Box<FavoritesImportWriteOutcome>, FavoritesInterchangeError>),
    Export(std::result::Result<FavoritesExported, FavoritesInterchangeError>),
}
impl FavoritesInterchangeWrite {
    /// All file reads, process-lock waits and atomic publication happen here.
    pub fn perform(self) -> FavoritesInterchangeWriteOutcome {
        match self {
            Self::Apply(write) => {
                FavoritesInterchangeWriteOutcome::Apply(write.perform().map(Box::new))
            }
            Self::Export {
                store,
                connections,
                args,
            } => FavoritesInterchangeWriteOutcome::Export(
                favorites_interchange::export_with_connections(&store, connections.as_ref(), &args),
            ),
        }
    }
}

pub(crate) fn source_unavailable(
    source: FavoritesImportSource,
) -> Option<FavoritesInterchangeError> {
    source_unavailable_on(source, favorites_interchange::ImportPlatform::current())
}
fn source_unavailable_on(
    source: FavoritesImportSource,
    platform: favorites_interchange::ImportPlatform,
) -> Option<FavoritesInterchangeError> {
    (source == FavoritesImportSource::Explorer
        && platform != favorites_interchange::ImportPlatform::Windows)
        .then_some(FavoritesInterchangeError::SourceUnavailable {
            source,
            platform: "Windows".into(),
        })
}
pub(crate) fn sources() -> Vec<FavoritesImportSourceAvailability> {
    use FavoritesImportSource::*;
    [TotalCommander, DoubleCommander, Explorer, Gtk, Quickthorn]
        .into_iter()
        .map(|source| FavoritesImportSourceAvailability {
            source,
            unavailable_reason: source_unavailable(source),
        })
        .collect()
}

impl Workspace {
    pub fn prepare_favorites_interchange_command(
        &mut self,
        registry: &Registry<Workspace>,
        id: &str,
        args: &serde_json::Value,
    ) -> Result<Option<FavoritesInterchangeWrite>> {
        if !matches!(id, "hotlist.import.apply" | "hotlist.export") {
            return Ok(None);
        }
        registry.validate_args(id, args)?;
        let invalid = |_error: serde_json::Error| CoreError::InvalidArguments {
            id: id.into(),
            message: "Invalid favorites import/export arguments".into(),
        };
        let write = if id == "hotlist.import.apply" {
            FavoritesInterchangeWrite::Apply(self.prepare_favorites_import_apply(
                &serde_json::from_value(args.clone()).map_err(invalid)?,
            )?)
        } else {
            self.prepare_favorites_export(serde_json::from_value(args.clone()).map_err(invalid)?)?
        };
        Ok(Some(write))
    }
    pub fn prepare_favorites_export(
        &self,
        args: FavoritesExportArgs,
    ) -> Result<FavoritesInterchangeWrite> {
        if self.check_favorite_cache().is_err() {
            return Err(FavoritesInterchangeError::StoreLoadFailed.into());
        }
        Ok(FavoritesInterchangeWrite::Export {
            store: self
                .hotlist_store
                .clone()
                .ok_or(FavoritesInterchangeError::NoStore)?,
            connections: self.connection_store.clone(),
            args,
        })
    }
    pub fn finish_favorites_interchange_write(
        &mut self,
        outcome: FavoritesInterchangeWriteOutcome,
    ) -> Result<QueryResult> {
        match outcome {
            FavoritesInterchangeWriteOutcome::Apply(result) => {
                Ok(QueryResult::FavoritesImportApplied(
                    self.finish_favorites_import_apply(result.map(|outcome| *outcome))?,
                ))
            }
            FavoritesInterchangeWriteOutcome::Export(result) => {
                Ok(QueryResult::FavoritesExported(result?))
            }
        }
    }
    pub(crate) fn favorites_interchange_unavailable_reason(
        &self,
        id: &str,
    ) -> Option<&'static str> {
        if id == "hotlist.import.cancel" {
            return (!self.favorites_import_active()).then_some("No favorites import preview");
        }
        if self.hotlist_store.is_none() {
            return Some("No favorites store is configured");
        }
        if self.check_favorite_cache().is_err() {
            return Some("The favorites store could not be loaded");
        }
        match id {
            "hotlist.import.apply" if !self.favorites_import_ready() => {
                Some("No ready favorites import preview")
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explorer_platform_refusal_keeps_every_file_source_available_on_unix() {
        use favorites_interchange::ImportPlatform::{Unix, Windows};
        for source in [
            FavoritesImportSource::TotalCommander,
            FavoritesImportSource::DoubleCommander,
            FavoritesImportSource::Gtk,
            FavoritesImportSource::Quickthorn,
        ] {
            assert!(source_unavailable_on(source, Unix).is_none());
        }
        assert_eq!(
            source_unavailable_on(FavoritesImportSource::Explorer, Unix),
            Some(FavoritesInterchangeError::SourceUnavailable {
                source: FavoritesImportSource::Explorer,
                platform: "Windows".into()
            })
        );
        assert!(source_unavailable_on(FavoritesImportSource::Explorer, Windows).is_none());
    }
}
