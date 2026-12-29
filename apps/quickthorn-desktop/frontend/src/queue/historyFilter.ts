/**
 * History filter state ↔ the History window query (design decision 8).
 *
 * Core does the filtering: the state here only becomes the optional
 * `filter` of `Query::QueueWindow` for the History view, and core answers
 * with the matching page plus `counts`. Nothing hides loaded rows.
 */
import type { HistoryCounts, HistoryFilter, OpKind, StatusGroup } from "../generated/api";
import { logicalPath, pathHost, type PathHost } from "../nativePath";

export type HistoryStatusFilter = "all" | "problems" | "completed" | "cancelled";

export interface HistoryFilterState {
  status: HistoryStatusFilter;
  /** Empty means every operation type. */
  kinds: readonly OpKind[];
  /** Raw text as typed; trimmed before it is sent, blank means no path filter. */
  path: string;
}

export const DEFAULT_FILTER: HistoryFilterState = Object.freeze({ status: "all", kinds: [], path: "" });

const STATUS_GROUP: Record<Exclude<HistoryStatusFilter, "all">, StatusGroup> = {
  problems: "Problems",
  completed: "Completed",
  cancelled: "Cancelled",
};

/** The query's `filter`, or `undefined` when nothing narrows History (the wire then stays as before). */
export function toQueryFilter(state: HistoryFilterState, host: PathHost = pathHost()): HistoryFilter | undefined {
  const filter: HistoryFilter = {};
  if (state.status !== "all") filter.status = STATUS_GROUP[state.status];
  if (state.kinds.length > 0) filter.kinds = [...state.kinds];
  const path = state.path.trim();
  // Rows show native paths (`C:\x`) but core matches logical ones (`/C/x`).
  if (path !== "") filter.path = host === "windows" ? logicalPath(path, host).replace(/\\/g, "/") : path;
  return Object.keys(filter).length > 0 ? filter : undefined;
}

/** Whether two states ask core for the same History (path blanks and type order do not matter). */
export function filtersEqual(a: HistoryFilterState, b: HistoryFilterState): boolean {
  if (a.status !== b.status || a.path.trim() !== b.path.trim()) return false;
  const kindsA = new Set(a.kinds);
  const kindsB = new Set(b.kinds);
  return kindsA.size === kindsB.size && [...kindsA].every((kind) => kindsB.has(kind));
}

/** Whether anything narrows History (a blank path does not). */
export function isFiltered(state: HistoryFilterState): boolean {
  return toQueryFilter(state) !== undefined;
}

/** The type menu: All types, then every operation group in the spec's order. */
export const HISTORY_TYPE_OPTIONS: readonly { label: string; kind?: OpKind }[] = [
  { label: "All types" },
  { label: "Copy", kind: "copy" },
  { label: "Move", kind: "move" },
  { label: "Delete & Trash", kind: "delete-and-trash" },
  { label: "Rename", kind: "rename" },
  { label: "New folder", kind: "new-folder" },
  { label: "Create links", kind: "create-links" },
  { label: "Attributes", kind: "attributes" },
  { label: "Archive", kind: "archive" },
  { label: "Other", kind: "other" },
];

function typeWords(kinds: readonly OpKind[]): string | undefined {
  const labels = HISTORY_TYPE_OPTIONS.filter((option) => option.kind !== undefined && kinds.includes(option.kind));
  return labels.length === 0 ? undefined : labels.map((option) => option.label.toLowerCase()).join(" or ");
}

/**
 * What an empty filtered History says, naming the filter that emptied it:
 * "No problems in History", `No History entries match "lisbon"`,
 * "No delete & trash operations with problems in History".
 */
export function historyEmptyText(state: HistoryFilterState): string {
  const type = typeWords(state.kinds);
  const operations = type === undefined ? "operations" : `${type} operations`;
  let subject: string;
  switch (state.status) {
    case "problems":
      subject = type === undefined ? "problems" : `${operations} with problems`;
      break;
    case "completed":
    case "cancelled":
      subject = `${state.status} ${operations}`;
      break;
    case "all":
      subject = type === undefined ? "History entries" : operations;
      break;
  }
  const path = state.path.trim();
  return path === "" ? `No ${subject} in History` : `No ${subject} match "${path}"`;
}

/** Status-segment counts for the current type and path filters; `all` is their sum. */
export interface HistoryCountsView {
  all: number;
  problems: number;
  completed: number;
  cancelled: number;
}

export function historyCountsView(counts: HistoryCounts | null | undefined): HistoryCountsView | undefined {
  if (counts == null) return undefined;
  const { problems, completed, cancelled } = counts;
  return { all: problems + completed + cancelled, problems, completed, cancelled };
}
