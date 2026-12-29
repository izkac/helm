//! `queue.reveal` / `Command::RevealJobPath` on active and finished jobs, driven through
//! `handle_command` against a `FakeVfs` and a real engine.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, JobId, PaneSide, Query, QueryResult, RevealWhich,
    TransferOperation, VPathRepr, WindowResult,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, ListingSession, Registry,
    Workspace,
};
use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, Journal};

use quickthorn_testkit::{FakeVfs, FakeVfsBuilder, FaultRule, OpKind};
use quickthorn_vfs::{DeleteMode, MountTable, VPath, VfsError, VfsProvider};
use serde_json::json;

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}

fn wait_listing(session: &ListingSession) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

struct Rig {
    vfs: Arc<FakeVfs>,
    ws: Workspace,
    engine: Arc<Engine>,
    registry: Registry<Workspace>,
    _journal: tempfile::TempDir,
}

impl Rig {
    /// `vfs` mounted at `/`, so engine and pane paths are the same paths.
    fn new(builder: FakeVfsBuilder, left: &str, right: &str) -> Self {
        let vfs = Arc::new(builder.build());
        let mut mounts = MountTable::new();
        mounts.mount(vp("/"), vfs.clone());
        let mut ws = Workspace::new(mounts, vp(left), vp(right)).unwrap();
        let journal = tempfile::tempdir().unwrap();
        let engine = Arc::new(
            Engine::open(
                vfs.clone(),
                Journal::open(journal.path().join("queue.jsonl")).unwrap(),
                |_| {},
            )
            .unwrap(),
        );
        ws.attach_engine(engine.clone());
        let rig = Self {
            vfs,
            ws,
            engine,
            registry: build_registry().unwrap(),
            _journal: journal,
        };
        for side in [PaneSide::Left, PaneSide::Right] {
            rig.window(side);
        }
        rig
    }

    fn finish(&self, request: JobRequest) -> JobId {
        let job = self
            .engine
            .submit(JobSpec::new(request, ConflictPolicy::Fail))
            .unwrap();
        assert!(self.engine.wait(job).unwrap().is_terminal());
        job
    }

    fn reveal(
        &mut self,
        job: JobId,
        which: RevealWhich,
        pane: Option<PaneSide>,
    ) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::RevealJobPath { job, which, pane },
        )
    }

    fn exec(&mut self, id: &str, args: serde_json::Value) {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                id: id.into(),
                args,
                binding_chord: None,
            },
        )
        .unwrap();
    }

    fn window(&self, side: PaneSide) -> WindowResult {
        let file = self.ws.column(side).active().file().unwrap();
        wait_listing(file.session());
        file.query_window(0, u32::MAX)
    }

    fn path(&self, side: PaneSide) -> VPath {
        self.ws.column(side).active().file().unwrap().path().clone()
    }

    fn cursor(&self, side: PaneSide) -> Option<String> {
        let rendered = self.window(side);
        rendered
            .cursor_index
            .and_then(|index| rendered.rows.get(index as usize))
            .map(|row| row.name.clone())
    }

    fn marks(&self, side: PaneSide) -> BTreeSet<String> {
        self.window(side)
            .rows
            .iter()
            .filter(|row| row.selected)
            .map(|row| row.name.clone())
            .collect()
    }

    /// Mark `name` in `side` and leave the left pane active.
    fn mark(&mut self, side: PaneSide, name: &str) {
        if side == PaneSide::Right {
            self.exec("panel.switch", json!(null));
        }
        let index = self
            .window(side)
            .rows
            .iter()
            .position(|row| row.name == name)
            .unwrap();
        self.exec("select.toggle_at", json!({ "index": index }));
        if side == PaneSide::Right {
            self.exec("panel.switch", json!(null));
        }
        assert_eq!(self.ws.active_side(), PaneSide::Left);
    }

    /// Everything about a pane a refused reveal must leave alone.
    fn pane(&self, side: PaneSide) -> (VPath, Option<String>, BTreeSet<String>, usize) {
        (
            self.path(side),
            self.cursor(side),
            self.marks(side),
            self.ws.column(side).active().history().back().len(),
        )
    }
}

fn revealed(folder: &str, item: &str, missing: Option<&str>) -> Option<QueryResult> {
    Some(QueryResult::Revealed {
        folder: VPathRepr::new(folder),
        item: VPathRepr::new(item),
        missing: missing.map(VPathRepr::new),
    })
}

fn pictures() -> FakeVfsBuilder {
    FakeVfs::builder()
        .dir("/")
        .dir("/Pictures")
        .dir("/Pictures/Lisbon")
        .file("/Pictures/Lisbon/IMG_1.jpg", 1)
        .file("/Pictures/Lisbon/IMG_2.jpg", 1)
        .dir("/Backup")
        .file("/Backup/0_older.jpg", 1)
        .dir("/Work")
        .file("/Work/0_first.txt", 1)
        .file("/Work/a.txt", 1)
}

/// A copy whose first source is IMG_2 — not the first row anywhere, so a
/// default cursor cannot pass for a revealed one.
fn copy_img_2(rig: &Rig) -> JobId {
    rig.finish(JobRequest::Copy {
        sources: vec![
            vp("/Pictures/Lisbon/IMG_2.jpg"),
            vp("/Pictures/Lisbon/IMG_1.jpg"),
        ],
        destination: vp("/Backup"),
    })
}

#[test]
fn source_opens_the_first_source_folder_in_the_active_pane() {
    let mut rig = Rig::new(pictures(), "/Work", "/Work");
    let job = copy_img_2(&rig);
    let right = rig.pane(PaneSide::Right);

    let reply = rig.reveal(job, RevealWhich::Source, None).unwrap();

    assert_eq!(
        reply,
        revealed("/Pictures/Lisbon", "/Pictures/Lisbon/IMG_2.jpg", None)
    );
    assert_eq!(rig.path(PaneSide::Left), vp("/Pictures/Lisbon"));
    assert_eq!(rig.cursor(PaneSide::Left).as_deref(), Some("IMG_2.jpg"));
    assert_eq!(rig.pane(PaneSide::Right), right);
}

#[test]
fn destination_opens_the_folder_written_into_in_the_other_pane() {
    let mut rig = Rig::new(pictures(), "/Work", "/Work");
    let job = copy_img_2(&rig);
    let left = rig.pane(PaneSide::Left);

    let reply = rig.reveal(job, RevealWhich::Destination, None).unwrap();

    assert_eq!(reply, revealed("/Backup", "/Backup/IMG_2.jpg", None));
    assert_eq!(rig.path(PaneSide::Right), vp("/Backup"));
    assert_eq!(rig.cursor(PaneSide::Right).as_deref(), Some("IMG_2.jpg"));
    assert_eq!(rig.pane(PaneSide::Left), left);
}

#[test]
fn pane_override_puts_the_destination_in_the_named_pane() {
    let mut rig = Rig::new(pictures(), "/Work", "/Work");
    let job = copy_img_2(&rig);
    let right = rig.pane(PaneSide::Right);

    rig.reveal(job, RevealWhich::Destination, Some(PaneSide::Left))
        .unwrap();

    assert_eq!(rig.path(PaneSide::Left), vp("/Backup"));
    assert_eq!(rig.cursor(PaneSide::Left).as_deref(), Some("IMG_2.jpg"));
    assert_eq!(rig.pane(PaneSide::Right), right);
}

#[test]
fn rename_destination_lands_on_the_new_name_and_source_reports_the_old_one_missing() {
    let mut rig = Rig::new(pictures(), "/Pictures", "/Pictures");
    let job = rig.finish(JobRequest::Rename {
        from: vp("/Work/a.txt"),
        to: vp("/Work/b.txt"),
    });

    let destination = rig.reveal(job, RevealWhich::Destination, None).unwrap();
    assert_eq!(destination, revealed("/Work", "/Work/b.txt", None));
    assert_eq!(rig.path(PaneSide::Right), vp("/Work"));
    assert_eq!(rig.cursor(PaneSide::Right).as_deref(), Some("b.txt"));

    let source = rig.reveal(job, RevealWhich::Source, None).unwrap();
    assert_eq!(
        source,
        revealed("/Work", "/Work/a.txt", Some("/Work/a.txt"))
    );
    assert_eq!(rig.path(PaneSide::Left), vp("/Work"));
}

#[test]
fn transfer_pairs_destination_lands_on_the_pair_target_name() {
    let mut rig = Rig::new(pictures(), "/Work", "/Work");
    let job = rig.finish(JobRequest::TransferPairs {
        op: TransferOperation::Copy,
        pairs: vec![(vp("/Pictures/Lisbon/IMG_1.jpg"), vp("/Backup/lisbon-1.jpg"))],
    });

    let reply = rig.reveal(job, RevealWhich::Destination, None).unwrap();

    assert_eq!(reply, revealed("/Backup", "/Backup/lisbon-1.jpg", None));
    assert_eq!(rig.cursor(PaneSide::Right).as_deref(), Some("lisbon-1.jpg"));
}

#[test]
fn deleted_destination_folder_opens_its_parent_and_reports_it_missing() {
    let builder = pictures().dir("/Backup/Pictures");
    let mut rig = Rig::new(builder, "/Work", "/Work");
    let job = rig.finish(JobRequest::Copy {
        sources: vec![vp("/Pictures/Lisbon")],
        destination: vp("/Backup/Pictures"),
    });
    rig.vfs
        .delete(&vp("/Backup/Pictures"), DeleteMode::Recursive)
        .unwrap();

    let reply = rig.reveal(job, RevealWhich::Destination, None).unwrap();

    assert_eq!(
        reply,
        revealed(
            "/Backup",
            "/Backup/Pictures/Lisbon",
            Some("/Backup/Pictures")
        )
    );
    assert_eq!(rig.path(PaneSide::Right), vp("/Backup"));
}

#[test]
fn delete_has_no_destination_and_leaves_panes_untouched() {
    let mut rig = Rig::new(pictures(), "/Work", "/Pictures");
    let job = rig.finish(JobRequest::Delete {
        targets: vec![vp("/Work/a.txt")],
        recursive: false,
    });
    let left = rig.pane(PaneSide::Left);
    let right = rig.pane(PaneSide::Right);

    let error = rig.reveal(job, RevealWhich::Destination, None).unwrap_err();

    assert_eq!(error.kind, ApiErrorKind::NothingToReveal);
    assert_eq!(error.reason, "this job has no destination");
    assert_eq!(rig.pane(PaneSide::Left), left);
    assert_eq!(rig.pane(PaneSide::Right), right);
}

#[test]
fn unavailable_destination_is_a_typed_error_naming_it_with_panes_untouched() {
    let mut rig = Rig::new(pictures(), "/Work", "/Pictures");
    let job = copy_img_2(&rig);
    rig.mark(PaneSide::Left, "a.txt");
    rig.mark(PaneSide::Right, "Lisbon");
    let left = rig.pane(PaneSide::Left);
    let right = rig.pane(PaneSide::Right);
    rig.vfs.schedule(
        FaultRule::fail(
            OpKind::Metadata,
            VfsError::Io {
                message: "drive not ready".into(),
            },
        )
        .on_path(&vp("/Backup")),
    );

    let error = rig.reveal(job, RevealWhich::Destination, None).unwrap_err();

    assert_eq!(error.kind, ApiErrorKind::RevealUnavailable);
    assert_eq!(error.target.as_deref(), Some("/Backup"));
    assert_eq!(rig.pane(PaneSide::Left), left);
    assert_eq!(rig.pane(PaneSide::Right), right);
}

#[test]
fn a_running_copy_reveals_its_source_before_entering_history() {
    let mut rig = Rig::new(pictures(), "/Work", "/Work");
    let (hang, gate) = FaultRule::hang(OpKind::Read);
    rig.vfs
        .schedule(hang.on_path(&vp("/Pictures/Lisbon/IMG_2.jpg")));
    let job = rig
        .engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/Pictures/Lisbon/IMG_2.jpg")],
                destination: vp("/Backup"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    let right = rig.pane(PaneSide::Right);

    let reply = rig.reveal(job, RevealWhich::Source, None);
    let history = rig
        .engine
        .queue_window(quickthorn_ops::QueueView::History, 0, 1, None);
    gate.release();
    assert!(rig.engine.wait(job).unwrap().is_terminal());

    assert_eq!(history.total, 0);
    assert_eq!(
        reply.unwrap(),
        revealed("/Pictures/Lisbon", "/Pictures/Lisbon/IMG_2.jpg", None)
    );
    assert_eq!(rig.path(PaneSide::Left), vp("/Pictures/Lisbon"));
    assert_eq!(rig.cursor(PaneSide::Left).as_deref(), Some("IMG_2.jpg"));
    assert_eq!(rig.pane(PaneSide::Right), right);
}

#[test]
fn reveal_never_changes_the_selection() {
    let mut rig = Rig::new(pictures(), "/Pictures/Lisbon", "/Work");
    let job = copy_img_2(&rig);
    rig.mark(PaneSide::Left, "IMG_1.jpg");
    rig.mark(PaneSide::Right, "a.txt");
    let left_back = rig.pane(PaneSide::Left).3;

    // The active pane already shows the source folder: only the cursor moves.
    rig.reveal(job, RevealWhich::Source, None).unwrap();
    assert_eq!(rig.cursor(PaneSide::Left).as_deref(), Some("IMG_2.jpg"));
    assert_eq!(
        rig.marks(PaneSide::Left),
        BTreeSet::from(["IMG_1.jpg".to_owned()])
    );
    assert_eq!(rig.pane(PaneSide::Left).3, left_back);
    assert_eq!(
        rig.marks(PaneSide::Right),
        BTreeSet::from(["a.txt".to_owned()])
    );

    // Revealing the destination in the right pane leaves the left marks alone
    // and marks nothing where it lands.
    rig.reveal(job, RevealWhich::Destination, None).unwrap();
    assert_eq!(rig.path(PaneSide::Right), vp("/Backup"));
    assert!(rig.marks(PaneSide::Right).is_empty());
    assert_eq!(
        rig.marks(PaneSide::Left),
        BTreeSet::from(["IMG_1.jpg".to_owned()])
    );
}

#[test]
fn unknown_job_is_a_typed_error() {
    let mut rig = Rig::new(pictures(), "/Work", "/Work");
    let left = rig.pane(PaneSide::Left);

    let error = rig
        .reveal(JobId::new(999), RevealWhich::Source, None)
        .unwrap_err();

    assert_eq!(error.kind, ApiErrorKind::UnknownJob);
    assert_eq!(rig.pane(PaneSide::Left), left);
}

#[test]
fn catalogue_lists_queue_reveal_and_execute_answers_like_the_command() {
    let mut rig = Rig::new(pictures(), "/Work", "/Work");
    let job = copy_img_2(&rig);
    let QueryResult::Commands(commands) = handle_query(
        Some(&mut rig.ws),
        &rig.registry,
        &default_keymap().unwrap(),
        Query::Commands { query: None },
    )
    .unwrap() else {
        panic!("expected command catalogue");
    };
    let entry = commands
        .iter()
        .find(|entry| entry.id == "queue.reveal")
        .unwrap();
    assert_eq!(entry.args_schema["required"], json!(["job", "which"]));

    let reply = handle_command(
        &mut rig.ws,
        &rig.registry,
        Command::Execute {
            id: "queue.reveal".into(),
            args: json!({ "job": job, "which": "destination", "pane": "left" }),
            binding_chord: None,
        },
    )
    .unwrap();

    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        json!({ "Revealed": { "folder": "/Backup", "item": "/Backup/IMG_2.jpg" } })
    );
    assert_eq!(rig.path(PaneSide::Left), vp("/Backup"));
    assert_eq!(rig.cursor(PaneSide::Left).as_deref(), Some("IMG_2.jpg"));
}
