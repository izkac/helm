/**
 * Outcome feedback for pair and group activation and for Undo open.
 *
 * Wording and the one visible store only. Core decides every outcome; this
 * module names each side or entry that failed, was skipped, is pending
 * connection or was reused, and tabs Undo open left in place.
 */
import { createSignal } from "solid-js";
import { query } from "../api";
import type {
  GroupOpenResult, PairOpenResult, PairSide, PaneSide, PlaceCommandState, PlaceOpenOutcome, QueryResult, UndoOpenResult, UndoOpenTabOutcome,
} from "../generated/api";
import { errorKind, GROUP_TAB_LIMIT, loadPlaceAvailability, paneName, sideName, undoOpen } from "./places";

export type FeedbackTone = "ok" | "reused" | "pending" | "skipped" | "failed";
export interface FeedbackLine { tone: FeedbackTone; text: string; connectionAttempt?: number | null }
export interface PlaceFeedbackModel { kind: "pair" | "group" | "undo"; title: string; lines: FeedbackLine[]; undoAvailable: boolean }

function describeOutcome(outcome: PlaceOpenOutcome): { tone: FeedbackTone; text: string; attempt?: number | null } {
  switch (outcome.kind) {
    case "opened": return { tone: "ok", text: "opened" };
    case "reused": return { tone: "reused", text: "already open, reused" };
    case "pending_connection": return { tone: "pending", text: "waiting for the connection", attempt: outcome.connection_attempt };
    case "failed": return { tone: "failed", text: `failed, ${outcome.error.reason}${outcome.error.action ? ` — ${outcome.error.action}` : ""}${outcome.tab != null ? "; its tab stays open for recovery" : ""}` };
    case "stale": return { tone: "failed", text: "not opened because the pane changed first" };
    case "skipped": return { tone: "skipped", text: `skipped, needs repair (${outcome.reason.reason})` };
  }
}
const clean = (lines: FeedbackLine[]) => lines.every(line => line.tone === "ok" || line.tone === "reused");
const plural = (count: number, one: string, many: string) => count === 1 ? one : many;

export function describePair(result: PairOpenResult, hints: { name?: string; paths?: Partial<Record<PairSide, string>> } = {}): PlaceFeedbackModel {
  const lines = (["left", "right"] as const).map((side): FeedbackLine => {
    const placed = result[side], outcome = describeOutcome(placed.outcome), path = hints.paths?.[side];
    return { tone: outcome.tone, text: `${sideName(side)} side${path ? ` (${path})` : ""} in the ${paneName(placed.pane)}: ${outcome.text}`, connectionAttempt: outcome.attempt };
  });
  const name = hints.name ?? result.id;
  return { kind: "pair", title: clean(lines) ? `Opened pair ${name}` : `Pair ${name} opened with problems`, lines, undoAvailable: result.undo_available };
}

type GroupSummary = Pick<GroupOpenResult, "entries" | "not_attempted" | "skipped_pairs"> & Partial<Pick<GroupOpenResult, "pane" | "skipped_pair_ids" | "undo_available">>;
/** `describeGroup` also reads the typed `GroupNothingOpened` detail, which has no pane or receipt. */
export function describeGroup(result: GroupSummary, nameOf: (id: string) => string, groupName?: string): PlaceFeedbackModel {
  const entries = result.entries as readonly { id: string; outcome: PlaceOpenOutcome }[];
  const opened = entries.filter(entry => entry.outcome.kind === "opened").length;
  const lines: FeedbackLine[] = [{
    tone: opened > 0 ? "ok" : "failed",
    text: `${opened} of ${entries.length} ${plural(entries.length, "folder", "folders")} opened${result.pane ? ` in the ${paneName(result.pane)}` : ""}`,
  }];
  for (const entry of entries) {
    if (entry.outcome.kind === "opened") continue;
    const outcome = describeOutcome(entry.outcome);
    lines.push({ tone: outcome.tone, text: `${nameOf(entry.id)}: ${outcome.text}`, connectionAttempt: outcome.attempt });
  }
  if (result.not_attempted > 0)
    lines.push({ tone: "skipped", text: `${result.not_attempted} more ${plural(result.not_attempted, "folder was", "folders were")} not opened (limit ${GROUP_TAB_LIMIT})` });
  const named = result.skipped_pair_ids ?? [];
  for (const id of named) lines.push({ tone: "skipped", text: `Skipped pair ${nameOf(id)} (pairs open from their own row)` });
  const rest = result.skipped_pairs - named.length;
  if (rest > 0) lines.push({ tone: "skipped", text: `${rest} more ${plural(rest, "pair was", "pairs were")} skipped (pairs open from their own rows)` });
  const label = groupName ? ` ${groupName}` : "";
  const problems = !clean(lines.slice(1)) || opened === 0;
  return { kind: "group", title: opened === 0 ? `Nothing opened from group${label}` : problems ? `Group${label} opened with problems` : `Opened group${label}`,
    lines, undoAvailable: result.undo_available ?? false };
}

const UNDO_LINES: Record<Exclude<UndoOpenTabOutcome, "closed" | "returned">, string> = {
  changed: "was left open because it changed",
  kept_last_tab: "was kept because it is the last tab in its pane",
  gone: "was already closed",
};
export function describeUndo(result: UndoOpenResult, tabLabel: (pane: PaneSide, tab: number) => string | undefined = () => undefined): PlaceFeedbackModel {
  const count = (outcome: UndoOpenTabOutcome) => result.tabs.filter(tab => tab.outcome === outcome).length;
  const closed = count("closed"), returned = count("returned");
  const summary = [closed ? `${closed} closed` : null, returned ? `${returned} returned to ${plural(returned, "its previous folder", "their previous folders")}` : null].filter(Boolean).join(", ");
  const lines: FeedbackLine[] = [{ tone: "ok", text: summary || "No tabs were closed" }];
  for (const tab of result.tabs) {
    if (tab.outcome === "closed" || tab.outcome === "returned") continue;
    const label = tabLabel(tab.pane, tab.tab) ?? `Tab ${tab.tab} in the ${paneName(tab.pane)}`;
    lines.push({ tone: tab.outcome === "gone" ? "skipped" : "reused", text: `${label} ${UNDO_LINES[tab.outcome]}` });
  }
  return { kind: "undo", title: "Undo open", lines, undoAvailable: false };
}

async function favoriteName(id: string): Promise<[string, string]> {
  try {
    const result = await query({ Favorite: { id } });
    return [id, "Hotlist" in result ? result.Hotlist.entries.find(entry => entry.id === id)?.name ?? id : id];
  } catch { return [id, id]; } // A name is a courtesy; the id still identifies the entry.
}

/** The one visible place-activation result, with the Undo open it can offer. */
export class PlaceFeedbackStore {
  readonly #model = createSignal<PlaceFeedbackModel | null>(null);
  readonly #undoState = createSignal<PlaceCommandState | null>(null);
  #busy = false;
  model = (): PlaceFeedbackModel | null => this.#model[0]();
  /** The shared availability of Undo open for the offered receipt; null until read. */
  undoState = (): PlaceCommandState | null => this.#undoState[0]();

  /**
   * Every operation takes a generation before it awaits anything and drops its
   * publication if a later operation, or a dismissal, has started since.
   * Core's Undo open receipt belongs to the latest activation, so the shown
   * feedback and its Undo button must too.
   */
  #generation = 0;
  publish(model: PlaceFeedbackModel): void {
    this.#generation += 1;
    this.#commit(model);
  }
  #commit(model: PlaceFeedbackModel): void {
    this.#undoState[1](null);
    this.#model[1](model);
    if (!model.undoAvailable) return;
    // Every commit follows its generation bump synchronously. The answer belongs to this
    // operation, whichever in-place wording of its feedback is visible when it arrives.
    const operation = this.#generation;
    void loadPlaceAvailability().then(availability => {
      if (operation === this.#generation) this.#undoState[1](availability.undo_open);
    }).catch(() => {}); // Core stays the validator when the cache-only read is unavailable.
  }
  /** Replace the visible feedback's wording in place, unless something newer has started. */
  #enrich(operation: number, model: PlaceFeedbackModel): void {
    if (operation === this.#generation) this.#model[1](model);
  }
  dismiss(): void { this.#generation += 1; this.#model[1](null); this.#undoState[1](null); }

  async #names(ids: string[]): Promise<(id: string) => string> {
    const known = new Map(await Promise.all([...new Set(ids)].map(favoriteName)));
    return id => known.get(id) ?? id;
  }
  async showPair(result: PairOpenResult, hints: Parameters<typeof describePair>[1] = {}): Promise<void> {
    const operation = ++this.#generation;
    // Show the current receipt's feedback at once, by ID; a name only enriches it in place.
    this.#commit(describePair(result, { ...hints, name: hints.name ?? result.id }));
    if (hints.name) return;
    const name = (await this.#names([result.id]))(result.id);
    this.#enrich(operation, describePair(result, { ...hints, name }));
  }
  /** Describe a group result without publishing it, for a picker that stays open. */
  async describeGroupResult(result: GroupSummary, groupName?: string): Promise<PlaceFeedbackModel> {
    const wanted = [...result.entries.filter(entry => entry.outcome.kind !== "opened").map(entry => entry.id), ...(result.skipped_pair_ids ?? [])];
    return describeGroup(result, await this.#names(wanted), groupName);
  }
  async showGroup(result: GroupOpenResult, groupName?: string): Promise<void> {
    const operation = ++this.#generation;
    this.#commit(describeGroup(result, id => id, groupName));
    this.#enrich(operation, await this.describeGroupResult(result, groupName));
  }
  async showUndo(result: UndoOpenResult, operation = ++this.#generation): Promise<void> {
    if (operation === this.#generation) this.#commit(describeUndo(result));
    const labels = new Map<string, string>();
    try {
      const workspace = await query("Workspace");
      if ("Workspace" in workspace) for (const side of [workspace.Workspace.left, workspace.Workspace.right])
        for (const tab of side.tabs) if (tab.path) labels.set(`${side.side}:${tab.tab}`, tab.path);
    } catch { /* Unlabelled tabs fall back to their pane and number. */ }
    this.#enrich(operation, describeUndo(result, (pane, tab) => labels.get(`${pane}:${tab}`)));
  }
  /** Feedback for a place result that arrived through a chord or the palette; false when it is not one. */
  async fromResult(result: QueryResult | null | undefined): Promise<boolean> {
    if (!result || typeof result !== "object") return false;
    if ("PairOpen" in result) await this.showPair(result.PairOpen);
    else if ("GroupOpen" in result) await this.showGroup(result.GroupOpen);
    else if ("UndoOpen" in result) await this.showUndo(result.UndoOpen);
    else return false;
    return true;
  }
  /** Run Undo open now; true when core reverted something. */
  async undo(): Promise<boolean> {
    if (this.#busy) return false;
    this.#busy = true;
    const operation = ++this.#generation;
    try {
      await this.showUndo(await undoOpen(), operation);
      return true;
    } catch (error) {
      if (operation === this.#generation) this.#commit(errorKind(error, "NothingToUndoOpen")
        ? { kind: "undo", title: "Nothing to undo", lines: [], undoAvailable: false }
        : { kind: "undo", title: "Undo open failed", lines: [{ tone: "failed", text: error instanceof Error ? error.message : String(error) }], undoAvailable: true });
      return false;
    } finally { this.#busy = false; }
  }
}

export const placeFeedback = new PlaceFeedbackStore();
