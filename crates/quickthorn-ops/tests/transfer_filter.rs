use std::sync::Arc;

use quickthorn_ops::{
    scan, ConflictPolicy, Engine, FilterCounts, JobRequest, JobSpec, JobState, TransferFilter,
    TransferOptions,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VfsError, VfsProvider};

use crate::parallel_support::vp;

fn filtered(request: JobRequest, filter: TransferFilter) -> JobSpec {
    JobSpec::new(request, ConflictPolicy::Ask).with_transfer_options(TransferOptions {
        filter: Some(filter),
        ..TransferOptions::default()
    })
}

fn copy() -> JobRequest {
    JobRequest::Copy {
        sources: vec![vp("/proj")],
        destination: vp("/dst"),
    }
}

#[test]
fn selected_folder_is_a_root_and_pruning_precedes_list_and_collisions() {
    let pruned = ["node_modules", "cache"];
    let excluded = ["old.LOG", "skip.log"];
    let mut builder = FakeVfs::builder()
        .dir("/proj")
        .dir("/proj/img")
        .dir("/dst")
        .dir("/dst/proj")
        .file_with_content("/proj/main.rs", b"match")
        .file_with_content("/proj/img/photo.png", b"no matching file in this folder")
        .file_with_content("/dst/proj/old.LOG", b"occupant");
    for folder in pruned {
        builder = builder
            .dir(&format!("/proj/{folder}"))
            .file(&format!("/proj/{folder}/matches.rs"), 10);
    }
    for file in excluded {
        builder = builder.file(&format!("/proj/{file}"), 20);
    }
    let vfs = Arc::new(builder.build());
    for folder in pruned {
        vfs.schedule(
            FaultRule::fail(
                OpKind::List,
                VfsError::Other {
                    message: "pruned folder must never be listed".into(),
                },
            )
            .on_path(&vp(&format!("/proj/{folder}"))),
        );
    }
    let spec = filtered(
        copy(),
        TransferFilter {
            include: vec!["*.rs".into(), "*.log".into()],
            exclude_files: vec!["*.LOG".into()],
            exclude_folders: pruned
                .into_iter()
                .chain(["proj"])
                .map(str::to_owned)
                .collect(),
            ..TransferFilter::default()
        },
    );
    let plan = scan(&*vfs, &spec).unwrap();
    assert_eq!(
        vfs.call_count(OpKind::List),
        ["/proj", "/proj/img"].len() as u64
    );
    assert_eq!(vfs.unfired_faults().len(), pruned.len());
    assert!(plan.scan_errors().is_empty());
    assert_eq!(
        plan.filter_counts(),
        Some(FilterCounts {
            files_excluded: (excluded.len() + ["/proj/img/photo.png"].len()) as u64,
            folders_pruned: pruned.len() as u64,
            folders_not_created: ["/proj/img"].len() as u64,
        })
    );
    assert_eq!(
        plan.items()
            .iter()
            .map(|item| item.target().display())
            .collect::<Vec<_>>(),
        ["/dst/proj", "/dst/proj/main.rs"]
    );
    assert!(plan
        .collisions()
        .all(|item| item.target() == &vp("/dst/proj")));

    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine.submit(spec).unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/dst/proj/main.rs")).is_ok());
    assert!(vfs.metadata(&vp("/dst/proj/img")).is_err());
    assert_eq!(
        vfs.metadata(&vp("/dst/proj/old.LOG")).unwrap().size,
        b"occupant".len() as u64
    );
    assert_eq!(engine.job(id).unwrap().filter_counts, plan.filter_counts());
}

#[test]
fn no_match_completes_with_zero_items_and_an_empty_filter_keeps_empty_folders() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .dir("/proj")
            .dir("/proj/empty")
            .file("/proj/file", 1)
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(filtered(
            copy(),
            TransferFilter {
                include: vec!["*.iso".into()],
                ..TransferFilter::default()
            },
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let summary = engine.job(id).unwrap();
    assert!(summary.filter_matched_nothing);
    assert_eq!(summary.progress.items_total, 0);
    assert_eq!(summary.skipped, 0);
    assert_eq!(
        summary.filter_counts.unwrap().folders_not_created,
        ["/proj", "/proj/empty"].len() as u64
    );
    assert!(vfs.metadata(&vp("/dst/proj")).is_err());

    let id = engine
        .submit(filtered(copy(), TransferFilter::default()))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/dst/proj/empty")).is_ok());
    assert!(engine.job(id).unwrap().filter_counts.is_none());
}

#[test]
fn filtered_exact_move_moves_files_and_removes_only_empty_source_folders() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .dir("/proj")
            .dir("/proj/sub")
            .file("/proj/keep.rs", 10)
            .file("/proj/skip.log", 20)
            .file("/proj/sub/keep.rs", 30)
            .build(),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(filtered(
            JobRequest::MoveTo {
                source: vp("/proj"),
                target: vp("/dst/new"),
            },
            TransferFilter {
                exclude_files: vec!["*.log".into()],
                ..TransferFilter::default()
            },
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    for moved in ["keep.rs", "sub/keep.rs"] {
        assert!(vfs.metadata(&vp(&format!("/dst/new/{moved}"))).is_ok());
        assert!(vfs.metadata(&vp(&format!("/proj/{moved}"))).is_err());
    }
    assert!(vfs.metadata(&vp("/dst/new/skip.log")).is_err());
    assert!(vfs.metadata(&vp("/proj/skip.log")).is_ok());
    assert!(vfs.metadata(&vp("/proj/sub")).is_err());
    assert_eq!(
        vfs.call_count(OpKind::Rename),
        ["keep.rs", "sub/keep.rs"].len() as u64
    );
    let summary = engine.job(id).unwrap();
    assert_eq!(summary.source_folders_kept, ["/proj"].len() as u64);
    assert_eq!(summary.skipped, 0);
}
