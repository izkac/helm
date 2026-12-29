/**
 * Favorite places on the desktop: pair and group wording plus the typed calls.
 *
 * Presentation and argument shaping only. Core decides which tabs open, which
 * side fails and what Undo open reverts; this module never builds a path from a
 * display string and never reads `target`/`path` of a pair as its only target.
 */
import { displayPath } from "../nativePath";
import { query } from "../api";
import { execute } from "../coreCommandGateway";
import { CoreError } from "../coreError";
import type {
  ApiErrorKind, DynamicPairExpectation, DynamicResolutionProgress, FavoritePairSideRow, FavoriteViewPreset, FolderOpenContext, FolderSearchPairRow, FolderSearchWindow, GroupOpenResult,
  PairOpenMode, PairOpenResult, PairSide, PaneSide, PlaceAvailability, PlaceCommandState, UndoOpenResult,
} from "../generated/api";

/** The per-activation group tab cap frozen by the contract (`PLACE_GROUP_TAB_LIMIT`). */
export const GROUP_TAB_LIMIT = 16;

const SORT_KEYS = { name: "name", ext: "extension", size: "size", mtime: "modified" } as const;
const DIRECTIONS = { asc: "ascending", desc: "descending" } as const;

export const paneName = (pane: PaneSide): "left pane" | "right pane" => pane === "left" ? "left pane" : "right pane";
export const sideName = (side: PairSide): "Left" | "Right" => side === "left" ? "Left" : "Right";

/** Concise, ordered preset summary; empty when the target keeps the current view. */
export function presetSummary(view: FavoriteViewPreset | null | undefined): string {
  if (!view) return "";
  return [
    view.sort ? `Sort ${SORT_KEYS[view.sort.key]} ${DIRECTIONS[view.sort.direction]}` : null,
    view.filter ? `Filter "${view.filter}"` : null,
    view.hidden ? (view.hidden === "show" ? "Show hidden files" : "Hide hidden files") : null,
    view.landing === "newest-file" ? "Newest file" : null,
  ].filter(Boolean).join(" · ");
}

/** Cache-only availability note for one stored side; ready sides say nothing. */
export function availabilityNote(availability: FavoritePairSideRow["availability"]): string {
  return availability.kind === "connection_required" ? "Connect on Open" : availability.kind === "repair" ? "Needs repair" : "";
}

function sideText(row: FavoritePairSideRow, label: string): string {
  const detail = [presetSummary(row.view), availabilityNote(row.availability)].filter(Boolean).join(" · ");
  return `${label}: ${row.dynamic ? "Dynamic " + row.dynamic.template : row.path}${detail ? ` (${detail})` : ""}`;
}

/** Row name for assistive technology: kind, label, both sides with targets and presets. */
export function pairRowLabel(pair: FolderSearchPairRow): string {
  return ["Pair", pair.name, sideText(pair.left, "Left"), sideText(pair.right, "Right"), "opens in new tabs"].join(", ");
}

export interface PairOptions { mode: PairOpenMode; swap: boolean }
/** Beyond the default Open (new tabs, stored sides), the Open menu offers these. */
export const PAIR_MENU_ACTIONS: readonly { label: string; options: PairOptions }[] = [
  { label: "Open in current tabs", options: { mode: "current_tabs", swap: false } },
  { label: "Open swapped", options: { mode: "new_tabs", swap: true } },
];

/** Which pane receives which stored target, stated before the action runs. */
export function pairDestinations(pair: { left: FavoritePairSideRow; right: FavoritePairSideRow }, swap: boolean): string {
  const [first, second] = swap ? [pair.right, pair.left] : [pair.left, pair.right];
  return `Left pane: ${displayPath(first.path)} · Right pane: ${displayPath(second.path)}`;
}

export function groupOpenLabel(group: { name: string; eligible: number }, pane: PaneSide): string {
  return `Open group as tabs, ${group.name}, ${group.eligible} ${group.eligible === 1 ? "folder" : "folders"} in the ${paneName(pane)}`;
}

/** Typed `ApiErrorKind` payload of a failure, or null when it is not that kind. */
export function errorKind(error: unknown, name: string): Record<string, unknown> | string | null {
  if (!(error instanceof CoreError)) return null;
  const kind: ApiErrorKind = error.api.kind;
  if (typeof kind === "string") return kind === name ? kind : null;
  return name in kind ? (kind as Record<string, unknown>)[name] as Record<string, unknown> : null;
}

/** The sides a synchronous `PairSideInvalid` names. */
export function invalidPairSides(error: unknown): PairSide[] | null {
  const kind = errorKind(error, "PairSideInvalid");
  return kind && typeof kind === "object" && Array.isArray(kind.sides) ? kind.sides as PairSide[] : null;
}

/** A failed pair activation, naming each failing side with its stored target. */
export function pairFailureText(error: unknown, pair: { left: FavoritePairSideRow; right: FavoritePairSideRow } | null): string {
  const sides = invalidPairSides(error);
  const detail = error instanceof Error ? error.message : String(error);
  if (!sides?.length) return detail;
  const named = sides.map(side => `${sideName(side)} side${pair ? ` (${pair[side].path})` : ""}`).join(" and ");
  return `${named} cannot open, so nothing changed. ${detail}`;
}

/** Add both panes: a refused side is named by its pane. */
export function bothPanesFailure(error: unknown): string {
  const kind = errorKind(error, "FavoriteValidation");
  const field = kind && typeof kind === "object" ? kind.field : null;
  const message = error instanceof Error ? error.message : String(error);
  return field === "left" || field === "right" ? `${sideName(field)} pane: ${message}` : message;
}

export function groupExceedsLimit(error: unknown): { eligible: number; limit: number } | null {
  const kind = errorKind(error, "GroupExceedsTabLimit");
  return kind && typeof kind === "object" ? { eligible: Number(kind.eligible), limit: Number(kind.limit) } : null;
}

export function unavailableReason(state: PlaceCommandState | null | undefined): string | null {
  if (!state || state.state === "available") return null;
  return state.reasons.map(reason => {
    switch (reason.kind) {
      case "pane_not_durable": return `The ${paneName(reason.pane)} is not on a folder that can be saved as a favorite.`;
      case "group_empty": return "This group has no single-folder favorites to open.";
      case "unknown_group": return "This group no longer exists.";
      case "no_receipt": return "There is no pair or group open to undo.";
    }
  }).join(" ");
}

function result<K extends string, T>(response: unknown, key: K): T {
  if (!response || typeof response !== "object" || !(key in response)) throw new Error(`expected a ${key} result`);
  return (response as Record<K, T>)[key];
}

export async function openPair(id: string, context: FolderOpenContext, options: PairOptions = { mode: "new_tabs", swap: false }, expected?: DynamicPairExpectation, signal?: AbortSignal, ownedIntent?: string): Promise<PairOpenResult> {
  const intent = ownedIntent ?? (signal ? "favorite-pair-" + crypto.randomUUID() : undefined);
  const cancel = () => { if (intent) void execute("folders.cancel", { intent }).catch(() => {}); };
  if (signal?.aborted) throw new DOMException("Pair opening cancelled", "AbortError");
  signal?.addEventListener("abort", cancel, { once: true });
  try {
    const response = await execute("hotlist.go", { id, context, pair_mode: options.mode, ...(options.swap ? { swap: true } : {}), ...(expected ? { expected_pair: expected } : {}), ...(intent ? { intent, generation: 1 } : {}) });
    if (signal?.aborted) { if (intent) await execute("folders.cancel", { intent }); throw new DOMException("Pair opening cancelled", "AbortError"); }
    return result(response, "PairOpen");
  } catch (error) {
    if (signal?.aborted && intent) { await execute("folders.cancel", { intent }).catch(() => {}); throw new DOMException("Pair opening cancelled", "AbortError"); }
    throw error;
  } finally { signal?.removeEventListener("abort", cancel); }
}

export async function openGroup(groupId: string, context: FolderOpenContext, acceptTruncation: boolean, owner?: {
  signal: AbortSignal; explicit: boolean; onIntent: (intent: string) => void; onProgress: (progress: DynamicResolutionProgress) => void;
}): Promise<GroupOpenResult> {
  const args = { group_id: groupId, context, accept_truncation: acceptTruncation };
  if (!owner?.explicit) {
    try { return result(await execute("hotlist.open_group", args), "GroupOpen"); }
    catch (error) {
      // Older cached pages may not contain a group's dynamic member. Core's
      // no-effect protocol refusal requests an explicit preparation owner.
      if (!owner || !(error instanceof CoreError) || error.api.kind !== "InvalidArguments" || error.api.target !== "hotlist.open_group") throw error;
    }
  }
  if (!owner || owner.signal.aborted) throw new DOMException("Group opening cancelled", "AbortError");
  const intent = "favorite-group-" + crypto.randomUUID(), generation = 1;
  owner.onIntent(intent);
  const cancel = () => { void execute("folders.cancel", { intent }).catch(() => {}); };
  owner.signal.addEventListener("abort", cancel, { once: true });
  let busy = false, done = false;
  const timer = setInterval(() => {
    if (busy || done || owner.signal.aborted) return;
    busy = true;
    void query({ GroupOpenStatus: { intent, generation } }).then(reply => {
      if (!done && !owner.signal.aborted && "GroupOpenStatus" in reply && reply.GroupOpenStatus.intent === intent && reply.GroupOpenStatus.generation === generation) owner.onProgress(reply.GroupOpenStatus.progress);
    }).catch(() => {}).finally(() => { busy = false; }); // Execute owns the typed failure; an unadmitted status can expire.
  }, 20);
  try {
    const response = await execute("hotlist.open_group", { ...args, intent, generation });
    if (owner.signal.aborted) { await execute("folders.cancel", { intent }); throw new DOMException("Group opening cancelled", "AbortError"); }
    return result(response, "GroupOpen");
  } catch (error) {
    if (owner.signal.aborted) { await execute("folders.cancel", { intent }).catch(() => {}); throw new DOMException("Group opening cancelled", "AbortError"); }
    throw error;
  } finally { done = true; clearInterval(timer); owner.signal.removeEventListener("abort", cancel); }
}

export async function undoOpen(): Promise<UndoOpenResult> {
  return result(await execute("hotlist.undo_open"), "UndoOpen");
}

export async function loadPlaceAvailability(groupId?: string): Promise<PlaceAvailability> {
  return result(await query({ PlaceAvailability: groupId ? { group_id: groupId } : {} }), "PlaceAvailability");
}

/** Folders and pairs page independently at the same offset; another page exists when either has more. */
export function hasMorePages(page: FolderSearchWindow): boolean {
  return page.more || page.offset + (page.pairs?.length ?? 0) < (page.pairs_total ?? 0);
}
export function needsPager(page: FolderSearchWindow, pageLength: number): boolean {
  return page.offset > 0 || page.total > pageLength || (page.pairs_total ?? 0) > pageLength || hasMorePages(page);
}
/** The visible window of each list that has results, with its own total. */
export function pagerSummary(page: FolderSearchWindow): string {
  const part = (label: string, shown: number, total: number) => shown > 0 ? `${label} ${page.offset + 1}–${page.offset + shown} of ${total}` : null;
  return [part("Folders", page.rows.length, page.total), part("Pairs", page.pairs?.length ?? 0, page.pairs_total ?? 0)].filter(Boolean).join(" · ")
    || `Nothing on this page of ${Math.max(page.total, page.pairs_total ?? 0)}`;
}
