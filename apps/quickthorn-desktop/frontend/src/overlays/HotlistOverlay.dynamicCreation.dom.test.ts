/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ApiError, MissingFolderCreationResult, MissingFolderPlan, PairSide } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, press, button, native, context, page, rows, resolution } = await import("./dynamicPickerFixture");
const { CoreError } = await import("../coreError");
const plan: MissingFolderPlan = { resolved: { target: native, path: "C:/Reports/2027/01", source: "favorites" },
  existing_ancestor: { kind: "local", segments: [{ kind: "text", value: "C" }, { kind: "text", value: "Reports" }] },
  missing: [{ kind: "text", value: "2027" }, { kind: "text", value: "01" }], creatable: true };
const failure = (value = plan): ApiError => ({ kind: { DynamicTarget: { error: { kind: "missing_folder", plan: value } } }, reason: "Folder is missing", action: "Create folder", target: "date" });
const executed = (id: string) => boundary.send.mock.calls.filter(([c]) => c.Execute?.id === id).map(([c]) => c.Execute.args);
let dispose: (() => void) | undefined;
let receipt: MissingFolderCreationResult;
beforeEach(() => {
  setup(boundary);
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "folders.open") return { FolderOpen: { intent: c.Execute.args.intent, status: "missing_folder", error: failure() } };
    if (c.Execute?.id === "hotlist.create_missing_folder") { receipt = { intent: c.Execute.args.intent, status: "pending", plan, created: [], current_job: 41 }; return { MissingFolderCreation: receipt }; }
    return send(c);
  });
  const query = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.MissingFolderCreation ? { MissingFolderCreation: receipt } : query(q));
});
afterEach(async () => { dispose?.(); dispose = undefined; await settle(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
function prompt() { return document.querySelector<HTMLElement>('[role="dialog"][aria-label="New folder"]'); }
async function missing(mode = "other_new_tab") {
  const view = await picker(); dispose = view.dispose;
  view.input.value = "date"; view.input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  button(mode === "other_new_tab" ? "New tab in other pane" : "New tab").click(); await settle();
  return view;
}
it.each(["Cancel", "Escape"])("6.3 %s before confirmation sends no creation, preserves query/selection and retained plan", async action => {
  const view = await missing();
  const original = executed("folders.open")[0];
  button("Create folder…").click(); await settle();
  expect(prompt()).not.toBeNull(); expect(prompt()!.textContent).toContain(plan.resolved.path);
  expect(prompt()!.textContent).toContain("Reports");
  expect([...prompt()!.querySelectorAll("ol li")].map(e => e.textContent)).toEqual(["2027", "01"]);
  expect(executed("hotlist.create_missing_folder")).toEqual([]);
  expect(executed("folders.cancel").some(a => a.intent === original.intent)).toBe(false);
  press(prompt()!, "F9"); expect(executed("hotlist.create_missing_folder")).toEqual([]);
  if (action === "Cancel") [...prompt()!.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === "Cancel")!.click(); else press(prompt()!, "Escape");
  await settle(); expect(prompt()).toBeNull(); expect(view.input.value).toBe("date"); expect(document.activeElement).toBe(view.input);
  expect(document.querySelector('[aria-selected="true"]')?.textContent).toContain("date");
  expect(executed("hotlist.create_missing_folder")).toEqual([]); expect(view.confirmed).not.toHaveBeenCalled();
  button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  expect(executed("hotlist.create_missing_folder")).toEqual([{ id: "date", expected: native, capture: context, intent: original.intent, mode: "other_new_tab", confirmed: true }]);
});
it("6.3 pending is not success; real successful prefix, job and failure remain visible with ordinary queue access", async () => {
  const view = await missing("new_tab"); button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  expect(view.confirmed).not.toHaveBeenCalled(); expect(prompt()!.textContent).toContain("41");
  receipt = { ...receipt, status: "failed", current_job: 42, created: [{ segment: plan.missing[0]!, target: native, job: 41 }], error: { kind: "Vfs", reason: "Permission denied", action: null, target: null } };
  await new Promise(r => setTimeout(r, 45)); await settle();
  expect(prompt()!.textContent).toContain("Permission denied"); expect(prompt()!.textContent).toContain("2027"); expect(prompt()!.textContent).toContain("42");
  expect(button("View operations")).toBeDefined(); expect(view.confirmed).not.toHaveBeenCalled();
  expect(executed("file.mkdir")).toEqual([]); expect(executed("file.undo")).toEqual([]);
});
it("6.3 only a terminal opened result closes; post-submit cancel uses the original intent and keeps completed work", async () => {
  const view = await missing(); button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  button("Cancel creation").click(); await settle();
  expect(executed("folders.cancel").at(-1)).toEqual({ intent: receipt.intent }); expect(view.confirmed).not.toHaveBeenCalled();
  receipt = { ...receipt, status: "cancelled", created: [{ segment: plan.missing[0]!, target: native, job: 41 }], current_job: null };
  await new Promise(r => setTimeout(r, 45)); await settle(); expect(prompt()!.textContent).toContain("2027"); expect(view.confirmed).not.toHaveBeenCalled();
});
it.each((["left", "right"] as PairSide[]).flatMap(side => ["default", "current", "swapped"].map(action => ({ side, action }))))("6.3 pair $side creation retains $action policy", async ({ side, action }) => {
  const query = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? { FolderSearch: { ...page(q.FolderSearch.query, []), pairs: [{ id: "pair", name: "Pair", left: { side: "left", target: rows[0]!.target, path: "left", dynamic: rows[0]!.dynamic, availability: { kind: "ready" } }, right: { side: "right", target: rows[0]!.target, path: "right", dynamic: rows[0]!.dynamic, availability: { kind: "ready" } } }] } } : query(q));
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "hotlist.go") throw new CoreError({ kind: { PairSideInvalid: { sides: [side], dynamic_errors: [{ side, error: { kind: "missing_folder", plan } }] } }, reason: "Missing side", target: "pair", action: null });
    return send(c);
  });
  const view = await picker(); dispose = view.dispose;
  if (action === "default") press(view.input, "Enter");
  else {
    document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
    [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.startsWith(action === "current" ? "Open in current tabs" : "Open swapped"))!.click();
  }
  await settle(); const original = executed("hotlist.go")[0];
  button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  expect(executed("hotlist.create_missing_folder")[0]).toEqual({ id: "pair", side, expected: native, capture: context, intent: original.intent, mode: "current", pair_mode: original.pair_mode, swap: original.swap ?? false, confirmed: true });
  expect(view.confirmed).not.toHaveBeenCalled();
});
it.each(["left", "right"] as PairSide[])("GROUP6 R1 late previews cannot erase the %s creation handoff", async side => {
  const query = boundary.query.getMockImplementation()!;
  const pending: { intent: string; release: () => void }[] = [];
  boundary.query.mockImplementation(async (q: any) => {
    if (q.FolderSearch) return { FolderSearch: { ...page(q.FolderSearch.query, []), pairs: [{ id: "pair", name: "Pair", left: { side: "left", target: rows[0]!.target, path: "left", dynamic: rows[0]!.dynamic, availability: { kind: "ready" } }, right: { side: "right", target: rows[0]!.target, path: "right", dynamic: rows[0]!.dynamic, availability: { kind: "ready" } } }] } };
    if (q.ResolveFavoriteTarget) return new Promise(resolve => pending.push({ intent: q.ResolveFavoriteTarget.query.intent,
      release: () => resolve({ FavoriteTargetResolution: resolution(q.ResolveFavoriteTarget.query) }) }));
    return query(q);
  });
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "hotlist.go") throw new CoreError({ kind: { PairSideInvalid: { sides: [side], dynamic_errors: [{ side, error: { kind: "missing_folder", plan } }] } }, reason: "Missing side", target: "pair", action: null });
    return send(c);
  });
  const view = await picker(); dispose = view.dispose;
  press(view.input, "ArrowUp"); await settle(); expect(pending).toHaveLength(2);
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.startsWith("Open swapped"))!.click();
  await settle(); const original = executed("hotlist.go")[0];
  expect(original.expected_pair).toBeUndefined(); expect(button("Create folder…")).toBeDefined();
  pending.forEach(p => p.release()); await settle();
  expect(button("Create folder…")).toBeDefined();
  expect(document.querySelectorAll('[aria-label="Dynamic target details"]')[side === "left" ? 0 : 1]?.textContent).toContain(plan.resolved.path);
  for (const p of pending) expect(executed("folders.cancel").some(a => a.intent === p.intent)).toBe(true);
  button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  expect(executed("hotlist.create_missing_folder")[0]).toEqual({ id: "pair", side, expected: native, capture: context,
    intent: original.intent, mode: "current", pair_mode: original.pair_mode, swap: original.swap, confirmed: true });
  expect(view.confirmed).not.toHaveBeenCalled();
});
it("6.3 a fresh non-creatable refusal removes the older creatable plan", async () => {
  const view = await missing(); expect(button("Create folder…")).toBeDefined();
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => c.Execute?.id === "folders.open" ? { FolderOpen: { intent: c.Execute.args.intent, status: "missing_folder", error: failure({ ...plan, creatable: false, blocked_by: "missing_base" }) } } : send(c));
  press(view.input, "Enter"); await settle();
  expect(button("Create folder…")).toBeUndefined(); expect(executed("hotlist.create_missing_folder")).toEqual([]);
});
it("6.3 a typed command refusal is visible and the submitted form can close", async () => {
  const view = await missing(); const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => { if (c.Execute?.id === "hotlist.create_missing_folder") throw new CoreError({ kind: "FolderTargetStale", reason: "Captured tab changed", action: null, target: "date" }); return send(c); });
  button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  expect(prompt()!.textContent).toContain("Captured tab changed"); button("Close").click(); await settle(); expect(prompt()).toBeNull(); expect(view.confirmed).not.toHaveBeenCalled();
});
it("6.3 a completed chain alone closes and an initial reply after unmount is cancelled again", async () => {
  const view = await missing(); button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  receipt = { ...receipt, status: "opened", created: plan.missing.map(segment => ({ segment, target: native, job: 41 })) as MissingFolderCreationResult["created"], current_job: null, open: { intent: receipt.intent, status: "opened" } };
  await new Promise(r => setTimeout(r, 45)); await settle(); expect(view.confirmed).toHaveBeenCalledTimes(1);
  dispose!(); dispose = undefined; await settle(); document.body.replaceChildren();
  const another = await missing(); const send = boundary.send.getMockImplementation()!;
  let resolve: ((value: any) => void) | undefined;
  boundary.send.mockImplementation(async (c: any) => c.Execute?.id === "hotlist.create_missing_folder" ? new Promise(r => { resolve = r; }) : send(c));
  button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  const intent = executed("hotlist.create_missing_folder").at(-1).intent;
  dispose!(); dispose = undefined; await settle(); const before = executed("folders.cancel").filter(a => a.intent === intent).length;
  resolve!({ MissingFolderCreation: { ...receipt, intent, status: "pending", created: [] } }); await settle();
  expect(executed("folders.cancel").filter(a => a.intent === intent).length).toBeGreaterThan(before); expect(another.confirmed).not.toHaveBeenCalled();
});
it("6.3 resolution change shows the new core destination and requires a fresh activation before another creation", async () => {
  const view = await missing(); button("Create folder…").click(); await settle(); button("Confirm").click(); await settle();
  receipt = { ...receipt, status: "resolution_changed", created: [{ segment: plan.missing[0]!, target: native, job: 41 }], resolution: { intent: receipt.intent, generation: 1, source: { kind: "favorite", id: "date" }, store_revision: "store", status: "complete", progress: "normal", outcome: { kind: "resolved", destination: { target: native, path: "C:/Reports/2028/01", source: "favorites" } } } };
  await new Promise(r => setTimeout(r, 45)); await settle(); expect(prompt()!.textContent).toContain("C:/Reports/2028/01");
  expect(prompt()!.textContent).toContain("2027"); expect(view.confirmed).not.toHaveBeenCalled();
  button("Close").click(); await settle(); expect(button("Create folder…")).toBeUndefined(); expect(executed("hotlist.create_missing_folder")).toHaveLength(1);
});
