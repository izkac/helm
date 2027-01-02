//! MultiRename job: planning, temp parking for swaps/chains, and execution.
//!
//! Asserts filesystem outcomes on FakeVfs — not which provider methods ran.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use quickthorn_ops::{
    scan, ConflictPolicy, Control, Engine, ItemAction, ItemContext, JobRequest, JobSpec, JobState,
    OpsError, Plan,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{ListOptions, VPath, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect()
}

fn plan_for(vfs: &FakeVfs, request: JobRequest) -> Plan {
    scan(vfs, &JobSpec::new(request, ConflictPolicy::Fail)).expect("scan must succeed")
}

fn read(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&vp(path))
        .expect("read must open")
        .read_to_end()
        .expect("read must drain")
}

fn exists(vfs: &FakeVfs, path: &str) -> bool {
    vfs.metadata(&vp(path)).is_ok()
}

fn names(vfs: &FakeVfs, dir: &str) -> Vec<String> {
    let mut out: Vec<String> = vfs
        .list(&vp(dir), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect();
    out.sort();
    out
}

fn run(vfs: &FakeVfs, request: JobRequest, policy: ConflictPolicy) -> quickthorn_ops::RunReport {
    let trash = FakeTrash::new();
    let plan = scan(vfs, &JobSpec::new(request, policy)).expect("scan");
    quickthorn_ops::run_plan(
        plan.items(),
        &ItemContext {
            provider: vfs,
            policy,
            control: Control::default(),
            progress: None,
            staging_tag: None,
            overwrite_backup: None,
            on_copy_path: None,
            force_generic_copy: false,
            require_copy_proof: false,
            fast_write: false,
            source_stays: false,
            trash: &trash,
        },
    )
}

fn sources_and_targets(plan: &Plan) -> Vec<(String, String)> {
    plan.items()
        .iter()
        .map(|item| {
            (
                item.source().expect("MoveEntry has a source").display(),
                item.target().display(),
            )
        })
        .collect()
}

// ------------------------------------------------------------------ 2.1 ---

#[test]
fn multi_rename_names_itself() {
    let request = JobRequest::MultiRename {
        pairs: vec![(vp("/a"), vp("/b"))],
    };
    assert_eq!(request.verb(), "multi-rename");
}

#[test]
fn multi_rename_with_no_pairs_is_refused() {
    let err = scan(
        &FakeVfs::builder().dir("/").build(),
        &JobSpec::new(
            JobRequest::MultiRename { pairs: Vec::new() },
            ConflictPolicy::Fail,
        ),
    )
    .expect_err("empty pairs cannot mean anything");
    assert!(matches!(err, OpsError::InvalidRequest { .. }));
}

#[test]
fn multi_rename_plans_one_move_entry_per_non_conflicting_pair() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(10))
        .file_with_content("/dir/b.txt", payload(20))
        .build();

    let plan = plan_for(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![
                (vp("/dir/a.txt"), vp("/dir/x.txt")),
                (vp("/dir/b.txt"), vp("/dir/y.txt")),
            ],
        },
    );

    assert_eq!(plan.item_count(), 2);
    assert!(plan
        .items()
        .iter()
        .all(|i| i.action() == ItemAction::MoveEntry));
    assert_eq!(
        sources_and_targets(&plan),
        vec![
            ("/dir/a.txt".into(), "/dir/x.txt".into()),
            ("/dir/b.txt".into(), "/dir/y.txt".into()),
        ]
    );
    assert_eq!(plan.collisions().count(), 0);
    assert_eq!(plan.items()[0].bytes(), 10);
    assert_eq!(plan.items()[1].bytes(), 20);
}

#[test]
fn multi_rename_records_a_missing_source() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(8))
        .build();

    let plan = plan_for(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![
                (vp("/dir/gone.txt"), vp("/dir/x.txt")),
                (vp("/dir/a.txt"), vp("/dir/y.txt")),
            ],
        },
    );

    assert_eq!(plan.scan_errors().len(), 1);
    assert_eq!(plan.scan_errors()[0].path.display(), "/dir/gone.txt");
    assert_eq!(plan.item_count(), 1);
    assert_eq!(plan.items()[0].target().display(), "/dir/y.txt");
}

#[test]
fn multi_rename_onto_existing_non_participant_records_collision() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(8))
        .file_with_content("/dir/taken.txt", payload(4))
        .build();

    let plan = plan_for(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![(vp("/dir/a.txt"), vp("/dir/taken.txt"))],
        },
    );

    assert_eq!(plan.item_count(), 1);
    assert_eq!(plan.collisions().count(), 1);
}

// ------------------------------------------------------------------ 2.2 ---

#[test]
fn multi_rename_swap_plans_temps_then_finals() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(11))
        .file_with_content("/dir/b.txt", payload(22))
        .build();

    let plan = plan_for(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![
                (vp("/dir/a.txt"), vp("/dir/b.txt")),
                (vp("/dir/b.txt"), vp("/dir/a.txt")),
            ],
        },
    );

    // Classic two-phase: park both, then move temps to finals.
    assert_eq!(plan.item_count(), 4);
    assert!(plan
        .items()
        .iter()
        .all(|i| i.action() == ItemAction::MoveEntry));
    let steps = sources_and_targets(&plan);
    assert_eq!(
        steps,
        vec![
            ("/dir/a.txt".into(), "/dir/.quickthorn-mr-0".into()),
            ("/dir/b.txt".into(), "/dir/.quickthorn-mr-1".into()),
            ("/dir/.quickthorn-mr-0".into(), "/dir/b.txt".into()),
            ("/dir/.quickthorn-mr-1".into(), "/dir/a.txt".into()),
        ]
    );
    assert_eq!(plan.collisions().count(), 0);
}

#[test]
fn multi_rename_chain_plans_temps_then_finals() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(11))
        .file_with_content("/dir/b.txt", payload(22))
        .file_with_content("/dir/c.txt", payload(33))
        .build();

    // a→b, b→c, c→free: destinations b and c are still participant sources.
    let plan = plan_for(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![
                (vp("/dir/a.txt"), vp("/dir/b.txt")),
                (vp("/dir/b.txt"), vp("/dir/c.txt")),
                (vp("/dir/c.txt"), vp("/dir/d.txt")),
            ],
        },
    );

    assert_eq!(plan.item_count(), 6);
    let steps = sources_and_targets(&plan);
    assert_eq!(
        steps,
        vec![
            ("/dir/a.txt".into(), "/dir/.quickthorn-mr-0".into()),
            ("/dir/b.txt".into(), "/dir/.quickthorn-mr-1".into()),
            ("/dir/c.txt".into(), "/dir/.quickthorn-mr-2".into()),
            ("/dir/.quickthorn-mr-0".into(), "/dir/b.txt".into()),
            ("/dir/.quickthorn-mr-1".into(), "/dir/c.txt".into()),
            ("/dir/.quickthorn-mr-2".into(), "/dir/d.txt".into()),
        ]
    );
    assert_eq!(plan.collisions().count(), 0);
}

// ------------------------------------------------------------------ 2.3 ---

#[test]
fn multi_rename_renames_each_pair_and_keeps_content() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(120))
        .file_with_content("/dir/b.txt", payload(80))
        .build();

    let report = run(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![
                (vp("/dir/a.txt"), vp("/dir/x.txt")),
                (vp("/dir/b.txt"), vp("/dir/y.txt")),
            ],
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert!(!exists(&vfs, "/dir/a.txt"));
    assert!(!exists(&vfs, "/dir/b.txt"));
    assert_eq!(read(&vfs, "/dir/x.txt"), payload(120));
    assert_eq!(read(&vfs, "/dir/y.txt"), payload(80));
}

#[test]
fn multi_rename_swap_lands_at_final_destinations() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(11))
        .file_with_content("/dir/b.txt", payload(22))
        .build();

    let report = run(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![
                (vp("/dir/a.txt"), vp("/dir/b.txt")),
                (vp("/dir/b.txt"), vp("/dir/a.txt")),
            ],
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert_eq!(read(&vfs, "/dir/a.txt"), payload(22));
    assert_eq!(read(&vfs, "/dir/b.txt"), payload(11));
    assert_eq!(
        names(&vfs, "/dir"),
        vec!["a.txt", "b.txt"],
        "no stranded temp names"
    );
}

#[test]
fn multi_rename_chain_lands_at_final_destinations() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(11))
        .file_with_content("/dir/b.txt", payload(22))
        .file_with_content("/dir/c.txt", payload(33))
        .build();

    let report = run(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![
                (vp("/dir/a.txt"), vp("/dir/b.txt")),
                (vp("/dir/b.txt"), vp("/dir/c.txt")),
                (vp("/dir/c.txt"), vp("/dir/d.txt")),
            ],
        },
        ConflictPolicy::Fail,
    );

    assert!(report.is_clean(), "{report:?}");
    assert!(!exists(&vfs, "/dir/a.txt"));
    assert_eq!(read(&vfs, "/dir/b.txt"), payload(11));
    assert_eq!(read(&vfs, "/dir/c.txt"), payload(22));
    assert_eq!(read(&vfs, "/dir/d.txt"), payload(33));
    assert!(
        names(&vfs, "/dir")
            .iter()
            .all(|n| !n.starts_with(".quickthorn-mr-")),
        "temps must be gone: {:?}",
        names(&vfs, "/dir")
    );
}

#[test]
fn multi_rename_fails_closed_on_non_participant_collision() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(8))
        .file_with_content("/dir/taken.txt", payload(4))
        .build();

    let report = run(
        &vfs,
        JobRequest::MultiRename {
            pairs: vec![(vp("/dir/a.txt"), vp("/dir/taken.txt"))],
        },
        ConflictPolicy::Fail,
    );

    assert_eq!(report.failures.len(), 1, "{report:?}");
    assert!(exists(&vfs, "/dir/a.txt"), "source must survive Fail");
    assert_eq!(read(&vfs, "/dir/taken.txt"), payload(4));
}

#[test]
fn multi_rename_cancel_mid_job_keeps_completed_items() {
    // Independent pairs so a mid-job cancel leaves some finals applied and
    // others untouched — same MoveEntry cancel invariants the engine already
    // uses between items.
    let mut builder = FakeVfs::builder().dir("/dir");
    for n in 0..6 {
        builder = builder.file_with_content(&format!("/dir/f{n}.txt"), payload(40 + n));
    }
    let vfs = Arc::new(builder.build());

    let (hang, gate) = FaultRule::hang(OpKind::Rename);
    // Let two renames through, hang on the third.
    vfs.schedule(hang.after_calls(2));

    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let pairs: Vec<_> = (0..6)
        .map(|n| (vp(&format!("/dir/f{n}.txt")), vp(&format!("/dir/r{n}.txt"))))
        .collect();
    let id = engine
        .submit(JobSpec::new(
            JobRequest::MultiRename { pairs },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    assert!(
        gate.wait_until_entered(Duration::from_secs(5)),
        "third rename must enter the hang"
    );
    engine.cancel(id).expect("cancel");
    gate.release();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));

    let renamed: Vec<_> = names(&vfs, "/dir")
        .into_iter()
        .filter(|n| n.starts_with('r'))
        .collect();
    let originals: Vec<_> = names(&vfs, "/dir")
        .into_iter()
        .filter(|n| n.starts_with('f'))
        .collect();
    assert!(
        !renamed.is_empty() && renamed.len() < 6,
        "cancel must land partway, got {} renamed and {} originals",
        renamed.len(),
        originals.len()
    );
    assert_eq!(
        renamed.len() + originals.len(),
        6,
        "every entry is either renamed or still original — no temps, no loss"
    );
    for name in &renamed {
        let n: usize = name
            .trim_start_matches('r')
            .trim_end_matches(".txt")
            .parse()
            .expect("rN.txt");
        assert_eq!(read(&vfs, &format!("/dir/{name}")), payload(40 + n));
    }
}

#[test]
fn multi_rename_temps_skip_a_temp_name_the_request_itself_renames() {
    let vfs = FakeVfs::builder()
        .dir("/dir")
        .file_with_content("/dir/a.txt", payload(11))
        .file_with_content("/dir/b.txt", payload(22))
        .file_with_content("/dir/.quickthorn-mr-0", payload(33))
        .build();
    let request = JobRequest::MultiRename {
        pairs: vec![
            (vp("/dir/a.txt"), vp("/dir/b.txt")),
            (vp("/dir/b.txt"), vp("/dir/a.txt")),
            (vp("/dir/.quickthorn-mr-0"), vp("/dir/c.txt")),
        ],
    };

    // `.quickthorn-mr-0` is still unmoved when `a.txt` parks, so no pair parks there.
    let plan = plan_for(&vfs, request.clone());
    let parks: Vec<_> = sources_and_targets(&plan).into_iter().take(3).collect();
    assert_eq!(
        parks,
        vec![
            ("/dir/a.txt".into(), "/dir/.quickthorn-mr-1".into()),
            ("/dir/b.txt".into(), "/dir/.quickthorn-mr-2".into()),
            (
                "/dir/.quickthorn-mr-0".into(),
                "/dir/.quickthorn-mr-3".into()
            ),
        ]
    );
    assert_eq!(plan.collisions().count(), 0);

    let report = run(&vfs, request, ConflictPolicy::Fail);
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(names(&vfs, "/dir"), vec!["a.txt", "b.txt", "c.txt"]);
    assert_eq!(read(&vfs, "/dir/a.txt"), payload(22));
    assert_eq!(read(&vfs, "/dir/b.txt"), payload(11));
    assert_eq!(read(&vfs, "/dir/c.txt"), payload(33));
}
