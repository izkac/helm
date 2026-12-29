//! Listing-session deadline policy (Phase 5 network listing budgets).
//!
//! Thresholds are measured against an injected [`crate::Clock`], never against
//! host wall-clock in tests. Elapsed time alone never fails an enumeration
//! (see [`EnumerationPhase`]) — it only ever moves the *indicator* (no
//! progress for [`ListingDeadlinePolicy::slow_after`], default 500 ms for every
//! provider) and then the *stall* threshold (no progress for
//! [`ListingDeadlinePolicy::stall_after`], which differs by provider kind —
//! see [`ListingBudgets`]).

use std::time::Duration;

use quickthorn_vfs::{ProviderKind as VfsProviderKind, VPath};

use crate::locations::{Location, LocationKind};
use crate::provider_identity::longest_prefix_location;

/// Configurable timers for a [`crate::ListingSession`] enumeration.
///
/// All fields are inclusive thresholds measured from the enumeration's most
/// recent progress (or from its start before the first batch) via the session's
/// injected clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingDeadlinePolicy {
    /// Enumeration without recent progress past this → [`EnumerationPhase::Slow`]. The
    /// *indicator* threshold: 500 ms for every provider (local and network
    /// alike) — see [`ListingBudgets`].
    pub slow_after: Duration,
    /// Enumeration without recent progress past this → [`EnumerationPhase::Stalled`],
    /// the point past which a caller-visible cancel becomes appropriate.
    /// Differs by provider kind — see [`ListingBudgets`]. Elapsed time alone
    /// never fails an enumeration; `Stalled` is not an error.
    pub stall_after: Duration,
    /// In-flight enumeration past this → hard abort. Directory listing no
    /// longer applies this threshold to itself (elapsed time alone never
    /// fails a listing); it is kept on this type solely for
    /// [`crate::find::FindSession`], which reuses it for a different rule —
    /// time since the walk last made progress, not time since it started.
    pub hard_deadline: Duration,
}

impl Default for ListingDeadlinePolicy {
    fn default() -> Self {
        Self {
            slow_after: Duration::from_millis(500),
            stall_after: Duration::from_secs(1),
            // Longer than stall; product knob for find's own no-progress rule.
            hard_deadline: Duration::from_secs(30),
        }
    }
}

/// The two [`ListingDeadlinePolicy`] values a workspace chooses between per
/// session, based on the resolved VFS provider kind / cached `Location`
/// kind (see the `Listing budgets are provider-aware` requirement). Both
/// share the 500 ms indicator threshold; only the stall threshold differs —
/// 1 s for a local provider, 5 s for a network one, since a network mount's
/// first `readdir` routinely crosses the wire.
///
/// [`classify_listing_budget`] resolves which of these a session should use;
/// [`Self::for_class`] then picks it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingBudgets {
    pub local: ListingDeadlinePolicy,
    pub network: ListingDeadlinePolicy,
}

impl Default for ListingBudgets {
    fn default() -> Self {
        Self {
            local: ListingDeadlinePolicy::default(),
            network: ListingDeadlinePolicy {
                stall_after: Duration::from_secs(5),
                ..ListingDeadlinePolicy::default()
            },
        }
    }
}

impl ListingBudgets {
    /// Pick `self.local` or `self.network` for a [`ListingBudgetClass`]
    /// already resolved by [`classify_listing_budget`].
    #[must_use]
    pub(crate) fn for_class(&self, class: ListingBudgetClass) -> ListingDeadlinePolicy {
        match class {
            ListingBudgetClass::Local => self.local,
            ListingBudgetClass::Network => self.network,
        }
    }
}

/// Which of [`ListingBudgets`]' two policies a session should use —
/// resolved once per session open by [`classify_listing_budget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListingBudgetClass {
    Local,
    Network,
}

/// Choose [`ListingBudgetClass::Network`] when either holds: `provider_kind`
/// is a remote VFS kind (`Sftp`), or the longest-prefix cached `Location` in
/// `locations` covering `path` has kind [`LocationKind::Network`] or
/// [`LocationKind::Remote`]. Otherwise [`ListingBudgetClass::Local`].
///
/// The Location-prefix check exists because an OS-mounted network share
/// (GVfs, CIFS) is served by the *local* VFS provider across a FUSE mount —
/// nothing about `provider_kind` or the path shape distinguishes it from an
/// ordinary local directory, so provider kind alone is not enough. It reuses
/// [`crate::provider_identity`]'s longest-prefix match
/// ([`longest_prefix_location`]) rather than a second implementation of
/// "which Location covers this path", and reads only the already-cached
/// `locations` slice — no filesystem probing, no Location refresh.
pub(crate) fn classify_listing_budget(
    provider_kind: VfsProviderKind,
    path: &VPath,
    locations: &[Location],
) -> ListingBudgetClass {
    if provider_kind == VfsProviderKind::Sftp {
        return ListingBudgetClass::Network;
    }
    match longest_prefix_location(locations, path, |loc| loc.kind != LocationKind::GitWorktree)
        .map(|location| location.kind)
    {
        Some(LocationKind::Network | LocationKind::Remote) => ListingBudgetClass::Network,
        _ => ListingBudgetClass::Local,
    }
}

/// Lifecycle of a listing session's provider enumeration.
///
/// Observable via [`crate::ListingSession::enumeration_phase`] and on the wire
/// as [`quickthorn_api::WindowResult::enumeration_phase`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum EnumerationPhase {
    /// Enumeration in progress; not yet past the no-progress slow threshold.
    Streaming = 0,
    /// No progress for [`ListingDeadlinePolicy::slow_after`].
    Slow = 1,
    /// Provider stream exhausted successfully.
    Complete = 2,
    /// Provider `list` failed, or a per-entry/setup error otherwise ended
    /// enumeration; no further rows will land. Elapsed time alone never
    /// produces this phase.
    Failed = 3,
    /// No progress for [`ListingDeadlinePolicy::stall_after`]. **Not** an
    /// error and not complete — a caller-visible cancel becomes
    /// appropriate, but the session keeps accepting rows if the provider
    /// eventually produces any.
    Stalled = 4,
    /// The caller explicitly cancelled enumeration. Terminal, but not an
    /// error — rows already landed are retained.
    ///
    /// [`crate::ListingSession::is_complete`] reports `true` once
    /// cancelled, the same as it does for [`Self::Failed`]: `complete`
    /// means "no further rows will land", and that is exactly as true for
    /// a cancel as it is for a failure or a successful finish — a consumer
    /// polling "is this still going?" must be able to stop either way.
    /// `false` would leave a cancelled listing indistinguishable, on that
    /// one field, from one still genuinely streaming.
    Cancelled = 5,
}

impl EnumerationPhase {
    /// Decode a discriminant produced by `phase as u8` (the only producer —
    /// see [`crate::session`]'s `Shared::set_phase`). Every known variant
    /// gets its own explicit arm rather than a blanket catch-all: a
    /// catch-all here previously mapped an unhandled variant (added but not
    /// wired into this function) silently to `Failed`, which is exactly the
    /// kind of state confusion this type exists to prevent. An
    /// out-of-range value can only mean a bug in the encoder — core policy
    /// (P4) denies `panic!` in production code here, so that case
    /// `debug_assert!`s loudly (test/debug builds) and falls back to
    /// `Failed` rather than panicking in release.
    pub(crate) fn from_u8(value: u8) -> Self {
        match value {
            v if v == Self::Streaming as u8 => Self::Streaming,
            v if v == Self::Slow as u8 => Self::Slow,
            v if v == Self::Complete as u8 => Self::Complete,
            v if v == Self::Failed as u8 => Self::Failed,
            v if v == Self::Stalled as u8 => Self::Stalled,
            v if v == Self::Cancelled as u8 => Self::Cancelled,
            other => {
                debug_assert!(
                    false,
                    "EnumerationPhase::from_u8: unmapped discriminant {other}"
                );
                Self::Failed
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_deadline_policy_matches_indicator_and_hard_deadline_intent() {
        let policy = ListingDeadlinePolicy::default();
        assert_eq!(policy.slow_after, Duration::from_millis(500));
        assert_eq!(policy.stall_after, Duration::from_secs(1));
        assert!(
            policy.hard_deadline > policy.stall_after,
            "hard deadline must be longer than the stall threshold, got {:?}",
            policy.hard_deadline
        );
    }

    #[test]
    fn listing_budgets_share_indicator_threshold_and_differ_on_stall() {
        let budgets = ListingBudgets::default();
        assert_eq!(budgets.local.slow_after, Duration::from_millis(500));
        assert_eq!(budgets.network.slow_after, Duration::from_millis(500));
        assert_eq!(budgets.local.stall_after, Duration::from_secs(1));
        assert_eq!(budgets.network.stall_after, Duration::from_secs(5));
        assert_ne!(
            budgets.local.stall_after, budgets.network.stall_after,
            "local and network budgets must use different stall thresholds"
        );
    }

    #[test]
    fn from_u8_round_trips_every_variant() {
        // Task 2.8: a variant list and a separate exhaustive match over
        // that same variant type can still diverge — the match forces a
        // new variant to be named SOMEWHERE, but nothing forced it into
        // the array actually driving the round-trip below, so a "fix" that
        // only satisfied the compiler could leave the new variant silently
        // untested. This macro collapses both into one list: each variant
        // name is written exactly once, in the invocation below, and the
        // macro expands it into both the exhaustive match (a new
        // `EnumerationPhase` variant not listed here fails to compile) and
        // the array the round-trip loop iterates — so they cannot diverge.
        macro_rules! every_phase {
            ($($variant:ident),+ $(,)?) => {{
                fn assert_every_variant_is_named(phase: EnumerationPhase) {
                    match phase {
                        $(EnumerationPhase::$variant => {})+
                    }
                }
                let variants = [$(EnumerationPhase::$variant),+];
                for phase in variants {
                    assert_every_variant_is_named(phase);
                }
                variants
            }};
        }

        for phase in every_phase!(Streaming, Slow, Complete, Failed, Stalled, Cancelled) {
            assert_eq!(
                EnumerationPhase::from_u8(phase as u8),
                phase,
                "phase {phase:?} must round-trip through from_u8"
            );
        }
    }

    fn path(value: &str) -> VPath {
        VPath::parse(value).expect("valid test path")
    }

    fn location(root: &str, kind: LocationKind) -> Location {
        Location {
            id: format!("loc:{root}"),
            label: root.to_owned(),
            kind,
            root: std::path::PathBuf::from(root),
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        }
    }

    /// Task 4.1: an OS-mounted network share (GVfs/CIFS) is served by the
    /// *local* VFS provider — indistinguishable from an ordinary local path
    /// by provider kind alone — so this must come from the longest-prefix
    /// cached Location, not from `provider_kind`. The fixture also has a
    /// shallower Local location so a classifier that just checks "is ANY
    /// Network location present" rather than the longest prefix would still
    /// pass; only the correct longest-prefix winner produces `Network` here.
    #[test]
    fn os_mounted_network_share_gets_network_budget() {
        let locations = [
            location("/mnt", LocationKind::Local),
            location("/mnt/nas", LocationKind::Network),
        ];
        let class =
            classify_listing_budget(VfsProviderKind::Local, &path("/mnt/nas/photos"), &locations);
        assert_eq!(class, ListingBudgetClass::Network);
    }

    /// Remote provider kind always gets the network budget, independent of
    /// the Location registry (even empty).
    #[test]
    fn remote_provider_kind_gets_network_budget() {
        let class = classify_listing_budget(VfsProviderKind::Sftp, &path("/remote/sftp/a"), &[]);
        assert_eq!(class, ListingBudgetClass::Network);
    }

    /// A deeper Local location overrides a shallower Network one — proves
    /// longest-prefix selection, not "any Network location matches". Note
    /// this fixture DOES contain a Network location; it is deliberately the
    /// losing (shallower) candidate, which is what makes this a real test
    /// of the longest-prefix rule rather than of "no Network location
    /// exists" (see `ordinary_local_path_under_no_network_location_gets_
    /// local_budget` below for that plainer case).
    #[test]
    fn deeper_local_location_overrides_a_shallower_network_one_gets_local_budget() {
        let locations = [
            location("/mnt/nas", LocationKind::Network),
            location("/mnt/nas/archive", LocationKind::Local),
        ];
        let class = classify_listing_budget(
            VfsProviderKind::Local,
            &path("/mnt/nas/archive/reports"),
            &locations,
        );
        assert_eq!(class, ListingBudgetClass::Local);
    }

    /// Spec scenario "Ordinary local path gets the local budget": a path
    /// covered by a Local (not Network) cached Location, with no Network
    /// location anywhere in the registry.
    #[test]
    fn ordinary_local_path_under_no_network_location_gets_local_budget() {
        let locations = [location("/mnt", LocationKind::Local)];
        let class = classify_listing_budget(
            VfsProviderKind::Local,
            &path("/mnt/work/reports"),
            &locations,
        );
        assert_eq!(class, ListingBudgetClass::Local);
    }

    /// No cached locations at all (e.g. before any drive snapshot) must
    /// fall back to local rather than failing or probing.
    #[test]
    fn no_cached_locations_falls_back_to_local_budget() {
        let class = classify_listing_budget(VfsProviderKind::Local, &path("/mnt/nas/photos"), &[]);
        assert_eq!(class, ListingBudgetClass::Local);
    }
}
