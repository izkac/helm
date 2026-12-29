/**
 * Bounded Files-tab presentation for the transfer details dialog.
 * `FileOutcomeRow` carries its own row's transferred/total bytes (task 9.3,
 * `workspace-operations-redesign`) — a settled row's bytes are what the
 * engine actually measured at that item's own checkpoint, and a pending
 * row's total is the plan's own size. Either can be `Unknown` — a rename or
 * delete transferred no bytes to measure, and a trash item's size the scan
 * never kept — and unknown renders as `—`, never as a confident `0 B`.
 * Neither is ever read off a
 * *different* row: the one legitimate live value is `Observation.current_item`,
 * and only for the one pending row whose path matches it (the file actually
 * transferring right now), because a pending row's wire shape carries no
 * transferred field of its own to report.
 *
 * Runtime caller: `TransferDetails.tsx` Files/Issues tabs.
 */
import type { CurrentItem, FileOutcomeRow, FileOutcomeWindow, WorkTotal } from "../generated/api";
import type { PhosphorIconName } from "../icons/phosphor";
import { formatBytes } from "../panel/format";

export const MAX_FILE_OUTCOME_WINDOW_LEN = 128;
export const FILE_OUTCOME_PAGE_SIZE = 50;

function basename(path: string): string {
  const segments = path.split(/[/\\]+/).filter((segment) => segment.length > 0);
  return segments[segments.length - 1] ?? path;
}

function rowPath(row: FileOutcomeRow): string | undefined {
  if (row === "Expired") return undefined;
  if ("Pending" in row) return row.Pending.path;
  if ("verifying" in row) return row.verifying.path;
  return row.Settled.path;
}

export function fileOutcomeName(row: FileOutcomeRow): string {
  const path = rowPath(row);
  return path ? basename(path) : "—";
}

/** What a row is, decided once. Every per-row presentation below — the
 * state text, the glyph and the colour role — reads this instead of
 * re-deriving the same cases, so a label and its icon cannot drift
 * apart. `transferring` is the one case that needs anything beyond the row:
 * a pending row is the file moving right now only when its own path matches
 * `Observation.current_item` (never another row's). */
type FileOutcomeKind =
  | "expired"
  | "transferring"
  | "verifying"
  | "verified"
  | "verify_failed"
  | "waiting"
  | "succeeded"
  | "skipped"
  | "failed";

function fileOutcomeKind(row: FileOutcomeRow, opts: { currentPath?: string }): FileOutcomeKind {
  if (row === "Expired") return "expired";
  if ("Pending" in row) {
    return opts.currentPath === row.Pending.path ? "transferring" : "waiting";
  }
  if ("verifying" in row) return "verifying";
  switch (row.Settled.result) {
    case "verified":
    case "verify_failed":
      return row.Settled.result;
    case "Succeeded":
      return "succeeded";
    case "Skipped":
    case "SkippedEncrypted":
      return "skipped";
    case "Failed":
      return "failed";
  }
}

/** The two kinds whose wording depends on what the job is doing; the rest
 * read the same in every job. */
function verbLabel(verb: string, kind: "succeeded" | "transferring"): string {
  if (verb === "copy") return kind === "succeeded" ? "Copied" : "Copying";
  if (verb === "move") return kind === "succeeded" ? "Moved" : "Moving";
  if (verb === "delete") return kind === "succeeded" ? "Deleted" : "Deleting";
  if (verb === "trash") return kind === "succeeded" ? "Moved to Trash" : "Moving to Trash";
  if (verb === "rename" || verb === "multi-rename") return kind === "succeeded" ? "Renamed" : "Renaming";
  return kind === "succeeded" ? "Done" : "Working";
}

export function fileOutcomeState(
  row: FileOutcomeRow,
  opts: { verb: string; currentPath?: string },
): string {
  const kind = fileOutcomeKind(row, opts);
  switch (kind) {
    case "verifying":
      return "Verifying";
    case "verified":
      return "Verified";
    case "verify_failed":
      return "Verification failed";
    case "expired":
      return "Expired";
    case "waiting":
      return "Waiting";
    case "skipped":
      return "Skipped";
    case "failed":
      return "Failed";
    case "succeeded":
    case "transferring":
      return verbLabel(opts.verb, kind);
  }
}

/** A per-row status icon's color role — reuses existing semantic tokens,
 * never a new one, so state reads by color *and* by the vendored glyph and
 * the text next to it (spec: "state SHALL use text as well as colour"). */
export type FileOutcomeIconTone = "default" | "muted" | "danger" | "active";

const KIND_ICONS: Record<FileOutcomeKind, PhosphorIconName> = {
  expired: "close",
  transferring: "arrowClockwise",
  verifying: "arrowClockwise",
  verified: "checkCircle",
  verify_failed: "warning",
  waiting: "pause",
  succeeded: "checkCircle",
  skipped: "info",
  failed: "warning",
};

const KIND_TONES: Record<FileOutcomeKind, FileOutcomeIconTone> = {
  expired: "muted",
  transferring: "active",
  verifying: "active",
  verified: "default",
  verify_failed: "danger",
  waiting: "muted",
  succeeded: "default",
  skipped: "muted",
  failed: "danger",
};

export function fileOutcomeIcon(
  row: FileOutcomeRow,
  opts: { currentPath?: string },
): PhosphorIconName {
  return KIND_ICONS[fileOutcomeKind(row, opts)];
}

export function fileOutcomeIconTone(
  row: FileOutcomeRow,
  opts: { currentPath?: string } = {},
): FileOutcomeIconTone {
  return KIND_TONES[fileOutcomeKind(row, opts)];
}

function knownBytes(total: WorkTotal): number | undefined {
  return total === "Unknown" ? undefined : total.Known;
}

function bytesText(transferred: number | undefined, total: number | undefined): string {
  if (transferred === undefined || total === undefined) return "—";
  return `${formatBytes(transferred)} / ${formatBytes(total)}`;
}

export function fileOutcomeTransferred(row: FileOutcomeRow, current?: CurrentItem): string {
  if (row === "Expired") return "—";
  if ("Pending" in row) {
    // The one legitimate live value: this pending row's own path matches
    // the item actively transferring right now, so its "so far" bytes come
    // from `Observation.current_item` — never from any other row.
    // Everything else about a not-yet-started row, including its total, is
    // this row's own field, never `current`'s.
    const isCurrent = current !== undefined && current.path === row.Pending.path;
    const transferred = isCurrent ? knownBytes(current.transferred) : 0;
    return bytesText(transferred, knownBytes(row.Pending.total));
  }
  if ("verifying" in row) {
    const { bytes_read, total_bytes } = row.verifying.readback;
    return bytesText(bytes_read, total_bytes);
  }
  return bytesText(knownBytes(row.Settled.transferred), knownBytes(row.Settled.total));
}

/** Plain-language explanation when the Files tab has no rows to render. */
export function fileOutcomesEmptyNote(page: FileOutcomeWindow | undefined): string | undefined {
  if (!page || page.rows.length > 0) return undefined;
  if (page.total === 0) return "No file entries for this operation.";
  if (page.retained_from >= page.total) return "Individual file rows weren't saved for this operation.";
  return undefined;
}

/** `offset` is the absolute index of `page.rows[0]` (the store's `fileOutcomeOffset`). */
export function retainedRangeText(page: FileOutcomeWindow, offset = 0): string {
  if (page.rows.length === 0) return `0 of ${page.total.toLocaleString()} files`;
  const first = (offset + 1).toLocaleString();
  const last = (offset + page.rows.length).toLocaleString();
  return `Files ${first}–${last} of ${page.total.toLocaleString()}`;
}

export function filesTabLabel(total: number): string {
  return `Files ${total}`;
}

export function issuesTabLabel(total: number): string {
  return `Issues ${total}`;
}

export function hasMoreFileOutcomes(page: FileOutcomeWindow, offset = 0): boolean {
  return offset + page.rows.length < page.total;
}
