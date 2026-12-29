//! The provider's new strict refusals retain their logical paths at the API seam.

use quickthorn_core::CoreError;
use quickthorn_vfs::VfsError;

#[test]
fn project_places_provider_refusals_retain_paths_and_existing_vfs_wire_shape() {
    let path = "/project/.quickthorn/places.toml";
    for refusal in [
        VfsError::LinkRefused { path: path.into() },
        VfsError::NotRegularFile { path: path.into() },
    ] {
        let api: quickthorn_api::ApiError = CoreError::Vfs(refusal).into();
        assert_eq!(api.kind, quickthorn_api::ApiErrorKind::Vfs);
        assert_eq!(api.target.as_deref(), Some(path));
        let wire = serde_json::to_value(api).expect("serialize VFS error");
        assert!(
            wire.get("alias").is_none(),
            "ordinary VFS errors have no alias field"
        );
    }
}
