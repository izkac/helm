use quickthorn_api::{
    ApiErrorKind, Command, ItemFailureKind, JobId, JobSubmission, TransferOptions,
};
use serde_json::{json, Value};

#[test]
fn old_submissions_keep_default_options() {
    for name in ["Copy", "Move", "CopyTo", "MoveTo"] {
        let value = if name.ends_with("To") {
            json!({ (name): {"source": "/src/file", "target": "/out/file"} })
        } else {
            json!({ (name): {"sources": ["/src/file"], "destination": "/out"} })
        };
        let request: JobSubmission = serde_json::from_value(value.clone()).expect("legacy request");
        let options = match &request {
            JobSubmission::Copy { options, .. }
            | JobSubmission::Move { options, .. }
            | JobSubmission::CopyTo { options, .. }
            | JobSubmission::MoveTo { options, .. } => options,
            _ => panic!("expected a transfer"),
        };
        assert_eq!(*options, TransferOptions::default());
        assert_eq!(serde_json::to_value(request).expect("serialize"), value);
    }
    let wire = json!({"ConfirmTransfer": {
        "capture": 2, "destination": "/out", "interpretation": "Directory"
    }});
    let command: Command = serde_json::from_value(wire.clone()).expect("legacy confirmation");
    assert!(matches!(
        &command,
        Command::ConfirmTransfer { options, .. } if *options == TransferOptions::default()
    ));
    assert_eq!(serde_json::to_value(command).expect("serialize"), wire);
}

#[test]
fn options_roundtrip_and_keep_an_explicit_false() {
    let wire = json!({
        "filter": {
            "include": ["*.rs", "My Notes*"],
            "exclude_files": ["*.bak"],
            "exclude_folders": ["target"],
            "match_case": true
        },
        "verify": false,
        "speed_limit": 1024 * 1024
    });
    let options: TransferOptions = serde_json::from_value(wire.clone()).expect("options");
    assert_eq!(options.verify, Some(false));
    assert_ne!(options, TransferOptions::default());
    assert_eq!(serde_json::to_value(options).expect("serialize"), wire);
}

#[test]
fn speed_limit_and_verification_outcomes_are_typed() {
    let wire = json!({"SetJobSpeedLimit": {"job": 3, "limit": null}});
    let command: Command = serde_json::from_value(wire.clone()).expect("limit off");
    assert!(matches!(
        command,
        Command::SetJobSpeedLimit { limit: None, .. }
    ));
    assert_eq!(serde_json::to_value(command).expect("serialize"), wire);

    let job = JobId::new(3);
    for (kind, expected) in [
        (
            ApiErrorKind::InvalidTransferSpeedLimit {
                limit: 1,
                min: 2,
                max: 3,
            },
            json!({"InvalidTransferSpeedLimit": {"limit": 1, "min": 2, "max": 3}}),
        ),
        (
            ApiErrorKind::TerminalTransferSpeedLimit { job },
            json!({"TerminalTransferSpeedLimit": {"job": job}}),
        ),
        (
            ApiErrorKind::NotTransferJob { job },
            json!({"NotTransferJob": {"job": job}}),
        ),
        (ApiErrorKind::VerifyUnavailable, json!("verify_unavailable")),
    ] {
        check_wire(kind, expected);
    }
    check_wire(ItemFailureKind::VerifyMismatch, json!("verify_mismatch"));
    check_wire(
        ItemFailureKind::VerifyUnreadable,
        json!("verify_unreadable"),
    );
    check_wire(
        quickthorn_api::FileOutcomeRow::Verifying {
            path: "/out/file".into(),
            readback: quickthorn_api::VerificationProgress {
                bytes_read: 2,
                total_bytes: 3,
            },
        },
        json!({"verifying": {"path": "/out/file", "readback": {"bytes_read": 2, "total_bytes": 3}}}),
    );
    check_wire(
        quickthorn_api::FileOutcomeResult::Verified,
        json!("verified"),
    );
    check_wire(
        quickthorn_api::FileOutcomeResult::VerifyFailed,
        json!("verify_failed"),
    );
}

fn check_wire<T>(value: T, expected: Value)
where
    T: serde::Serialize + serde::de::DeserializeOwned + std::fmt::Debug + PartialEq,
{
    assert_eq!(
        serde_json::to_value(&value).map_err(|error| error.to_string()),
        Ok(expected.clone())
    );
    assert_eq!(
        serde_json::from_value::<T>(expected).map_err(|error| error.to_string()),
        Ok(value)
    );
}

#[test]
fn filter_query_and_partial_settings_updates_roundtrip() {
    check_wire(
        quickthorn_api::Query::ParseTransferFilter {
            text: "*.rs | target/".into(),
            match_case: true,
        },
        json!({"ParseTransferFilter": {"text": "*.rs | target/", "match_case": true}}),
    );
    for (fields, limit) in [
        (json!({"verify": false}), None),
        (json!({"verify": false, "speed_limit": null}), Some(None)),
        (
            json!({"verify": false, "speed_limit": 1024 * 1024}),
            Some(Some(1024 * 1024)),
        ),
    ] {
        let wire = json!({"UpdateSettings": {"transfer": fields}});
        let command = serde_json::from_value::<Command>(wire.clone()).expect("update settings");
        let Command::UpdateSettings { dock, .. } = &command else {
            panic!("expected UpdateSettings");
        };
        let transfer = dock.transfer.as_ref().expect("transfer fields");
        assert_eq!(transfer.verify, Some(false));
        assert_eq!(transfer.speed_limit, limit);
        assert_eq!(
            serde_json::to_value(command).expect("serialize")["UpdateSettings"]["transfer"],
            fields
        );
    }
}

#[test]
fn transfer_validation_speed_presets_roundtrip_and_stay_optional() {
    let presets = quickthorn_api::TransferSpeedPresets {
        profile: quickthorn_api::TransferSpeedProfile::Nvme,
        rates_bytes_per_sec: vec![10 * 1024 * 1024, 1024 * 1024 * 1024],
    };
    check_wire(
        presets,
        json!({
            "profile": "nvme",
            "rates_bytes_per_sec": [10_485_760, 1_073_741_824]
        }),
    );
    let legacy = json!({
        "capture": 1,
        "destination": "/out",
        "interpretation": "Directory",
        "resolved_destination": "/out",
        "refusal": null
    });
    let validation: quickthorn_api::TransferValidation =
        serde_json::from_value(legacy).expect("legacy validation without presets");
    assert_eq!(validation.speed_limit_presets, None);
}
