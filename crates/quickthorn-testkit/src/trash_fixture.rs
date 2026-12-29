//! Declarative and programmatic Trash inventory fixtures for tests and benchmarks.
//!
//! [`TrashFixture`] builds [`FakeTrash`] inventories from a fluent builder or
//! TOML document, supports hostile filenames, twins, orphans, per-source status
//! states, injected restore/purge faults, and a deterministic stress generator
//! (>=150,000 items) that behaves identically across host OSes.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use quickthorn_platform::trash::{
    FakeSeedItem, FakeTrash, TrashItemKey, TrashItemKind, TrashPurgeError, TrashRestoreError,
    TrashSourceState, TrashSourceStatus,
};
use serde::Deserialize;
use thiserror::Error;

/// Errors returned when parsing a TOML [`TrashFixture`].
#[derive(Debug, Error)]
pub enum TrashFixtureError {
    #[error("invalid trash fixture TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("invalid trash fixture field `{field}`: {reason}")]
    InvalidField { field: &'static str, reason: String },
}

/// Fault to inject for a specific fixture item on restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InjectedRestoreFault {
    MissingOrSpent,
    DestinationExists { path: String },
    CrossVolume { reason: String },
    OriginalVolumeUnavailable { path: String, reason: String },
    Refused { reason: String },
}

impl InjectedRestoreFault {
    fn into_error(self, item_path: String) -> TrashRestoreError {
        match self {
            Self::MissingOrSpent => TrashRestoreError::MissingOrSpent { path: item_path },
            Self::DestinationExists { path } => TrashRestoreError::Collision { path },
            Self::CrossVolume { reason } => TrashRestoreError::CrossVolume {
                path: item_path,
                reason,
            },
            Self::OriginalVolumeUnavailable { path, reason } => {
                TrashRestoreError::OriginalVolumeUnavailable { path, reason }
            }
            Self::Refused { reason } => TrashRestoreError::Refused {
                path: item_path,
                reason,
            },
        }
    }
}

/// Fault to inject for a specific fixture item on purge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InjectedPurgeFault {
    MissingOrSpent,
    Refused { reason: String },
}

impl InjectedPurgeFault {
    fn into_error(self, item_path: String) -> TrashPurgeError {
        match self {
            Self::MissingOrSpent => TrashPurgeError::MissingOrSpent { path: item_path },
            Self::Refused { reason } => TrashPurgeError::Refused {
                path: item_path,
                reason,
            },
        }
    }
}

/// One seeded item specification inside a [`TrashFixture`].
#[derive(Debug, Clone)]
pub struct TrashFixtureItem {
    /// Optional test-local alias for looking up the minted [`TrashItemKey`].
    pub alias: Option<String>,
    pub seed: FakeSeedItem,
    pub restore_fault: Option<InjectedRestoreFault>,
    pub purge_fault: Option<InjectedPurgeFault>,
}

/// Built fixture carrying the live [`FakeTrash`] and the minted opaque keys.
#[derive(Debug)]
pub struct BuiltTrashFixture {
    pub trash: Arc<FakeTrash>,
    pub keys: Vec<TrashItemKey>,
    pub keys_by_alias: HashMap<String, TrashItemKey>,
}

impl BuiltTrashFixture {
    /// Look up the opaque key minted for a named fixture alias.
    pub fn key(&self, alias: &str) -> Option<&TrashItemKey> {
        self.keys_by_alias.get(alias)
    }
}

/// Reusable Trash inventory fixture builder (builder API, TOML loader, and
/// deterministic stress generator).
#[derive(Debug, Clone, Default)]
pub struct TrashFixture {
    backend_id: Option<u64>,
    unsupported_reason: Option<String>,
    sources: Vec<TrashSourceStatus>,
    items: Vec<TrashFixtureItem>,
}

impl TrashFixture {
    /// Start an empty builder.
    pub fn builder() -> Self {
        Self::default()
    }

    /// Parse a TOML trash fixture document.
    pub fn from_toml(source: &str) -> Result<Self, TrashFixtureError> {
        let doc: TomlFixtureDoc = toml::from_str(source)?;
        let mut fixture = Self {
            backend_id: doc.backend_id,
            unsupported_reason: doc.unsupported_reason,
            ..Self::default()
        };
        for src in doc.sources {
            fixture.sources.push(TrashSourceStatus {
                id: src.id,
                label: src.label,
                state: parse_source_state(&src.state)?,
                detail: src.detail,
                orphan_info_count: src.orphan_info_count,
                malformed_count: src.malformed_count,
            });
        }
        for item in doc.items {
            let kind = parse_item_kind(item.kind.as_deref().unwrap_or("file"))?;
            let bytes = item
                .content
                .map(|c| c.into_bytes())
                .unwrap_or_else(|| b"fixture-bytes".to_vec());
            let mut seed = match kind {
                TrashItemKind::Directory => FakeSeedItem::virtual_dir(item.name, item.size_bytes),
                _ => {
                    let mut s = FakeSeedItem::virtual_file(item.name, bytes);
                    s.kind = kind;
                    if let Some(sz) = item.size_bytes {
                        s.size_bytes = Some(sz);
                    }
                    s
                }
            };
            if let Some(orig) = item.original_path {
                seed = seed.with_original_path(orig);
            } else {
                seed = seed.without_original_path();
            }
            match item.deleted_at_secs {
                Some(ts) => seed = seed.with_deleted_at(ts),
                None => seed = seed.with_deleted_at_unknown(),
            }
            if let Some(raw) = item.raw_deleted_at {
                seed = seed.with_raw_deleted_at(raw);
            }
            if let Some(src_id) = item.source_id {
                let label = item.source_label.unwrap_or_else(|| src_id.clone());
                seed = seed.with_source(src_id, label);
            }
            let restore_fault = item
                .restore_fault
                .as_deref()
                .map(|kind| {
                    parse_restore_fault(
                        kind,
                        item.fault_reason.as_deref(),
                        item.fault_path.as_deref(),
                    )
                })
                .transpose()?;
            let purge_fault = item
                .purge_fault
                .as_deref()
                .map(|kind| parse_purge_fault(kind, item.fault_reason.as_deref()))
                .transpose()?;
            fixture.items.push(TrashFixtureItem {
                alias: item.alias,
                seed,
                restore_fault,
                purge_fault,
            });
        }
        Ok(fixture)
    }

    /// Build a deterministic stress inventory of `count` items (e.g. 150,000+)
    /// with identical opaque keys, order, and deletion times across runs and
    /// across host OSes for the same `(count, seed)`.
    pub fn stress(count: usize, seed: u64) -> Self {
        let mut state = seed ^ 0x9E37_79B9_7F4A_7C15;
        let mut next_u64 = || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };

        let mut fixture = Self {
            backend_id: Some(seed | (1u64 << 63)),
            unsupported_reason: None,
            sources: vec![TrashSourceStatus {
                id: "stress-home".to_owned(),
                label: "Trash".to_owned(),
                state: TrashSourceState::Complete,
                detail: None,
                orphan_info_count: 0,
                malformed_count: 0,
            }],
            items: Vec::with_capacity(count),
        };

        // Base timestamp around 2025-01-01 UTC; deterministic spread over ~100 days.
        let base_ts: i64 = 1_735_689_600;
        for idx in 0..count {
            let r1 = next_u64();
            let r2 = next_u64();
            let deleted_at = base_ts + (r1 % 8_640_000) as i64;
            let folder_bucket = r2 % 64;
            let size_bytes = (r2 >> 8) % (1024 * 1024);
            let name = format!("item_{idx:06}.dat");
            let orig = PathBuf::from(format!("/stress/dir_{folder_bucket:02}/{name}"));
            let seed_item = FakeSeedItem {
                native_name: OsString::from(name),
                original_path: Some(orig),
                deleted_at_secs: Some(deleted_at),
                raw_deleted_at: Some(format!("stress:{deleted_at}:{idx}")),
                size_bytes: Some(size_bytes),
                kind: TrashItemKind::File,
                source_id: "stress-home".to_owned(),
                source_label: "Trash".to_owned(),
                virtual_bytes: Some(Vec::new()),
            };
            fixture.items.push(TrashFixtureItem {
                alias: None,
                seed: seed_item,
                restore_fault: None,
                purge_fault: None,
            });
        }
        fixture
    }

    /// Pin the backend id so minted opaque keys are deterministic across runs.
    pub fn with_backend_id(mut self, backend_id: u64) -> Self {
        self.backend_id = Some(backend_id);
        self
    }

    /// Mark the entire platform trash backend as unsupported with `reason`.
    pub fn unsupported(mut self, reason: impl Into<String>) -> Self {
        self.unsupported_reason = Some(reason.into());
        self
    }

    /// Add one source status entry (complete, partial, timed out, unreadable, not checked).
    pub fn source(mut self, status: TrashSourceStatus) -> Self {
        self.sources.push(status);
        self
    }

    /// Add a generic item with optional alias and optional injected faults.
    pub fn item(
        mut self,
        alias: Option<&str>,
        seed: FakeSeedItem,
        restore_fault: Option<InjectedRestoreFault>,
        purge_fault: Option<InjectedPurgeFault>,
    ) -> Self {
        self.items.push(TrashFixtureItem {
            alias: alias.map(str::to_owned),
            seed,
            restore_fault,
            purge_fault,
        });
        self
    }

    /// Add a foreign file (deleted by another app, so Quickthorn holds no receipt).
    pub fn foreign_file(
        self,
        alias: &str,
        name: impl Into<OsString>,
        original_path: impl Into<PathBuf>,
        deleted_at_secs: i64,
        bytes: Vec<u8>,
    ) -> Self {
        let seed = FakeSeedItem::virtual_file(name, bytes)
            .with_original_path(original_path)
            .with_deleted_at(deleted_at_secs);
        self.item(Some(alias), seed, None, None)
    }

    /// Add two twins sharing the exact same original path with different deletion times.
    #[allow(clippy::too_many_arguments)]
    pub fn twin_pair(
        self,
        first_alias: &str,
        second_alias: &str,
        name: impl Into<OsString>,
        original_path: impl Into<PathBuf>,
        first_deleted_at: i64,
        second_deleted_at: i64,
        first_bytes: Vec<u8>,
        second_bytes: Vec<u8>,
    ) -> Self {
        let name_os = name.into();
        let orig = original_path.into();
        self.foreign_file(
            first_alias,
            name_os.clone(),
            orig.clone(),
            first_deleted_at,
            first_bytes,
        )
        .foreign_file(second_alias, name_os, orig, second_deleted_at, second_bytes)
    }

    /// Add an orphaned payload with no original location and unknown deletion time.
    pub fn orphan_file(self, alias: &str, name: impl Into<OsString>, bytes: Vec<u8>) -> Self {
        let seed = FakeSeedItem::virtual_file(name, bytes)
            .without_original_path()
            .with_deleted_at_unknown();
        self.item(Some(alias), seed, None, None)
    }

    /// Add every hostile-filename fixture applicable on the current host OS,
    /// plus a lossy-display-alias pair (invalid native encoding paired with its
    /// literal U+FFFD twin) so tests can verify display text never selects a
    /// different item.
    pub fn with_hostile_fixtures(mut self, original_dir: impl Into<PathBuf>) -> Self {
        let dir = original_dir.into();
        let mut ts = 1_700_001_000i64;
        for (idx, fx) in crate::hostile::fixtures().into_iter().enumerate() {
            if !fx.applicability.applies_now() {
                continue;
            }
            let native = fx.name.as_os_str().to_os_string();
            let orig = dir.join(&native);
            let seed = FakeSeedItem::virtual_file(native, format!("hostile-{idx}").into_bytes())
                .with_original_path(orig)
                .with_deleted_at(ts);
            ts += 10;
            self.items.push(TrashFixtureItem {
                alias: Some(format!("hostile_{idx}")),
                seed,
                restore_fault: None,
                purge_fault: None,
            });
        }

        // Add an explicit invalid-encoding + U+FFFD lossy twin pair on every OS
        // where native invalid names exist.
        let (invalid_native, lossy_literal) = hostile_lossy_alias_pair();
        let invalid_seed =
            FakeSeedItem::virtual_file(invalid_native.clone(), b"invalid-native-payload".to_vec())
                .with_original_path(dir.join(&invalid_native))
                .with_deleted_at(ts);
        let lossy_seed =
            FakeSeedItem::virtual_file(lossy_literal.clone(), b"literal-fffd-payload".to_vec())
                .with_original_path(dir.join(&lossy_literal))
                .with_deleted_at(ts + 10);
        self.items.push(TrashFixtureItem {
            alias: Some("hostile_non_utf8".to_owned()),
            seed: invalid_seed,
            restore_fault: None,
            purge_fault: None,
        });
        self.items.push(TrashFixtureItem {
            alias: Some("hostile_lossy_alias".to_owned()),
            seed: lossy_seed,
            restore_fault: None,
            purge_fault: None,
        });
        self
    }

    /// Materialize this fixture into a live [`FakeTrash`] plus its minted keys.
    pub fn build(self) -> BuiltTrashFixture {
        let trash = match (self.unsupported_reason, self.backend_id) {
            (Some(reason), _) => Arc::new(FakeTrash::unsupported(reason)),
            (None, Some(bid)) => Arc::new(FakeTrash::with_backend_id(bid)),
            (None, None) => Arc::new(FakeTrash::new()),
        };
        for src in self.sources {
            trash.set_source_status(src);
        }
        let mut keys = Vec::with_capacity(self.items.len());
        let mut keys_by_alias = HashMap::new();
        for item in self.items {
            let item_path = item
                .seed
                .original_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| item.seed.native_name.to_string_lossy().into_owned());
            let key = trash.seed_item(item.seed);
            if let Some(fault) = item.restore_fault {
                trash.inject_restore_error(&key, fault.into_error(item_path.clone()));
            }
            if let Some(fault) = item.purge_fault {
                trash.inject_purge_error(&key, fault.into_error(item_path));
            }
            if let Some(alias) = item.alias {
                keys_by_alias.insert(alias, key.clone());
            }
            keys.push(key);
        }
        BuiltTrashFixture {
            trash,
            keys,
            keys_by_alias,
        }
    }
}

/// Returns `(invalid_native_name, literal_fffd_twin)` whose `to_string_lossy()`
/// display strings are identical on the current OS while their native names differ.
pub fn hostile_lossy_alias_pair() -> (OsString, OsString) {
    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let raw = [b'b', b'a', b'd', b'_', 0xFF, b'.', b't', b'x', b't'];
        (
            OsStr::from_bytes(&raw).to_os_string(),
            OsString::from("bad_\u{FFFD}.txt"),
        )
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let wide: Vec<u16> = "bad_"
            .encode_utf16()
            .chain(std::iter::once(0xD800))
            .chain(".txt".encode_utf16())
            .collect();
        (
            OsString::from_wide(&wide),
            OsString::from("bad_\u{FFFD}.txt"),
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        (OsString::from("bad_a.txt"), OsString::from("bad_b.txt"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlFixtureDoc {
    backend_id: Option<u64>,
    unsupported_reason: Option<String>,
    #[serde(default)]
    sources: Vec<TomlSource>,
    #[serde(default)]
    items: Vec<TomlItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlSource {
    id: String,
    label: String,
    state: String,
    detail: Option<String>,
    #[serde(default)]
    orphan_info_count: u64,
    #[serde(default)]
    malformed_count: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlItem {
    alias: Option<String>,
    name: String,
    original_path: Option<String>,
    deleted_at_secs: Option<i64>,
    raw_deleted_at: Option<String>,
    size_bytes: Option<u64>,
    kind: Option<String>,
    content: Option<String>,
    source_id: Option<String>,
    source_label: Option<String>,
    restore_fault: Option<String>,
    purge_fault: Option<String>,
    fault_reason: Option<String>,
    fault_path: Option<String>,
}

fn parse_source_state(raw: &str) -> Result<TrashSourceState, TrashFixtureError> {
    match raw {
        "complete" => Ok(TrashSourceState::Complete),
        "partial" => Ok(TrashSourceState::Partial),
        "timed_out" | "timed-out" => Ok(TrashSourceState::TimedOut),
        "unreadable" => Ok(TrashSourceState::Unreadable),
        "not_checked" | "not-checked" => Ok(TrashSourceState::NotChecked),
        other => Err(TrashFixtureError::InvalidField {
            field: "sources.state",
            reason: format!("unknown source state `{other}`"),
        }),
    }
}

fn parse_item_kind(raw: &str) -> Result<TrashItemKind, TrashFixtureError> {
    match raw {
        "file" => Ok(TrashItemKind::File),
        "directory" | "dir" => Ok(TrashItemKind::Directory),
        "symlink" => Ok(TrashItemKind::Symlink),
        "other" => Ok(TrashItemKind::Other),
        other => Err(TrashFixtureError::InvalidField {
            field: "items.kind",
            reason: format!("unknown item kind `{other}`"),
        }),
    }
}

fn parse_restore_fault(
    raw: &str,
    reason: Option<&str>,
    path: Option<&str>,
) -> Result<InjectedRestoreFault, TrashFixtureError> {
    match raw {
        "missing_or_spent" | "missing-or-spent" => Ok(InjectedRestoreFault::MissingOrSpent),
        "destination_exists" | "collision" => Ok(InjectedRestoreFault::DestinationExists {
            path: path.unwrap_or("/occupied").to_owned(),
        }),
        "cross_volume" | "cross-volume" => Ok(InjectedRestoreFault::CrossVolume {
            reason: reason
                .unwrap_or("cannot move across filesystems; restore to original location first")
                .to_owned(),
        }),
        "original_volume_unavailable" => Ok(InjectedRestoreFault::OriginalVolumeUnavailable {
            path: path.unwrap_or("/unmounted").to_owned(),
            reason: reason
                .unwrap_or("original volume is not mounted")
                .to_owned(),
        }),
        "refused" => Ok(InjectedRestoreFault::Refused {
            reason: reason.unwrap_or("injected restore refusal").to_owned(),
        }),
        other => Err(TrashFixtureError::InvalidField {
            field: "items.restore_fault",
            reason: format!("unknown restore fault `{other}`"),
        }),
    }
}

fn parse_purge_fault(
    raw: &str,
    reason: Option<&str>,
) -> Result<InjectedPurgeFault, TrashFixtureError> {
    match raw {
        "missing_or_spent" | "missing-or-spent" => Ok(InjectedPurgeFault::MissingOrSpent),
        "refused" => Ok(InjectedPurgeFault::Refused {
            reason: reason.unwrap_or("injected purge refusal").to_owned(),
        }),
        other => Err(TrashFixtureError::InvalidField {
            field: "items.purge_fault",
            reason: format!("unknown purge fault `{other}`"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use quickthorn_platform::trash::{
        Trash, TrashEnumerateOptions, TrashInventory, TrashInventoryItem,
    };

    use super::*;

    fn collect_all(trash: &FakeTrash) -> Vec<TrashInventoryItem> {
        let mut items = Vec::new();
        let cancel = AtomicBool::new(false);
        trash
            .enumerate(&TrashEnumerateOptions::default(), &cancel, &mut |batch| {
                items.extend(batch);
            })
            .expect("enumerate");
        items
    }

    #[test]
    fn stress_fixture_is_deterministic_with_150k_items() {
        let a = TrashFixture::stress(150_000, 42).build();
        let b = TrashFixture::stress(150_000, 42).build();
        assert_eq!(a.keys.len(), 150_000);
        assert_eq!(a.keys, b.keys);

        let items_a = collect_all(&a.trash);
        let items_b = collect_all(&b.trash);
        assert_eq!(items_a.len(), 150_000);
        assert_eq!(items_a, items_b);
    }

    #[test]
    fn toml_fixture_builds_sources_orphans_twins_and_faults() {
        let toml_src = r#"
backend_id = 77

[[sources]]
id = "home"
label = "Home Trash"
state = "complete"
orphan_info_count = 2
malformed_count = 1

[[sources]]
id = "mnt"
label = "USB Drive"
state = "timed_out"
detail = "exceeded 2s deadline"

[[items]]
alias = "foreign"
name = "report.txt"
original_path = "/docs/report.txt"
deleted_at_secs = 1700000100
content = "hello"
source_id = "home"

[[items]]
alias = "orphan"
name = "lost.bin"
restore_fault = "cross_volume"
purge_fault = "refused"
fault_reason = "permission denied"
"#;
        let built = TrashFixture::from_toml(toml_src)
            .expect("parse fixture")
            .build();
        assert_eq!(built.keys.len(), 2);
        let items = collect_all(&built.trash);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].display_name(), "report.txt");
        assert!(items[1].original_path.is_none());
        assert!(items[1].deleted_at_secs.is_none());

        let orphan_ref = items[1].to_ref();
        let err = built
            .trash
            .restore_item(
                &orphan_ref,
                &quickthorn_platform::trash::TrashRestoreTarget::OriginalPath,
            )
            .expect_err("injected cross_volume");
        assert!(matches!(err, TrashRestoreError::CrossVolume { .. }));
        let purge_err = built
            .trash
            .purge_item(&orphan_ref)
            .expect_err("injected purge refusal");
        assert!(matches!(purge_err, TrashPurgeError::Refused { .. }));
    }

    #[test]
    fn hostile_lossy_alias_pair_has_same_display_but_distinct_native_names() {
        let (invalid, literal) = hostile_lossy_alias_pair();
        assert_ne!(invalid, literal);
        assert_eq!(invalid.to_string_lossy(), literal.to_string_lossy());
    }
}
