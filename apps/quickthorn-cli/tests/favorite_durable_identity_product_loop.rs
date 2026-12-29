//! Real `quickthorn-cli workspace` offer/confirmation, navigation and persistence.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use crate::support;

use quickthorn_api::{
    FavoriteRecord, FavoriteRelocationObservation, FolderWorkStatus, HotlistRelocateResult,
};
use quickthorn_core::favorite_state_store::FavoriteRecordedOutcome;
use serde_json::json;
use std::fs;
use support::*;

fn record(path: &std::path::Path) -> FavoriteRecord {
    let mut record = FavoriteRecord::folder("", "Renamed with preset", local(path));
    let quickthorn_api::FavoritePlace::Folder(place) = &mut record.place else {
        unreachable!()
    };
    place.view = Some(
        serde_json::from_value(json!({"sort":{"key":"size","direction":"desc"},"filter":"*.txt"}))
            .unwrap(),
    );
    record
}

fn offered(
    open: &quickthorn_api::FolderOpenResult,
    id: &str,
    candidate: &std::path::Path,
) -> String {
    assert_eq!(open.status, FolderWorkStatus::Failed);
    assert!(open.tab.is_none(), "offer cannot create or navigate a tab");
    match open.relocation.as_deref().unwrap() {
        FavoriteRelocationObservation::Offered {
            favorite_id,
            candidate: actual,
            token,
            expires_at,
        } => {
            assert_eq!(favorite_id, id);
            assert_eq!(actual, &vpath(candidate));
            assert!(!expires_at.is_empty());
            assert!(!token.is_empty());
            token.clone()
        }
        other => panic!("expected actual renamed-folder offer: {other:?}"),
    }
}

fn assert_arrival(
    cli: &mut Live,
    open: quickthorn_api::FolderOpenResult,
    moved: &std::path::Path,
    pane: &str,
) {
    let open = cli.settle(open);
    assert_eq!(open.status, FolderWorkStatus::Opened, "{open:?}");
    assert!(open.error.is_none());
    let tab = open.tab.unwrap();
    let window = cli.listing(tab);
    let expected = ["arrival.txt", "small.txt"];
    assert_eq!(
        window
            .rows
            .iter()
            .filter(|row| !row.is_parent)
            .map(|row| row.name.as_str())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(window.total, expected.len() as u64);
    assert_eq!(
        window
            .rows
            .iter()
            .find(|row| row.name == "arrival.txt")
            .unwrap()
            .size,
        fs::read(moved.join("arrival.txt")).unwrap().len() as u64
    );
    assert_eq!(
        fs::read(moved.join("arrival.txt")).unwrap(),
        b"durable identity payload"
    );
    let workspace = cli.workspace();
    let side = if pane == "left" {
        &workspace.left
    } else {
        &workspace.right
    };
    assert_eq!(side.active_tab, tab);
    let actual = side.tabs.iter().find(|item| item.tab == tab).unwrap();
    assert_eq!(actual.path.as_ref().unwrap().as_str(), vpath(moved));
    assert_eq!(actual.sort_key, Some(quickthorn_api::SortKey::Size));
    assert_eq!(
        actual.sort_direction,
        Some(quickthorn_api::SortDirection::Desc)
    );
    assert_eq!(actual.filter.as_deref(), Some("*.txt"));
}

#[test]
fn renamed_favorite_update_lists_captured_tab_records_today_and_undo_persists() {
    let f = Fixture::new();
    let original = f.folder("original-update");
    let moved = f.root.join("renamed-update");
    let before_day = today();
    let mut cli = f.start("update");
    let saved = cli.add(record(&original));
    let id = saved.record_id.unwrap();
    f.recorded_identity(&id, &original);
    let initial = cli.workspace();
    cli.listing(initial.left.active_tab);
    cli.listing(initial.right.active_tab);
    let baseline = cli.workspace();
    let metadata = f.metadata();
    let revision = cli.hotlist().revision;
    fs::rename(&original, &moved).unwrap();
    let missing = cli.open(json!({"id":id,"intent":"update-offer","mode":"new_tab"}));
    let token = offered(&missing, &id, &moved);
    assert_eq!(f.metadata(), metadata);
    assert_eq!(cli.hotlist().revision, revision);
    assert_eq!(
        cli.workspace(),
        baseline,
        "offer must retain both pane/tab strips"
    );

    let confirmation: HotlistRelocateResult = serde_json::from_value(cli.record(
        &format!(
            "exec hotlist.relocate {}",
            json!({"id":id,"token":token,"choice":"update_and_open","expected_revision":revision})
        ),
        "favorite-relocation",
    ))
    .unwrap();
    let HotlistRelocateResult::Updated { mutation, open } = confirmation else {
        panic!("actual update required: {confirmation:?}")
    };
    assert!(mutation.changed);
    assert_eq!(mutation.record_id.as_deref(), Some(id.as_str()));
    assert_ne!(mutation.revision, revision);
    let undo = mutation.undo_token.unwrap();
    assert_arrival(&mut cli, open, &moved, "left");
    let opened = cli.workspace();
    assert_eq!(
        opened.left.tabs.len(),
        baseline.left.tabs.len() + 1,
        "captured new-tab mode"
    );
    assert_eq!(opened.right, baseline.right);
    assert_eq!(
        cli.hotlist()
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .unwrap()
            .target,
        local(&moved)
    );
    let state = f.state_when(|doc| {
        doc.favorite.iter().any(|item| {
            item.id == id
                && item
                    .health
                    .as_ref()
                    .is_some_and(|health| health.last_outcome == FavoriteRecordedOutcome::Success)
        })
    });
    let health = state
        .favorite
        .iter()
        .find(|item| item.id == id)
        .unwrap()
        .health
        .as_ref()
        .unwrap();
    assert_today(health.last_success.as_ref().unwrap(), &before_day);
    assert_today(health.last_failure.as_ref().unwrap(), &before_day);
    assert_eq!(
        health.last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    f.recorded_identity(&id, &moved);
    let updated_metadata = f.metadata();
    assert_ne!(updated_metadata, metadata);
    let mut fresh = f.start("update-fresh");
    let persisted = fresh.hotlist();
    assert_eq!(persisted.revision, mutation.revision);
    let entry = persisted
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .unwrap();
    assert_eq!(entry.target, local(&moved));
    assert_today(
        &quickthorn_core::favorite_state_store::FavoriteStateDay::parse(
            entry
                .health
                .as_ref()
                .unwrap()
                .last_success
                .as_ref()
                .unwrap(),
        )
        .unwrap(),
        &before_day,
    );
    assert_eq!(f.metadata(), updated_metadata);
    fresh.stop();

    let undone: quickthorn_api::FavoriteMutationResult = serde_json::from_value(cli.record(
        &format!(
            "exec hotlist.undo {}",
            json!({"expected_revision":mutation.revision,"mutation":{"kind":"undo","token":undo}})
        ),
        "favorite-mutation",
    ))
    .unwrap();
    assert!(undone.changed);
    assert_eq!(
        cli.hotlist()
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .unwrap()
            .target,
        local(&original)
    );
    assert!(!original.exists());
    assert_eq!(
        fs::read(moved.join("arrival.txt")).unwrap(),
        b"durable identity payload"
    );
    cli.stop();
    let mut fresh = f.start("undo-fresh");
    let restored = fresh.hotlist();
    assert_eq!(restored.revision, undone.revision);
    assert_eq!(
        restored
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .unwrap()
            .target,
        local(&original)
    );
    fresh.stop();
    assert_eq!(
        f.favorites.load().unwrap().entries()[0].folder_target(),
        Some(&local(&original))
    );
}

#[test]
fn renamed_favorite_open_once_keeps_metadata_health_identity_and_captured_other_mode() {
    let f = Fixture::new();
    let original = f.folder("original-once");
    let moved = f.root.join("renamed-once");
    let mut cli = f.start("open-once");
    let id = cli.add(record(&original)).record_id.unwrap();
    f.recorded_identity(&id, &original);
    let first = cli.workspace();
    cli.listing(first.left.active_tab);
    cli.listing(first.right.active_tab);
    let baseline = cli.workspace();
    let metadata = f.metadata();
    let revision = cli.hotlist().revision;
    fs::rename(&original, &moved).unwrap();
    let missing = cli.open(json!({"id":id,"intent":"once-offer","mode":"other"}));
    let token = offered(&missing, &id, &moved);
    assert_eq!(cli.workspace(), baseline);
    assert_eq!(f.metadata(), metadata);
    let state = f.state_when(|doc| {
        doc.favorite.iter().any(|item| {
            item.id == id
                && item
                    .health
                    .as_ref()
                    .is_some_and(|health| health.last_outcome == FavoriteRecordedOutcome::Failure)
        })
    });
    let state_bytes = fs::read(f.state.path()).unwrap();
    let once: HotlistRelocateResult = serde_json::from_value(cli.record(
        &format!(
            "exec hotlist.relocate {}",
            json!({"id":id,"token":token,"choice":"open_once","expected_revision":revision})
        ),
        "favorite-relocation",
    ))
    .unwrap();
    let HotlistRelocateResult::OpenOnce { open } = once else {
        panic!("actual one-time navigation required: {once:?}")
    };
    assert_arrival(&mut cli, open, &moved, "right");
    let opened = cli.workspace();
    assert_eq!(opened.left, baseline.left);
    assert_eq!(opened.right.tabs.len(), baseline.right.tabs.len());
    assert_eq!(
        opened.right.active_tab, baseline.right.active_tab,
        "captured other-pane current tab"
    );
    assert_eq!(cli.hotlist().revision, revision);
    assert_eq!(f.metadata(), metadata);
    cli.stop();
    assert_eq!(
        f.state.load().unwrap(),
        state,
        "Open once has no saved-favorite health/capture provenance"
    );
    assert_eq!(fs::read(f.state.path()).unwrap(), state_bytes);
    let mut fresh = f.start("open-once-fresh");
    let persisted = fresh.hotlist();
    assert_eq!(persisted.revision, revision);
    assert_eq!(
        persisted
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .unwrap()
            .target,
        local(&original)
    );
    fresh.stop();
    assert_eq!(f.metadata(), metadata);
    assert_eq!(fs::read(f.state.path()).unwrap(), state_bytes);
}
