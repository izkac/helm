//! Build script for `quickthorn-cli`.
//!
//! Bakes two pieces of build/host provenance into compile-time env vars
//! that `src/soak/report.rs` reads via `option_env!` for the soak-suite
//! JSONL report (`openspec/changes/phase-7-soak-release-gate/specs/
//! soak-suite/spec.md`, "JSONL run report with provenance"): the `rustc`
//! version and the checked-out git commit.
//!
//! Both probes are best-effort. Neither `git` nor `rustc` running
//! successfully is guaranteed at build time (a packaged source tarball has
//! no `.git`; a hermetic build sandbox may lack `git` on `PATH` at all), so
//! a failure of either falls back to the literal string `"unknown"` rather
//! than failing the build — provenance that says "unknown" is honest;
//! provenance that fails the build over a cosmetic field is not worth the
//! trade. `src/soak/report.rs` applies the same `"unknown"` fallback a
//! second time via `option_env!(..).unwrap_or("unknown")`, in case this
//! script's output is ever absent from the environment entirely (e.g. a
//! build system that skips build scripts) — see its module docs.
use std::path::Path;
use std::process::Command;

fn main() {
    println!(
        "cargo:rustc-env=QUICKTHORN_SOAK_RUSTC_VERSION={}",
        rustc_version()
    );
    println!(
        "cargo:rustc-env=QUICKTHORN_SOAK_GIT_COMMIT={}",
        git_commit()
    );

    // Windows gives the main thread a 1 MB stack (Linux: 8 MB), which the
    // debug `quickthorn-cli` overflows. Reserve 8 MB, matching Linux.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo:rustc-link-arg-bins=/STACK:8388608"),
            Ok("gnu") => println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608"),
            _ => {}
        }
    }

    // Re-run when the checked-out commit moves, so the baked-in value
    // tracks reality across builds that touch no other input this crate
    // depends on. Paths are relative to the workspace root (two levels up
    // from `apps/quickthorn-cli`); missing entirely (no `.git`, e.g. a source
    // tarball) is fine — `cargo:rerun-if-changed` on an absent path just
    // means "nothing to watch there".
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    println!("cargo:rerun-if-changed=../../.git/refs");
}

/// `rustc -V` (`$RUSTC` when Cargo sets it, else the `rustc` on `PATH`),
/// trimmed; `"unknown"` if the command cannot be run or exits non-zero.
fn rustc_version() -> String {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    run_trimmed(Command::new(rustc).arg("-V"))
}

/// `git rev-parse --short HEAD` run in the workspace root; `"unknown"`
/// outside a git checkout or when `git` is unavailable.
fn git_commit() -> String {
    // `apps/quickthorn-cli` is two levels below the workspace root; `-C` runs
    // the command there directly rather than depending on the build's
    // current directory (Cargo sets it to the package root, but that is
    // not a documented guarantee to lean on).
    let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    run_trimmed(Command::new("git").arg("-C").arg(workspace_root).args([
        "rev-parse",
        "--short",
        "HEAD",
    ]))
}

/// Run `cmd`, returning its trimmed stdout on success or `"unknown"` if it
/// fails to spawn, exits non-zero, or prints non-UTF-8 output.
fn run_trimmed(cmd: &mut Command) -> String {
    cmd.output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}
