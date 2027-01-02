//! Providers advertise how many items may run in parallel (`vfs-write`
//! ADDED "Providers advertise how many items may run in parallel";
//! `local-provider` ADDED "Local provider runs independent items in
//! parallel").
//!
//! `VfsProvider` is not `Sync`, so the shared conformance suite — which holds
//! a `Box<dyn VfsProvider>` per case — cannot hand one provider to several
//! threads. The concurrent-write obligation is therefore proved here, over
//! `Arc<dyn VfsProvider + Send + Sync>` providers, for `LocalProvider` and for
//! a `FakeVfs` configured wider than one.
//!
//! Every test owns a `TempDir` and removes it (`AGENTS.md`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::{Arc, Barrier};

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    Capabilities, FastCopyOptions, LocalProvider, MountTable, MountedProvider, StagingTag, VPath,
    VfsError, VfsProvider, WriteOptions,
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("test path parses")
}

/// A provider that declares nothing beyond its capabilities: it must inherit
/// the serial default.
struct Unspecified;

impl VfsProvider for Unspecified {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
}

/// Distinct, name-derived content for writer `index`, long enough that the
/// writers overlap in several chunks each.
fn payload(index: usize) -> Vec<u8> {
    (0..96 * 1024)
        .map(|offset| ((offset * 31 + index * 7 + index * index) % 251) as u8)
        .collect()
}

fn item_name(index: usize) -> String {
    format!("item-{index:02}.bin")
}

/// The staging tag the operation engine gives item `index` of job 1.
fn engine_tag(index: usize) -> StagingTag {
    StagingTag::new(format!("j1-i{index}")).expect("valid staging tag")
}

/// The options the operation engine opens a batched item's write with: its
/// own journaled staging tag, a proof requested, and no-replace publication
/// for a destination planned free.
fn engine_write_options(index: usize) -> WriteOptions {
    WriteOptions {
        staging_tag: Some(engine_tag(index)),
        require_proof: true,
        no_replace: true,
        direct_new_file: false,
    }
}

/// Run `width` writers against one directory at once — every handle is open
/// before any finishes, and the chunks interleave — then assert every
/// destination holds exactly its own content. Returns the names written.
fn concurrent_writes_publish(
    provider: &Arc<dyn VfsProvider + Send + Sync>,
    dir: &VPath,
    width: usize,
) -> BTreeSet<String> {
    concurrent_writes_publish_with(provider, dir, width, |_| WriteOptions::default())
}

/// [`concurrent_writes_publish`] with each writer's options chosen by
/// `options(index)`.
fn concurrent_writes_publish_with(
    provider: &Arc<dyn VfsProvider + Send + Sync>,
    dir: &VPath,
    width: usize,
    options: impl Fn(usize) -> WriteOptions + Sync,
) -> BTreeSet<String> {
    let opened = Arc::new(Barrier::new(width));
    let halfway = Arc::new(Barrier::new(width));
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..width)
            .map(|index| {
                let provider = Arc::clone(provider);
                let opened = Arc::clone(&opened);
                let halfway = Arc::clone(&halfway);
                let options = &options;
                let mut dest = dir.clone();
                dest.push(item_name(index).into());
                // Every worker reaches both barriers whatever happens, so a
                // provider that fails one writer fails the test instead of
                // leaving the others waiting forever.
                scope.spawn(move || -> Result<(), String> {
                    let content = payload(index);
                    let (first, second) = content.split_at(content.len() / 2);
                    let mut handle = provider.write(&dest, options(index));
                    opened.wait();
                    let first_half = match handle.as_mut() {
                        Ok(handle) => first
                            .chunks(8 * 1024)
                            .try_for_each(|chunk| handle.write_all(chunk)),
                        Err(_) => Ok(()),
                    };
                    halfway.wait();
                    let handle = handle.map_err(|err| format!("open {}: {err}", dest.display()))?;
                    first_half.map_err(|err| format!("write {}: {err}", dest.display()))?;
                    let mut handle = handle;
                    second
                        .chunks(8 * 1024)
                        .try_for_each(|chunk| handle.write_all(chunk))
                        .and_then(|()| handle.finish())
                        .map_err(|err| format!("publish {}: {err}", dest.display()))
                })
            })
            .collect();
        let failures: Vec<String> = workers
            .into_iter()
            .filter_map(|worker| worker.join().expect("writer thread").err())
            .collect();
        assert!(
            failures.is_empty(),
            "every concurrent write must publish: {failures:?}"
        );
    });

    let mut names = BTreeSet::new();
    for index in 0..width {
        let mut dest = dir.clone();
        dest.push(item_name(index).into());
        let got = provider
            .read(&dest)
            .and_then(|mut handle| handle.read_to_end())
            .expect("read back a published destination");
        assert_eq!(
            got,
            payload(index),
            "{} must hold exactly its own writer's bytes",
            dest.display()
        );
        names.insert(item_name(index));
    }
    names
}

#[test]
fn an_unspecified_provider_stays_serial() {
    let provider = Unspecified;
    assert_eq!(provider.parallel_items(), 1);
    assert_eq!(provider.parallel_items_between(&vp("/a"), &vp("/b")), 1);
}

#[test]
fn local_provider_reports_more_than_one() {
    let root = tempfile::tempdir().expect("tempdir");
    let local = LocalProvider::new(root.path().to_path_buf());
    assert!(
        local.parallel_items() > 1,
        "LocalProvider must advertise parallel items, got {}",
        local.parallel_items()
    );
    assert_eq!(
        local.parallel_items_between(&vp("/a"), &vp("/b")),
        local.parallel_items(),
        "a single-backend provider answers the pair with its own width"
    );
}

#[test]
fn fake_vfs_is_serial_by_default_and_configurable() {
    assert_eq!(FakeVfs::empty().parallel_items(), 1);
    assert_eq!(FakeVfs::builder().build().parallel_items(), 1);
    assert_eq!(
        FakeVfs::builder()
            .parallel_items(5)
            .build()
            .parallel_items(),
        5
    );
    assert_eq!(FakeVfs::empty().with_parallel_items(3).parallel_items(), 3);
    assert_eq!(
        FakeVfs::builder()
            .parallel_items(4)
            .build()
            .parallel_items_between(&vp("/a"), &vp("/b")),
        4
    );
}

#[test]
fn mounted_provider_reports_the_smaller_constituent_for_a_pair() {
    // Not a `LocalProvider`: its width follows the computer's processor count.
    let wide: Arc<dyn VfsProvider + Send + Sync> =
        Arc::new(FakeVfs::builder().parallel_items(5).build());
    let serial: Arc<dyn VfsProvider + Send + Sync> = Arc::new(FakeVfs::empty());
    let three: Arc<dyn VfsProvider + Send + Sync> =
        Arc::new(FakeVfs::builder().parallel_items(3).build());
    let (w_wide, w_serial, w_three) = (
        wide.parallel_items(),
        serial.parallel_items(),
        three.parallel_items(),
    );
    // The fixture must discriminate min from max and from "source wins" /
    // "destination wins".
    assert!(
        w_serial < w_three && w_three < w_wide,
        "{w_serial} {w_three} {w_wide}"
    );

    let mut table = MountTable::new();
    table.mount(vp("/L"), Arc::clone(&wide));
    table.mount(vp("/S"), Arc::clone(&serial));
    table.mount(vp("/T"), Arc::clone(&three));
    let mounted = MountedProvider::new(table);
    let provider = mounted.as_provider();

    let between = |src: &str, dst: &str| provider.parallel_items_between(&vp(src), &vp(dst));
    assert_eq!(
        between("/L/a", "/L/b"),
        w_wide,
        "both ends on the wide mount"
    );
    assert_eq!(between("/L/a", "/S/b"), w_wide.min(w_serial));
    assert_eq!(between("/S/a", "/L/b"), w_serial.min(w_wide));
    assert_eq!(between("/L/a", "/T/b"), w_wide.min(w_three));
    assert_eq!(between("/T/a", "/L/b"), w_three.min(w_wide));
    assert_eq!(between("/T/a", "/T/b"), w_three);
    assert_eq!(
        between("/nowhere/a", "/L/b"),
        1,
        "an unresolved end is serial"
    );
    assert_eq!(
        between("/L/a", "/nowhere/b"),
        1,
        "an unresolved end is serial"
    );

    assert_eq!(
        provider.parallel_items(),
        w_wide.min(w_serial).min(w_three),
        "the pathless answer is the conservative minimum over every mount"
    );

    let mut wide_only = MountTable::new();
    wide_only.mount(vp("/L"), Arc::clone(&wide));
    wide_only.mount(vp("/T"), Arc::clone(&three));
    assert_eq!(
        MountedProvider::new(wide_only).parallel_items(),
        w_wide.min(w_three)
    );

    assert_eq!(
        MountedProvider::new(MountTable::new()).parallel_items(),
        1,
        "an empty mount table is serial"
    );
}

#[test]
fn local_concurrent_writes_to_one_directory_all_publish_without_staging() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(root.path().join("dir")).expect("fixture dir");
    let provider: Arc<dyn VfsProvider + Send + Sync> =
        Arc::new(LocalProvider::new(root.path().to_path_buf()));
    let width = provider.parallel_items();
    assert!(
        width > 1,
        "LocalProvider must report width > 1, got {width}"
    );

    let written = concurrent_writes_publish(&provider, &vp("/dir"), width);
    assert_eq!(written.len(), width);

    // Out of band: the OS directory holds the published names and nothing
    // else — no staging artefact survived any of the concurrent publishes.
    let on_disk: BTreeSet<String> = std::fs::read_dir(root.path().join("dir"))
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .into_string()
                .expect("utf-8 name")
        })
        .collect();
    assert_eq!(on_disk, written, "no staging artefact may survive");
}

#[test]
fn fake_vfs_configured_wide_satisfies_concurrent_writes_to_one_directory() {
    let fake = Arc::new(FakeVfs::builder().dir("/dir").parallel_items(4).build());
    let provider: Arc<dyn VfsProvider + Send + Sync> = fake.clone();
    let width = provider.parallel_items();
    assert!(
        width > 1,
        "configured FakeVfs must report width > 1, got {width}"
    );

    let written = concurrent_writes_publish(&provider, &vp("/dir"), width);

    let snapshot = fake.inspect(&vp("/dir")).expect("inspect");
    let published: BTreeSet<String> = snapshot.names().into_iter().collect();
    assert_eq!(published, written);
    assert!(snapshot.staged.is_empty(), "staged: {:?}", snapshot.staged);
    assert_eq!(fake.in_flight_writes(), 0);
}

/// Names directly in `dir` on disk, out of band.
fn names_on_disk(dir: &std::path::Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .into_string()
                .expect("utf-8 name")
        })
        .collect()
}

/// The engine's real streaming write path — journaled staging tag, proof,
/// no-replace publication — holds under concurrent writes into one
/// directory.
#[test]
fn local_concurrent_no_replace_writes_with_engine_options_all_publish_without_staging() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(root.path().join("dir")).expect("fixture dir");
    let provider: Arc<dyn VfsProvider + Send + Sync> =
        Arc::new(LocalProvider::new(root.path().to_path_buf()));
    let width = provider.parallel_items();
    assert!(
        width > 1,
        "LocalProvider must report width > 1, got {width}"
    );

    let written =
        concurrent_writes_publish_with(&provider, &vp("/dir"), width, engine_write_options);
    assert_eq!(written.len(), width);
    assert_eq!(
        names_on_disk(&root.path().join("dir")),
        written,
        "no staging artefact may survive"
    );
}

#[test]
fn fake_vfs_concurrent_no_replace_writes_with_engine_options_all_publish() {
    let fake = Arc::new(FakeVfs::builder().dir("/dir").parallel_items(4).build());
    let provider: Arc<dyn VfsProvider + Send + Sync> = fake.clone();
    let width = provider.parallel_items();
    let written =
        concurrent_writes_publish_with(&provider, &vp("/dir"), width, engine_write_options);
    let snapshot = fake.inspect(&vp("/dir")).expect("inspect");
    let published: BTreeSet<String> = snapshot.names().into_iter().collect();
    assert_eq!(published, written);
    assert!(snapshot.staged.is_empty(), "staged: {:?}", snapshot.staged);
    assert_eq!(fake.in_flight_writes(), 0);
}

/// The engine's real fast-copy path — no-replace, journaled staging tag —
/// run by `width` threads into one directory at once. One destination is
/// occupied before the copies start: its copy is refused with the occupant
/// untouched while every other copy publishes, and nothing staged survives.
#[test]
fn local_concurrent_no_replace_fast_copies_publish_and_refuse_only_the_occupied_destination() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(root.path().join("src")).expect("src dir");
    std::fs::create_dir(root.path().join("dir")).expect("dst dir");
    let provider: Arc<dyn VfsProvider + Send + Sync> =
        Arc::new(LocalProvider::new(root.path().to_path_buf()));
    let width = provider.parallel_items();
    assert!(
        width > 1,
        "LocalProvider must report width > 1, got {width}"
    );
    for index in 0..width {
        std::fs::write(
            root.path().join("src").join(item_name(index)),
            payload(index),
        )
        .expect("source file");
    }
    let occupied = width / 2;
    let occupant = b"already here".to_vec();
    std::fs::write(root.path().join("dir").join(item_name(occupied)), &occupant).expect("occupant");

    let start = Barrier::new(width);
    let outcomes: Vec<Result<u64, VfsError>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..width)
            .map(|index| {
                let provider = Arc::clone(&provider);
                let start = &start;
                scope.spawn(move || {
                    let source = vp(&format!("/src/{}", item_name(index)));
                    let dest = vp(&format!("/dir/{}", item_name(index)));
                    start.wait();
                    provider
                        .fast_copy(
                            &source,
                            &dest,
                            FastCopyOptions {
                                staging_tag: Some(engine_tag(index)),
                                require_proof: false,
                                no_replace: true,
                                direct_new_file: false,
                                source_stays: false,
                            },
                            &mut |_| true,
                        )
                        .map(|report| report.bytes_copied)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("copy thread"))
            .collect()
    });

    for (index, outcome) in outcomes.iter().enumerate() {
        let on_disk = std::fs::read(root.path().join("dir").join(item_name(index)))
            .expect("destination exists");
        if index == occupied {
            assert!(
                matches!(outcome, Err(VfsError::AlreadyExists { .. })),
                "the occupied destination is refused: {outcome:?}"
            );
            assert_eq!(on_disk, occupant, "the occupant is untouched");
        } else {
            assert_eq!(
                outcome.as_ref().ok(),
                Some(&(payload(index).len() as u64)),
                "copy {index} publishes: {outcome:?}"
            );
            assert_eq!(
                on_disk,
                payload(index),
                "{} holds its own bytes",
                item_name(index)
            );
        }
    }
    let expected: BTreeSet<String> = (0..width).map(item_name).collect();
    assert_eq!(
        names_on_disk(&root.path().join("dir")),
        expected,
        "no staging artefact may survive"
    );
}
