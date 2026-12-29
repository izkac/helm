//! The public hotlist store is the transactional v2 favorites store.
use std::path::PathBuf;

pub use crate::favorite_store::FavoriteStore as HotlistStore;
pub use crate::favorites::FavoriteError as HotlistError;
/// Newest favorites document version this build reads and writes. Without
/// dynamic targets, pairs or presets require v3; all other content uses v2.
pub const SCHEMA_VERSION: u32 = 4;

/// Same location and environment override policy as v1.
pub fn default_path() -> Result<PathBuf, HotlistError> {
    quickthorn_platform::paths::data_dir()
        .map(|directory| directory.join("hotlist.toml"))
        .map_err(|error| HotlistError::Io {
            path: "<platform data dir>".into(),
            reason: error.to_string(),
        })
}
