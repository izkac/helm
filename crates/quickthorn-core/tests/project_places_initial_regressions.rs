//! Project-places task 1.2: compiling RED through the existing folder query.
#![allow(clippy::expect_used)]

use quickthorn_api::{FolderSearchArgs, PaneSide, ProjectPlacesStatus};
use quickthorn_core::Workspace;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[test]
fn project_places_nested_folder_query_offers_fixture_places_without_provider_io() {
    let root = "/work/quickthorn";
    let places = [("Release build", "target/release"), ("Guide", "docs")];
    let mut document = String::from("version = 1\n");
    for (label, target) in places {
        document.push_str(&format!(
            "\n[[place]]\nlabel = \"{label}\"\ntarget = \"{target}\"\n"
        ));
    }
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/work")
            .dir(root)
            .dir("/work/quickthorn/crates")
            .dir("/work/quickthorn/crates/core")
            .dir("/work/quickthorn/crates/core/src")
            .dir("/work/quickthorn/.quickthorn")
            .file_with_content(
                "/work/quickthorn/.quickthorn/places.toml",
                document.into_bytes(),
            )
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let workspace = Workspace::new(
        mounts,
        VPath::parse("/work/quickthorn/crates/core/src").expect("nested fixture folder"),
        VPath::parse("/other").expect("other pane"),
    )
    .expect("workspace inside a local fixture project");
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = workspace
            .column(side)
            .active()
            .file()
            .expect("file tab")
            .session();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "fixture listing must finish");
    }

    // Once discovery exists, wait for its terminal cached status here before
    // installing counters. Listing completion alone is not that seam.
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let settled = [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
            workspace.project_places_state(side).status != ProjectPlacesStatus::Pending
        });
        if settled {
            break;
        }
        std::thread::yield_now();
    }
    assert!(
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .all(|side| workspace.project_places_state(side).status != ProjectPlacesStatus::Pending),
        "discovery must reach a terminal cached status before the query is counted"
    );
    let counted_ops = [OpKind::List, OpKind::Metadata, OpKind::Read];
    for op in counted_ops {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let query = "release";
    let expected: Vec<_> = places
        .iter()
        .filter(|(label, target)| label.to_lowercase().contains(query) || target.contains(query))
        .map(|(label, target)| (label.to_string(), format!("{root}/{target}")))
        .collect();
    let page = workspace
        .folder_search(FolderSearchArgs {
            text: query.into(),
            ..Default::default()
        })
        .expect("cached folder query");

    let reports = vfs.fault_reports();
    assert_eq!(reports.len(), counted_ops.len(), "all query I/O is counted");
    assert!(
        reports.iter().all(|report| report.calls_seen == 0),
        "opening/searching the picker must use the discovery cache: {reports:?}"
    );
    assert_eq!(
        page.rows
            .iter()
            .map(|row| (row.name.clone(), row.path.as_str().to_owned()))
            .collect::<Vec<_>>(),
        expected,
        "project-places: a nested pane must find places from its nearest project"
    );
}
