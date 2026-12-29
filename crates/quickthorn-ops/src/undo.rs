//! Durable, semantic facts needed to plan one safe reverse operation.
//!
//! These types describe what a completed job changed. They do not inspect the
//! filesystem, select the global undo slot, or execute an inverse.

use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_platform::trash::TrashReceipt;
use quickthorn_vfs::{MutationProof, UndoBackupTag, VPath, VfsName, VfsProvider};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Current serialized [`UndoReceipt`] envelope version.
pub const UNDO_RECEIPT_VERSION: u16 = 1;

/// Current serialized [`UndoEffect`] envelope version.
pub const UNDO_EFFECT_VERSION: u16 = 2;

/// Current serialized [`RelocationIdentity`] envelope version.
pub const RELOCATION_IDENTITY_VERSION: u16 = 1;

/// Maximum encoded provider token size retained in one relocation effect.
pub const MAX_RELOCATION_IDENTITY_BYTES: usize = 512;

#[cfg(debug_assertions)]
thread_local! {
    static EFFECT_HISTORY_VISITS: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
}

#[cfg(debug_assertions)]
fn record_effect_history_visit(count: usize) {
    EFFECT_HISTORY_VISITS.with(|visits| visits.set(visits.get().saturating_add(count)));
}

/// Stable, opaque identity for the provider that owns an effect path.
///
/// The operation engine stores this token unchanged. Its producer defines the
/// token and must keep it stable across queue restarts; receipt code never
/// guesses provider identity from a path or from [`quickthorn_vfs::ProviderKind`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProviderIdentity {
    token: String,
    /// Set only on the live identity of a provider that serves several drives:
    /// `token` is then the one older versions recorded for all of them. Never
    /// stored; an effect keeps the token of the drive its path is on.
    #[serde(skip)]
    drives: Option<Arc<Drives>>,
}

/// Where each drive is and the token that identifies it.
type Drives = Vec<(VPath, Option<String>)>;

/// The token of a path no mount serves, such as an address of a network share.
const UNMOUNTED: &str = "unmounted-v1";

impl ProviderIdentity {
    /// Store a provider-minted identity without normalization.
    pub fn new(identity: impl Into<String>) -> Self {
        Self {
            token: identity.into(),
            drives: None,
        }
    }

    /// The live identity of `provider`, or `None` if it has none.
    pub fn of(provider: &dyn VfsProvider) -> Option<Self> {
        match provider.undo_identities() {
            Some(live) => Some(Self {
                token: live.all_drives,
                drives: Some(Arc::new(live.drives)),
            }),
            None => provider.stable_undo_identity().map(Self::new),
        }
    }

    /// Whether drives are told apart.
    pub(crate) fn is_per_drive(&self) -> bool {
        self.drives.is_some()
    }

    /// The identity of the drive `path` is on, or `None` if that drive cannot
    /// prove which one it is.
    pub(crate) fn at(&self, path: &VPath) -> Option<Self> {
        let Some(drives) = &self.drives else {
            return Some(self.clone());
        };
        drives
            .iter()
            .filter(|(at, _)| path.segments().starts_with(at.segments()))
            .max_by_key(|(at, _)| at.segments().len())
            .map_or_else(|| Some(UNMOUNTED.to_owned()), |(_, token)| token.clone())
            .map(Self::new)
    }

    /// Whether `effect` was recorded on the storage that serves its path now.
    pub(crate) fn owns(&self, effect: &EffectPath) -> bool {
        self.at(&effect.path).is_some_and(|here| {
            here == effect.provider || (self.is_per_drive() && self.token == effect.provider.token)
        })
    }

    /// `self`, which is live, without the drives that are no longer the ones
    /// `opened` found at the same place.
    pub(crate) fn unchanged_since(mut self, opened: &Self) -> Self {
        let (Some(live), Some(before)) = (&mut self.drives, &opened.drives) else {
            return self;
        };
        let changed = |(at, token): &(VPath, Option<String>)| {
            before
                .iter()
                .any(|(was_at, was)| was_at == at && was.is_some() && was != token)
        };
        if live.iter().any(changed) {
            for drive in Arc::make_mut(live) {
                if changed(drive) {
                    drive.1 = None;
                }
            }
        }
        self
    }

    /// Exact provider identity text supplied by its producer.
    pub fn as_str(&self) -> &str {
        &self.token
    }
}

/// Opaque provider-minted identity for the entry moved by a relocation.
///
/// Unlike [`MutationProof`], this token remains stable across content edits.
/// Receipt code stores it unchanged and does not interpret it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelocationIdentity(String);

/// Invalid provider-minted relocation identity.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RelocationIdentityError {
    #[error("relocation identity must not be empty")]
    Empty,
    #[error(
        "relocation identity is {actual} bytes; maximum is {MAX_RELOCATION_IDENTITY_BYTES} bytes"
    )]
    TooLong { actual: usize },
}

impl RelocationIdentity {
    /// Store one bounded provider token without normalization.
    pub fn new(token: impl Into<String>) -> Result<Self, RelocationIdentityError> {
        let token = token.into();
        if token.is_empty() {
            return Err(RelocationIdentityError::Empty);
        }
        if token.len() > MAX_RELOCATION_IDENTITY_BYTES {
            return Err(RelocationIdentityError::TooLong {
                actual: token.len(),
            });
        }
        Ok(Self(token))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Serialize, Deserialize)]
struct RelocationIdentityWire {
    version: u16,
    token: String,
}

impl Serialize for RelocationIdentity {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        RelocationIdentityWire {
            version: RELOCATION_IDENTITY_VERSION,
            token: self.0.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RelocationIdentity {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = RelocationIdentityWire::deserialize(deserializer)?;
        if wire.version != RELOCATION_IDENTITY_VERSION {
            return Err(serde::de::Error::custom(format!(
                "unsupported relocation identity version {}; expected {}",
                wire.version, RELOCATION_IDENTITY_VERSION
            )));
        }
        Self::new(wire.token).map_err(serde::de::Error::custom)
    }
}

/// A virtual path bound to the exact provider that owned it when recorded.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EffectPath {
    provider: ProviderIdentity,
    path: VPath,
}

/// Durable ownership of one exact provider-side overwrite backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupOwnership {
    source_job_id: JobId,
    item_index: usize,
    destination: EffectPath,
    tag: UndoBackupTag,
}

impl BackupOwnership {
    pub fn new(
        source_job_id: JobId,
        item_index: usize,
        destination: EffectPath,
        tag: UndoBackupTag,
    ) -> Self {
        Self {
            source_job_id,
            item_index,
            destination,
            tag,
        }
    }

    pub fn source_job_id(&self) -> JobId {
        self.source_job_id
    }

    pub fn item_index(&self) -> usize {
        self.item_index
    }

    pub fn destination(&self) -> &EffectPath {
        &self.destination
    }

    pub fn tag(&self) -> &UndoBackupTag {
        &self.tag
    }
}

impl EffectPath {
    /// Bind `path` to its provider identity, or to that of its own drive.
    pub fn new(provider: ProviderIdentity, path: VPath) -> Self {
        let provider = if provider.is_per_drive() {
            // No token matches the empty one, so such an effect stays refused.
            provider
                .at(&path)
                .unwrap_or_else(|| ProviderIdentity::new(""))
        } else {
            provider
        };
        Self { provider, path }
    }

    /// Provider that owned this path when the effect was recorded.
    pub fn provider(&self) -> &ProviderIdentity {
        &self.provider
    }

    /// Exact virtual path recorded for the effect.
    pub fn path(&self) -> &VPath {
        &self.path
    }
}

#[derive(Serialize, Deserialize)]
struct EffectPathWire {
    provider: ProviderIdentity,
    segments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    native_segments: Vec<crate::native_path::NativeSegment>,
}

impl Serialize for EffectPath {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let segments = self.path.segments().iter().map(VfsName::display).collect();

        EffectPathWire {
            provider: self.provider.clone(),
            segments,
            native_segments: crate::native_path::encode(self.path.segments()),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for EffectPath {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = EffectPathWire::deserialize(deserializer)?;
        if wire
            .segments
            .iter()
            .any(|segment| segment.is_empty() || segment.contains('/'))
        {
            return Err(serde::de::Error::custom(
                "undo receipt contains an invalid VPath segment",
            ));
        }
        Ok(Self {
            provider: wire.provider,
            path: VPath::from_segments(
                crate::native_path::decode(&wire.segments, &wire.native_segments)
                    .map_err(serde::de::Error::custom)?,
            ),
        })
    }
}

/// Stable source-operation category shown to the user for one receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UndoOrigin {
    CreateLinks,
    Copy,
    Move,
    Rename,
    MultiRename,
    CreateFile,
    Mkdir,
    Pack,
    Unpack,
    Trash,
    TrashRestore,
    TrashPurge,
    ElevatedRetry,
    PermanentDelete,
    ChangeAttributes,
    SplitFile,
    CombineFiles,
}

impl UndoOrigin {
    /// Stable label shared by queue state and frontend status.
    pub const fn operation_label(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Move => "move",
            Self::Rename => "rename",
            Self::MultiRename => "multi-rename",
            Self::CreateFile => "create-file",
            Self::Mkdir => "mkdir",
            Self::Pack => "pack",
            Self::Unpack => "unpack",
            Self::Trash => "trash",
            Self::TrashRestore => "trash-restore",
            Self::TrashPurge => "trash-purge",
            Self::ElevatedRetry => "retry-elevated",
            Self::PermanentDelete => "permanent-delete",
            Self::ChangeAttributes => "change-attributes",
            Self::SplitFile => "split-file",
            Self::CreateLinks => "create-links",
            Self::CombineFiles => "combine-files",
        }
    }
}

/// One successful filesystem mutation with the facts needed for its inverse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoEffect {
    LinkCreated {
        target: EffectPath,
        guard: quickthorn_vfs::LinkGuard,
    },
    /// A new entry was published and may be removed only while its proof holds.
    Created {
        target: EffectPath,
        proof: MutationProof,
    },
    /// An entry moved between two exact provider paths.
    Relocated {
        from: EffectPath,
        to: EffectPath,
        identity: RelocationIdentity,
    },
    /// A new result replaced an entry kept under one exact provider backup tag.
    Replaced {
        target: EffectPath,
        backup: BackupOwnership,
        proof: MutationProof,
    },
    /// The platform trash port moved one exact item and returned a portable receipt.
    Trashed {
        original: EffectPath,
        receipt: TrashReceipt,
    },
    /// A regular file moved across volumes by copy-then-delete.
    MovedCrossVolume {
        from: EffectPath,
        to: EffectPath,
        proof: MutationProof,
        backup: Option<BackupOwnership>,
    },
    /// A directory moved across volumes by creating/merging `to` and removing `from`.
    MovedCrossVolumeDir {
        from: EffectPath,
        to: EffectPath,
        created_proof: Option<MutationProof>,
    },
}

#[derive(Serialize, Deserialize)]
struct UndoEffectWire {
    version: u16,
    #[serde(flatten)]
    effect: UndoEffectKindWire,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum UndoEffectKindWire {
    LinkCreated {
        target: EffectPath,
        guard: quickthorn_vfs::LinkGuard,
    },
    Created {
        target: EffectPath,
        proof: MutationProof,
    },
    Relocated {
        from: EffectPath,
        to: EffectPath,
        identity: RelocationIdentity,
    },
    Replaced {
        target: EffectPath,
        backup: BackupOwnership,
        proof: MutationProof,
    },
    Trashed {
        original: EffectPath,
        receipt: TrashReceipt,
    },
    MovedCrossVolume {
        from: EffectPath,
        to: EffectPath,
        proof: MutationProof,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        backup: Option<BackupOwnership>,
    },
    MovedCrossVolumeDir {
        from: EffectPath,
        to: EffectPath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        created_proof: Option<MutationProof>,
    },
}

impl From<&UndoEffect> for UndoEffectKindWire {
    fn from(effect: &UndoEffect) -> Self {
        match effect {
            UndoEffect::LinkCreated { target, guard } => Self::LinkCreated {
                target: target.clone(),
                guard: guard.clone(),
            },
            UndoEffect::Created { target, proof } => Self::Created {
                target: target.clone(),
                proof: *proof,
            },
            UndoEffect::Relocated { from, to, identity } => Self::Relocated {
                from: from.clone(),
                to: to.clone(),
                identity: identity.clone(),
            },
            UndoEffect::Replaced {
                target,
                backup,
                proof,
            } => Self::Replaced {
                target: target.clone(),
                backup: backup.clone(),
                proof: *proof,
            },
            UndoEffect::Trashed { original, receipt } => Self::Trashed {
                original: original.clone(),
                receipt: receipt.clone(),
            },
            UndoEffect::MovedCrossVolume {
                from,
                to,
                proof,
                backup,
            } => Self::MovedCrossVolume {
                from: from.clone(),
                to: to.clone(),
                proof: *proof,
                backup: backup.clone(),
            },
            UndoEffect::MovedCrossVolumeDir {
                from,
                to,
                created_proof,
            } => Self::MovedCrossVolumeDir {
                from: from.clone(),
                to: to.clone(),
                created_proof: *created_proof,
            },
        }
    }
}

impl From<UndoEffectKindWire> for UndoEffect {
    fn from(effect: UndoEffectKindWire) -> Self {
        match effect {
            UndoEffectKindWire::LinkCreated { target, guard } => {
                Self::LinkCreated { target, guard }
            }
            UndoEffectKindWire::Created { target, proof } => Self::Created { target, proof },
            UndoEffectKindWire::Relocated { from, to, identity } => {
                Self::Relocated { from, to, identity }
            }
            UndoEffectKindWire::Replaced {
                target,
                backup,
                proof,
            } => Self::Replaced {
                target,
                backup,
                proof,
            },
            UndoEffectKindWire::Trashed { original, receipt } => {
                Self::Trashed { original, receipt }
            }
            UndoEffectKindWire::MovedCrossVolume {
                from,
                to,
                proof,
                backup,
            } => Self::MovedCrossVolume {
                from,
                to,
                proof,
                backup,
            },
            UndoEffectKindWire::MovedCrossVolumeDir {
                from,
                to,
                created_proof,
            } => Self::MovedCrossVolumeDir {
                from,
                to,
                created_proof,
            },
        }
    }
}

impl Serialize for UndoEffect {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        UndoEffectWire {
            version: UNDO_EFFECT_VERSION,
            effect: self.into(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for UndoEffect {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = UndoEffectWire::deserialize(deserializer)?;
        if wire.version != UNDO_EFFECT_VERSION {
            return Err(serde::de::Error::custom(format!(
                "unsupported undo effect version {}; expected {}",
                wire.version, UNDO_EFFECT_VERSION
            )));
        }
        Ok(wire.effect.into())
    }
}

/// Verified pre-mutation snapshot of a file or symlink already tracked by an
/// older ready `Created` or `Replaced` effect on the undo stack.
///
/// When Undo of a later `Trash` or `Relocate` (`Rename`/`Move`) brings this
/// untouched entry back to its original path, the OS may have updated its
/// change time (`ctime`/`ChangeTime`). Re-verifying `content_digest` (and
/// `relocation_identity` for relocations) proves the entry was never modified
/// in the meantime so the older receipt's [`MutationProof`] can be refreshed
/// safely without weakening proof enforcement.
///
/// The same goes for a file that a later step overwrote and Undo put back. Its
/// backup already vouches for the content, so there `content_digest` covers
/// only size and modification time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedTargetGuard {
    pub target: EffectPath,
    pub prior_proof: MutationProof,
    pub content_digest: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relocation_identity: Option<RelocationIdentity>,
}

/// Ordered successful effects produced by one source job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoReceipt {
    source_job_id: JobId,
    origin: UndoOrigin,
    submission_sequence: u64,
    effects: Vec<UndoEffect>,
    preserved_targets: Vec<PreservedTargetGuard>,
}

impl UndoReceipt {
    /// Build a receipt in effect completion order.
    pub fn new(
        source_job_id: JobId,
        origin: UndoOrigin,
        submission_sequence: u64,
        effects: Vec<UndoEffect>,
    ) -> Self {
        Self {
            source_job_id,
            origin,
            submission_sequence,
            effects,
            preserved_targets: Vec::new(),
        }
    }

    pub fn with_preserved_targets(mut self, preserved_targets: Vec<PreservedTargetGuard>) -> Self {
        self.preserved_targets = preserved_targets;
        self
    }

    pub fn preserved_targets(&self) -> &[PreservedTargetGuard] {
        &self.preserved_targets
    }

    /// Update any `Created`, `Replaced`, or `MovedCrossVolume` effect matching
    /// `(target, prior_proof)` in `updates` to its fresh proof in a single
    /// linear pass over this receipt's effects.
    pub(crate) fn replace_target_proofs(
        &mut self,
        updates: &std::collections::HashMap<(EffectPath, MutationProof), MutationProof>,
    ) -> bool {
        if updates.is_empty() {
            return false;
        }
        let mut changed = false;
        for effect in &mut self.effects {
            let (effect_target, proof) = match effect {
                UndoEffect::Created { target, proof }
                | UndoEffect::Replaced { target, proof, .. }
                | UndoEffect::MovedCrossVolume {
                    to: target, proof, ..
                } => (target, proof),
                _ => continue,
            };
            if let Some(&fresh_proof) = updates.get(&(effect_target.clone(), *proof)) {
                *proof = fresh_proof;
                changed = true;
            }
        }
        changed
    }

    pub fn source_job_id(&self) -> JobId {
        self.source_job_id
    }

    pub fn origin(&self) -> UndoOrigin {
        self.origin
    }

    pub fn submission_sequence(&self) -> u64 {
        self.submission_sequence
    }

    /// Successful effects in their recorded order.
    pub fn effects(&self) -> &[UndoEffect] {
        #[cfg(debug_assertions)]
        record_effect_history_visit(self.effects.len());
        &self.effects
    }

    /// Model-only reverse plan: later effects are unwound first.
    pub fn reverse_effects(&self) -> impl Iterator<Item = &UndoEffect> {
        #[cfg(debug_assertions)]
        record_effect_history_visit(self.effects.len());
        self.effects.iter().rev()
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn reset_effect_history_test_count() {
        EFFECT_HISTORY_VISITS.with(|visits| visits.set(0));
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn effect_history_test_count() -> usize {
        EFFECT_HISTORY_VISITS.with(std::cell::Cell::get)
    }
}

/// Durable description of the newest operation when no complete inverse exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoUnavailable {
    source_job_id: JobId,
    origin: UndoOrigin,
    submission_sequence: u64,
    reason: String,
}

impl UndoUnavailable {
    pub fn new(
        source_job_id: JobId,
        origin: UndoOrigin,
        submission_sequence: u64,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            source_job_id,
            origin,
            submission_sequence,
            reason: reason.into(),
        }
    }

    pub fn source_job_id(&self) -> JobId {
        self.source_job_id
    }

    pub fn origin(&self) -> UndoOrigin {
        self.origin
    }

    pub fn submission_sequence(&self) -> u64 {
        self.submission_sequence
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

#[derive(Serialize, Deserialize)]
struct UndoReceiptWire {
    version: u16,
    source_job_id: JobId,
    origin: UndoOrigin,
    submission_sequence: u64,
    effects: Vec<UndoEffect>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    preserved_targets: Vec<PreservedTargetGuard>,
}

impl Serialize for UndoReceipt {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        UndoReceiptWire {
            version: UNDO_RECEIPT_VERSION,
            source_job_id: self.source_job_id,
            origin: self.origin,
            submission_sequence: self.submission_sequence,
            effects: self.effects.clone(),
            preserved_targets: self.preserved_targets.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for UndoReceipt {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = UndoReceiptWire::deserialize(deserializer)?;
        if wire.version != UNDO_RECEIPT_VERSION {
            return Err(serde::de::Error::custom(format!(
                "unsupported undo receipt version {}; expected {}",
                wire.version, UNDO_RECEIPT_VERSION
            )));
        }
        Ok(Self {
            source_job_id: wire.source_job_id,
            origin: wire.origin,
            submission_sequence: wire.submission_sequence,
            effects: wire.effects,
            preserved_targets: wire.preserved_targets,
        })
    }
}
