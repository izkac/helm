//! Where this frontend is allowed to touch `quickthorn-vfs`, pinned as an exact set.
//!
//! `docs/core-guide.md` states the rule plainly: **frontends never touch
//! `quickthorn-vfs`; they send `quickthorn-api` commands and queries.** Before Phase
//! 3A-ii this CLI broke it for five subcommands, because `quickthorn-core` had no
//! write path to dispatch to and no engine existed to send a job to. That was
//! recorded as a deliberate, temporary exception in a comment.
//!
//! The engine landed, `mkdir`/`delete`/`rename` went through it, and the
//! exception is now **narrowed rather than closed**: `write` and `read` stay
//! on the provider on purpose, because the engine's vocabulary is copy, move,
//! delete, rename and mkdir, and "take bytes from stdin and put them in a
//! file" is none of those — they exist to exercise the *provider's* streaming
//! contract from a shell, which is what `--fail-after-bytes` is for. The
//! `--- the operation queue ---` section comment in `src/lib.rs` makes that
//! argument in full; it is not repeated here.
//!
//! # Why an exact set, and why a source scanner
//!
//! A narrowed exception decays in one of two directions, and a "the CLI must
//! not call `quickthorn-vfs`" check would catch neither. It widens when the next
//! function that needs a byte quietly helps itself to a provider — which a
//! blanket ban cannot notice, because a blanket ban is red today and would
//! therefore already have been deleted. And it goes stale when a listed
//! function stops reaching, leaving an entry that reads like a licence nobody
//! is using. `assert_eq!` on a sorted set fails in both directions, which is
//! the whole reason this pins rather than forbids.
//!
//! This follows `crates/quickthorn-ops/tests/independence.rs`, the same family of
//! guard: walk `src/`, strip comments so prose about a rule does not read as
//! a violation, and pin an exact set behind a message that states the rule
//! rather than the symptom. It walks the directory instead of naming
//! `lib.rs`, for that file's stated reason — a guard naming files one at a
//! time silently stops covering the file added after it was written.
//!
//! # Two kinds of reach, kept apart
//!
//! Resolving an OS path to a provider is not the same act as calling one.
//! `resolve_write_target` hands back an `Arc<dyn VfsProvider>` and touches
//! nothing; `run_write` calls `.write(…)` and moves bytes. Collapsing the two
//! would either licence every resolver to write, or make handing a provider
//! to `quickthorn_ops::Engine::open` look like a breach when it is precisely the
//! layered path. So the pinned set records both acts, says which is which,
//! and lets them move independently.
//!
//! # Features are not a hiding place
//!
//! `src/lib.rs` carries `#[cfg(feature = "dev-fixtures")]` items
//! (`resolve_local_path`, `measure_bench_sample`, `run_ls_fake`, `run_bench`).
//! A source scanner sees them whatever the feature flags say, and that is
//! deliberate: reach that exists only in a dev build is still reach, and
//! `bench` in particular is *supposed* to sit below the dispatch layer
//! because it measures the engine's raw cost rather than the CLI's wiring.
//! The two dev-fixtures functions that resolve a provider are listed below
//! like any other, so the feature never becomes somewhere reach accumulates
//! unread.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------- the rule ---

/// Driving a provider: moving bytes, making a directory, asking a real
/// filesystem a question. The act the layering rule is about.
const CALLS: &str = "calls a provider method";

/// Turning an OS path into a provider and giving it to something layered —
/// `quickthorn_ops::Engine`, `Workspace`, `ListingSession`. No filesystem is
/// touched by the act itself; somebody else does the touching, through the
/// layer that owns it.
const HANDS_ON: &str = "resolves a provider and hands it on";

/// Every function in `src/` that names a `quickthorn-vfs` provider, and which of
/// the two acts it performs. Nothing else may name one.
///
/// "Names one" is the exact scope, and [`PROVIDER_HANDOFF`] argues for it:
/// functions that merely receive a provider from a resolver listed here and
/// forward it — `run_bench` — are deliberately absent. `open_engine` is the
/// one hand-off that also asks the mounted provider for its stable undo
/// identity before giving both to the operation engine; it does not perform a
/// file mutation or inspect an entry.
///
/// The reason each entry is here is on the line above it. A reason that has
/// stopped being true is a bug in this list, not a detail.
const ALLOWED: &[(&str, &str)] = &[
    // Unit-test fixture: only converts a canonical temp path to a `VPath`
    // for an alias store record. No provider is built or touched.
    ("alias_paths_tests.rs::fixture", HANDS_ON),
    // Dev-fixtures regression test: seeds and reads back `FakeVfs` files and
    // hands that fake to the operation engine it is testing. No real disk.
    ("answer_finalization_tests.rs::regression", CALLS),
    // Its fixture: mounts the test's `FakeVfs` into a `Workspace`.
    ("answer_finalization_tests.rs::workspace", HANDS_ON),
    // Unit test: mounts a `FakeVfs` into a `Workspace` to prove `cmdline`
    // refuses a non-local folder before spawning anything.
    ("cmdline.rs::run_refuses_nonlocal_folder_without_spawning", HANDS_ON),
    // Dev-fixtures-only hidden F79 layer diagnostic: deliberately bypasses
    // the queue solely to isolate `LocalProvider`, never product
    // `run_copy_tree`. This is diagnosis/calibration, not a shipped
    // file-operation path.
    ("copy_tree.rs::direct_provider_copy", CALLS),
    // F75 soak calibration note (not on the timed path): after the gated
    // pair, asks `LocalProvider::fast_copy` which mechanism this host used
    // so the JSONL report can name FICLONE vs copy_file_range vs fallback.
    ("copy_tree.rs::probe_fast_copy_mechanism", CALLS),
    // Dev-fixtures-only `dynamic-bench`: `Counted` wraps the native provider
    // to count `list`/`metadata` calls, so the benchmark can assert the
    // resolver's provider work. Not a shipped path; measures, never mutates.
    ("dynamic_bench.rs::list", CALLS),
    ("dynamic_bench.rs::metadata", CALLS),
    // Mounts that counting provider and hands it to `ListingSession` and a
    // `Workspace` for the timed passes, like `measure_bench_sample`.
    ("dynamic_bench.rs::run", CALLS),
    // Dev-fixtures unit test: mounts a `FakeVfs` into a `Workspace` so hotlist
    // output can be checked against loaded health and identity.
    (
        "favorite_identity_output_tests.rs::hotlist_output_preserves_loaded_health_identity_and_absent_fields",
        HANDS_ON,
    ),
    // The folder-tree benchmark resolves a local mount and hands it to a `Workspace`.
    ("folder_tree_bench.rs::open_workspace", HANDS_ON),
    // `quickthorn-cli hotlist import|export`: builds the platform mount table for
    // an isolated `Workspace`; the interchange commands decide what is read.
    ("hotlist.rs::open", HANDS_ON),
    // `IdleEmptyProvider`, the empty folder behind a pane the command never
    // queries: this and its other trait methods below (`delete`, `kind`, `list`,
    // `metadata`, `mkdir`, `read`, `rename`, `watch`, `write`) answer from
    // constants. None reaches a disk.
    ("lib.rs::capabilities", HANDS_ON),
    // Slice 7 regression test: starts the embedded SFTP provider and hands
    // it to the real staged CLI workspace-open path. Production still
    // reaches the provider only through Workspace.
    (
        "lib.rs::cli_startup_reconnects_before_restoring_a_remote_tab",
        HANDS_ON,
    ),
    // Unit test of `FixtureCredentialStore`, the credential presence-store
    // fixture; its `set`/`get` are the credential store's, not a provider's.
    (
        "lib.rs::credential_fixture_records_presence_without_ever_writing_the_secret",
        CALLS,
    ),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::delete", CALLS),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::kind", HANDS_ON),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::list", CALLS),
    // Names `VfsProvider` in its signature: `bench` measures the listing
    // engine's raw cost against a bare `ListingSession`, deliberately below
    // dispatch, and this is the frame that hands it over (`dev-fixtures`
    // only).
    ("lib.rs::measure_bench_sample", HANDS_ON),
    // `dev-fixtures` `bench --check` Git-listing sample: builds the local
    // `MountTable` and hands it to `Workspace` to time listing with Git on.
    ("lib.rs::measure_git_listing", HANDS_ON),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::metadata", HANDS_ON),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::mkdir", HANDS_ON),
    // Engine construction asks the mounted provider for its real, stable undo
    // identity. This is ownership metadata for the journal hand-off, not a
    // file operation; an unavailable identity keeps undo fail-closed.
    ("lib.rs::open_engine", CALLS),
    // Task 1.4 regression guard: calls `engine.provider().metadata` after a
    // post-open mount to prove the shared mount table (not a production
    // command path).
    (
        "lib.rs::open_engine_sees_mounts_registered_on_workspace",
        CALLS,
    ),
    // Builds the `MountTable` a `Workspace` needs; the workspace, not this
    // function, decides what is ever read. (Native + fixture DriveCache
    // variants share this helper.)
    ("lib.rs::open_workspace_pair_with_drives", HANDS_ON),
    // `dev-fixtures` hung-list product loop: FakeVfs + FaultRule::hang mounted
    // under `/` so listing deadlines can be proven without a real NAS.
    ("lib.rs::open_workspace_pair_with_hang_list", HANDS_ON),
    // Builds the `MountTable` for a one-folder command (real mounts plus
    // `IdleEmptyProvider`) and hands it to the `Workspace`.
    ("lib.rs::open_workspace_single_pane_with_drives", HANDS_ON),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::read", CALLS),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::rename", CALLS),
    // `bench`'s path resolution, split from `resolve_write_target` because
    // `bench` lists an existing tree rather than creating anything
    // (`dev-fixtures` only).
    ("lib.rs::resolve_local_path", HANDS_ON),
    // The one resolver on the write side: it resolves a path that may not
    // exist yet, via its parent. `mkdir`/`delete`/`rename` use it for the
    // `VPath` alone and discard the provider — see their bodies.
    ("lib.rs::resolve_write_target", HANDS_ON),
    // `quickthorn-cli connections connect` opens a Workspace and mounts via
    // `Workspace::connect_saved` (SFTP provider) — product-loop proof for
    // nickname connect, same mount path as `locations.connect`, not a bare
    // panel streaming exception.
    ("lib.rs::run_connections", CALLS),
    // The narrowed exception, half one: `quickthorn-cli read` exists to read back
    // what `write` published, at the same layer, so a shell test of the
    // provider's streaming contract does not have to trust a second path.
    ("lib.rs::run_read", CALLS),
    // Product-loop fixture host: starts an embedded SFTP FixtureServer and
    // keeps it alive for e2e (browse/transfer). Resolves fixture types from
    // `quickthorn_vfs::sftp_fixture` only — never drives a live panel provider.
    ("lib.rs::run_sftp_fixture", HANDS_ON),
    // The narrowed exception, half two: `quickthorn-cli write` streams stdin into a
    // file to exercise the provider's write contract — atomic publish,
    // abandonment mid-stream (`--fail-after-bytes`). Not an operation the
    // engine has a vocabulary for; see `--- the operation queue ---` in
    // src/lib.rs.
    ("lib.rs::run_write", CALLS),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::watch", CALLS),
    // Absolute VPath for the wire (drive segment included), verified against
    // the mount table so the engine's `MountedProvider` can route it.
    ("lib.rs::wire_path", HANDS_ON),
    // `IdleEmptyProvider`; see `capabilities`.
    ("lib.rs::write", CALLS),
    // The copy/move/delete benchmark hands a local mount to the engine; it
    // creates its own fixtures through std::fs.
    ("ops_matrix_bench.rs::measure_with_sizes", HANDS_ON),
    // `quickthorn-cli project-places list`: hands the local provider to core's
    // read-only `discover_project`, the same discovery the pane query runs.
    // No file operation; nothing is written.
    ("project_places.rs::list", CALLS),
    // `soak remote-transfer`'s local<->SFTP cross-mount, built the same way
    // `crates/quickthorn-ops/tests/sftp_cross_mount.rs`'s `cross_mount` helper
    // does: a `MountTable` handed to `MountedProvider`, then to
    // `quickthorn_ops::Engine::new`. The engine, not this function, does the
    // touching.
    ("remote_transfer.rs::cross_mount", HANDS_ON),
    // `soak remote-transfer`'s end-of-run verification: every file the
    // engine transferred is read back over the SAME live SFTP mount
    // (`VfsProvider::read`, real network I/O) and sha256-compared against
    // its source, proving the transfer path rather than trusting the
    // fixture's own on-disk copy. Not a copy job — see this module's doc
    // comment ("Verification: one-way transfer, real-network read-back")
    // and the `--- the operation queue ---` comment in src/lib.rs, which
    // this case extends.
    ("remote_transfer.rs::run_remote_transfer", CALLS),
    // The small-file budget check hands a local mount to the durable engine.
    // The benchmark creates and checks its own fixtures through std::fs.
    ("small_file_bench.rs::run", HANDS_ON),
    // The space-usage benchmark mounts a local root into a `Workspace` and
    // measures the scan through `handle_query`; it never calls the provider.
    ("space_usage_bench.rs::run_one_scan", HANDS_ON),
    // Only converts an absolute OS path to a `VPath` for a favorite target.
    // No provider is built or touched.
    ("suggestions.rs::local_target", HANDS_ON),
    // The trash inventory benchmark mounts a FakeVfs in its Workspace and
    // exercises the seeded trash through commands and queries.
    ("trash_inventory_bench.rs::measure", HANDS_ON),
    // `plan.provider` here is a version-control provider (its name is printed),
    // not a file one. No `VfsProvider` is built or touched.
    ("vcs_cli.rs::run_vcs", CALLS),
    // `soak watch-storm`'s up-front watcher probe: calls `provider.watch(path)`
    // itself, before `ListingSession::open_with_watch` exists to swallow the
    // same failure as a graceful no-op — see this module's doc comment
    // ("Watcher-init failure: a deliberate up-front probe"). Not an
    // operation-queue job; there is nothing to submit, only a capability to
    // ask about.
    ("watch_storm.rs::run_watch_storm", CALLS),
];

/// Methods on `VfsProvider` distinctive enough to recognise on sight,
/// whatever the receiver is called.
///
/// `read` and `write` are deliberately **not** here: `std::io::Read`/`Write`
/// and every lock in the standard library spell them the same way, and
/// `run_drives` really does call `.read()` on a drive cache. Matching them
/// bare would put functions in the pinned set that never saw a provider, and
/// an allow-list padded with innocents stops being read.
///
/// So the two methods the narrowed exception is *entirely about* are the two
/// this list cannot check, and heuristics do not close that gap: they are
/// caught here only when the call happens to name [`PROVIDER_VOCABULARY`]
/// (`fs.write(v, opts())` names none of it) or to sit on a receiver called
/// `provider` (`self.fs.read(v)` does not). What closes it is
/// [`READ_WRITE_RECEIVERS`], which pins every receiver in `src/` that is read
/// from or written to at all — a set, not a sniff test.
const PROVIDER_METHODS: &[&str] = &[
    ".list(",
    ".metadata(",
    ".mkdir(",
    ".delete(",
    ".rename(",
    ".watch(",
    ".capabilities(",
    ".discard_incomplete(",
];

/// Types and handle methods that exist only because a provider was called —
/// the options its methods take and the handles they return. A read or write
/// through a provider cannot be written without naming one of these, however
/// the receiver was spelled.
const PROVIDER_VOCABULARY: &[&str] = &[
    "WriteOptions",
    "ListOptions",
    "DeleteMode",
    "RenameOptions",
    "StagingTag",
    "ReadHandle",
    "WriteHandle",
    "ListingStream",
    "WatchStream",
    "read_to_end",
    "read_chunk",
    "write_chunk",
];

/// The vocabulary of *obtaining* a provider from `quickthorn-vfs` itself.
///
/// This is the exact scope of the [`HANDS_ON`] half, and it is narrower than
/// "every function that ever holds a provider": it pins the functions that
/// **name a `quickthorn-vfs` type**. A function that only forwards a provider it
/// was given — `run_bench` takes one from `resolve_local_path` and gives it
/// to `ListingSession::open` — names none of these tokens and is deliberately
/// out of scope.
///
/// That is a judgement, not an oversight. A function that only binds a
/// provider and forwards it has no way to misuse it without *calling*
/// something, and calling is what [`PROVIDER_METHODS`],
/// [`PROVIDER_VOCABULARY`] and [`READ_WRITE_RECEIVERS`] are for. Listing
/// every frame a provider is passed through would grow with the call graph
/// and say nothing about layering — an allow-list padded with innocents stops
/// being read.
const PROVIDER_HANDOFF: &[&str] = &[
    "VfsProvider",
    "MountTable",
    "MountedProvider",
    "quickthorn_vfs",
];

/// Every place in `src/` where something is read from or written to, pinned
/// receiver by receiver.
///
/// The backstop under [`PROVIDER_METHODS`]'s blind spot. `.read(`/`.write(`
/// cannot be matched bare without flagging `std::io` and every lock in the
/// standard library — but the *receivers* are few, and each one is a claim
/// about what kind of thing is being read or written. Pinning them as an
/// exact set means a new `fs.read(&vpath)` cannot appear without a name on
/// the left that nobody has argued for, whatever it is called and whatever
/// types it does or does not mention.
///
/// Both directions, as everywhere in this file: a receiver that disappears
/// leaves an entry claiming something untrue, and that is also a failure.
const READ_WRITE_RECEIVERS: &[&str] = &[
    // Not a real provider: the dev-fixtures regression test seeds and reads
    // back files in its own `FakeVfs`.
    "answer_finalization_tests.rs::regression — vfs.read(…)",
    "answer_finalization_tests.rs::regression — vfs.write(…)",
    // Not a provider: core validates the supplied colour rules file for check and draft preview.
    "colors.rs::read_file — FileColorStore::at().read(…)",
    // Not a provider: `std::fs::OpenOptions` in a soak test, probing whether
    // a read-only fixture file is still writable (as root it is) on the host
    // disk.
    "copy_tree.rs::a_forest_file_that_cannot_be_flushed_fails_before_timing_starts — std::fs::OpenOptions::new().write(…)",
    // Not a provider: `std::fs::OpenOptions` opening each host fixture file
    // so it can be `sync_all`ed before the soak's timed rows start.
    "copy_tree.rs::flush_files_under — std::fs::OpenOptions::new().write(…)",
    // Not a provider: `std::fs::OpenOptions` in the scripted-opener fixture,
    // recording the mount argv it was handed to a log file.
    "lib.rs::invoke_wait — create().write(…)",
    // Not a provider: a cached snapshot of the platform's drive list, behind
    // `quickthorn-platform`. The clearest illustration of why `.read(` cannot be
    // banned outright. (`cache` may be native or a drives-fixture probe.)
    "lib.rs::run_discover — cache.read(…)",
    "lib.rs::run_drives — cache.read(…)",
    // The exception: `quickthorn-cli read` reads back what `write` published, at
    // the same layer, so a shell test of the provider's streaming contract
    // need not trust a second path.
    "lib.rs::run_read — provider.read(…)",
    // Not a provider: the drive cache's lock (as in `run_drives`), hydrated
    // once at workspace open when folder suggestions are learning.
    "lib.rs::run_workspace_with_queue — drives().read(…)",
    // Not a provider: `std::io::Read` over stdin. This is where the bytes
    // come *from* — the source of the write, not a filesystem.
    "lib.rs::run_write — input.read(…)",
    // The exception: `quickthorn-cli write` streams stdin into a file to exercise
    // the provider's write contract — atomic publish, abandonment mid-stream
    // (`--fail-after-bytes`). See `--- the operation queue ---` in src/lib.rs.
    "lib.rs::run_write — provider.write(…)",
    // The narrowed exception's third case: `soak remote-transfer` reads every
    // transferred file back over the real SFTP mount to sha256-verify it,
    // proving the transfer path rather than the fixture's own disk. Same
    // argument as `run_read`, extended in `--- the operation queue ---` in
    // src/lib.rs.
    "remote_transfer.rs::run_remote_transfer — vfs.read(…)",
    // Not a provider: `std::fs::OpenOptions` in a unit test, opening the
    // suggestions store's lock file to hold the real process lock.
    "suggestions_cli_tests.rs::suggestions_cli_lock_and_exclusion_failures_are_distinct — read().write(…)",
    "suggestions_cli_tests.rs::suggestions_cli_lock_and_exclusion_failures_are_distinct — std::fs::OpenOptions::new().read(…)",
];

// ---------------------------------------------------------- the scanner ---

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

/// Source with comments removed, so this crate's long doc comments about what
/// it does and does not reach do not read as it reaching.
///
/// Line-oriented and deliberately crude — the trade
/// `independence.rs::code_only` makes: it strips from `//` to end of line,
/// which would also cut a `//` inside a string literal. Nothing in `src/` has
/// one. If that ever changes it over-strips, which loses coverage rather than
/// raising a false alarm, so the failure direction is the safe one.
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

/// Whitespace collapsed to single spaces, so a call split across lines
/// (`provider` on one, `.write(…)` on the next — exactly how `run_write` is
/// formatted) is one string to search.
fn normalize(code: &str) -> String {
    code.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The name a line declares, if the line starts a function.
///
/// `pub`, `pub(crate)` and `async` are the only prefixes it knows. A
/// `const fn`, `unsafe fn`, `extern "C" fn`, or a declaration sharing its
/// line with an attribute would not be recognised at all — its body is then
/// skipped rather than attributed to its neighbour, which is a hole, not a
/// misdirection. None exist in `src/` today and rustfmt keeps attributes on
/// their own line; [`the_scanner_can_still_read_this_crate`] would not
/// notice, so this sentence is the record.
fn function_name(line: &str) -> Option<&str> {
    let mut rest = line.trim_start();
    if let Some(after) = rest.strip_prefix("pub(") {
        rest = after.split_once(") ")?.1;
    } else if let Some(after) = rest.strip_prefix("pub ") {
        rest = after;
    }
    let rest = rest.strip_prefix("async ").unwrap_or(rest);
    let rest = rest.strip_prefix("fn ")?;
    let end = rest
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    Some(&rest[..end]).filter(|name| !name.is_empty())
}

/// `<file>::<fn>` → that function's code, comment-free and normalized.
///
/// Sections close on brace depth from the `fn` line, not on "everything up to
/// the next `fn`": a `const` or `struct` declared between two functions would
/// otherwise be attributed to whichever function happened to precede it, and
/// a struct field holding a provider would then name the wrong culprit in the
/// failure message.
///
/// A nested `fn` or closure stays inside its enclosing function rather than
/// getting a section of its own — the right owner, since reach smuggled into
/// a closure is reach the surrounding function took.
fn functions() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for path in source_files() {
        let file = path
            .file_name()
            .expect("a walked file has a name")
            .to_string_lossy()
            .into_owned();
        let mut open: Option<(String, Vec<String>)> = None;
        let mut depth: i32 = 0;
        for line in code_only(&path).lines() {
            if open.is_none() {
                match function_name(line) {
                    Some(name) => {
                        open = Some((format!("{file}::{name}"), Vec::new()));
                        depth = 0;
                    }
                    None => continue,
                }
            }
            let Some((_, body)) = open.as_mut() else {
                continue;
            };
            body.push(line.to_owned());
            depth += i32::try_from(line.matches('{').count()).unwrap_or(i32::MAX);
            depth -= i32::try_from(line.matches('}').count()).unwrap_or(i32::MAX);
            // A body ends at the brace that balances its first; a signature
            // with no body at all (none today) ends at its semicolon, so one
            // could never swallow the rest of the file.
            let closed = depth <= 0 && (line.contains('}') || line.trim_end().ends_with(';'));
            if closed {
                let (name, body) = open.take().expect("just borrowed it");
                out.push((name, normalize(&body.join("\n"))));
            }
        }
        if let Some((name, body)) = open {
            out.push((name, normalize(&body.join("\n"))));
        }
    }
    out
}

/// True when `code` calls a method on something whose name ends in
/// `provider` — `provider.write(…)`, `local_provider.mkdir(…)`.
///
/// Reaches the two methods [`PROVIDER_METHODS`] cannot name without dragging
/// in the standard library's, but only when the receiver says what it is:
/// `self.fs.read(v)` slips past, which is why [`READ_WRITE_RECEIVERS`] pins
/// the receivers rather than trusting this. `CliProvider` (the `--provider`
/// flag's enum) is not matched: the search is for lowercase `provider`, and a
/// parameter called `provider` is followed by `:` or `,`, never by a method.
fn calls_something_named_provider(code: &str) -> bool {
    let bytes = code.as_bytes();
    let mut from = 0;
    while let Some(at) = code[from..].find("provider") {
        let after = from + at + "provider".len();
        from = after;
        // `MountedProvider::platform_local(…)` is a function's name, not a receiver.
        if bytes
            .get(after)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            continue;
        }
        if let Some(method) = code[after..].trim_start().strip_prefix('.') {
            if method.starts_with(|c: char| c.is_ascii_lowercase()) {
                return true;
            }
        }
    }
    false
}

/// The receiver a call at `dot` sits on, read backwards: a path expression
/// (`provider`, `quickthorn_platform::drives::DriveCache::native`), with `()`
/// appended when the receiver is itself a call.
///
/// Backwards because forwards would need an expression parser, and this file
/// stays a scanner. `<expression>` is returned for a receiver that is neither
/// — an indexed or parenthesised one — which is still a distinct entry the
/// pinned set has to account for, so nothing goes silently uncounted.
fn receiver_before(code: &str, dot: usize) -> String {
    let bytes = code.as_bytes();
    let is_path = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b':';

    let mut end = dot;
    // `normalize` left one space wherever the source wrapped the line, which
    // is how `run_write` is formatted.
    while end > 0 && bytes[end - 1] == b' ' {
        end -= 1;
    }

    let mut suffix = "";
    if end > 0 && bytes[end - 1] == b')' {
        // A receiver that is itself a call: step back over its arguments to
        // the name in front of them.
        let mut depth = 0i32;
        while end > 0 {
            end -= 1;
            match bytes[end] {
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
        suffix = "()";
    }

    let mut start = end;
    while start > 0 && is_path(bytes[start - 1]) {
        start -= 1;
    }
    if start == end {
        return "<expression>".to_owned();
    }
    format!("{}{suffix}", &code[start..end])
}

/// Every `.read(`/`.write(` call in `src/`, as `<file>::<fn> — <receiver>`.
///
/// Deduplicated and sorted, and carrying the function it sits in: a bare list
/// of receiver names would say a `read` exists somewhere without saying where
/// to look, and the point of a red guard is that the next person can act on
/// it without re-deriving the scan.
fn read_write_call_sites() -> Vec<String> {
    let mut sites = std::collections::BTreeSet::new();
    for (name, code) in functions() {
        for method in [".read(", ".write("] {
            let mut from = 0;
            while let Some(at) = code[from..].find(method) {
                let dot = from + at;
                from = dot + method.len();
                let who = receiver_before(&code, dot);
                let called = method.trim_end_matches('(');
                sites.insert(format!("{name} — {who}{called}(…)"));
            }
        }
    }
    sites.into_iter().collect()
}

/// Which of the two acts `code` performs, if either.
fn reach(code: &str) -> Option<&'static str> {
    let calls = PROVIDER_METHODS.iter().any(|t| code.contains(t))
        || PROVIDER_VOCABULARY.iter().any(|t| code.contains(t))
        || calls_something_named_provider(code);
    if calls {
        return Some(CALLS);
    }
    PROVIDER_HANDOFF
        .iter()
        .any(|t| code.contains(t))
        .then_some(HANDS_ON)
}

// ------------------------------------------------------------ the guard ---

/// The narrowed exception, pinned in both directions.
///
/// Named by `src/lib.rs`'s `--- the operation queue ---` comment, which tells
/// the reader this is what stops the exception widening. It is the whole of
/// that promise: a function that gains provider reach appears on the left and
/// not the right, and a listed function that loses it appears on the right
/// and not the left.
#[test]
fn the_cli_reaches_the_provider_only_where_it_says_it_does() {
    let mut found: BTreeMap<String, &'static str> = BTreeMap::new();
    for (name, code) in functions() {
        if let Some(act) = reach(&code) {
            // Two `#[cfg]`-gated definitions share one name (`run_bench`,
            // `run_ls_fake`); the stronger act wins, so a call in one build
            // is never hidden by a resolve in the other.
            let slot = found.entry(name).or_insert(act);
            if act == CALLS {
                *slot = CALLS;
            }
        }
    }

    let found: Vec<String> = found
        .iter()
        .map(|(name, act)| format!("{name} — {act}"))
        .collect();
    let allowed: Vec<String> = ALLOWED
        .iter()
        .map(|(name, act)| format!("{name} — {act}"))
        .collect();

    assert_eq!(
        found, allowed,
        "\nthe CLI reaches a `quickthorn-vfs` provider in exactly these places and \
         nowhere else.\n\n\
         `docs/core-guide.md`: frontends never touch `quickthorn-vfs`; they send \
         `quickthorn-api` commands and queries. This frontend keeps one narrow \
         exception — `write` and `read` drive a provider directly, because \
         they exist to exercise the provider's streaming contract from a \
         shell and the engine's vocabulary (copy, move, delete, rename, \
         mkdir) has no word for writing stdin into a file. Everything else \
         listed merely resolves a provider and hands it to `quickthorn_ops::Engine`, \
         `Workspace` or `ListingSession`. Resolving is not calling; the two \
         acts are named separately above.\n\n\
         LEFT but not RIGHT — a function gained provider reach. Every file \
         operation belongs on the engine, submitted through `QueueSession` (see \
         the `--- the operation queue ---` comment in src/lib.rs). If yours \
         genuinely cannot be expressed as a job, that is a case to argue in \
         review and to write down in that comment — not a line to append to \
         `ALLOWED` in this file.\n\n\
         RIGHT but not LEFT — a listed function stopped reaching. Delete its \
         entry and the reason above it, so this list keeps saying something \
         true.\n"
    );
}

/// The other half of the pin, where the first half is blind.
///
/// `the_cli_reaches_the_provider_only_where_it_says_it_does` recognises a
/// provider call by the vocabulary around it, and `read`/`write` are the two
/// methods with no vocabulary of their own — `fs.write(v, opts())` names
/// nothing `quickthorn-vfs` owns, and those two methods are what the narrowed
/// exception is entirely about. So they are pinned from the other side: not
/// "which functions call a provider" but "which receivers are read or written
/// at all, anywhere in `src/`". The ones that are not providers are as
/// load-bearing as the ones that are — they are the reason `.read(`/`.write(`
/// cannot simply be forbidden.
#[test]
fn the_only_receivers_of_read_and_write_are_the_ones_argued_for() {
    assert_eq!(
        read_write_call_sites(),
        READ_WRITE_RECEIVERS,
        "\nevery `.read(…)`/`.write(…)` in the CLI's source, and what it is \
         called on.\n\n\
         These two methods are the whole of the layering exception: `quickthorn-cli \
         write` and `quickthorn-cli read` drive a `quickthorn-vfs` provider directly, \
         because they exist to exercise its streaming contract from a shell \
         and the operation engine has no word for writing stdin into a file. \
         Everything else on this list is read or written for some other \
         reason entirely — stdin, a drive cache — and that is exactly why \
         these two method names cannot just be banned, and why the receivers \
         are pinned instead.\n\n\
         LEFT but not RIGHT — something new is being read or written. If it \
         is a provider, it widens the exception, and the case for it belongs \
         in review and in the `--- the operation queue ---` comment in \
         src/lib.rs before it belongs in this list. If it is not a provider, \
         say so on the line above the entry, so the next reader does not have \
         to work it out.\n\n\
         RIGHT but not LEFT — a pinned receiver is gone. Delete the entry; a \
         list that describes code which no longer exists is worse than no \
         list.\n"
    );
}

/// Every `fn`-looking line in `src/` that sits *inside* another function's
/// body rather than opening a section of its own — the case
/// [`the_scanner_can_still_read_this_crate`]'s own doc comment names and
/// defers ("it also fails on a nested `fn`... the right moment to reread
/// this file"). This is that reread, done the way every other guard in this
/// file is done: not by loosening the equality into a floor (that would
/// blind it to the exact desync bugs it exists to catch — see that test's
/// comment on why equality, not a floor), and not by teaching [`functions`]
/// to give a nested `fn` a section of its own (wrong owner: reach inside a
/// nested `fn`/closure is reach its enclosing function took — see
/// [`functions`]'s own doc comment). Instead each nested declaration is
/// named, so the gap between a brace-blind per-line count and
/// [`functions`]'s section count is an audited fact, not a fudge factor.
///
/// Walks with the same depth tracking [`functions`] uses (so "inside" here
/// means what it means there), but records what [`functions`] *discards* —
/// a `fn`-looking line seen while already inside another — rather than what
/// it keeps. A name can repeat (`go` nested in two different enclosing
/// functions below), so this is a list, not a set: position, not identity,
/// is what makes each entry distinct.
fn nested_function_declarations() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for path in source_files() {
        let file = path
            .file_name()
            .expect("a walked file has a name")
            .to_string_lossy()
            .into_owned();
        let mut open = false;
        let mut depth: i32 = 0;
        for line in code_only(&path).lines() {
            if !open {
                if function_name(line).is_none() {
                    continue;
                }
                open = true;
                depth = 0;
            } else if let Some(name) = function_name(line) {
                out.push((file.clone(), name.to_owned()));
            }
            depth += i32::try_from(line.matches('{').count()).unwrap_or(i32::MAX);
            depth -= i32::try_from(line.matches('}').count()).unwrap_or(i32::MAX);
            if depth <= 0 && (line.contains('}') || line.trim_end().ends_with(';')) {
                open = false;
            }
        }
    }
    out
}

/// The exact set [`nested_function_declarations`] must find — pinned both
/// directions like every other list in this file: an entry here that the
/// walk stops finding is as much a lie as a nested `fn` the walk finds that
/// is not written down.
const NESTED_FUNCTION_DECLARATIONS: &[(&str, &str)] = &[
    // `TerminalLauncher::launch` on the unit test's local `OpenOnlyTerminal`
    // fake, an impl block inside the test body.
    ("cmdline.rs", "launch"),
    // Local `WindowResult` fixture builder scoped to the phase-rendering
    // regression test.
    ("lib.rs", "window"),
    // Local fold helper scoped inside `summarize_counterbalanced_pairs`,
    // where it derives one ratio while counterbalanced results are folded.
    ("copy_tree.rs", "ratio_for"),
    // `large_file_subset`'s recursive directory walk, folded into its
    // parent's section rather than pulled out as a free function — see
    // `functions`'s doc comment for why that is the right owner.
    ("copy_tree.rs", "go"),
    // `walk_relative`'s own recursive walk, same shape, a different
    // enclosing function — hence two entries under the same name.
    ("copy_tree.rs", "go"),
    // Local helper scoped inside the soak fixture-shape regression test.
    ("copy_tree.rs", "expected_large_shape"),
    // `disk_stats`'s Windows branch: `extern "system" { fn
    // GetDiskFreeSpaceExW(...); }` *declares*, never defines, a function
    // inside `disk_stats`'s body — a signature ending in `;`, the case
    // `functions`'s own doc comment already names ("a signature with no
    // body at all... ends at its semicolon"), just nested this time instead
    // of top-level.
    ("fixture.rs", "GetDiskFreeSpaceExW"),
];

/// The guard is only as good as the scan under it, so the scan is checked
/// against facts about this crate that a broken scanner could not reproduce.
///
/// Without this, every assertion above passes the day the section walk stops
/// matching anything: an empty set of reaching functions is indistinguishable
/// from a clean one, and a suite that stays green against a no-op is the
/// failure mode this whole file exists to prevent.
#[test]
fn the_scanner_can_still_read_this_crate() {
    let files = source_files();
    assert!(
        files.iter().any(|p| p.ends_with("lib.rs")),
        "the walk did not find src/lib.rs: {files:?}"
    );

    let pinned_nested: Vec<(String, String)> = NESTED_FUNCTION_DECLARATIONS
        .iter()
        .map(|(file, name)| ((*file).to_owned(), (*name).to_owned()))
        .collect();
    assert_eq!(
        nested_function_declarations(),
        pinned_nested,
        "\nevery `fn`-looking line nested inside another function's body, and \
         the exact set this file pins.\n\n\
         LEFT but not RIGHT — a new nested `fn` appeared. Name it above with \
         why it is nested rather than top-level, mirroring an existing entry.\n\n\
         RIGHT but not LEFT — a pinned nested `fn` is gone (or un-nested, and \
         so already counted by the section walk on its own). Delete the entry.\n"
    );

    let fns = functions();
    let declared: usize = files
        .iter()
        .map(|path| {
            code_only(path)
                .lines()
                .filter(|line| function_name(line).is_some())
                .count()
        })
        .sum::<usize>()
        // The count above is brace-blind by design — see the comment below
        // this is the whole reason it can catch a brace-depth desync at all
        // — so it counts a nested `fn` as if it were its own top-level
        // declaration. `functions` correctly folds each one into its
        // enclosing section instead (the right owner), so the two counts
        // are reconciled by this exact, audited subtraction rather than by
        // making either side depth-aware about the other.
        .saturating_sub(NESTED_FUNCTION_DECLARATIONS.len());
    assert!(
        declared >= 40,
        "only {declared} function declarations across {} files — the scanner \
         has stopped matching, and everything built on it is vacuous",
        files.len()
    );
    // Equality, not a floor. `functions` tracks brace depth through text, so
    // a `format!("{{")`, a `'}'` literal, or a string containing `//` that
    // `code_only` truncates would desync it and let one section swallow the
    // functions after it — attributing their calls to the wrong owner and
    // hiding the real one. A floor with headroom passes through several such
    // merges; this passes through none. Nested `fn`s are accounted for above
    // rather than by loosening this to a floor, so it stays exactly as
    // strict against the desync bugs it exists to catch.
    assert_eq!(
        fns.len(),
        declared,
        "the walk produced {} sections for {declared} declared functions: \
         brace counting has desynced and at least one section has swallowed \
         its neighbour, so every token in it is now attributed to the wrong \
         function",
        fns.len()
    );

    let body = |name: &str| -> String {
        fns.iter()
            .find(|(found, _)| found == name)
            .unwrap_or_else(|| panic!("{name} is gone; the scanner or the CLI moved under it"))
            .1
            .clone()
    };

    // Bodies, not just signatures…
    let write = body("lib.rs::run_write");
    assert!(
        write.contains("WriteOptions::default()"),
        "run_write's section is missing its body"
    );
    // …that stop at their closing brace instead of swallowing what follows…
    assert!(
        !write.contains("fn run_read"),
        "run_write's section ran on into the next function"
    );
    // …with comments genuinely stripped, or prose about a rule reads as a
    // breach of it.
    // `submit_delete`, not `run_delete`: 10.5 moved the body onto
    // `QueueSession` (and onto the wire's `JobSubmission` in place of
    // `quickthorn_ops::JobRequest`), leaving `run_delete` a one-line delegation with
    // no comment in it for the strip to prove itself against. The probe has to
    // point at code that still has both, or it stops checking anything.
    let delete = body("lib.rs::submit_delete");
    assert!(
        delete.contains("JobSubmission::Delete"),
        "submit_delete's section is missing its body"
    );
    assert!(
        !delete.contains("routinely"),
        "code_only left a comment behind in submit_delete"
    );

    // The detectors find what is there…
    assert_eq!(reach(&write), Some(CALLS), "run_write calls provider.write");
    assert_eq!(
        reach(&body("lib.rs::open_workspace_pair_with_drives")),
        Some(HANDS_ON),
        "open_workspace_pair_with_drives builds a MountTable for a Workspace"
    );
    assert_eq!(
        reach(&body("lib.rs::run_mkdir")),
        None,
        "run_mkdir goes through the engine and must look like it"
    );

    // …including violations this source does not contain, under receiver
    // names it has never seen.
    assert_eq!(
        reach(&normalize(
            "let (p, v) = resolve_write_target(path)?; p.mkdir(&v)"
        )),
        Some(CALLS),
        "a provider method must be caught whatever the receiver is called"
    );
    assert_eq!(
        reach(&normalize("let h = src_provider\n    .write(&v, opts)?;")),
        Some(CALLS),
        "a call split across lines, on a receiver named for what it is"
    );

    // …and do not flag the standard-library methods that share their names.
    assert_eq!(
        reach(&normalize("let n = input.read(&mut buf[..offer])?;")),
        None,
        "std::io::Read is not a provider"
    );
    assert_eq!(
        reach(&normalize("DriveCache::native().read()")),
        None,
        "the drive cache is not a provider"
    );
    assert_eq!(
        reach(&normalize("run_ls(provider, path, fixture, offset, len)")),
        None,
        "`--provider fake|local` is a CLI flag, not a VfsProvider"
    );
}
