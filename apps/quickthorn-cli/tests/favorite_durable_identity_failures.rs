//! Actual CLI missing/no-identity, OS Trash and disabled-health persistence.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use crate::support;

use quickthorn_api::{FavoriteRecord, FavoriteRelocationObservation, FolderWorkStatus};
use quickthorn_core::favorite_state_store::FavoriteRecordedOutcome;
use serde_json::json;
use std::fs;
use support::*;

#[test]
fn missing_without_identity_uses_ordinary_failure_without_metadata_or_pane_changes() {
    let f = Fixture::new();
    let missing = f.root.join("never-existed");
    let mut cli = f.start("no-identity");
    let id = cli
        .add(FavoriteRecord::folder("", "No identity", local(&missing)))
        .record_id
        .unwrap();
    let state = f.state.load().unwrap();
    assert!(
        state.favorite.iter().all(|item| item.identity.is_none()),
        "genuinely absent identity"
    );
    let first = cli.workspace();
    cli.listing(first.left.active_tab);
    cli.listing(first.right.active_tab);
    let baseline = cli.workspace();
    let metadata = f.metadata();
    let revision = cli.hotlist().revision;
    let before_day = today();
    let result = cli.refused_open(json!({"id":id,"intent":"ordinary-missing","mode":"new_tab"}));
    // Literal Local preserves the ordinary VFS failure; Template repair's
    // Mkdir/resume state is a different production path (KF5).
    assert_eq!(result.status, FolderWorkStatus::Failed);
    assert!(result.error.is_some());
    assert!(
        result.relocation.is_none(),
        "absent identity cannot resolve a candidate"
    );
    assert!(result.tab.is_none());
    assert_eq!(cli.workspace(), baseline);
    assert_eq!(f.metadata(), metadata);
    assert_eq!(cli.hotlist().revision, revision);
    assert!(
        !missing.exists(),
        "ordinary failure must not create a folder"
    );
    let state = f.state_when(|doc| {
        doc.favorite
            .iter()
            .any(|item| item.id == id && item.health.is_some())
    });
    let recorded = state.favorite.iter().find(|item| item.id == id).unwrap();
    assert!(recorded.identity.is_none());
    let health = recorded.health.as_ref().unwrap();
    assert_eq!(health.last_outcome, FavoriteRecordedOutcome::Failure);
    assert_eq!(
        health.last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    assert_today(health.last_failure.as_ref().unwrap(), &before_day);
    cli.stop();
    let sidecar = fs::read(f.state.path()).unwrap();
    let mut fresh = f.start("no-identity-fresh");
    let observed = fresh.hotlist();
    let item = observed.entries.iter().find(|item| item.id == id).unwrap();
    assert_eq!(item.target, local(&missing));
    assert_eq!(observed.revision, revision);
    assert_eq!(
        item.health.as_ref().unwrap().last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    assert_eq!(
        item.identity,
        Some(quickthorn_api::FavoriteIdentityStatus::NotYetRecorded {})
    );
    fresh.stop();
    assert_eq!(f.metadata(), metadata);
    assert_eq!(fs::read(f.state.path()).unwrap(), sidecar);
}

#[test]
// Native macOS acceptance is explicitly waived, never executed or passed.
#[cfg(any(windows, target_os = "linux"))]
fn actual_os_trash_never_offers_update_or_navigates_and_survives_fresh_process() {
    let f = Fixture::new();
    let original = f.folder("isolated-trash-fixture");
    let mut cli = f.start("trash");
    let id = cli
        .add(FavoriteRecord::folder(
            "",
            "Actually trashed",
            local(&original),
        ))
        .record_id
        .unwrap();
    f.recorded_identity(&id, &original);
    let first = cli.workspace();
    cli.listing(first.left.active_tab);
    cli.listing(first.right.active_tab);
    let baseline = cli.workspace();
    let metadata = f.metadata();
    let revision = cli.hotlist().revision;
    let trashed = Trashed::new(&original);
    trashed.verify();
    let result = cli.open(json!({"id":id,"intent":"trash-lookup","mode":"new_tab"}));
    assert_eq!(result.status, FolderWorkStatus::Failed);
    assert!(result.tab.is_none());
    let relocation = result.relocation.as_deref().unwrap();
    #[cfg(windows)]
    assert!(
        matches!(relocation, FavoriteRelocationObservation::InTrash { favorite_id } if favorite_id == &id),
        "{relocation:?}"
    );
    #[cfg(target_os = "linux")]
    assert!(
        matches!(relocation,
        FavoriteRelocationObservation::InTrash { favorite_id } |
        FavoriteRelocationObservation::NotFound { favorite_id, limited_coverage: true }
        if favorite_id == &id),
        "truthful bounded Trash outcome: {relocation:?}"
    );
    println!(
        "actual {} Trash placement: {relocation:?}; no offer/update/navigation",
        std::env::consts::OS
    );
    assert_eq!(cli.workspace(), baseline);
    assert_eq!(f.metadata(), metadata);
    assert_eq!(cli.hotlist().revision, revision);
    let state = f.state_when(|doc| {
        doc.favorite
            .iter()
            .any(|item| item.id == id && item.health.is_some())
    });
    assert!(state
        .favorite
        .iter()
        .find(|item| item.id == id)
        .unwrap()
        .identity
        .is_some());
    cli.stop();
    let mut fresh = f.start("trash-fresh");
    let observed = fresh.hotlist();
    assert_eq!(observed.revision, revision);
    let item = observed.entries.iter().find(|item| item.id == id).unwrap();
    assert_eq!(item.target, local(&original));
    assert_eq!(
        item.identity,
        Some(quickthorn_api::FavoriteIdentityStatus::Recorded {})
    );
    assert_eq!(
        item.health.as_ref().unwrap().last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    fresh.stop();
    assert_eq!(f.metadata(), metadata);
    assert_eq!(f.state.load().unwrap(), state);
    trashed.verify();
    drop(trashed); // exact-ID Windows cleanup / exact Linux receipt restore
}

#[test]
fn settings_cli_disable_clears_health_preserves_identity_and_fresh_opens_record_nothing() {
    let f = Fixture::new();
    let original = f.folder("health-enabled-then-disabled");
    let moved = f.root.join("health-disabled-renamed");
    let mut cli = f.start("health-seed");
    let id = cli
        .add(FavoriteRecord::folder(
            "",
            "Health switch",
            local(&original),
        ))
        .record_id
        .unwrap();
    let opened = cli.open(json!({"id":id,"intent":"health-seed","mode":"new_tab"}));
    assert_eq!(opened.status, FolderWorkStatus::Opened);
    assert!(cli
        .listing(opened.tab.unwrap())
        .rows
        .iter()
        .any(|row| row.name == "arrival.txt"));
    let seeded = f.state_when(|doc| {
        doc.favorite.iter().any(|item| {
            item.id == id
                && item.identity.is_some()
                && item
                    .health
                    .as_ref()
                    .is_some_and(|health| health.last_outcome == FavoriteRecordedOutcome::Success)
        })
    });
    let metadata = f.metadata();
    let revision = cli.hotlist().revision;
    cli.stop();
    f.disable_health();
    let disabled = f.state.load().unwrap();
    assert!(!disabled.health_enabled);
    assert!(disabled.favorite.iter().all(|item| item.health.is_none()));
    let before = seeded.favorite.iter().find(|item| item.id == id).unwrap();
    let after = disabled.favorite.iter().find(|item| item.id == id).unwrap();
    assert_eq!(after.identity, before.identity);
    assert_eq!(after.target, before.target);
    assert_eq!(after.captured_order, before.captured_order);
    let sidecar = fs::read(f.state.path()).unwrap();
    let mut fresh = f.start("health-disabled-opens");
    assert_eq!(
        fresh
            .hotlist()
            .entries
            .iter()
            .find(|item| item.id == id)
            .unwrap()
            .health,
        None
    );
    let successful = fresh.open(json!({"id":id,"intent":"disabled-success","mode":"new_tab"}));
    assert_eq!(successful.status, FolderWorkStatus::Opened);
    let listing = fresh.listing(successful.tab.unwrap());
    assert!(listing.rows.iter().any(|row| row.name == "arrival.txt"));
    fs::rename(&original, &moved).unwrap();
    let failed = fresh.open(json!({"id":id,"intent":"disabled-failure","mode":"new_tab"}));
    assert_eq!(failed.status, FolderWorkStatus::Failed);
    assert!(
        matches!(failed.relocation.as_deref(), Some(FavoriteRelocationObservation::Offered { favorite_id, .. }) if favorite_id == &id),
        "identity remains usable while health is disabled: {failed:?}"
    );
    fresh.stop();
    assert_eq!(f.state.load().unwrap(), disabled);
    assert_eq!(
        fs::read(f.state.path()).unwrap(),
        sidecar,
        "successful and failed opens cannot revive health"
    );
    let mut fresh = f.start("health-disabled-fresh");
    let observed = fresh.hotlist();
    assert_eq!(observed.revision, revision);
    let item = observed.entries.iter().find(|item| item.id == id).unwrap();
    assert_eq!(item.health, None);
    assert_eq!(
        item.identity,
        Some(quickthorn_api::FavoriteIdentityStatus::Recorded {})
    );
    fresh.stop();
    assert_eq!(f.metadata(), metadata);
    assert_eq!(fs::read(f.state.path()).unwrap(), sidecar);
    assert!(!f.settings.load().unwrap().favorites.record_health);
}
