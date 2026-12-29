//! Task 5.1: preserve shared observations and receipts in actual CLI output.
#![allow(clippy::expect_used)]

use super::{format_exec_result, format_hotlist, DispatchContext};
use quickthorn_api::{
    ApiError, ApiErrorKind, FavoriteFailureCause, FavoriteHealthOutcome, FavoriteIdentityStatus,
    FavoriteIdentityUnsupportedReason, FavoriteMutation, FavoriteMutationResult, FavoriteRecord,
    FavoriteRelocationObservation, FavoriteTarget, FolderOpenResult, FolderWorkStatus,
    HotlistRelocateResult, HotlistWindow, Query, QueryResult, RelocationStaleReason, TabId,
};
use quickthorn_core::favorite_identity::FavoriteTargetDigest;
use quickthorn_core::favorite_state_store::{
    FavoriteHealthState, FavoriteRecordedOutcome, FavoriteStateDay, FavoriteStateDocument,
    FavoriteStateRecord, FavoriteStateStore, StateObservationOrder,
};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_platform::folder_identity::{FolderIdentity, IdentityPlatform, IdentityUnsupported};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn payload(line: &str, prefix: &str) -> Value {
    assert_eq!(line.lines().count(), 1, "one complete CLI record");
    serde_json::from_str(
        line.strip_prefix(&format!("{prefix}: "))
            .expect("typed result has its CLI prefix"),
    )
    .expect("CLI emits valid JSON")
}

fn assert_public(value: &Value) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                assert!(
                    ![
                        "volume",
                        "object",
                        "guard_seconds",
                        "guard_nanos",
                        "candidate",
                        "token",
                        "expires_at",
                    ]
                    .contains(&key.as_str()),
                    "private identity or activation-only field leaked: {key}"
                );
                assert_public(value);
            }
        }
        Value::Array(values) => values.iter().for_each(assert_public),
        _ => {}
    }
}

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("fixture path")
}

#[test]
fn hotlist_output_preserves_loaded_health_identity_and_absent_fields() {
    let directory = tempfile::tempdir().expect("stores");
    let store = FavoriteStore::at(directory.path().join("favorites.toml"));
    let records = [
        FavoriteRecord::folder(
            "recorded",
            "Recorded",
            favorite_local_target(&path("/first")),
        ),
        FavoriteRecord::folder(
            "unsupported",
            "Unsupported",
            favorite_local_target(&path("/second")),
        ),
        FavoriteRecord::folder(
            "uncaptured",
            "Uncaptured",
            favorite_local_target(&path("/third")),
        ),
        FavoriteRecord::folder(
            "remote",
            "Remote",
            FavoriteTarget::SavedConnection {
                connection_id: "archive-server".into(),
                relative_path: "reports".into(),
            },
        ),
    ];
    for record in &records {
        store
            .mutate(
                None,
                FavoriteMutation::Add {
                    record: record.clone(),
                },
            )
            .expect("seed favorite");
    }
    let day = |value| FavoriteStateDay::parse(value).expect("local day");
    let order = |value| StateObservationOrder::new(value, [value as u8; 16]);
    let states = [
        FavoriteStateRecord {
            id: records[0].id.clone(),
            target: Some(
                FavoriteTargetDigest::for_target(records[0].folder_target().expect("local"))
                    .expect("digest"),
            ),
            captured_order: Some(order(1)),
            identity: Some(
                FolderIdentity::new(IdentityPlatform::Windows, &[0xa1; 8], &[0xb2; 16], None)
                    .expect("private identity"),
            ),
            identity_unsupported: None,
            health: Some(FavoriteHealthState {
                last_success: Some(day("2026-11-10")),
                success_order: Some(order(2)),
                last_failure: Some(day("2026-11-12")),
                failure_order: Some(order(3)),
                last_failure_cause: Some(FavoriteFailureCause::AccessDenied),
                last_outcome: FavoriteRecordedOutcome::Failure,
            }),
        },
        FavoriteStateRecord {
            id: records[1].id.clone(),
            target: Some(
                FavoriteTargetDigest::for_target(records[1].folder_target().expect("local"))
                    .expect("digest"),
            ),
            captured_order: Some(order(4)),
            identity: None,
            identity_unsupported: Some(IdentityUnsupported::FileSystem),
            health: Some(FavoriteHealthState {
                last_success: Some(day("2026-11-13")),
                success_order: Some(order(5)),
                last_failure: None,
                failure_order: None,
                last_failure_cause: None,
                last_outcome: FavoriteRecordedOutcome::Success,
            }),
        },
        FavoriteStateRecord {
            id: records[3].id.clone(),
            target: None,
            captured_order: None,
            identity: None,
            identity_unsupported: None,
            health: Some(FavoriteHealthState {
                last_success: None,
                success_order: None,
                last_failure: Some(day("2026-11-14")),
                failure_order: Some(order(6)),
                last_failure_cause: Some(FavoriteFailureCause::ConnectionMissing),
                last_outcome: FavoriteRecordedOutcome::Failure,
            }),
        },
    ];
    let state = FavoriteStateDocument {
        // Deliberately disagree with saved order: observations must join by ID.
        favorite: states.iter().rev().cloned().collect(),
        ..Default::default()
    };
    std::fs::write(
        FavoriteStateStore::for_favorites(&store).path(),
        toml::to_string(&state).expect("sidecar"),
    )
    .expect("seed recorded state");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(FakeVfs::builder().dir("/left").dir("/right").build()),
    );
    let mut workspace = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach favorites");
    let deadline = Instant::now() + Duration::from_secs(5);
    while workspace.cached_favorite_state("remote").is_none() {
        workspace.poll_favorite_health_cache();
        assert!(Instant::now() < deadline, "recorded state did not load");
        std::thread::yield_now();
    }
    let context = DispatchContext {
        registry: quickthorn_core::build_registry().expect("registry"),
        keymap: quickthorn_core::default_keymap().expect("keymap"),
    };
    let bytes = std::fs::read(store.path()).expect("original metadata");
    let rendered = format_hotlist(
        &mut workspace,
        &context,
        Query::Hotlist {
            offset: 0,
            len: 50,
            expected_revision: None,
            filter: None,
        },
    )
    .expect("production hotlist formatter");
    let wire = payload(&rendered, "hotlist");
    let window: HotlistWindow = serde_json::from_value(wire.clone()).expect("shared window");
    assert_eq!(window.total as usize, records.len());
    for (entry, record) in window.entries.iter().zip(&records) {
        assert_eq!(entry.id, record.id);
        assert_eq!(
            &entry.target,
            record.folder_target().expect("folder target")
        );
        if let Some(state) = states.iter().find(|state| state.id == entry.id) {
            let health = entry
                .health
                .as_ref()
                .expect("recorded health survives formatting");
            let expected = state.health.as_ref().expect("fixture health");
            assert_eq!(
                health.last_success,
                expected.last_success.as_ref().map(ToString::to_string)
            );
            assert_eq!(
                health.last_failure,
                expected.last_failure.as_ref().map(ToString::to_string)
            );
            assert_eq!(health.last_failure_cause, expected.last_failure_cause);
            assert_eq!(
                health.last_outcome,
                match expected.last_outcome {
                    FavoriteRecordedOutcome::Success => FavoriteHealthOutcome::Success,
                    FavoriteRecordedOutcome::Failure => FavoriteHealthOutcome::Failure,
                }
            );
        } else {
            assert!(entry.health.is_none());
        }
    }
    assert_eq!(
        window
            .entries
            .iter()
            .map(|entry| entry.identity.clone())
            .collect::<Vec<_>>(),
        vec![
            Some(FavoriteIdentityStatus::Recorded {}),
            Some(FavoriteIdentityStatus::Unsupported {
                reason: FavoriteIdentityUnsupportedReason::FileSystem
            }),
            Some(FavoriteIdentityStatus::NotYetRecorded {}),
            Some(FavoriteIdentityStatus::NotApplicable {}),
        ]
    );
    assert!(wire["entries"][1]["health"].get("last_failure").is_none());
    assert!(wire["entries"][1]["health"]
        .get("last_failure_cause")
        .is_none());
    assert!(wire["entries"][2].get("health").is_none());
    assert!(wire["entries"][3]["health"].get("last_success").is_none());
    assert_public(&wire);
    let page = format_hotlist(
        &mut workspace,
        &context,
        Query::Hotlist {
            offset: 1,
            len: 2,
            expected_revision: Some(window.revision.clone()),
            filter: None,
        },
    )
    .expect("production paged formatter");
    let page_wire = payload(&page, "hotlist");
    assert_eq!(
        page_wire["entries"],
        json!([wire["entries"][1], wire["entries"][2]])
    );
    assert_eq!(page_wire["offset"], 1);
    assert_eq!(
        std::fs::read(store.path()).expect("metadata after query"),
        bytes
    );
    insta::assert_snapshot!("hotlist_recorded_observations", format!("{rendered}{page}"));
}

fn open(intent: &str, status: FolderWorkStatus) -> FolderOpenResult {
    FolderOpenResult {
        intent: intent.into(),
        status,
        tab: Some(TabId::new(7)),
        error: None,
        connection_attempt: None,
        relocation: None,
        resolution: None,
        offer_forget: false,
    }
}

fn error(kind: ApiErrorKind, reason: &str) -> ApiError {
    ApiError {
        kind,
        target: Some("/moved/reports".into()),
        reason: reason.into(),
        action: Some("Refresh".into()),
    }
}

#[test]
fn folder_open_output_preserves_every_typed_relocation_lookup() {
    let favorite_id = "lookup-favorite".to_owned();
    let observations = [
        FavoriteRelocationObservation::Offered {
            favorite_id: favorite_id.clone(),
            candidate: "/moved/reports".into(),
            token: "0123456789abcdef0123456789abcdef".into(),
            expires_at: "2026-11-14T12:05:00Z".into(),
        },
        FavoriteRelocationObservation::InTrash {
            favorite_id: favorite_id.clone(),
        },
        FavoriteRelocationObservation::NotFound {
            favorite_id: favorite_id.clone(),
            limited_coverage: true,
        },
        FavoriteRelocationObservation::NotFound {
            favorite_id: favorite_id.clone(),
            limited_coverage: false,
        },
        FavoriteRelocationObservation::Ambiguous {
            favorite_id: favorite_id.clone(),
        },
        FavoriteRelocationObservation::VolumeUnavailable {
            favorite_id: favorite_id.clone(),
        },
        FavoriteRelocationObservation::VolumeMismatch {
            favorite_id: favorite_id.clone(),
        },
        FavoriteRelocationObservation::TimedOut {
            favorite_id: favorite_id.clone(),
        },
        FavoriteRelocationObservation::Busy {
            favorite_id: favorite_id.clone(),
        },
    ];
    let mut output = String::new();
    for (index, observation) in observations.into_iter().enumerate() {
        let mut expected = open(&format!("lookup-{index}"), FolderWorkStatus::Failed);
        expected.error = Some(error(
            ApiErrorKind::Vfs,
            "original favorite path is missing",
        ));
        expected.connection_attempt = Some(19 + index as u64);
        expected.relocation = Some(Box::new(observation));
        let rendered = format_exec_result(&QueryResult::FolderOpen(expected.clone()))
            .expect("production open formatter");
        let wire = payload(&rendered, "folder-open");
        assert_eq!(
            serde_json::from_value::<FolderOpenResult>(wire.clone()).expect("shared open receipt"),
            expected
        );
        assert_eq!(wire["relocation"]["favorite_id"], favorite_id);
        if index == 0 {
            assert_eq!(wire["relocation"]["candidate"], "/moved/reports");
            assert_eq!(
                wire["relocation"]["token"],
                "0123456789abcdef0123456789abcdef"
            );
            assert_eq!(wire["relocation"]["expires_at"], "2026-11-14T12:05:00Z");
        } else {
            for field in ["candidate", "token", "expires_at"] {
                assert!(wire["relocation"].get(field).is_none());
            }
        }
        output.push_str(&rendered);
    }
    insta::assert_snapshot!("folder_open_relocation_lookups", output);
}

#[test]
fn relocation_output_preserves_mutation_undo_and_honest_nested_activation() {
    let mutation = FavoriteMutationResult {
        revision: "8:0123456789abcdef".into(),
        record_id: Some("updated-favorite".into()),
        changed: true,
        undo_token: Some("undo-committed-target-edit".into()),
    };
    let mut outcomes = Vec::new();
    for (index, status) in [
        FolderWorkStatus::Pending,
        FolderWorkStatus::Opened,
        FolderWorkStatus::Failed,
        FolderWorkStatus::Stale,
    ]
    .into_iter()
    .enumerate()
    {
        let mut nested = open(&format!("update-{index}"), status);
        nested.connection_attempt = Some(71 + index as u64);
        if status == FolderWorkStatus::Failed {
            nested.error = Some(error(
                ApiErrorKind::Vfs,
                "listing failed after target edit committed",
            ));
        }
        outcomes.push(HotlistRelocateResult::Updated {
            mutation: mutation.clone(),
            open: nested,
        });
    }
    outcomes.push(HotlistRelocateResult::OpenOnce {
        open: open("open-once", FolderWorkStatus::Opened),
    });
    for reason in [
        RelocationStaleReason::UnknownToken,
        RelocationStaleReason::Expired,
        RelocationStaleReason::TargetChanged,
        RelocationStaleReason::CandidateChanged,
        RelocationStaleReason::Superseded,
        RelocationStaleReason::ContextChanged,
    ] {
        outcomes.push(HotlistRelocateResult::StaleOffer { reason });
    }
    for available in [true, false] {
        outcomes.push(HotlistRelocateResult::RevisionConflict {
            error: error(ApiErrorKind::FavoriteConflict, "metadata revision changed"),
            open_once_available: available,
            expires_at: "2026-11-14T12:07:00Z".into(),
        });
    }
    outcomes.push(HotlistRelocateResult::VerificationFailed {
        error: error(ApiErrorKind::Vfs, "candidate identity verification failed"),
    });
    let mut output = String::new();
    for expected in outcomes {
        let rendered =
            format_exec_result(&QueryResult::FavoriteRelocation(Box::new(expected.clone())))
                .expect("production relocation formatter");
        let wire = payload(&rendered, "favorite-relocation");
        assert_eq!(
            serde_json::from_value::<HotlistRelocateResult>(wire.clone())
                .expect("shared confirmation receipt"),
            expected
        );
        if let HotlistRelocateResult::Updated {
            mutation: expected, ..
        } = expected
        {
            assert_eq!(wire["mutation"]["changed"], expected.changed);
            assert_eq!(wire["mutation"]["record_id"], json!(expected.record_id));
            assert_eq!(wire["mutation"]["revision"], expected.revision);
            assert_eq!(wire["mutation"]["undo_token"], json!(expected.undo_token));
        } else {
            assert!(
                wire.get("mutation").is_none(),
                "non-update must not invent a write receipt"
            );
        }
        output.push_str(&rendered);
    }
    insta::assert_snapshot!("favorite_relocation_confirmations", output);
}
