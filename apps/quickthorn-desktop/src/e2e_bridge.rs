//! Feature-gated Playwright ↔ WebKitGTK bridge wiring.
//!
//! The control server lives in `tauri-plugin-playwright` and is only attached
//! when `quickthorn-desktop` is built with `--features e2e-testing`. Interactive
//! default builds leave this module's attach path compiled out.

/// Unix socket the e2e harness connects to.
///
/// Quickthorn-specific path so concurrent Tauri apps using the plugin's default
/// `/tmp/tauri-playwright.sock` do not collide.
pub const SOCKET_PATH: &str = "/tmp/quickthorn-playwright.sock";

/// Whether this build compiled the Playwright bridge attach path in.
#[must_use]
pub const fn bridge_compiled_in() -> bool {
    cfg!(feature = "e2e-testing")
}

#[cfg(feature = "e2e-testing")]
pub(crate) fn attach_plugin<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.plugin(tauri_plugin_playwright::init_with_config(
        tauri_plugin_playwright::PluginConfig::new().socket_path(SOCKET_PATH),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guard: the socket must stay quickthorn-specific. If this drifts back to the
    /// plugin default, CI and local runs share a path with any other Tauri
    /// app under test on the same host.
    #[test]
    fn socket_path_is_quickthorn_specific_not_plugin_default() {
        assert_eq!(SOCKET_PATH, "/tmp/quickthorn-playwright.sock");
        assert_ne!(
            SOCKET_PATH, "/tmp/tauri-playwright.sock",
            "must not collide with tauri-plugin-playwright's default socket"
        );
    }

    /// Default `cargo test -p quickthorn-desktop` runs without `--features
    /// e2e-testing`, so the bridge attach path must be compiled out.
    /// Skipped when the e2e feature is intentionally enabled (see
    /// `e2e_feature_compiles_bridge_attach`).
    #[cfg(not(feature = "e2e-testing"))]
    #[test]
    fn default_test_build_excludes_bridge_attach() {
        assert!(
            !bridge_compiled_in(),
            "default features must leave the Playwright bridge inactive"
        );
    }

    /// `playwright:default` is invalid unless the plugin is a dependency, so
    /// `build.rs` emits `capabilities/playwright-e2e.json` only for
    /// `--features e2e-testing` and keeps `default.json` free of it.
    #[test]
    fn playwright_capability_matches_e2e_feature() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/capabilities");
        let default_path = format!("{dir}/default.json");
        let e2e_path = format!("{dir}/playwright-e2e.json");

        let default_text = std::fs::read_to_string(&default_path)
            .unwrap_or_else(|err| panic!("{default_path} must exist: {err}"));
        let default_json: serde_json::Value =
            serde_json::from_str(&default_text).expect("default capability must be valid JSON");
        let default_perms = default_json["permissions"]
            .as_array()
            .expect("default permissions must be an array");
        assert!(
            default_perms
                .iter()
                .all(|p| p.as_str() != Some("playwright:default")),
            "default.json must stay free of playwright:default: {default_perms:?}"
        );

        let e2e_exists = std::path::Path::new(&e2e_path).exists();
        if cfg!(feature = "e2e-testing") {
            assert!(
                e2e_exists,
                "e2e-testing builds must generate {e2e_path} via build.rs"
            );
            let e2e_text =
                std::fs::read_to_string(&e2e_path).expect("playwright-e2e.json readable");
            let e2e_json: serde_json::Value =
                serde_json::from_str(&e2e_text).expect("playwright-e2e.json must be valid JSON");
            let e2e_perms = e2e_json["permissions"]
                .as_array()
                .expect("e2e permissions must be an array");
            assert!(
                e2e_perms
                    .iter()
                    .any(|p| p.as_str() == Some("playwright:default")),
                "playwright-e2e.json must grant playwright:default: {e2e_perms:?}"
            );
        } else {
            assert!(
                !e2e_exists,
                "default builds must not leave {e2e_path} on disk"
            );
        }
    }

    /// When this crate is built with `--features e2e-testing`, the attach
    /// path must be compiled in. Run via
    /// `cargo test -p quickthorn-desktop --features e2e-testing e2e_bridge`.
    #[cfg(feature = "e2e-testing")]
    #[test]
    fn e2e_feature_compiles_bridge_attach() {
        assert!(
            bridge_compiled_in(),
            "e2e-testing feature must compile the Playwright bridge attach path"
        );
    }
}
