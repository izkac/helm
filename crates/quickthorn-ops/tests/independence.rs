//! The engine must not learn what a pane is.
//!
//! `quickthorn-core` depends on `quickthorn-ops`, so the reverse edge would be a cycle
//! Cargo refuses — but that is not the property worth guarding. The one that
//! matters is subtler: an engine that reached for a workspace, a selection or
//! a real filesystem would still compile if someone added the dependency, and
//! the cost would land later as a fault matrix too slow to run on every push
//! and a crate that cannot be exercised without a UI in scope.
//!
//! # Why this reads the manifest and the tree, not one file
//!
//! `quickthorn-desktop`'s bridge guard uses `include_str!` on the single file it
//! protects. That works there and would fail here, because this crate has
//! several modules and will grow more: a guard naming files one at a time
//! silently stops covering the file added after it was written. The last phase
//! shipped a bug of exactly that shape — a race fixed in the three places it
//! was seen and left in a fourth nobody looked at. So this walks `src/`,
//! whatever is in it.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every `.rs` file under `src/`, found by walking rather than by name.
fn source_files() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![crate_root().join("src")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("src/ must be readable") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                found.push(path);
            }
        }
    }
    found.sort();
    assert!(!found.is_empty(), "the walk found no source at all");
    found
}

/// Source with comments removed, so prose describing what the crate avoids
/// does not read as the crate doing it.
///
/// Line-oriented and deliberately crude: it strips from `//` to end of line,
/// which would also cut a `//` inside a string literal. Nothing in this crate
/// has one, and a stricter parser would be a lexer nobody asked for. If that
/// ever changes, this over-strips — which loses coverage rather than raising a
/// false alarm, so the failure direction is the safe one.
fn code_only(path: &Path) -> String {
    let text = std::fs::read_to_string(path).expect("source must be readable");
    text.lines()
        .map(|line| match line.find("//") {
            Some(at) => &line[..at],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The strongest form of the guard: the engine cannot name a workspace type it
/// has no dependency on.
///
/// Pinned as an exact set rather than a "does not contain quickthorn-core" check.
/// The concern is not one forbidden crate, it is the engine acquiring reach it
/// does not need — and every future addition should have to argue for itself
/// here, in a test whose failure message says what the rule is.
#[test]
fn the_engine_depends_on_the_wire_types_and_the_filesystem_trait_and_nothing_else() {
    let manifest = std::fs::read_to_string(crate_root().join("Cargo.toml"))
        .expect("manifest must be readable");
    let runtime = manifest
        .split("[dev-dependencies]")
        .next()
        .expect("the manifest has a first section");

    let mut deps: Vec<&str> = runtime
        .lines()
        .skip_while(|line| line.trim() != "[dependencies]")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .filter_map(|line| line.split('=').next())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    deps.sort_unstable();

    assert_eq!(
        deps,
        vec![
            "crc32fast",
            "quickthorn-api",
            "quickthorn-platform",
            "quickthorn-vfs",
            "serde",
            "serde_json",
            "sha2",
            "thiserror"
        ],
        "the engine's reach is part of its design: `quickthorn-api` for the opaque \
         ids the wire carries, `quickthorn-vfs` for the filesystem trait, \
         `quickthorn-platform` for the OS trash port, serde for the queue journal, \
         and nothing that knows what a pane is"
    );
}

/// The one module allowed to touch a real filesystem.
///
/// The journal is the engine's own state, not an operation path, and it needs
/// two things the VFS contract deliberately withholds: appending to an
/// existing file, and forcing bytes to the medium. See `journal.rs`.
const JOURNAL: &str = "journal.rs";

/// The rule a missing dependency does *not* enforce.
///
/// `std::fs` needs no dependency at all, so nothing but this test stops the
/// engine from reaching past the provider trait — and a single direct call
/// would quietly make the whole crate untestable against `FakeVfs` and
/// unusable against the archive and remote providers later phases add.
#[test]
fn no_operation_path_touches_a_real_filesystem_directly() {
    let mut offenders = Vec::new();
    for path in source_files() {
        if path.file_name().is_some_and(|name| name == JOURNAL) {
            continue;
        }
        let code = code_only(&path);
        for forbidden in ["std::fs", "std::os::", "PathBuf", "std::path"] {
            if code.contains(forbidden) {
                offenders.push(format!("{} names {forbidden}", path.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "every filesystem operation goes through VfsProvider, so that copying \
         out of an archive into a remote mount is the same code path as \
         disk-to-disk:\n  {}",
        offenders.join("\n  ")
    );
}

/// The other half of the journal's exception, and the half that keeps it an
/// exception rather than a hole.
///
/// The journal may use `std::fs`; in exchange it must never reach the user's
/// files. If it ever named `VfsProvider` the two concerns would have merged,
/// and "the engine only touches a real disk for its own bookkeeping" would
/// stop being checkable.
#[test]
fn the_journal_is_the_only_module_on_a_real_disk_and_it_touches_no_user_file() {
    let journal = crate_root().join("src").join(JOURNAL);
    assert!(
        journal.exists(),
        "the exception names a file that does not exist; delete the exception \
         or fix the name"
    );
    let code = code_only(&journal);
    for forbidden in ["VfsProvider", "ReadHandle", "WriteHandle", "ListOptions"] {
        assert!(
            !code.contains(forbidden),
            "journal.rs names {forbidden}: its licence to use std::fs is for \
             the engine's own bookkeeping, never for a user's files"
        );
    }
}

/// Workspace vocabulary, checked in the source as well as in the manifest.
///
/// Redundant with the dependency check today and deliberately kept: if a
/// workspace concept ever migrates into `quickthorn-api` — where this crate *can*
/// see it — the manifest assertion would go on passing while the separation
/// quietly ended.
#[test]
fn the_engine_never_names_a_workspace_concept() {
    let mut offenders = Vec::new();
    for path in source_files() {
        let code = code_only(&path);
        for forbidden in [
            "Workspace",
            "PaneSide",
            "TabId",
            "EntryId",
            "Selection",
            "Cursor",
            "quickthorn_core",
        ] {
            if code.contains(forbidden) {
                offenders.push(format!("{} names {forbidden}", path.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "which entries were selected and where the other pane pointed are \
         decided in quickthorn-core; the engine is handed paths:\n  {}",
        offenders.join("\n  ")
    );
}

/// The walk is the guard, so the walk itself needs proving: a version that
/// found only `lib.rs` would pass every assertion above while checking almost
/// nothing.
#[test]
fn the_walk_reaches_every_module_the_crate_declares() {
    let files = source_files();
    let names: Vec<String> = files
        .iter()
        .map(|p| {
            p.file_name()
                .expect("file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();

    let lib = std::fs::read_to_string(crate_root().join("src/lib.rs")).expect("lib.rs");
    let declared: Vec<&str> = lib
        .lines()
        .filter_map(|line| line.trim().strip_prefix("mod "))
        .filter_map(|rest| rest.strip_suffix(';'))
        .collect();
    assert!(
        !declared.is_empty(),
        "lib.rs declares no modules; this test has stopped meaning anything"
    );

    for module in declared {
        assert!(
            names.contains(&format!("{module}.rs")) || names.contains(&"mod.rs".to_owned()),
            "the walk missed module `{module}`; found {names:?}"
        );
    }
}
