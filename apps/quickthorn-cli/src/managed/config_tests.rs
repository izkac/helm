use std::fs;
use std::path::Path;

use clap::Parser;

use crate::{Cli, Commands};

fn edit(dir: &Path, action: &str, pattern: &str, flags: &[&str]) {
    let path = dir.to_str().unwrap();
    let command = Cli::try_parse_from(
        [
            "quickthorn-cli",
            "managed",
            "--config-dir",
            path,
            "config",
            action,
            pattern,
            "--json",
        ]
        .into_iter()
        .chain(flags.iter().copied()),
    )
    .unwrap();
    let Commands::Managed(args) = command.command else {
        panic!("expected a managed folder command");
    };
    super::run(args).unwrap();
}

#[test]
fn never_touch_cli_edits_the_selected_scope_and_previews_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    edit(path, "add-never-touch", "shared*", &["--dry-run"]);
    assert_eq!(fs::read_dir(path).unwrap().count(), 0);

    edit(path, "add-never-touch", "shared*", &[]);
    edit(path, "add-never-touch", "local?", &["--local"]);
    let file = path.join("managed.local.toml");
    let before = fs::read(&file).unwrap();
    edit(
        path,
        "remove-never-touch",
        "local?",
        &["--dry-run", "--local"],
    );
    assert_eq!(fs::read(&file).unwrap(), before);
    edit(path, "remove-never-touch", "local?", &["--local"]);
    let config = super::ManagedStore::at(path).config().unwrap();
    assert_eq!(config.effective.never_touch, ["shared*"]);
}
