//! Build script for the desktop shell.
//!
//! # Why this writes a placeholder
//!
//! `tauri::generate_context!` resolves `frontendDist` at **compile time** and
//! fails the build if the directory is absent. Left alone, that makes Node a
//! hard prerequisite for `cargo build`, `cargo test --workspace` and `cargo
//! clippy` — every Rust command in the repo, for everyone, including someone
//! touching `quickthorn-vfs` who will never open the shell.
//!
//! So when the frontend has not been built, this writes a placeholder into
//! `frontend/dist` so the Rust side compiles.
//!
//! The placeholder is deliberately **not** a stub of the app. It is an error
//! page naming what was not run and how to run it, because the failure mode
//! worth engineering against is a half-built shell that looks like the
//! product. It also cannot reach a release: the acceptance run
//! (`shell-acceptance`) asserts that real rows rendered, and the placeholder
//! has none — so a build that forgot the frontend fails the product-loop gate
//! instead of shipping.
//!
//! A real `npm run build` overwrites the directory, so this never masks one.
//!
//! # Playwright e2e capability
//!
//! `playwright:default` is only a valid permission when
//! `tauri-plugin-playwright` is a dependency (`--features e2e-testing`).
//! Default builds would otherwise fail ACL validation, so this script writes
//! (or removes) a generated capability file before `tauri_build::build()`.

use std::fs;
use std::path::Path;

/// Marker naming the placeholder, so the acceptance run and a human can both
/// recognise one without inferring it from page content.
const PLACEHOLDER_MARKER: &str = "quickthorn-frontend-not-built";

/// Generated when `e2e-testing` is on; removed otherwise. Gitignored.
const PLAYWRIGHT_CAPABILITY: &str = "capabilities/playwright-e2e.json";

fn main() {
    let dist = Path::new("frontend/dist");
    let index = dist.join("index.html");

    if !index.exists() {
        if let Err(err) = write_placeholder(dist, &index) {
            // Not fatal here: if the directory cannot be written, the Tauri
            // context macro produces its own error naming `frontendDist`,
            // which is the clearer of the two messages.
            println!("cargo:warning=could not write the frontend placeholder: {err}");
        }
    }

    sync_playwright_capability();

    // Rebuild when the real frontend appears or changes, so `cargo build`
    // after `npm run build` picks up the real assets.
    println!("cargo:rerun-if-changed=frontend/dist/index.html");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_E2E_TESTING");

    // Tauri's default Windows manifest (a Common-Controls v6 dependency) is
    // embedded into the app binary only, so the lib's unit-test binary fails
    // to load (STATUS_ENTRYPOINT_NOT_FOUND). Embed the same dependency via
    // the linker for every target instead.
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let mut windows = tauri_build::WindowsAttributes::new();
    if target_env == "msvc" {
        windows = tauri_build::WindowsAttributes::new_without_app_manifest();
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTDEPENDENCY:type='win32' \
             name='Microsoft.Windows.Common-Controls' version='6.0.0.0' \
             processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
        );
    }
    if let Err(err) =
        tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
    {
        eprintln!("tauri-build failed: {err:#}");
        std::process::exit(1);
    }
}

fn sync_playwright_capability() {
    let path = Path::new(PLAYWRIGHT_CAPABILITY);
    let e2e = std::env::var_os("CARGO_FEATURE_E2E_TESTING").is_some();
    if e2e {
        let capability = r#"{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "playwright-e2e",
  "description": "Playwright bridge pw_result IPC — generated for e2e-testing builds only",
  "windows": ["main"],
  "permissions": ["playwright:default"]
}
"#;
        // Cargo watches this folder: writing the same text again would rebuild
        // the shell every time (F60).
        if fs::read_to_string(path).is_ok_and(|current| current == capability) {
            return;
        }
        if let Err(err) = fs::write(path, capability) {
            println!("cargo:warning=could not write {PLAYWRIGHT_CAPABILITY}: {err}");
        }
    } else if path.exists() {
        if let Err(err) = fs::remove_file(path) {
            println!("cargo:warning=could not remove {PLAYWRIGHT_CAPABILITY}: {err}");
        }
    }
}

fn write_placeholder(dist: &Path, index: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dist)?;
    fs::write(
        index,
        format!(
            "<!doctype html>\n\
             <html lang=\"en\" data-{PLACEHOLDER_MARKER}>\n\
             <head><meta charset=\"utf-8\"><title>Quickthorn — frontend not built</title></head>\n\
             <body style=\"font-family:system-ui;padding:2rem;line-height:1.5\">\n\
             <h1>The Quickthorn frontend was not built</h1>\n\
             <p>This window is a placeholder written by <code>build.rs</code> so that\n\
             <code>cargo build</code> works without Node installed. It is not the app.</p>\n\
             <p>To build the real interface:</p>\n\
             <pre>cd apps/quickthorn-desktop/frontend\nnpm ci\nnpm run build</pre>\n\
             <p>Then rebuild the shell.</p>\n\
             </body></html>\n"
        ),
    )
}
