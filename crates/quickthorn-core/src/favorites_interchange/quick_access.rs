use super::{
    note, sanitize_label, ImportTarget, ParsedFavoriteEntry, ParsedFavoritesSource, SafeImportText,
};
use quickthorn_api::{
    FavoritesImportBound, FavoritesImportNoteKind, FavoritesImportSource, FavoritesImportStatus,
    FavoritesImportUnsupportedReason, FavoritesInterchangeError, FavoritesInterchangeOperation,
};
use quickthorn_platform::quick_access::{
    QuickAccessError, QuickAccessProbe, QuickAccessRequest, MAX_ITEMS,
};
use std::sync::Arc;

/// Off-lock source adapter. The preview owner must check its identity before
/// publication and leave every Explorer candidate unselected.
pub fn probe_explorer_source(
    probe: &dyn QuickAccessProbe,
    request: &QuickAccessRequest,
) -> Result<ParsedFavoritesSource, FavoritesInterchangeError> {
    probe_explorer_source_with_digest(probe, request).map(|(source, _)| source)
}

/// Bind the exact enumerated facts before redaction or display sanitization.
pub(crate) fn probe_explorer_source_with_digest(
    probe: &dyn QuickAccessProbe,
    request: &QuickAccessRequest,
) -> Result<(ParsedFavoritesSource, String), FavoritesInterchangeError> {
    let snapshot = probe.enumerate(request).map_err(map_error)?;
    if snapshot.entries.len() > MAX_ITEMS {
        return Err(FavoritesInterchangeError::LimitExceeded {
            bound: FavoritesImportBound::Candidates,
            limit: MAX_ITEMS as u64,
        });
    }
    let mut hash = blake3::Hasher::new();
    hash.update(b"quickthorn-explorer-preview-v1");
    hash.update(&(snapshot.entries.len() as u64).to_le_bytes());
    hash.update(&[u8::from(snapshot.limit_reached)]);
    for entry in &snapshot.entries {
        hash_native(&mut hash, &entry.display_name);
        hash.update(&[u8::from(entry.path.is_some())]);
        if let Some(path) = &entry.path {
            hash_native(&mut hash, path.as_os_str());
        }
    }
    let digest = hash.finalize().to_hex().to_string();
    let reports = if snapshot.limit_reached {
        vec![note(
            FavoritesImportNoteKind::SourceLimitReached,
            Some(format!(
                "Enumeration stopped at {} items; more may exist.",
                snapshot.entries.len()
            )),
        )]
    } else {
        Vec::new()
    };
    let entries = snapshot
        .entries
        .into_iter()
        .enumerate()
        .map(|(position, item)| {
            // Lossy text is used only for display and credential screening. Never
            // reconstruct the operation path from it: the exact PathBuf stays owned.
            let display = item.display_name.to_string_lossy();
            let credentials = SafeImportText::new(&display).had_credentials()
                || item.path.as_ref().is_some_and(|path| {
                    SafeImportText::new(&path.as_os_str().to_string_lossy()).had_credentials()
                });
            let (mut label, mut notes) = sanitize_label(&display, "Imported folder", &[]);
            if credentials {
                label = "[credentials removed]".into();
            }
            notes.push(note(FavoritesImportNoteKind::PinStateUnknown, None));
            let reason = if credentials {
                Some(FavoritesImportUnsupportedReason::Credentials)
            } else if item.path.is_none() {
                Some(FavoritesImportUnsupportedReason::NotFilesystemFolder)
            } else {
                None
            };
            ParsedFavoriteEntry {
                id: format!("explorer:{position}"),
                label,
                menus: Arc::from([]),
                primary: if reason.is_none() {
                    item.path.map(ImportTarget::Native)
                } else {
                    None
                },
                secondary: None,
                alias: None,
                quick_key: None,
                accelerators: Vec::new(),
                notes,
                status: reason.map(|_| FavoritesImportStatus::Unsupported),
                reason,
            }
        })
        .collect();
    Ok((
        ParsedFavoritesSource {
            source: FavoritesImportSource::Explorer,
            groups: Vec::new(),
            entries,
            reports,
        },
        digest,
    ))
}

fn hash_native(hash: &mut blake3::Hasher, value: &std::ffi::OsStr) {
    let (encoding, hex) = quickthorn_platform::native_names::encode(value);
    hash.update(&(encoding.len() as u64).to_le_bytes());
    hash.update(encoding.as_bytes());
    hash.update(&(hex.len() as u64).to_le_bytes());
    hash.update(hex.as_bytes());
}

fn map_error(error: QuickAccessError) -> FavoritesInterchangeError {
    match error {
        QuickAccessError::TimedOut => FavoritesInterchangeError::Timeout,
        QuickAccessError::Cancelled => FavoritesInterchangeError::Cancelled,
        QuickAccessError::Unavailable | QuickAccessError::Busy => {
            FavoritesInterchangeError::SourceUnavailable {
                source: FavoritesImportSource::Explorer,
                platform: "Windows".into(),
            }
        }
        QuickAccessError::InvalidData | QuickAccessError::Failed => FavoritesInterchangeError::Io {
            operation: FavoritesInterchangeOperation::ReadSource,
        },
    }
}
