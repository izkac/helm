//! Command registry (Task 3): stable ids, metadata, generic dispatch
//! machinery, hand-rolled fuzzy matching, and the Phase-2A metadata
//! catalog.
//!
//! `docs/ARCHITECTURE.md` §6: "Everything a user can do is a named command
//! in the registry… Keybindings, menus, and the command palette are all
//! just different ways to invoke the same registry." This module is that
//! registry.
//!
//! # Layout
//! - [`meta`] — [`CommandId`], [`Category`], [`CommandMeta`] (Task 3.1):
//!   pure data, no handler.
//! - [`args`] — [`NoArgs`], [`PatternArgs`], [`HotlistTargetArgs`]: typed
//!   argument shapes shared across commands, each deriving `schemars`'s
//!   `JsonSchema` and `serde`'s `Deserialize`.
//! - [`registry`] — [`Registry`], generic over a dispatch context `C`
//!   (Tasks 3.2 + 3.3 + 3.4): register metadata, attach handlers, dispatch,
//!   enumerate, fuzzy-match.
//! - [`fuzzy`] — the subsequence-matching ranking rule backing
//!   `Registry::fuzzy_match`.
//! - [`catalog`] — [`phase2a_commands`] (Tasks 3.5 + 3.6): the real,
//!   complete Phase-2A metadata, registered without handlers. See its
//!   module docs for the deferral this represents and why it is not a
//!   stub.
//!
//! # Ordering constraint this module honors
//! The registry's eventual dispatch targets — workspace navigation,
//! selection — don't exist yet (they land in groups 5 and 6). This module
//! is deliberately split so that metadata (this module, group 3) and
//! handlers (group 5/6, via [`Registry::attach_handler`]) can be authored
//! independently, with group 5/6 never needing to edit this module — see
//! `registry.rs`'s module docs for the exact attachment pattern.

mod args;
mod catalog;
mod find_criteria;
mod fuzzy;
mod meta;
mod registry;
pub(crate) mod tree;

pub(crate) use args::{CompareDirsArgs, CursorRowsArgs};

pub use args::{
    CaseArg, ChangeAttributesArgs, ClipboardCaptureArgs, ClipboardOfferLostArgs, ColumnSetArgs,
    CombineFilesArgs, ConnectionsConnectArgs, ConnectionsCreateArgs, ConnectionsDeleteArgs,
    ConnectionsForgetArgs, ConnectionsRenameArgs, ConnectionsSaveArgs, ConnectionsUpdateArgs,
    CursorToArgs, DeletePermanentArgs, DiscoverySubscriberArgs, EditSessionCloseArgs,
    EditSessionDiscardArgs, EditSessionSyncArgs, FileActivateArgs, FileCreateArgs, FileEditArgs,
    FileOpenSystemArgs, FindCloseResultsArgs, FindJumpArgs, FindRefineArgs, FindSavedDeleteArgs,
    FindSavedRenameArgs, FindSavedSaveArgs, FindSetCursorArgs, FindStartArgs, FindTargetArg,
    FoldArgs, GridColumnsArgs, GroupedArgs, HotlistTargetArgs, JobIdArgs,
    LocationsBrowseSharesArgs, LocationsConnectArgs, LocationsDisconnectArgs,
    LocationsDiscoverArgs, LocationsListArgs, LocationsOpenArgs, LocationsOpenSmbAssistArgs,
    MultiRenameArgs, NameArgs, NoArgs, PageArgs, PaneArgs, PaneSide, PatternArgs, QuickSearchArgs,
    RenameArgs, RevealJobArgs, SelectContextPrepareArgs, SelectContextValidateArgs,
    SelectRangeMoveArgs, SelectRangePageArgs, SelectRangeToArgs, SelectToggleAtArgs, SortArgs,
    SplitFileArgs, SplitManifestKind, TabActivateArgs, TabCloseArgs, TabLockArgs, TransferArgs,
    TrashArgs, UserCommandBindingArgs, UserCommandRunArgs, VcsQuickActionArgs, ViewGotoArgs,
    ViewGotoLineArgs, ViewModeArg, ViewOpenArgs, ViewSearchArgs, ViewSearchNavigateArgs,
    ViewSetModeArgs, ViewTarget, ViewTargetArgs,
};
pub use catalog::{phase2a_catalog, phase2a_commands};
pub use find_criteria::FindCriteria;
pub use meta::{Category, CommandId, CommandMeta};
pub use registry::Registry;
