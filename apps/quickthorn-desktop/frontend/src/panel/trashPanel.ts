/**
 * Pure presentation and action-state helpers for the Trash route panel.
 *
 * Core owns inventory retention, sorting, filtering, selection and row identity
 * (opaque `TrashRow.key`). This module only formats core's `TrashWindow` DTO
 * and computes UI enablement / captions for the SolidJS view (`TrashPanel.tsx`)
 * so every decision stays unit-testable under Vitest without a DOM.
 */
import type { CoreCommandGateway } from "../coreCommandGateway";
import type {
  PaneSide,
  TrashCapture,
  TrashItemKind,
  TrashRow,
  TrashSort,
  TrashSortField,
  TrashSourceState,
  TrashSourceStatus,
  TrashWindow,
} from "../generated/api";
import { displayPathText } from "../nativePath";
import { formatBytes, formatModified } from "./format";

export const TRASH_PAGE_LEN = 64;

export interface TrashActionAvailability {
  canRestore: boolean;
  restoreTitle: string;
  canRestoreToOther: boolean;
  restoreToOtherTitle: string;
  canPurge: boolean;
  purgeTitle: string;
  canEmpty: boolean;
  emptyTitle: string;
}

export interface TrashSourceBadge {
  id: string;
  label: string;
  state: TrashSourceState;
  stateText: string;
  detail: string | null;
  warnings: string | null;
}

export interface TrashContextAction {
  id: "trash.restore" | "trash.restore_to" | "trash.purge";
  label: string;
  disabled: boolean;
  danger: boolean;
  reason?: string;
}

/** Open Trash: show the session-scoped Trash view in the invoking pane. */
export async function openTrashInPane(
  pane: PaneSide,
  gateway: Pick<CoreCommandGateway, "execute">,
): Promise<void> {
  await gateway.execute("trash.open", { pane });
}

/** Build a bounded capture directly from core's latest `TrashWindow`. */
export function buildTrashCapture(window: TrashWindow): TrashCapture {
  return {
    pane: window.pane,
    tab: window.tab,
    inventory_generation: window.generation,
    selection_revision: window.selection_revision,
  };
}

/** Format deletion timestamp (UTC unix seconds) or an honest unknown marker. */
export function formatTrashDeletedAt(secs: number | null | undefined): string {
  if (secs == null) return "Unknown";
  return formatModified(secs);
}

/** Format Trash item size; folders and unknown sizes never invent `0 B`. */
export function formatTrashSize(bytes: number | null | undefined, kind: TrashItemKind): string {
  if (bytes == null) return kind === "directory" ? "Folder" : "—";
  return formatBytes(bytes);
}

/** Format original location path for display or explain when absent (orphan). */
export function formatTrashOriginalLocation(originalLocation: string | null | undefined): string {
  if (originalLocation == null || originalLocation === "") return "Original location unknown";
  return displayPathText(originalLocation);
}

const SOURCE_STATE_LABELS: Record<TrashSourceState, string> = {
  complete: "Complete",
  partial: "Partial",
  timed_out: "Timed out",
  unreadable: "Unreadable",
  not_checked: "Not checked",
};

/** Project one `TrashSourceStatus` into a plain status pill. */
export function formatTrashSourceBadge(source: TrashSourceStatus): TrashSourceBadge {
  const counts: string[] = [];
  if ((source.orphan_info_count ?? 0) > 0) {
    const n = source.orphan_info_count ?? 0;
    counts.push(`${n} orphaned ${n === 1 ? "entry" : "entries"}`);
  }
  if ((source.malformed_count ?? 0) > 0) {
    const n = source.malformed_count ?? 0;
    counts.push(`${n} malformed ${n === 1 ? "entry" : "entries"}`);
  }
  return {
    id: source.id,
    label: source.label,
    state: source.state,
    stateText: SOURCE_STATE_LABELS[source.state],
    detail: source.detail ?? null,
    warnings: counts.length > 0 ? counts.join(" · ") : null,
  };
}

/** Truncation banner copy when core capped retained rows at 100,000. */
export function trashTruncationBanner(window: TrashWindow): string | null {
  if (!window.truncated) return null;
  return (
    `Showing the newest ${window.total.toLocaleString("en-US")} of ${window.total_seen.toLocaleString("en-US")} items in Trash. ` +
    "Empty Trash is disabled while the inventory is truncated; select specific items to delete permanently."
  );
}

/** Plain label for the OS Trash button (names Finder on macOS). */
export function openOsTrashLabel(reason: string): string {
  return reason.toLowerCase().includes("finder") ? "Open Trash in Finder" : "Open OS Trash";
}

/** Compute next sort state when clicking a column header. */
export function nextTrashSort(current: TrashSort, field: TrashSortField): TrashSort {
  if (current.field === field) {
    return { field, descending: !current.descending };
  }
  const defaultDescending = field === "deleted_at" || field === "size";
  return { field, descending: defaultDescending };
}

/** Compute action-bar enablement from core's current `TrashWindow`. */
export function trashActionAvailability(
  window: TrashWindow | null,
  otherPaneIsFile: boolean,
): TrashActionAvailability {
  if (window == null || window.support.state === "unsupported") {
    const reason = window?.support.state === "unsupported"
      ? window.support.reason
      : "Trash inventory is not ready";
    return {
      canRestore: false,
      restoreTitle: reason,
      canRestoreToOther: false,
      restoreToOtherTitle: reason,
      canPurge: false,
      purgeTitle: reason,
      canEmpty: false,
      emptyTitle: reason,
    };
  }

  const hasChoice = window.selected_count > 0 || window.cursor != null;
  const cursorRow = window.cursor != null
    ? window.rows.find((row) => row.key === window.cursor) ?? null
    : null;
  const selectedRowsInWindow = window.rows.filter((row) => row.selected);
  // Core is always the authority; disable Restore in the bar when every visible
  // chosen row lacks an original path (`!can_restore_original`).
  const restoreBlocked = !hasChoice || (
    window.selected_count === 0
      ? cursorRow != null && !cursorRow.can_restore_original
      : selectedRowsInWindow.length === window.selected_count &&
        selectedRowsInWindow.every((row) => !row.can_restore_original)
  );

  const canRestore = !window.loading && !restoreBlocked;
  const restoreTitle = !hasChoice
    ? "Select an item in Trash to restore"
    : restoreBlocked
      ? "Original location is unknown — use Restore to other pane"
      : "Restore to original location";

  const canRestoreToOther = !window.loading && hasChoice && otherPaneIsFile;
  const restoreToOtherTitle = !hasChoice
    ? "Select an item in Trash to restore"
    : !otherPaneIsFile
      ? "Open a local folder in the other pane to restore there"
      : "Restore to other pane (F6)";

  const canPurge = !window.loading && hasChoice;
  const purgeTitle = !hasChoice
    ? "Select an item in Trash to delete permanently"
    : "Delete permanently (Shift+Delete)";

  const canEmpty = !window.loading && !window.truncated && window.total > 0;
  const emptyTitle = window.truncated
    ? "Empty Trash is disabled while the inventory is truncated"
    : window.total === 0
      ? "Trash is already empty"
      : "Empty Trash permanently";

  return {
    canRestore,
    restoreTitle,
    canRestoreToOther,
    restoreToOtherTitle,
    canPurge,
    purgeTitle,
    canEmpty,
    emptyTitle,
  };
}

/** Context-menu actions for one right-clicked Trash row (addressed by `row.key`). */
export function trashContextMenuActions(
  row: TrashRow,
  otherPaneIsFile: boolean,
): TrashContextAction[] {
  return [
    {
      id: "trash.restore",
      label: "Restore",
      disabled: !row.can_restore_original,
      danger: false,
      reason: row.can_restore_original ? undefined : "Original location unknown",
    },
    {
      id: "trash.restore_to",
      label: "Restore to other pane",
      disabled: !otherPaneIsFile,
      danger: false,
      reason: otherPaneIsFile ? undefined : "Other pane is not a folder",
    },
    {
      id: "trash.purge",
      label: "Delete permanently",
      disabled: false,
      danger: true,
    },
  ];
}
