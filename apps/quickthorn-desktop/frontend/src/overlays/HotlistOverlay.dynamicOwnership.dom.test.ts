/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, press, button, native, page, rows } = await import("./dynamicPickerFixture");
const { CoreError } = await import("../coreError");
let dispose: (() => void) | undefined;
let finish: (() => void) | undefined;
beforeEach(() => setup(boundary));
afterEach(async () => { dispose?.(); dispose = undefined; finish?.(); finish = undefined; await settle(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
const executed = (id: string) => boundary.send.mock.calls.filter(([c]) => c.Execute?.id === id).map(([c]) => c.Execute.args);
it.each(["selection", "query", "close", "unmount"])("6.2 %s retires the retained missing-folder activation plan", async change => {
  const send = boundary.send.getMockImplementation()!;
  const plan = { resolved: { target: native, path: "C:/missing/2027", source: "favorites" as const }, existing_ancestor: { kind: "local" as const, segments: [] }, missing: [{ kind: "text" as const, value: "2027" }], creatable: true };
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "folders.open") return { FolderOpen: { intent: c.Execute.args.intent, status: "missing_folder", error: { kind: { DynamicTarget: { error: { kind: "missing_folder", plan } } }, reason: "C:/missing/2027 is missing", action: "Create folder", target: "date" } } };
    return send(c);
  });
  const view = await picker(); dispose = view.dispose; press(view.input, "Enter"); await settle();
  expect(view.confirmed).not.toHaveBeenCalled(); expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain(plan.resolved.path);
  const intent = executed("folders.open")[0].intent;
  if (change === "selection") press(view.input, "ArrowDown");
  if (change === "query") { view.input.value = "another"; view.input.dispatchEvent(new Event("input", { bubbles: true })); }
  if (change === "close") document.querySelector<HTMLButtonElement>('[aria-label="Close Favorites"]')!.click();
  if (change === "unmount") { dispose(); dispose = undefined; }
  await settle(); expect(executed("folders.cancel").some(a => a.intent === intent)).toBe(true);
});
it("6.2 dynamic group preparation has a caller-owned intent, real stalled status and working cancellation", async () => {
  const query = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? { FolderSearch: { ...page(q.FolderSearch.query), outline: { total: 2, initial: 1, sections: [{ kind: "group", id: "work", name: "Work", offset: 0, count: 1, eligible: 1, folded: false }], items: [{ kind: "heading", section: 0 }, { kind: "folder", row: 0 }] } } } : q.GroupOpenStatus ? { GroupOpenStatus: { ...q.GroupOpenStatus, status: "pending", progress: "stalled" } } : query(q));
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "hotlist.open_group") {
      if (!c.Execute.args.intent) throw new CoreError({ kind: "InvalidArguments", target: "hotlist.open_group", reason: "Dynamic groups require a caller-owned intent", action: null });
      return new Promise(resolve => { finish = () => resolve({ GroupOpen: { group_id: "work", pane: "right", eligible: 1, entries: [], not_attempted: 0, skipped_pair_ids: [], skipped_pairs: 0, undo_available: false } }); });
    }
    return send(c);
  });
  const view = await picker(); dispose = view.dispose; button("Open as tabs (1)").click(); await settle();
  const args = executed("hotlist.open_group").at(-1); expect(args.intent).toEqual(expect.any(String));
  await new Promise(r => setTimeout(r, 45)); await settle(); expect(document.body.textContent).toContain("stalled");
  button("Cancel opening").click(); await settle(); expect(executed("folders.cancel").some(a => a.intent === args.intent)).toBe(true);
  finish!(); await settle(); expect(view.confirmed).not.toHaveBeenCalled();
});
it("6.2 typed pair failures appear on their saved side and keep a real Edit favorite action", async () => {
  const query = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? { FolderSearch: { ...page(q.FolderSearch.query, []), pairs: [{ id: "pair", name: "Pair", left: { side: "left", path: "left", target: rows[0]!.target, availability: { kind: "ready" }, dynamic: rows[0]!.dynamic }, right: { side: "right", path: "right", target: native, availability: { kind: "ready" } } }] } } : query(q));
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => { if (c.Execute?.id === "hotlist.go") throw new CoreError({ kind: { PairSideInvalid: { sides: ["left"], dynamic_errors: [{ side: "left", error: { kind: "undefined_variable", name: "LEFT_ROOT" } }] } }, reason: "LEFT_ROOT is undefined", target: "pair", action: "Edit favorite" }); return send(c); });
  const view = await picker(); dispose = view.dispose; press(view.input, "Enter"); await settle();
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("LEFT_ROOT"); expect(button("Edit favorite…")).toBeDefined(); expect(view.confirmed).not.toHaveBeenCalled();
});
