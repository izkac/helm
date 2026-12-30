//! UI modes — exclusive input focus (normal, quick filter, prompts, conflict).

use quickthorn_api::{JobId, PaneSide, TabId};

/// Which interaction mode owns keyboard input.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UiMode {
    /// Dual-pane browse: keys feed the keymap resolver.
    #[default]
    Normal,
    /// Captured hypothetical copy/move, before any job exists.
    TransferRequest,
    /// Capability-aware attributes editor (`file.change_attributes`).
    ChangeAttributes,
    /// Split File dialog (`file.split`).
    SplitFile,
    /// Combine Files dialog (`file.combine`).
    CombineFiles,
    /// Archive extraction options (`file.unpack`).
    Unpack,
    /// Progress and integrity results for one archive test job.
    ArchiveTest,
    /// Multi-Rename screen (`file.multi_rename.preview`).
    MultiRename,
    /// Bounded name dialog; App retains the captured args, target and local error.
    NamePrompt { command_id: String },
    /// Inspect a captured parked conflict; App retains facts and local state.
    Conflict { job: JobId },
    /// Review external edit copies and decide whether to write them back.
    EditSessionPrompt,
    /// `file.delete_permanent` or `file.trash` was refused with
    /// `ConfirmationRequired`; `y` re-issues `command_id` with
    /// the retained arguments/captured scope plus `confirmed:true` (finding F39, extended to `file.trash` by
    /// confirm-trash-delete task 4.1). `command_id` is the exact id that was
    /// refused — never a rewritten one — so `y` always re-dispatches the
    /// same command the keypress requested. `reason` is core's own
    /// `ApiError::reason` text, carried through so the scrollable dialog
    /// can distinguish an ordinary trash from one where core says a
    /// permanent-fallback subset would be involved (`confirm_trash_prompt`).
    ConfirmDelete {
        command_id: String,
        target: String,
        reason: String,
    },
    /// Live editor for one exact core tab. `draft` may differ from
    /// `committed` after a rejected update, but never becomes authoritative.
    QuickFilter {
        side: PaneSide,
        tab: TabId,
        draft: String,
        committed: String,
    },
    /// One-line shell draft editor for the addressed file tab.
    CommandDock,
    /// Full-screen window into one captured shell run.
    CommandOutput,
    /// Full-screen bounded job queue, opened by resolved `queue.panel_open`.
    Jobs {
        selected: Option<JobId>,
        scroll: u64,
        view: JobPanelView,
    },
    /// Full-screen viewer. The core session is open and this mode owns input.
    Viewer,
    /// Exclusive numeric `view.goto` input inside the full-screen viewer.
    ViewerGoto,
    /// Bounded file or directory comparison owns the terminal.
    Comparison,
    /// Full-screen find form/results workspace. Search owns all keyboard input.
    Search,
    /// Full-screen bounded command catalog. Palette owns all keyboard input.
    Palette,
    /// Full-screen saved-connection manager.
    Connections,
    /// Full-screen bounded picker backed by `Query::Locations`.
    Locations,
    /// Search-first Favorites and folders picker. Core owns the records.
    Favorites,
    /// Frozen core quick-menu view anchored to its captured pane header.
    FolderQuickMenu,
    /// Revision-aware favorites editor. The terminal does not own a store.
    FavoriteManager,
    /// Read-only, scrollable full pane identity and path presentation.
    PaneDetails,
    /// Full-screen settings. The shared store owns the values.
    Settings,
    /// Full-screen managed folder report, plan review, or restore list.
    ManagedFolders,
    /// Full-screen keyboard help. The live command catalog owns the rows.
    Help,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobPanelView {
    List,
    Actions,
    /// One captured job's overview or a bounded Files page.
    Details {
        files_offset: Option<u64>,
    },
    Errors {
        offset: u64,
    },
    ConfirmCancel,
}

/// Commands whose chord bindings omit `{ name }` — prompt first, never fake success.
pub fn requires_name_prompt(command_id: &str) -> bool {
    matches!(
        command_id,
        "file.mkdir" | "file.create" | "file.create_link" | "file.rename"
    )
}

/// Trim and validate a prompted name for `Execute` args.
pub fn confirmed_name_args(raw: &str) -> Option<serde_json::Value> {
    let name = raw.trim();
    if name.is_empty() {
        return None;
    }
    Some(serde_json::json!({ "name": name }))
}

/// Bottom-line label for a name-requiring command.
pub fn name_prompt_label(command_id: &str) -> &'static str {
    match command_id {
        "file.mkdir" => "New folder",
        "file.create" => "New file",
        "file.create_link" => "Create link",
        _ => "Rename",
    }
}

/// Confirmation wording for a `ConfirmationRequired` permanent delete.
pub fn confirm_delete_prompt(target: &str) -> String {
    format!("Permanently delete {target}? This cannot be undone.  [y] Delete  [n/Esc] Cancel")
}

/// Confirmation wording for a `ConfirmationRequired` refusal of `file.trash`
/// (confirm-trash-delete task 4.1, os-trash spec).
///
/// Trash is recoverable — targets land in the OS trash — so the default
/// wording says exactly that and never claims permanence. Core's own
/// `reason`, though, is the single source of truth for the one case where
/// permanence genuinely applies: a chosen target whose provider cannot
/// resolve an OS path (ADR-0029's permanent-delete fallback) gets refused
/// with a `reason` that names it and says plainly it would be permanently
/// deleted (`CoreError::ConfirmationRequired`'s `permanent_subset: Some`
/// branch). Detecting that case by re-deriving core's wording here would
/// drift out of sync with it, so this checks for core's own marker phrase
/// and, when present, surfaces `reason` verbatim instead of inventing a
/// paraphrase that could end up contradicting it. The scrollable dialog also
/// preserves the full core target/reason with a separate fixed action footer.
pub fn confirm_trash_prompt(target: &str, reason: &str) -> String {
    if reason.to_lowercase().contains("permanently deleted") {
        format!("{reason}  [y] Delete  [n/Esc] Cancel")
    } else {
        format!("Trash {target}? Recoverable from the OS trash.  [y] Trash  [n/Esc] Cancel")
    }
}

#[cfg(test)]
mod mode_tests {
    use super::*;

    #[test]
    fn link_contract_prompts_for_links() {
        assert!(requires_name_prompt("file.create_link"));
        assert_eq!(name_prompt_label("file.create_link"), "Create link");
    }

    #[test]
    fn confirmed_name_args_trims_and_rejects_empty() {
        assert_eq!(
            confirmed_name_args("  docs  "),
            Some(serde_json::json!({ "name": "docs" }))
        );
        assert_eq!(confirmed_name_args(""), None);
        assert_eq!(confirmed_name_args("   "), None);
    }

    // ---------------------------------------------- confirm-trash-delete 4.1 ---

    /// Trash is recoverable (targets land in the OS trash), so an ordinary
    /// `file.trash` refusal reason must NOT surface verbatim here when it
    /// claims permanence. Core's own trash wording no longer does (it says
    /// "delete to trash of `X` requires confirmation" since the
    /// `ConfirmationSubject` split), so this test feeds the harder,
    /// permanent-delete-shaped input to lock the prompt against any reason
    /// that does. This is the shipped-default scenario
    /// (F8 + `confirm_trash = true`).
    #[test]
    fn confirm_trash_prompt_default_wording_does_not_claim_permanence() {
        let reason = "permanent delete of `/left/alpha.txt` requires confirmation";
        let prompt = confirm_trash_prompt("/left/alpha.txt", reason);
        assert!(
            prompt.contains("/left/alpha.txt"),
            "must name the target, got: {prompt}"
        );
        assert!(
            !prompt.to_lowercase().contains("permanent"),
            "trash wording must not claim permanence, got: {prompt}"
        );
        assert!(prompt.contains("[y] Trash"));
        assert!(prompt.contains("[n/Esc] Cancel"));
    }

    /// When core's reason instead names a permanent-fallback subset (targets
    /// that cannot reach the OS trash and would be permanently deleted —
    /// ADR-0029), that reason is the single source of truth for which
    /// targets are affected: surfacing it verbatim, rather than reinventing
    /// a paraphrase, is the only way not to risk contradicting it.
    #[test]
    fn confirm_trash_prompt_surfaces_cores_permanent_subset_reason_verbatim() {
        let reason = "`/left/archive.zip/inner.txt` cannot go to the OS trash and would be \
                       permanently deleted; confirmation is required";
        let prompt = confirm_trash_prompt("/left/beta.txt, /left/archive.zip/inner.txt", reason);
        assert!(
            prompt.contains(reason),
            "must surface core's reason verbatim, got: {prompt}"
        );
        assert!(prompt.contains("[y] Delete"));
        assert!(prompt.contains("[n/Esc] Cancel"));
    }
}
