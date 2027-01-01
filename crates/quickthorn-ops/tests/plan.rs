//! The pre-scan, against an in-memory filesystem.
//!
//! Ordering is asserted **structurally** — "every directory's item precedes
//! every item beneath it" — rather than against a hand-written expected list.
//! A literal list pins one traversal order and fails when the walk changes for
//! a reason that does not matter, while quietly saying nothing about the
//! property that does: a provider cannot write into a directory that does not
//! exist yet, or remove one that still has entries.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_ops::{ConflictPolicy, ItemAction, JobRequest, JobSpec, OpsError, Plan, PlanItem};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{FileType, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn plan_for(vfs: &FakeVfs, request: JobRequest) -> Plan {
    quickthorn_ops::scan(vfs, &JobSpec::new(request, ConflictPolicy::Fail))
        .expect("scan must succeed")
}

fn targets(plan: &Plan) -> Vec<String> {
    plan.items()
        .iter()
        .map(|item| item.target().display())
        .collect()
}

/// True when `parent` is a proper path-prefix of `child`, compared segment by
/// segment so that `/a` is a prefix of `/a/b` and not of `/ab`.
fn is_under(parent: &VPath, child: &VPath) -> bool {
    let (p, c) = (parent.segments(), child.segments());
    c.len() > p.len() && c[..p.len()] == *p
}

/// Every directory this plan creates must appear before anything that lands
/// inside it — the property `operation-engine` requires and the only ordering
/// a provider can actually execute.
fn assert_parents_precede_children(plan: &Plan) {
    let items = plan.items();
    for (i, dir) in items.iter().enumerate() {
        if !dir.action().makes_directory() {
            continue;
        }
        for (j, other) in items.iter().enumerate() {
            if is_under(dir.target(), other.target()) {
                assert!(
                    j > i,
                    "{} lands inside {} but is planned before it (positions {j} and {i})",
                    other.target().display(),
                    dir.target().display()
                );
            }
        }
    }
}

/// The inverse, for a delete: nothing may be removed after the directory that
/// contains it, or the provider is asked to remove a populated directory.
fn assert_children_precede_parents(plan: &Plan) {
    let items = plan.items();
    for (i, dir) in items.iter().enumerate() {
        for (j, other) in items.iter().enumerate() {
            if is_under(dir.target(), other.target()) {
                assert!(
                    j < i,
                    "{} lives inside {} but is removed after it (positions {j} and {i})",
                    other.target().display(),
                    dir.target().display()
                );
            }
        }
    }
}

fn tree() -> FakeVfs {
    FakeVfs::builder()
        .dir("/src")
        .dir("/src/nested")
        .dir("/src/nested/deeper")
        .file("/src/a.txt", 100)
        .file("/src/nested/b.txt", 250)
        .file("/src/nested/deeper/c.txt", 30)
        .dir("/dst")
        .build()
}

// ------------------------------------------------------------------ copy ---

#[test]
fn a_nested_tree_copies_in_an_order_a_provider_can_execute() {
    let plan = plan_for(
        &tree(),
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
    );

    assert_parents_precede_children(&plan);
    let mut names = targets(&plan);
    names.sort();
    assert_eq!(
        names,
        vec![
            "/dst/src",
            "/dst/src/a.txt",
            "/dst/src/nested",
            "/dst/src/nested/b.txt",
            "/dst/src/nested/deeper",
            "/dst/src/nested/deeper/c.txt",
        ],
        "the plan must reproduce the whole tree under the destination"
    );
}

#[test]
fn a_copy_plan_carries_the_sources_and_the_byte_total() {
    let plan = plan_for(
        &tree(),
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
    );

    assert_eq!(plan.item_count(), 6);
    assert_eq!(plan.total_bytes(), 380, "100 + 250 + 30, directories are 0");

    let copied: Vec<(String, String)> = plan
        .items()
        .iter()
        .filter(|item| item.action() == ItemAction::CopyFile)
        .map(|item| {
            (
                item.source().expect("a copy has a source").display(),
                item.target().display(),
            )
        })
        .collect();
    assert!(
        copied.contains(&(
            "/src/nested/b.txt".to_owned(),
            "/dst/src/nested/b.txt".to_owned()
        )),
        "a nested file must keep its relative position, got {copied:?}"
    );
}

/// Selecting three hundred entries and pressing copy is one job.
#[test]
fn several_sources_produce_one_plan_covering_all_of_them() {
    let vfs = FakeVfs::builder()
        .file("/a.txt", 1)
        .file("/b.txt", 2)
        .file("/c.txt", 4)
        .dir("/dst")
        .build();

    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/a.txt"), vp("/b.txt"), vp("/c.txt")],
            destination: vp("/dst"),
        },
    );

    assert_eq!(plan.item_count(), 3);
    assert_eq!(plan.total_bytes(), 7);
}

// ------------------------------------------------------------ collisions ---

#[test]
fn collisions_are_known_before_any_byte_is_written() {
    let vfs = FakeVfs::builder()
        .file("/a.txt", 10)
        .file("/b.txt", 10)
        .file("/c.txt", 10)
        .dir("/dst")
        .file_with_content("/dst/a.txt", b"already here".to_vec())
        .file("/dst/c.txt", 4096)
        .build();

    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/a.txt"), vp("/b.txt"), vp("/c.txt")],
            destination: vp("/dst"),
        },
    );

    let collided: Vec<String> = plan.collisions().map(|i| i.target().display()).collect();
    assert_eq!(collided, vec!["/dst/a.txt", "/dst/c.txt"]);
}

/// A conflict decision depends on what is in the way — replacing a file and
/// replacing a directory are not the same choice — so the plan carries it.
#[test]
fn a_collision_describes_what_is_already_there() {
    let vfs = FakeVfs::builder()
        .file("/a.txt", 10)
        .dir("/dst")
        .file("/dst/a.txt", 4096)
        .build();

    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/a.txt")],
            destination: vp("/dst"),
        },
    );

    let collision = plan.items()[0]
        .collision()
        .expect("the destination is occupied");
    assert_eq!(collision.existing, FileType::File);
    assert_eq!(collision.size, 4096);
}

#[test]
fn a_free_destination_records_no_collision() {
    let vfs = FakeVfs::builder().file("/a.txt", 10).dir("/dst").build();
    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/a.txt")],
            destination: vp("/dst"),
        },
    );
    assert_eq!(plan.collisions().count(), 0);
}

// ---------------------------------------------------------------- delete ---

#[test]
fn a_recursive_delete_removes_children_before_the_directories_holding_them() {
    let plan = plan_for(
        &tree(),
        JobRequest::Delete {
            targets: vec![vp("/src")],
            recursive: true,
        },
    );

    assert_children_precede_parents(&plan);
    assert_eq!(plan.item_count(), 6);
    assert_eq!(
        plan.items().last().expect("non-empty").target().display(),
        "/src",
        "the directory the user named must be the last thing removed"
    );
    assert!(plan
        .items()
        .iter()
        .all(|item| item.action() == ItemAction::Remove));
}

/// A non-recursive delete plans exactly one item and lets the provider refuse
/// it. Removing nothing is the outcome either way, and one decision point
/// beats two that must agree.
#[test]
fn a_non_recursive_delete_plans_a_single_item_even_for_a_populated_directory() {
    let plan = plan_for(
        &tree(),
        JobRequest::Delete {
            targets: vec![vp("/src")],
            recursive: false,
        },
    );

    assert_eq!(plan.item_count(), 1);
    assert_eq!(plan.items()[0].target().display(), "/src");
}

// ----------------------------------------------------------------- trash ---

/// Trash is thin: one plan item per listed target, never a recursive walk.
/// Byte progress is zero — item counts drive the strip.
#[test]
fn a_trash_job_plans_one_item_per_target_with_no_byte_progress() {
    let plan = plan_for(
        &tree(),
        JobRequest::Trash {
            targets: vec![vp("/src/a.txt"), vp("/src/nested")],
        },
    );

    assert_eq!(plan.item_count(), 2);
    assert_eq!(plan.total_bytes(), 0);
    assert_eq!(
        targets(&plan),
        vec!["/src/a.txt".to_owned(), "/src/nested".to_owned()]
    );
    assert!(plan
        .items()
        .iter()
        .all(|item| item.action() == ItemAction::Trash && item.bytes() == 0));
}

/// Unlike Delete, a directory target is still one item — the OS trash takes
/// the whole tree as a unit.
#[test]
fn a_trash_of_a_directory_does_not_recurse_into_children() {
    let plan = plan_for(
        &tree(),
        JobRequest::Trash {
            targets: vec![vp("/src")],
        },
    );

    assert_eq!(plan.item_count(), 1);
    assert_eq!(plan.items()[0].target().display(), "/src");
    assert_eq!(plan.items()[0].action(), ItemAction::Trash);
}

#[test]
fn a_missing_trash_target_is_a_scan_error_not_a_plan_item() {
    let plan = plan_for(
        &tree(),
        JobRequest::Trash {
            targets: vec![vp("/no-such")],
        },
    );
    assert_eq!(plan.item_count(), 0);
    assert_eq!(plan.scan_errors().len(), 1);
    assert_eq!(plan.scan_errors()[0].path.display(), "/no-such");
}

// ------------------------------------------------------------------ move ---

/// A move may well be a rename, so the scan does not walk the tree it is
/// about to move. Discovering that a hundred thousand entries are moving three
/// bytes sideways would cost more than the move.
#[test]
fn a_move_is_planned_shallowly_as_one_item_per_source() {
    let plan = plan_for(
        &tree(),
        JobRequest::Move {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
    );

    assert_eq!(plan.item_count(), 1);
    let item = &plan.items()[0];
    assert_eq!(item.action(), ItemAction::MoveEntry);
    assert_eq!(
        item.source().expect("a move has a source").display(),
        "/src"
    );
    assert_eq!(item.target().display(), "/dst/src");
}

#[test]
fn a_rename_plans_one_move_to_the_full_destination_path() {
    let plan = plan_for(
        &tree(),
        JobRequest::Rename {
            from: vp("/src/a.txt"),
            to: vp("/src/renamed.txt"),
        },
    );

    assert_eq!(plan.item_count(), 1);
    let item = &plan.items()[0];
    assert_eq!(item.action(), ItemAction::MoveEntry);
    assert_eq!(item.target().display(), "/src/renamed.txt");
    assert_eq!(item.bytes(), 100);
}

#[test]
fn a_rename_onto_an_existing_path_records_the_collision() {
    let plan = plan_for(
        &tree(),
        JobRequest::Rename {
            from: vp("/src/a.txt"),
            to: vp("/src/nested/b.txt"),
        },
    );
    assert_eq!(plan.collisions().count(), 1);
}

#[test]
fn mkdir_plans_one_create_and_notices_an_occupied_path() {
    let free = plan_for(
        &tree(),
        JobRequest::Mkdir {
            path: vp("/dst/new"),
        },
    );
    assert_eq!(free.item_count(), 1);
    assert_eq!(
        free.items()[0].action(),
        ItemAction::CreateDir,
        "an explicit new-directory job must refuse a name already taken, so it          is a create rather than an ensure"
    );
    assert_eq!(free.collisions().count(), 0);

    let taken = plan_for(&tree(), JobRequest::Mkdir { path: vp("/src") });
    assert_eq!(taken.collisions().count(), 1);
}

#[test]
fn create_file_plans_one_item_and_notices_an_occupied_path() {
    let free = plan_for(
        &tree(),
        JobRequest::CreateFile {
            path: vp("/dst/new.txt"),
        },
    );
    assert_eq!(free.item_count(), 1);
    assert_eq!(
        free.items()[0].action(),
        ItemAction::CreateFile,
        "create-file is one empty-file item, not a directory create"
    );
    assert_eq!(free.items()[0].target().display(), "/dst/new.txt");
    assert_eq!(free.collisions().count(), 0);

    let taken = plan_for(
        &tree(),
        JobRequest::CreateFile {
            path: vp("/src/a.txt"),
        },
    );
    assert_eq!(taken.collisions().count(), 1);
}

// ------------------------------------------------- requests that mean nothing ---

#[test]
fn a_request_with_no_sources_is_refused_before_anything_is_queued() {
    let vfs = tree();
    for request in [
        JobRequest::Copy {
            sources: Vec::new(),
            destination: vp("/dst"),
        },
        JobRequest::Move {
            sources: Vec::new(),
            destination: vp("/dst"),
        },
        JobRequest::Delete {
            targets: Vec::new(),
            recursive: true,
        },
        JobRequest::Trash {
            targets: Vec::new(),
        },
        JobRequest::Pack {
            sources: Vec::new(),
            destination: vp("/dst/out.zip"),
        },
    ] {
        let verb = request.verb();
        let err = quickthorn_ops::scan(&vfs, &JobSpec::new(request, ConflictPolicy::Fail))
            .expect_err("an empty source list cannot mean anything");
        assert!(
            matches!(err, OpsError::InvalidRequest { .. }),
            "{verb}: expected InvalidRequest, got {err:?}"
        );
    }
}

#[test]
fn a_destination_that_is_not_a_directory_is_refused_with_its_name() {
    let err = quickthorn_ops::scan(
        &tree(),
        &JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/a.txt")],
                destination: vp("/src/nested/b.txt"),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect_err("a file is not a destination");

    let OpsError::InvalidRequest { message } = err else {
        panic!("expected InvalidRequest");
    };
    assert!(
        message.contains("/src/nested/b.txt") && message.contains("not a directory"),
        "the message must name the offending path, got {message}"
    );
}

#[test]
fn a_destination_that_does_not_exist_is_refused_rather_than_created() {
    let err = quickthorn_ops::scan(
        &tree(),
        &JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/a.txt")],
                destination: vp("/nowhere"),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect_err("a missing destination cannot be copied into");
    assert!(matches!(err, OpsError::InvalidRequest { .. }));
}

// ------------------------------------------------------------ scan errors ---

/// One unreadable source must not abandon the rest of the job, and must not
/// vanish either — a job that silently copies less than it was asked to and
/// reports success is the worse of the two failures.
#[test]
fn a_missing_source_is_recorded_and_the_others_are_still_planned() {
    let vfs = FakeVfs::builder()
        .file("/a.txt", 10)
        .file("/c.txt", 20)
        .dir("/dst")
        .build();

    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/a.txt"), vp("/gone.txt"), vp("/c.txt")],
            destination: vp("/dst"),
        },
    );

    assert_eq!(plan.item_count(), 2, "the two readable sources are planned");
    let recorded: Vec<String> = plan
        .scan_errors()
        .iter()
        .map(|err| err.path.display())
        .collect();
    assert_eq!(recorded, vec!["/gone.txt"]);
}

#[test]
fn a_subdirectory_that_cannot_be_listed_is_recorded_and_the_rest_survives() {
    let vfs = tree();
    vfs.schedule(
        FaultRule::fail(
            OpKind::List,
            VfsError::Io {
                message: "permission denied listing /src/nested".to_owned(),
            },
        )
        .on_path(&vp("/src/nested")),
    );

    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
    );

    let recorded: Vec<String> = plan
        .scan_errors()
        .iter()
        .map(|err| err.path.display())
        .collect();
    assert_eq!(recorded, vec!["/src/nested"]);
    assert!(
        targets(&plan).contains(&"/dst/src/a.txt".to_owned()),
        "the readable part of the tree must still be planned, got {:?}",
        targets(&plan)
    );
    assert!(
        !targets(&plan).contains(&"/dst/src/nested/b.txt".to_owned()),
        "nothing beneath the unreadable directory can be planned"
    );
}

// ------------------------------------------------------------ determinism ---

/// A plan that permutes between runs makes every downstream assertion about
/// item order untestable, and `read_dir` order is stable on no filesystem.
#[test]
fn scanning_the_same_tree_twice_produces_the_identical_plan() {
    let request = || JobRequest::Copy {
        sources: vec![vp("/src")],
        destination: vp("/dst"),
    };
    let first = targets(&plan_for(&tree(), request()));
    let second = targets(&plan_for(&tree(), request()));
    assert_eq!(first, second);
}

/// A provider that lists a directory backwards.
///
/// `FakeVfs` happens to yield entries already ordered, so scanning through it
/// cannot tell a scan that sorts from one that does not — the determinism test
/// above passes either way, which mutation testing caught. Real `read_dir`
/// order is arbitrary and platform-dependent, and asserting against it would
/// be a test that passes or fails by filesystem. So the disorder is supplied
/// deliberately, in the one shape guaranteed to differ from sorted order.
struct ReversedListing(FakeVfs);

impl VfsProvider for ReversedListing {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.0.capabilities()
        }
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.0.metadata(path)
    }

    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        let mut entries: Vec<_> = self.0.list(path, opts)?.collect::<Result<_, _>>()?;
        entries.reverse();
        Ok(quickthorn_vfs::ListingStream::from_entries(entries))
    }
}

#[test]
fn a_plan_is_ordered_by_name_whatever_order_the_provider_lists_in() {
    let vfs = ReversedListing(
        FakeVfs::builder()
            .dir("/src")
            .file("/src/a.txt", 1)
            .file("/src/m.txt", 1)
            .file("/src/z.txt", 1)
            .dir("/dst")
            .build(),
    );

    let plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("scan");

    let files: Vec<String> = plan
        .items()
        .iter()
        .filter(|item| item.action() == ItemAction::CopyFile)
        .map(|item| item.target().display())
        .collect();
    assert_eq!(
        files,
        vec!["/dst/src/a.txt", "/dst/src/m.txt", "/dst/src/z.txt"],
        "the scan imposes its own order, so a plan does not inherit whatever \
         order the filesystem happened to hand back"
    );
}

/// The runner needs a source for exactly the actions that read one.
#[test]
fn every_planned_item_agrees_with_its_action_about_carrying_a_source() {
    let plans = [
        plan_for(
            &tree(),
            JobRequest::Copy {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
        ),
        plan_for(
            &tree(),
            JobRequest::Delete {
                targets: vec![vp("/src")],
                recursive: true,
            },
        ),
        plan_for(
            &tree(),
            JobRequest::Move {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
        ),
    ];
    for plan in &plans {
        for item in plan.items() {
            assert_eq!(
                item.source().is_some(),
                item.action().has_source(),
                "{:?} at {} disagrees with its action",
                item.action(),
                item.target().display()
            );
        }
    }
}

/// `PlanItem` is constructible from outside the crate, so the invariant the
/// constructors enforce is worth stating where a downstream caller can see it.
#[test]
fn a_plan_built_by_hand_still_sums_and_counts() {
    let plan = Plan::new(
        vec![
            PlanItem::create_dir(vp("/d")),
            PlanItem::copy_file(vp("/a"), vp("/d/a"), 5),
        ],
        Vec::new(),
    );
    assert_eq!(plan.item_count(), 2);
    assert_eq!(plan.total_bytes(), 5);
}

// ------------------------------------------- the error paths per request kind ---

/// Every request kind records a missing source rather than raising, so one bad
/// path in a batch never costs the batch.
#[test]
fn a_missing_source_is_recorded_for_every_request_kind() {
    let vfs = tree();
    let cases = [
        (
            "rename",
            JobRequest::Rename {
                from: vp("/gone.txt"),
                to: vp("/dst/gone.txt"),
            },
        ),
        (
            "move",
            JobRequest::Move {
                sources: vec![vp("/gone.txt")],
                destination: vp("/dst"),
            },
        ),
        (
            "delete",
            JobRequest::Delete {
                targets: vec![vp("/gone.txt")],
                recursive: true,
            },
        ),
    ];
    for (verb, request) in cases {
        let plan = plan_for(&vfs, request);
        assert_eq!(plan.item_count(), 0, "{verb} planned work it cannot do");
        let recorded: Vec<String> = plan
            .scan_errors()
            .iter()
            .map(|err| err.path.display())
            .collect();
        assert_eq!(recorded, vec!["/gone.txt"], "{verb} must record the miss");
    }
}

/// The provider root has no last segment, so there is no name to give it at a
/// destination. Recorded rather than silently producing a plan that would
/// overwrite the destination directory itself.
#[test]
fn copying_or_moving_the_provider_root_by_name_is_recorded_not_planned() {
    let vfs = tree();
    for request in [
        JobRequest::Copy {
            sources: vec![vp("/")],
            destination: vp("/dst"),
        },
        JobRequest::Move {
            sources: vec![vp("/")],
            destination: vp("/dst"),
        },
    ] {
        let verb = request.verb();
        let plan = plan_for(&vfs, request);
        assert_eq!(
            plan.item_count(),
            0,
            "{verb} planned something for the root"
        );
        assert_eq!(plan.scan_errors().len(), 1, "{verb} must say why");
        assert_eq!(plan.scan_errors()[0].path.display(), "/");
    }
}

/// A provider whose listing stream yields an error partway through.
///
/// `FakeVfs`'s list fault fails the whole call, which is a different shape: a
/// real directory can hand back three good entries and then fail to stat the
/// fourth. The scan has to keep the three.
struct FailsOneEntry(FakeVfs);

impl VfsProvider for FailsOneEntry {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.0.capabilities()
        }
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.0.metadata(path)
    }

    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        let mut results: Vec<Result<quickthorn_vfs::DirEntry, VfsError>> =
            self.0.list(path, opts)?.collect();
        results.push(Err(VfsError::Io {
            message: "one entry could not be stat-ed".to_owned(),
        }));
        Ok(quickthorn_vfs::ListingStream::from_results(results))
    }
}

#[test]
fn one_unreadable_entry_does_not_cost_the_rest_of_the_directory() {
    let vfs = FailsOneEntry(
        FakeVfs::builder()
            .dir("/src")
            .file("/src/a.txt", 1)
            .file("/src/b.txt", 2)
            .dir("/dst")
            .build(),
    );

    let plan = quickthorn_ops::scan(
        &vfs,
        &JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ),
    )
    .expect("scan");

    assert_eq!(
        plan.scan_errors().len(),
        1,
        "the failed entry is recorded once, naming the directory it was in"
    );
    assert_eq!(plan.scan_errors()[0].path.display(), "/src");
    let mut planned = targets(&plan);
    planned.sort();
    assert_eq!(
        planned,
        vec!["/dst/src", "/dst/src/a.txt", "/dst/src/b.txt"],
        "the entries that did read must still be planned"
    );
}

// ------------------------------------------------ large-selection cost ---

/// Counts `metadata` calls: a zero-length delay changes nothing but is seen.
fn count_metadata(vfs: &FakeVfs) -> impl Fn() -> u64 + '_ {
    vfs.schedule(FaultRule::delay(
        OpKind::Metadata,
        std::time::Duration::ZERO,
    ));
    move || {
        vfs.fault_reports()
            .iter()
            .map(|report| report.calls_seen)
            .sum()
    }
}

/// Regression: copying 135k marked files spent ~30 s "Preparing" because the
/// scan stat'ed every source and probed every target — two stats per file.
/// A large flat selection answers both from one listing per directory.
#[test]
fn a_large_flat_selection_is_planned_from_listings_not_per_file_stats() {
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .file("/dst/f0007.txt", 3);
    for i in 0..200 {
        builder = builder.file(&format!("/src/f{i:04}.txt"), 10 + i);
    }
    let vfs = builder.build();
    let sources: Vec<VPath> = (0..200).map(|i| vp(&format!("/src/f{i:04}.txt"))).collect();
    let calls = count_metadata(&vfs);

    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources,
            destination: vp("/dst"),
        },
    );

    assert!(
        calls() <= 2,
        "a 200-file selection must not stat per file; saw {} metadata calls",
        calls()
    );
    assert_eq!(plan.items().len(), 200);
    assert_eq!(plan.items()[42].bytes(), 52, "sizes come from the listing");
    let collided: Vec<String> = plan
        .items()
        .iter()
        .filter(|item| item.collision().is_some())
        .map(|item| item.target().display())
        .collect();
    assert_eq!(
        collided,
        vec!["/dst/f0007.txt"],
        "the occupant is still found"
    );
}

/// Regression: moving a large flat selection sat in "Preparing" for ages —
/// the move scan never got the copy scan's listing batch.
#[test]
fn a_large_flat_move_is_planned_from_listings_not_per_file_stats() {
    let mut builder = FakeVfs::builder()
        .dir("/src")
        .dir("/dst")
        .file("/dst/f0007.txt", 3);
    for i in 0..200 {
        builder = builder.file(&format!("/src/f{i:04}.txt"), 10 + i);
    }
    let vfs = builder.build();
    let sources: Vec<VPath> = (0..200).map(|i| vp(&format!("/src/f{i:04}.txt"))).collect();
    let calls = count_metadata(&vfs);

    let plan = plan_for(
        &vfs,
        JobRequest::Move {
            sources,
            destination: vp("/dst"),
        },
    );

    assert!(calls() <= 2, "saw {} metadata calls", calls());
    assert_eq!(plan.items().len(), 200);
    assert_eq!(plan.items()[42].bytes(), 52);
    let collided: Vec<String> = plan
        .items()
        .iter()
        .filter(|item| item.collision().is_some())
        .map(|item| item.target().display())
        .collect();
    assert_eq!(collided, vec!["/dst/f0007.txt"]);
}

/// Nothing can already sit inside a directory the copy is about to create, so
/// its subtree is planned without a collision probe per entry.
#[test]
fn a_tree_copied_into_a_fresh_folder_skips_per_entry_collision_probes() {
    let mut builder = FakeVfs::builder().dir("/src").dir("/src/tree").dir("/dst");
    for i in 0..100 {
        builder = builder.file(&format!("/src/tree/f{i:03}.txt"), 1);
    }
    let vfs = builder.build();
    let calls = count_metadata(&vfs);

    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/src/tree")],
            destination: vp("/dst"),
        },
    );

    assert_eq!(plan.items().len(), 101);
    assert!(
        calls() <= 3,
        "destination check, source stat and one target probe only; saw {}",
        calls()
    );
}

/// Regression: Pause/Cancel during "Preparing" waited for the whole walk.
#[test]
fn a_stopped_scan_gives_up_without_walking_the_rest() {
    let vfs = tree();
    let plan = quickthorn_ops::scan_until(
        &vfs,
        &JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Fail,
        ),
        &|| true,
    )
    .expect("a stopped scan is not an error");
    assert!(plan.items().is_empty(), "got {:?}", targets(&plan));
}

/// UX-12: a nested folder path plans tolerant ensures for its typed
/// ancestors, top-down, then the strict create — and never touches the
/// folders above what the user typed.
#[test]
fn mkdir_all_ensures_typed_ancestors_then_creates_the_leaf() {
    let plan = plan_for(
        &tree(),
        JobRequest::MkdirAll {
            path: vp("/dst/a/b/c"),
            levels: 3,
        },
    );
    assert_eq!(targets(&plan), vec!["/dst/a", "/dst/a/b", "/dst/a/b/c"]);
    let actions: Vec<ItemAction> = plan.items().iter().map(|item| item.action()).collect();
    assert_eq!(
        actions,
        vec![
            ItemAction::EnsureDir,
            ItemAction::EnsureDir,
            ItemAction::CreateDir
        ]
    );

    let one_level = plan_for(
        &tree(),
        JobRequest::MkdirAll {
            path: vp("/dst/x"),
            levels: 1,
        },
    );
    assert_eq!(
        targets(&one_level),
        vec!["/dst/x"],
        "`/dst` itself is never planned"
    );
}

/// How often the kind of step changes: every change ends a parallel batch.
fn runs(plan: &Plan) -> usize {
    let kinds: Vec<_> = plan
        .items()
        .iter()
        .map(|item| (item.action(), item.is_directory_step()))
        .collect();
    1 + kinds.windows(2).filter(|pair| pair[0] != pair[1]).count()
}

fn marked_folders() -> (FakeVfs, Vec<VPath>) {
    let mut vfs = FakeVfs::builder().dir("/src").dir("/dst");
    let mut marked = Vec::new();
    for d in 0..20 {
        vfs = vfs
            .dir(&format!("/src/d{d}"))
            .dir(&format!("/src/d{d}/sub"));
        for f in 0..3 {
            vfs = vfs
                .file(&format!("/src/d{d}/f{f}"), 5)
                .file(&format!("/src/d{d}/sub/g{f}"), 5);
        }
        marked.push(vp(&format!("/src/d{d}")));
    }
    (vfs.build(), marked)
}

/// Speed comparison 2026-12-23: 100 marked folders copied at half the speed of
/// the same files in one folder, because each folder was planned on its own.
#[test]
fn marked_folders_share_their_copy_batches() {
    let (vfs, sources) = marked_folders();
    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources,
            destination: vp("/dst"),
        },
    );
    assert_eq!(plan.items().len(), 20 * 8);
    // Marked folders, their files, their subfolders, the files in those.
    assert!(runs(&plan) <= 4, "{} batches", runs(&plan));
}

#[test]
fn marked_folders_share_their_delete_batches() {
    let (vfs, targets) = marked_folders();
    let plan = plan_for(
        &vfs,
        JobRequest::Delete {
            targets,
            recursive: true,
        },
    );
    assert_eq!(plan.items().len(), 20 * 8);
    assert!(runs(&plan) <= 4, "{} batches", runs(&plan));
}

#[test]
fn a_move_between_drives_shares_batches_and_removes_after_copying() {
    let (vfs, sources) = marked_folders();
    let vfs = vfs.with_volume(&vp("/dst"), 7);
    let plan = plan_for(
        &vfs,
        JobRequest::Move {
            sources: sources.clone(),
            destination: vp("/dst"),
        },
    );
    let items = plan.items();
    assert_eq!(items.len(), 20 * 16);
    // Two levels of folders, copies, and files then folders at each level.
    assert_eq!(runs(&plan), 6);
    let first_removal = items
        .iter()
        .position(|item| item.action() == ItemAction::Remove)
        .expect("a removal");
    assert!(items[first_removal..]
        .iter()
        .all(|item| item.action() == ItemAction::Remove && item.is_guarded()));
    // The same folder twice, as Windows sees it, is not removed beside itself.
    let twice = plan_for(
        &{
            let (vfs, _) = marked_folders();
            vfs.mkdir(&vp("/src/D0")).expect("other case");
            vfs.with_volume(&vp("/dst"), 7)
        },
        JobRequest::Move {
            sources: vec![vp("/src/d0"), vp("/src/D0")],
            destination: vp("/dst"),
        },
    );
    assert!(twice
        .items()
        .iter()
        .all(|item| item.action() == ItemAction::MoveEntry));
    // One item alone keeps being decided when it runs, and so does one that
    // meets something at the target.
    for (sources, moves) in [(sources[..1].to_vec(), 1), (sources[..2].to_vec(), 1)] {
        let plan = plan_for(
            &{
                let (vfs, _) = marked_folders();
                vfs.mkdir(&vp("/dst/d0")).expect("occupied target");
                vfs.with_volume(&vp("/dst"), 7)
            },
            JobRequest::Move {
                sources,
                destination: vp("/dst"),
            },
        );
        let planned = plan
            .items()
            .iter()
            .filter(|item| item.action() == ItemAction::MoveEntry)
            .count();
        assert_eq!(planned, moves);
    }
}

#[test]
fn items_from_different_folders_are_planned_one_after_the_other() {
    let vfs = FakeVfs::builder()
        .dir("/a/same")
        .file("/a/same/x", 1)
        .dir("/b/same")
        .file("/b/same/y", 1)
        .dir("/dst")
        .build();
    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/a/same"), vp("/b/same")],
            destination: vp("/dst"),
        },
    );
    assert_eq!(
        targets(&plan),
        ["/dst/same", "/dst/same/x", "/dst/same", "/dst/same/y"]
    );
}

#[test]
fn a_large_copy_makes_every_folder_first_and_fills_two_at_a_time() {
    let mut vfs = FakeVfs::builder().dir("/out").dir("/src");
    for (folder, files) in [("a", 5_000), ("b", 4_000), ("b/deep", 10)] {
        vfs = vfs.dir(&format!("/src/{folder}"));
        for file in 0..files {
            vfs = vfs.file(&format!("/src/{folder}/{file}"), 1);
        }
    }
    let vfs = vfs.build();
    let plan = plan_for(
        &vfs,
        JobRequest::Copy {
            sources: vec![vp("/src/a"), vp("/src/b")],
            destination: vp("/out"),
        },
    );
    let items = plan.items();
    let folders = items
        .iter()
        .take_while(|item| item.action().makes_directory())
        .count();
    assert_eq!(folders, 3, "folders come before the files that need them");
    let files = &items[folders..];
    assert!(files
        .iter()
        .all(|item| item.action() == ItemAction::CopyFile));
    let different: std::collections::HashSet<_> = files.iter().map(PlanItem::target).collect();
    assert_eq!(different.len(), 9_010, "no file is lost or planned twice");
    let of_a = files[..4_096]
        .iter()
        .filter(|item| is_under(&vp("/out/a"), item.target()))
        .count();
    assert_eq!(of_a, 2_048, "the first batch has work in both folders");
}
