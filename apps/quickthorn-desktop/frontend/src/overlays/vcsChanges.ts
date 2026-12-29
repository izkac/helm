/**
 * Shared helpers for Git Changes and SVN Changes overlays.
 *
 * Keeps path splitting, page-equality checks (so 100ms background polls do not
 * rebuild DOM rows when nothing changed), and status-marker tone classification
 * consistent across both version-control dialogs.
 */
import type { GitChangeRow, GitChangesPage, SvnChangeRow, SvnChangesPage, SvnServerCheckState } from "../generated/api";

export const VCS_PAGE_SIZE = 25;
export const VCS_POLL_MS = 100;

/**
 * Split a repo-relative path into its leaf name and leading folder, handling
 * both POSIX `/` and Windows `\` separators (SVN emits backslashes on Windows).
 */
export function splitChangePath(path: string): { name: string; folder: string } {
  const cut = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1;
  return { name: path.slice(cut), folder: path.slice(0, cut) };
}

export type MarkerTone = "none" | "added" | "modified" | "deleted" | "staged" | "external" | "untracked";

export function gitMarkerTone(side: "Staged" | "Unstaged", marker: string): MarkerTone {
  if (marker === ".") return "none";
  if (marker === "?" || marker === "!") return "untracked";
  if (marker === "D" || marker === "U") return "deleted";
  if (marker === "A") return "added";
  if (side === "Staged") return "staged";
  if (marker === "R" || marker === "C") return "staged";
  return "modified";
}

export function svnMarkerTone(marker: string): MarkerTone {
  switch (marker) {
    case " ":
      return "none";
    case "A":
      return "added";
    case "M":
    case "R":
      return "modified";
    case "D":
    case "!":
    case "C":
      return "deleted";
    case "X":
    case "~":
      return "external";
    case "?":
    case "I":
      return "untracked";
    default:
      return "modified";
  }
}

export function formatRevisionRange(range: readonly [number, number] | readonly number[]): string {
  const start = range[0];
  const end = range[1];
  if (start === undefined) return "";
  if (end === undefined || start === end) return `r${start}`;
  return `r${start}–${end}`;
}

function sameGitRow(a: GitChangeRow, b: GitChangeRow): boolean {
  return a.path === b.path
    && a.original === b.original
    && a.staged === b.staged
    && a.unstaged === b.unstaged
    && a.conflict === b.conflict
    && a.can_jump === b.can_jump;
}

export function sameGitPage(a: GitChangesPage, b: GitChangesPage): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object") return false;
  if ("Unavailable" in a && "Unavailable" in b) return a.Unavailable === b.Unavailable;
  if (!("Ready" in a) || !("Ready" in b)) return false;
  const ra = a.Ready;
  const rb = b.Ready;
  if (
    ra.branch !== rb.branch
    || ra.total !== rb.total
    || ra.generation !== rb.generation
    || ra.refreshing !== rb.refreshing
    || ra.error !== rb.error
    || ra.rows.length !== rb.rows.length
  ) {
    return false;
  }
  for (let i = 0; i < ra.rows.length; i++) {
    if (!sameGitRow(ra.rows[i]!, rb.rows[i]!)) return false;
  }
  return true;
}

function sameSvnServerCheck(a: SvnServerCheckState, b: SvnServerCheckState): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object") return false;
  if ("Done" in a && "Done" in b) return a.Done.checked_at === b.Done.checked_at;
  if ("AuthenticationFailed" in a && "AuthenticationFailed" in b) {
    return a.AuthenticationFailed === b.AuthenticationFailed;
  }
  if ("MissingExecutable" in a && "MissingExecutable" in b) {
    return a.MissingExecutable === b.MissingExecutable;
  }
  if ("Failed" in a && "Failed" in b) return a.Failed === b.Failed;
  return false;
}

function sameSvnRow(a: SvnChangeRow, b: SvnChangeRow): boolean {
  return a.path === b.path
    && a.content === b.content
    && a.properties === b.properties
    && a.tree_conflicted === b.tree_conflicted
    && a.switched === b.switched
    && a.external === b.external
    && a.external_root === b.external_root
    && a.local_lock === b.local_lock
    && a.out_of_date === b.out_of_date
    && a.server_lock_owner === b.server_lock_owner
    && a.can_jump === b.can_jump;
}

export function sameSvnPage(a: SvnChangesPage, b: SvnChangesPage): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object") return false;
  if ("Unavailable" in a && "Unavailable" in b) return a.Unavailable === b.Unavailable;
  if (!("Ready" in a) || !("Ready" in b)) return false;
  const ra = a.Ready;
  const rb = b.Ready;
  if (
    ra.working_copy_root !== rb.working_copy_root
    || ra.repository_url !== rb.repository_url
    || ra.revision_range[0] !== rb.revision_range[0]
    || ra.revision_range[1] !== rb.revision_range[1]
    || ra.generation !== rb.generation
    || ra.total !== rb.total
    || ra.partial !== rb.partial
    || ra.refreshing !== rb.refreshing
    || ra.error !== rb.error
    || ra.previous_server_check_at !== rb.previous_server_check_at
    || !sameSvnServerCheck(ra.server_check, rb.server_check)
    || ra.rows.length !== rb.rows.length
  ) {
    return false;
  }
  for (let i = 0; i < ra.rows.length; i++) {
    if (!sameSvnRow(ra.rows[i]!, rb.rows[i]!)) return false;
  }
  return true;
}
