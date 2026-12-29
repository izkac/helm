//! CLI ls against the committed FakeVfs fixture (tasks 7.1–7.2).

use std::path::PathBuf;

fn phase0_fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/phase0-sample.toml")
}

#[test]
fn ls_fake_fixture_prints_docs_and_readme() {
    let out = quickthorn_cli::run_ls_fake(&phase0_fixture(), 0, 50).expect("ls must succeed");
    assert!(
        out.contains("docs"),
        "stdout must include directory entry `docs`, got:\n{out}"
    );
    assert!(
        out.contains("readme.txt"),
        "stdout must include file entry `readme.txt`, got:\n{out}"
    );
}

#[test]
fn ls_fake_fixture_output_snapshot() {
    let out = quickthorn_cli::run_ls_fake(&phase0_fixture(), 0, 50).expect("ls must succeed");
    insta::assert_snapshot!(out);
}

/// Every dependency that exists only to serve the `dev-fixtures` surface
/// (`--provider fake`, `bench`'s stress tree) must be optional AND listed in the
/// feature, so `--no-default-features` keeps them out of the shipped binary's
/// dependency graph entirely. Asserted on the feature *line* rather than an
/// exact string match so adding another gated dep doesn't spuriously fail here.
///
/// `tempfile` used to be on this list and is not any more (FINDING-3): a job
/// subcommand run with no `--queue` needs a temporary directory to put its
/// queue in, which is a production path in every build, so the gate made
/// `cargo check -p quickthorn-cli --no-default-features` fail outright. A dependency
/// the shipped binary genuinely needs cannot be gated behind a dev feature, and
/// listing it here again would re-break that build.
#[test]
fn cargo_toml_gates_dev_only_deps_behind_dev_fixtures() {
    let manifest =
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).replace("\r\n", "\n");
    assert!(
        manifest.contains("default = [\"dev-fixtures\"]"),
        "dev-fixtures must be a default feature in Phase 0"
    );
    let feature_line = manifest
        .lines()
        .find(|l| l.trim_start().starts_with("dev-fixtures ="))
        .expect("dev-fixtures feature line");
    let dep = "quickthorn-testkit";
    assert!(
        feature_line.contains(&format!("dep:{dep}")),
        "dev-fixtures must enable the optional {dep} dep, got: {feature_line}"
    );
    // First match wins: `[dependencies]` precedes `[dev-dependencies]`, and
    // it is the *runtime* entry that must carry `optional = true`.
    let line = manifest
        .lines()
        .find(|l| l.trim_start().starts_with(dep))
        .expect("dependency line");
    assert!(
        line.contains("optional = true"),
        "{dep} must be optional, got: {line}"
    );
}
