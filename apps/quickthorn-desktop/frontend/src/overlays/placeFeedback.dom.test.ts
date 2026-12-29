/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { CoreError } from "../coreError";
import type { ApiError, Command, GroupOpenResult, PairOpenResult, PlaceOpenOutcome, Query, QueryResult, UndoOpenResult } from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
const { PlaceFeedbackStore, describeGroup, describePair, describeUndo } = await import("./placeFeedback");
const { PlaceFeedback } = await import("./PlaceFeedbackView");
const PlaceFeedbackView = PlaceFeedback;

const vfs = (reason: string, action: string | null = null): ApiError => ({ kind: "Vfs", target: "/x", reason, action });
const opened = (tab: number): PlaceOpenOutcome => ({ kind: "opened", tab });
let disposers: (() => void)[] = [];
let commands: Command[];
let names: Record<string, string>;
let tabs: { tab: number; path: string }[];
let undoReply: () => Promise<QueryResult>;

beforeEach(() => {
  commands = []; names = { "folder-a": "Photos", "folder-b": "Taxes", "folder-c": "Music", "folder-d": "Docs", "folder-e": "Video", "pair-x": "Import", "pair-y": "Backup" };
  tabs = [{ tab: 14, path: "/srv/changed" }];
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (request === "Workspace") return { Workspace: { active_side: "left",
      left: { side: "left", active_tab: 1, tabs: [] }, right: { side: "right", active_tab: tabs[0]!.tab, tabs: tabs.map(t => ({ ...t, route: { kind: "file", path: t.path } })) } } } as unknown as QueryResult;
    const q = request as Record<string, any>;
    if (q.Favorite) return { Hotlist: { entries: [{ id: q.Favorite.id, name: names[q.Favorite.id] ?? q.Favorite.id, path: "/p", target: { kind: "local", segments: [] } }], groups: [], revision: "r", offset: 0, total: 1, mutations_available: true } };
    if (q.PlaceAvailability) return { PlaceAvailability: { add_both_panes: { state: "available" }, undo_open: { state: "available" } } };
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  undoReply = async () => { throw new Error("no undo reply"); };
  boundary.send.mockImplementation(async (command: Command) => {
    commands.push(command);
    if (typeof command !== "string" && "Execute" in command && command.Execute.id === "hotlist.undo_open") return undoReply();
    throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
  });
});
afterEach(() => { disposers.forEach(dispose => dispose()); disposers = []; document.body.replaceChildren(); });
async function settle() { for (let i = 0; i < 40; i++) await Promise.resolve(); }

it("a pair with one failed remote side names that side, its cause and the tab that stays", () => {
  const result: PairOpenResult = { id: "pair-x", mode: "new_tabs", swapped: false, undo_available: true,
    left: { pane: "left", outcome: opened(9) },
    right: { pane: "right", outcome: { kind: "failed", tab: 10, error: vfs("connection lost", "Open connection options") } } };
  const model = describePair(result, { name: "Import", paths: { left: "/lib/left", right: "nas:photos" } });
  expect(model.undoAvailable).toBe(true);
  expect(model.title).toContain("Import");
  expect(model.title).toMatch(/problem/i);
  expect(model.lines).toHaveLength(2);
  expect(model.lines[0]).toMatchObject({ tone: "ok" });
  expect(model.lines[0]!.text).toContain("Left side (/lib/left) in the left pane");
  expect(model.lines[1]!.tone).toBe("failed");
  for (const part of ["Right side (nas:photos) in the right pane", "failed", "connection lost", "Open connection options", "tab stays open"])
    expect(model.lines[1]!.text).toContain(part);
});

it("a swapped pair names the pane each side actually reached", () => {
  const result: PairOpenResult = { id: "pair-x", mode: "current_tabs", swapped: true, undo_available: false,
    left: { pane: "right", outcome: { kind: "reused", tab: 3 } }, right: { pane: "left", outcome: { kind: "pending_connection", intent: "i", tab: 4, connection_attempt: 12 } } };
  const model = describePair(result, { name: "Import" });
  expect(model.lines[0]!.text).toContain("Left side in the right pane: already open");
  expect(model.lines[1]!.text).toContain("Right side in the left pane: waiting for the connection");
  expect(model.lines[1]!.connectionAttempt).toBe(12);
  expect(model.lines[0]!.tone).toBe("reused");
  expect(model.lines[1]!.tone).toBe("pending");
  expect(model.undoAvailable).toBe(false);
});

it("a partial group names the missing, skipped, pending and reused entries and the pairs it left alone", () => {
  const entries: GroupOpenResult["entries"] = [
    { id: "folder-a", outcome: opened(5) },
    { id: "folder-b", outcome: { kind: "failed", error: vfs("not found") } },
    { id: "folder-c", outcome: { kind: "skipped", reason: { kind: "needs_repair", reason: "unresolved legacy target" } } },
    { id: "folder-d", outcome: { kind: "pending_connection", intent: "i", tab: 8, connection_attempt: 3 } },
    { id: "folder-e", outcome: { kind: "reused", tab: 2 } },
  ];
  const result: GroupOpenResult = { group_id: "g", pane: "right", eligible: 20, entries, not_attempted: 4,
    skipped_pair_ids: ["pair-x", "pair-y"], skipped_pairs: 3, undo_available: true };
  const model = describeGroup(result, id => names[id]!, "Work");
  const opens = entries.filter(entry => entry.outcome.kind === "opened").length;
  const text = model.lines.map(line => line.text).join("\n");
  expect(model.title).toContain("Work");
  expect(text).toContain(`${opens} of ${entries.length} folders opened in the right pane`);
  expect(text).toContain("Taxes: failed, not found");
  expect(text).toContain("Music: skipped, needs repair (unresolved legacy target)");
  expect(text).toContain("Docs: waiting for the connection");
  expect(text).toContain("Video: already open, reused");
  expect(text).not.toContain("Photos:"); // an opened entry needs no line
  expect(text).toContain(`${result.not_attempted} more folders were not opened (limit 16)`);
  expect(text).toContain("Skipped pair Import");
  expect(text).toContain("Skipped pair Backup");
  expect(text).toContain(`${result.skipped_pairs - result.skipped_pair_ids.length} more pair`);
  expect(model.lines.find(line => line.text.startsWith("Docs"))!.connectionAttempt).toBe(3);
  expect(model.undoAvailable).toBe(true);
});

it("Undo open feedback names tabs left in place because they changed", () => {
  const result: UndoOpenResult = { focus: "left", reactivated: [1],
    tabs: [{ pane: "left", tab: 9, outcome: "closed" }, { pane: "right", tab: 14, outcome: "changed" }, { pane: "left", tab: 3, outcome: "kept_last_tab" },
      { pane: "right", tab: 20, outcome: "gone" }, { pane: "left", tab: 11, outcome: "returned" }] };
  const model = describeUndo(result, (_pane, tab) => tab === 14 ? "/srv/changed" : undefined);
  const text = model.lines.map(line => line.text).join("\n");
  expect(text).toContain("1 closed, 1 returned to its previous folder");
  expect(text).toContain("/srv/changed was left open because it changed");
  expect(text).toContain("Tab 3 in the left pane was kept because it is the last tab in its pane");
  expect(text).toContain("Tab 20 in the right pane was already closed");
  expect(model.undoAvailable).toBe(false);
});

it("runs Undo open through the gateway, refreshes the workspace and names the changed tab", async () => {
  const store = new PlaceFeedbackStore();
  const pair: PairOpenResult = { id: "pair-x", mode: "new_tabs", swapped: false, undo_available: true,
    left: { pane: "left", outcome: opened(9) }, right: { pane: "right", outcome: opened(14) } };
  await store.showPair(pair, { name: "Import" });
  const undone = vi.fn();
  disposers.push(render(() => createComponent(PlaceFeedback, { store, onUndone: undone }), document.body));
  await settle();
  undoReply = async () => ({ UndoOpen: { focus: "right", reactivated: [], tabs: [{ pane: "left", tab: 9, outcome: "closed" }, { pane: "right", tab: 14, outcome: "changed" }] } });
  const button = [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Undo open")!;
  expect(button.disabled).toBe(false);
  button.click(); await settle();
  expect(commands).toEqual([{ Execute: { id: "hotlist.undo_open" } }]);
  expect(undone).toHaveBeenCalledTimes(1);
  expect(document.body.textContent).toContain("/srv/changed was left open because it changed");
  expect([...document.querySelectorAll("button")].some(b => b.textContent === "Undo open")).toBe(false);
});

it("says so when there is nothing to undo, and leaves the feedback in place", async () => {
  const store = new PlaceFeedbackStore();
  await store.showPair({ id: "pair-x", mode: "new_tabs", swapped: false, undo_available: true,
    left: { pane: "left", outcome: opened(9) }, right: { pane: "right", outcome: opened(10) } }, { name: "Import" });
  undoReply = async () => { throw new CoreError({ kind: "NothingToUndoOpen", reason: "There is nothing to undo", action: null, target: null }); };
  await store.undo();
  expect(store.model()!.title).toBe("Nothing to undo");
  expect(store.model()!.undoAvailable).toBe(false);
  expect(commands).toHaveLength(1);
});

it("disables Undo open with the shared reason when the receipt is gone", async () => {
  boundary.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    const q = request as Record<string, any>;
    if (q.PlaceAvailability) return { PlaceAvailability: { add_both_panes: { state: "available" }, undo_open: { state: "unavailable", reasons: [{ kind: "no_receipt" }] } } };
    throw new Error("unexpected");
  });
  const store = new PlaceFeedbackStore();
  await store.showPair({ id: "pair-x", mode: "new_tabs", swapped: false, undo_available: true,
    left: { pane: "left", outcome: opened(9) }, right: { pane: "right", outcome: opened(10) } }, { name: "Import" });
  disposers.push(render(() => createComponent(PlaceFeedback, { store }), document.body));
  await settle();
  const button = [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Undo open")!;
  expect(button.disabled).toBe(true);
  expect(button.title).toContain("no pair or group");
  button.click(); await settle();
  expect(commands).toEqual([]);
});

function lateLookup(id: string) {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (request: Query) => {
    const q = request as Record<string, any>;
    if (q.Favorite?.id === id) await gate;
    return original(request);
  });
  return release;
}
const olderGroup = (): GroupOpenResult => ({ group_id: "g", pane: "left", eligible: 2, not_attempted: 0, skipped_pair_ids: [], skipped_pairs: 0, undo_available: true,
  entries: [{ id: "folder-b", outcome: { kind: "failed", error: vfs("not found") } }] });
const newerPair = (undoAvailable: boolean): PairOpenResult => ({ id: "pair-x", mode: "new_tabs", swapped: false, undo_available: undoAvailable,
  left: { pane: "left", outcome: opened(9) }, right: { pane: "right", outcome: opened(10) } });

it("an older group's late name lookup cannot replace newer pair feedback or its Undo open", async () => {
  const store = new PlaceFeedbackStore();
  const release = lateLookup("folder-b");
  const older = store.showGroup(olderGroup(), "Older group"); // awaits the failed entry's name
  await store.showPair(newerPair(false), { name: "Newer pair" });
  expect(store.model()!.title).toBe("Opened pair Newer pair");
  release(); await older; await settle();
  const model = store.model()!;
  expect(model.kind).toBe("pair");
  expect(model.title).toBe("Opened pair Newer pair");
  expect(model.undoAvailable).toBe(false); // the older group's receipt-bearing flag must not come back
  expect(store.undoState()).toBeNull();
});

it("a late lookup cannot bring back feedback that was dismissed", async () => {
  const store = new PlaceFeedbackStore();
  const release = lateLookup("folder-b");
  const older = store.showGroup(olderGroup(), "Older group");
  store.dismiss();
  release(); await older; await settle();
  expect(store.model()).toBeNull();
});

it("a slow Undo open result cannot replace the feedback of a newer activation", async () => {
  const store = new PlaceFeedbackStore();
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  undoReply = async () => { await gate; return { UndoOpen: { focus: "left", reactivated: [], tabs: [{ pane: "left", tab: 9, outcome: "closed" }] } }; };
  const undoing = store.undo();
  await settle();
  await store.showPair(newerPair(true), { name: "Newer pair" });
  release(); await undoing; await settle();
  expect(store.model()!.title).toBe("Opened pair Newer pair");
  expect(store.model()!.undoAvailable).toBe(true);
});

const visibleUndo = () => [...document.querySelectorAll<HTMLButtonElement>("button")].filter(b => b.textContent === "Undo open");
const pairNamed = (id: string, undoAvailable: boolean): PairOpenResult => ({ ...newerPair(undoAvailable), id });

it("a newer pair replaces older receipt-bearing feedback at once, by ID, and the name arrives in place", async () => {
  const store = new PlaceFeedbackStore();
  await store.showPair(pairNamed("pair-old", true), { name: "Older pair" });
  disposers.push(render(() => createComponent(PlaceFeedbackView, { store }), document.body));
  await settle();
  expect(visibleUndo()).toHaveLength(1);
  const release = lateLookup("pair-x");
  const newer = store.showPair(pairNamed("pair-x", false)); // no name hint: it needs a lookup
  await settle();
  // Before the lookup resolves the visible feedback already belongs to the current receipt.
  expect(store.model()!.title).toBe("Opened pair pair-x");
  expect(document.body.textContent).not.toContain("Older pair");
  expect(visibleUndo()).toHaveLength(0);
  release(); await newer; await settle();
  expect(store.model()!.title).toBe("Opened pair Import");
  expect(document.body.textContent).toContain("Opened pair Import");
  expect(visibleUndo()).toHaveLength(0);
});

it("the Undo open shown while a newer pair's name is pending acts for that pair", async () => {
  const store = new PlaceFeedbackStore();
  await store.showPair(pairNamed("pair-old", true), { name: "Older pair" });
  disposers.push(render(() => createComponent(PlaceFeedbackView, { store }), document.body));
  const release = lateLookup("pair-x");
  const newer = store.showPair(pairNamed("pair-x", true));
  await settle();
  expect(store.model()!.title).toBe("Opened pair pair-x");
  undoReply = async () => ({ UndoOpen: { focus: "left", reactivated: [], tabs: [{ pane: "left", tab: 9, outcome: "closed" }] } });
  visibleUndo()[0]!.click(); await settle();
  expect(commands).toEqual([{ Execute: { id: "hotlist.undo_open" } }]);
  release(); await newer; await settle();
  expect(store.model()!.kind).toBe("undo"); // the late name must not bring the pair feedback back
});

it("a newer group replaces older receipt-bearing feedback at once, by ID, and names arrive in place", async () => {
  const store = new PlaceFeedbackStore();
  await store.showPair(pairNamed("pair-old", true), { name: "Older pair" });
  disposers.push(render(() => createComponent(PlaceFeedbackView, { store }), document.body));
  await settle();
  const release = lateLookup("folder-b");
  const group = store.showGroup({ ...olderGroup(), undo_available: false }, "Newer group");
  await settle();
  const early = store.model()!;
  expect(early.kind).toBe("group");
  expect(early.title).toContain("Newer group");
  expect(early.lines.map(line => line.text).join("\n")).toContain("folder-b: failed, not found");
  expect(document.body.textContent).not.toContain("Older pair");
  expect(visibleUndo()).toHaveLength(0);
  release(); await group; await settle();
  expect(store.model()!.lines.map(line => line.text).join("\n")).toContain("Taxes: failed, not found");
  expect(visibleUndo()).toHaveLength(0);
});

function lateAvailability(reply: unknown) {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (request: Query) => {
    if ((request as Record<string, unknown>).PlaceAvailability) { await gate; return reply as QueryResult; }
    return original(request);
  });
  return release;
}
const noReceipt = { PlaceAvailability: { add_both_panes: { state: "available" }, undo_open: { state: "unavailable", reasons: [{ kind: "no_receipt" }] } } };

it.each(["pair", "group"] as const)("a %s whose names resolve before the availability read still gets the disabled Undo open", async kind => {
  const store = new PlaceFeedbackStore();
  disposers.push(render(() => createComponent(PlaceFeedbackView, { store }), document.body));
  const release = lateAvailability(noReceipt);
  if (kind === "pair") await store.showPair(pairNamed("pair-x", true)); // names resolve (enrich) first
  else await store.showGroup({ ...olderGroup(), undo_available: true }, "Group");
  await settle();
  // The names are already in place when the availability answer arrives.
  if (kind === "pair") expect(store.model()!.title).toBe("Opened pair Import");
  else expect(store.model()!.lines.map(line => line.text).join("\n")).toContain("Taxes: failed");
  const button = () => visibleUndo()[0]!;
  expect(button().disabled).toBe(false); // availability not read yet
  release(); await settle();
  expect(store.undoState()).toMatchObject({ state: "unavailable" });
  expect(button().disabled).toBe(true);
  expect(button().title).toContain("no pair or group");
});
