//! F7 task 4.3: observations read the current loaded state, never the index copy.
#![allow(clippy::expect_used)]
use super::*;
use crate::favorite_health_recorder::Completion;
use crate::favorite_state_store::{
    FavoriteHealthState, FavoriteRecordedOutcome, FavoriteStateDay, FavoriteStateDocument,
    FavoriteStateRecord, StateObservationOrder,
};
use quickthorn_api::{
    FavoritePlace, FavoriteRecord, FavoriteTarget, FolderSearchArgs, FolderSearchSource,
};
use quickthorn_platform::folder_identity::{FolderIdentity, IdentityPlatform, IdentityUnsupported};
use quickthorn_testkit::FakeVfs;
use serde_json::{json, Value};

fn local(value: &str) -> FavoriteTarget {
    crate::favorite_local_target(&VPath::parse(value).expect("path"))
}
fn fixture() -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(FakeVfs::builder().dir("/left").dir("/right").build()),
    );
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").expect("left"),
        VPath::parse("/right").expect("right"),
    )
    .expect("workspace");
    for id in ["recorded", "unsupported", "fresh", "changed"] {
        ws.hotlist
            .favorite
            .push(FavoriteRecord::folder(id, id, local(&format!("/{id}"))));
    }
    for (id, target) in [
        (
            "remote",
            FavoriteTarget::SavedConnection {
                connection_id: "server".into(),
                relative_path: "folder".into(),
            },
        ),
        (
            "template",
            FavoriteTarget::Template {
                template: if cfg!(windows) {
                    "C:/template"
                } else {
                    "/template"
                }
                .into(),
            },
        ),
        (
            "remote-template",
            FavoriteTarget::RemoteTemplate {
                connection_id: "server".into(),
                template: "reports".into(),
            },
        ),
        (
            "unresolved",
            FavoriteTarget::UnresolvedLegacy {
                path: "old".into(),
                reason: "unresolved".into(),
            },
        ),
    ] {
        ws.hotlist
            .favorite
            .push(FavoriteRecord::folder(id, id, target));
    }
    let mut pair = FavoriteRecord::folder("pair", "pair", local("/pair-left"));
    pair.place = FavoritePlace::Pair {
        left: local("/pair-left").into(),
        right: local("/pair-right").into(),
    };
    ws.hotlist.favorite.push(pair);
    ws.hotlist.version = 4;
    ws.hotlist.validate().expect("validated favorites fixture");
    ws
}
fn health(failure_wins: bool) -> FavoriteHealthState {
    FavoriteHealthState {
        last_success: Some(FavoriteStateDay::parse("2026-11-14").expect("success day")),
        success_order: Some(StateObservationOrder::new(
            if failure_wins { 1 } else { 3 },
            [1; 16],
        )),
        last_failure: Some(FavoriteStateDay::parse("2026-11-14").expect("failure day")),
        failure_order: Some(StateObservationOrder::new(2, [2; 16])),
        last_failure_cause: Some(quickthorn_api::FavoriteFailureCause::AccessDenied),
        last_outcome: if failure_wins {
            FavoriteRecordedOutcome::Failure
        } else {
            FavoriteRecordedOutcome::Success
        },
    }
}
fn load(ws: &mut Workspace, sequence: u64, failure_wins: bool) {
    let document = FavoriteStateDocument {
        favorite: ws
            .hotlist
            .entries()
            .iter()
            .map(|saved| {
                let mut record = FavoriteStateRecord {
                    id: saved.id.clone(),
                    target: None,
                    captured_order: None,
                    identity: None,
                    identity_unsupported: None,
                    health: Some(health(failure_wins)),
                };
                if matches!(saved.id.as_str(), "recorded" | "unsupported" | "changed") {
                    let target = if saved.id == "changed" {
                        local("/old-target")
                    } else {
                        saved.folder_target().expect("single").clone()
                    };
                    record.target = Some(
                        crate::favorite_identity::FavoriteTargetDigest::for_target(&target)
                            .expect("digest"),
                    );
                    record.captured_order = Some(StateObservationOrder::new(4, [3; 16]));
                    if saved.id == "unsupported" {
                        record.identity_unsupported = Some(IdentityUnsupported::NetworkVolume);
                    } else {
                        record.identity = Some(
                            FolderIdentity::new(IdentityPlatform::Windows, &[7; 8], &[3; 16], None)
                                .expect("identity"),
                        );
                    }
                }
                record
            })
            .collect(),
        ..Default::default()
    };
    document.validate().expect("validated loaded state");
    ws.favorite_health.finish_load(
        Ok(Completion {
            sequence,
            document: Some(document),
            diagnostic: None,
            guards: Vec::new(),
        }),
        &ws.hotlist,
    );
}
fn expected_health(outcome: &str) -> Value {
    json!({"last_success":"2026-11-14","last_failure":"2026-11-14","last_failure_cause":"access_denied","last_outcome":outcome})
}
#[test]
fn favorite_observations_project_latest_loaded_health_and_target_bound_identity() {
    let mut ws = fixture();
    // Build the search candidate cache before the sidecar completion arrives.
    let query = FolderSearchArgs {
        source: FolderSearchSource::Favorites,
        ..Default::default()
    };
    let _ = ws.folder_search(query.clone()).expect("old index");
    let revision = ws.hotlist.revision();
    let fresh =
        serde_json::to_value(ws.hotlist_window(0, 1, None).expect("no state")).expect("wire");
    assert!(fresh["entries"][0].get("health").is_none());
    assert_eq!(
        fresh["entries"][0]["identity"],
        json!({"status":"not_yet_recorded"})
    );
    load(&mut ws, 1, true);
    let page = ws.hotlist_window(0, 50, None).expect("page");
    for entry in &page.entries {
        let wire = serde_json::to_value(entry).expect("row");
        assert_eq!(wire["health"], expected_health("failure"), "{}", entry.id);
        let identity = match entry.id.as_str() {
            "recorded" => json!({"status":"recorded"}),
            "unsupported" => json!({"status":"unsupported","reason":"network_volume"}),
            "fresh" | "changed" => json!({"status":"not_yet_recorded"}),
            _ => json!({"status":"not_applicable"}),
        };
        assert_eq!(wire["identity"], identity, "{}", entry.id);
        for private in [
            "volume",
            "object",
            "target_digest",
            "captured_order",
            "success_order",
            "failure_order",
            "candidate",
        ] {
            assert!(wire.get(private).is_none(), "private {private}");
        }
    }
    let search = ws.folder_search(query.clone()).expect("search");
    for row in &search.rows {
        let canonical = page
            .entries
            .iter()
            .find(|entry| Some(&entry.id) == row.favorite_id.as_ref())
            .expect("favorite");
        let wire = serde_json::to_value(row).expect("search row");
        let saved = serde_json::to_value(canonical).expect("canonical");
        assert_eq!(wire["health"], saved["health"]);
        assert_eq!(wire["identity"], saved["identity"]);
        let (_, resolved) = ws
            .cached_folder_search_result(query.clone(), Some(&row.id))
            .expect("resolve result ID");
        assert_eq!(
            serde_json::to_value(resolved.expect("resolved row")).expect("wire")["health"],
            saved["health"]
        );
    }
    let pair = serde_json::to_value(&search.pairs[0]).expect("pair");
    assert_eq!(pair["health"], expected_health("failure"));
    assert_eq!(pair["identity"], json!({"status":"not_applicable"}));
    load(&mut ws, 2, false);
    assert_eq!(ws.hotlist.revision(), revision);
    assert_eq!(
        serde_json::to_value(ws.folder_search(query).expect("new health")).expect("wire")["rows"]
            [0]["health"],
        expected_health("success")
    );
    let record = ws
        .hotlist
        .favorite
        .iter_mut()
        .find(|record| record.id == "recorded")
        .expect("recorded target");
    record.place = FavoritePlace::Folder(local("/edited-after-state-load").into());
    assert_eq!(
        serde_json::to_value(ws.hotlist_window(0, 1, None).expect("edited target")).expect("wire")
            ["entries"][0]["identity"],
        json!({"status":"not_yet_recorded"})
    );
    // Restore only the fixture target to prove disabling health retains identity.
    ws.hotlist.favorite[0].place = FavoritePlace::Folder(local("/recorded").into());
    ws.favorite_health.permission = Some(Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let page =
        serde_json::to_value(ws.hotlist_window(0, 50, None).expect("health off")).expect("wire");
    let recorded = page["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|row| row["id"] == "recorded")
        .expect("recorded");
    assert!(recorded.get("health").is_none());
    assert_eq!(recorded["identity"], json!({"status":"recorded"}));
    for record in ws.hotlist.entries() {
        let wire = serde_json::to_value(record).expect("metadata");
        assert!(wire.get("health").is_none());
        assert!(wire.get("identity").is_none());
    }
}
