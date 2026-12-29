use quickthorn_api::{
    FavoritesImportNoteKind, FavoritesImportStatus, FavoritesImportUnsupportedReason,
};
use quickthorn_api::{FavoritesImportSource, FavoritesInterchangeError};
use quickthorn_core::favorites_interchange::probe_explorer_source;
use quickthorn_core::favorites_interchange::ImportTarget;
use quickthorn_platform::quick_access::{FakeQuickAccess, QuickAccessError, QuickAccessItem};
use quickthorn_platform::quick_access::{QuickAccessProbe, QuickAccessRequest};
use std::{path::PathBuf, sync::Arc};

fn item(folder: bool, filesystem: bool, stream: bool) -> QuickAccessItem {
    QuickAccessItem {
        display_name: "Folder\u{202e}\n".into(),
        path: Some(PathBuf::from("C:/fixture/folder")),
        folder,
        filesystem,
        stream,
    }
}
#[test]
fn quick_access_adapter_preserves_native_facts_and_reports_unsupported_shell_items() {
    let fake = FakeQuickAccess::new();
    let fixture = vec![
        item(true, true, false),
        item(true, true, true),
        item(false, true, true),
        item(true, false, false),
    ];
    let expected_supported: Vec<_> = fixture
        .iter()
        .map(|i| i.folder && i.filesystem && !i.stream)
        .collect();
    let native = fixture[0].path.clone().unwrap();
    fake.push(Ok(fixture));
    let parsed = probe_explorer_source(&fake, &QuickAccessRequest::default()).unwrap();
    assert_eq!(parsed.source, FavoritesImportSource::Explorer);
    assert_eq!(parsed.entries.len(), expected_supported.len());
    assert!(
        matches!(parsed.entries[0].primary.as_ref(),Some(ImportTarget::Native(path)) if path == &native)
    );
    for (entry, supported) in parsed.entries.iter().zip(expected_supported) {
        assert_eq!(entry.primary.is_some(), supported);
        assert_eq!(
            entry.status,
            if supported {
                None
            } else {
                Some(FavoritesImportStatus::Unsupported)
            }
        );
        assert_eq!(
            entry.reason,
            if supported {
                None
            } else {
                Some(FavoritesImportUnsupportedReason::NotFilesystemFolder)
            }
        );
        assert!(entry
            .notes
            .iter()
            .any(|n| n.kind == FavoritesImportNoteKind::PinStateUnknown));
        assert!(!entry.label.contains(['\n', '\u{202e}']));
    }
}
#[test]
fn quick_access_adapter_propagates_typed_failures_and_never_returns_empty_success() {
    for (failure, expected) in [
        (
            QuickAccessError::TimedOut,
            FavoritesInterchangeError::Timeout,
        ),
        (
            QuickAccessError::Cancelled,
            FavoritesInterchangeError::Cancelled,
        ),
        (
            QuickAccessError::Unavailable,
            FavoritesInterchangeError::SourceUnavailable {
                source: FavoritesImportSource::Explorer,
                platform: "Windows".into(),
            },
        ),
    ] {
        let fake = FakeQuickAccess::new();
        fake.push(Err(failure));
        assert_eq!(
            probe_explorer_source(&fake, &QuickAccessRequest::default()),
            Err(expected)
        );
    }
    let fake = FakeQuickAccess::new();
    fake.set_handler(Arc::new(|request| {
        request.cancel();
        Ok(vec![item(true, true, false)])
    }));
    assert_eq!(
        probe_explorer_source(&fake, &QuickAccessRequest::default()),
        Err(FavoritesInterchangeError::Cancelled)
    );
}
#[test]
fn quick_access_adapter_redacts_whole_credential_bearing_row() {
    let fake = FakeQuickAccess::new();
    let mut unsafe_item = item(true, true, false);
    unsafe_item.display_name = "private-password".into();
    unsafe_item.path = Some(PathBuf::from("sftp://user:private-password@host/"));
    fake.push(Ok(vec![unsafe_item]));
    let parsed = probe_explorer_source(&fake, &QuickAccessRequest::default()).unwrap();
    assert_eq!(parsed.entries.len(), 1);
    assert!(parsed.entries[0].primary.is_none());
    assert_eq!(
        parsed.entries[0].reason,
        Some(FavoritesImportUnsupportedReason::Credentials)
    );
    assert!(!format!("{parsed:?}").contains("private-password"));
}
#[test]
fn quick_access_adapter_keeps_numeric_sanitation_notes_when_redacting_whole_row() {
    let fake = FakeQuickAccess::new();
    let display = "private-password\n\u{202e}";
    let controls = display.chars().filter(|c| c.is_control()).count();
    let bidi = display
        .chars()
        .filter(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .count();
    let mut unsafe_item = item(true, true, false);
    unsafe_item.display_name = display.into();
    unsafe_item.path = Some(PathBuf::from("sftp://user:private-password@host/"));
    fake.push(Ok(vec![unsafe_item]));
    let parsed = probe_explorer_source(&fake, &QuickAccessRequest::default()).unwrap();
    let entry = &parsed.entries[0];
    assert_eq!(
        entry.reason,
        Some(FavoritesImportUnsupportedReason::Credentials)
    );
    assert!(entry.primary.is_none());
    assert!(!format!("{parsed:?}").contains("private-password"));
    assert!(entry
        .notes
        .iter()
        .any(|n| n.kind == FavoritesImportNoteKind::PinStateUnknown));
    for (kind, count) in [
        (FavoritesImportNoteKind::ControlsRemoved, controls),
        (FavoritesImportNoteKind::BidiRemoved, bidi),
    ] {
        assert!(
            entry
                .notes
                .iter()
                .any(|n| n.kind == kind && n.detail.as_deref() == Some(count.to_string().as_str())),
            "missing numeric note {kind:?}"
        );
    }
}
#[test]
fn quick_access_adapter_accepts_exact_cap_with_global_report() {
    let fake = FakeQuickAccess::new();
    let fixture = vec![item(true, true, false); quickthorn_platform::quick_access::MAX_ITEMS];
    let expected = fixture.len();
    fake.push(Ok(fixture));
    let parsed = probe_explorer_source(&fake, &QuickAccessRequest::default()).unwrap();
    assert_eq!(parsed.entries.len(), expected);
    assert!(parsed
        .reports
        .iter()
        .any(|note| serde_json::to_value(note.kind).unwrap() == "source_limit_reached"));
}
#[test]
fn quick_access_adapter_refuses_oversized_hostile_probe() {
    struct Hostile;
    impl QuickAccessProbe for Hostile {
        fn enumerate(
            &self,
            _: &QuickAccessRequest,
        ) -> Result<quickthorn_platform::quick_access::QuickAccessSnapshot, QuickAccessError>
        {
            Ok(quickthorn_platform::quick_access::QuickAccessSnapshot {
                entries: vec![
                    quickthorn_platform::quick_access::QuickAccessEntry {
                        display_name: "fixture".into(),
                        path: None
                    };
                    quickthorn_platform::quick_access::MAX_ITEMS + 1
                ],
                limit_reached: false,
            })
        }
    }
    assert_eq!(
        probe_explorer_source(&Hostile, &QuickAccessRequest::default()),
        Err(FavoritesInterchangeError::LimitExceeded {
            bound: quickthorn_api::FavoritesImportBound::Candidates,
            limit: quickthorn_platform::quick_access::MAX_ITEMS as u64
        })
    );
}
