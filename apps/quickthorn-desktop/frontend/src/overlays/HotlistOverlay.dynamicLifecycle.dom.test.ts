/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, press, button, resolution, native, page, rows } = await import("./dynamicPickerFixture");
const { CoreError } = await import("../coreError");
let dispose: (() => void) | undefined;
let finishes: (() => void)[] = [];
beforeEach(() => setup(boundary));
afterEach(async () => { dispose?.(); finishes.forEach(f => f()); finishes = []; dispose = undefined; await settle(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
const starts = () => boundary.query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget).map(([q]) => q.ResolveFavoriteTarget.query);
const executed = (id: string) => boundary.send.mock.calls.filter(([c]) => c.Execute?.id === id).map(([c]) => c.Execute.args);
function pairPage(q: any, bothDynamic = true) { return { FolderSearch: { ...page(q.FolderSearch.query, []), pairs: [{ id: "pair", name: "Pair", left: { side: "left", path: "left", target: rows[0]!.target, availability: { kind: "ready" }, dynamic: rows[0]!.dynamic }, right: { side: "right", path: "right", target: bothDynamic ? rows[1]!.target : native, availability: { kind: "ready" }, ...(bothDynamic ? { dynamic: rows[1]!.dynamic } : {}) } }] } }; }
it("6.2 accepts an equivalent core source with reordered JSON keys", async () => {
  const query = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.ResolveFavoriteTarget ? { FavoriteTargetResolution: resolution(q.ResolveFavoriteTarget.query, { source: { id: "date", kind: "favorite" } }) } : query(q));
  const view = await picker(); dispose = view.dispose; press(view.input, "ArrowUp"); await settle();
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("C:/display-only/2026");
});
it("6.2 activation errors replace the pending detail and keep the typed cause and editor action", async () => {
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => { if (c.Execute?.id === "folders.open") throw new CoreError({ kind: { DynamicTarget: { error: { kind: "empty_variable", name: "PROJECT" } } }, reason: "PROJECT is empty", action: "Edit favorite", target: "date" }); return send(c); });
  const view = await picker(); dispose = view.dispose; press(view.input, "Enter"); await settle();
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("PROJECT is empty");
  expect(button("Edit favorite…")).toBeDefined(); expect(view.confirmed).not.toHaveBeenCalled();
});
it("6.2 a partially displayed pair cannot silently drop the shown side's expectation", async () => {
  const query = boundary.query.getMockImplementation()!; boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? pairPage(q) : query(q));
  const view = await picker(); dispose = view.dispose; press(view.input, "ArrowUp"); await settle(); expect(starts()).toHaveLength(1);
  press(view.input, "Enter"); await settle(); expect(executed("hotlist.go")).toHaveLength(0);
  expect(document.body.textContent).toContain("Show both targets");
});
it("6.2 closes a preparing dynamic pair by cancelling the real owned intent before its late reply", async () => {
  const query = boundary.query.getMockImplementation()!; boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? pairPage(q, false) : query(q));
  const send = boundary.send.getMockImplementation()!; let release!: () => void;
  boundary.send.mockImplementation(async (c: any) => c.Execute?.id === "hotlist.go" ? new Promise(resolve => { release = () => resolve({ PairOpen: { id: "pair", mode: "new_tabs", swapped: false, left: { pane: "left", outcome: { kind: "opened", tab: 10 } }, right: { pane: "right", outcome: { kind: "opened", tab: 11 } }, undo_available: true } }); finishes.push(release); }) : send(c));
  const view = await picker(); dispose = view.dispose; press(view.input, "Enter"); await settle();
  expect(executed("hotlist.go")[0].intent).toEqual(expect.any(String));
  document.querySelector<HTMLButtonElement>('[aria-label="Close Favorites"]')!.click(); await settle();
  expect(executed("folders.cancel").some(a => a.intent === executed("hotlist.go")[0].intent)).toBe(true);
  release(); await settle(); expect(view.confirmed).not.toHaveBeenCalled();
});
it("6.2 F3 still opens current pair tabs while Show target obeys its own effective metadata", async () => {
  const query = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q === "FolderPickerBindings" ? { FolderPickerBindings: { ...page({}).bindings, pair_current_tabs: "F3", show_target: null } } : q.FolderSearch ? pairPage(q, false) : query(q));
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => c.Execute?.id === "hotlist.go" ? { PairOpen: { id: "pair", mode: "current_tabs", swapped: false, left: { pane: "left", outcome: { kind: "opened", tab: 10 } }, right: { pane: "right", outcome: { kind: "opened", tab: 11 } }, undo_available: true } } : send(c));
  const view = await picker(); dispose = view.dispose;
  expect(press(view.input, "F9").defaultPrevented).toBe(false); expect(starts()).toHaveLength(0);
  press(view.input, "F3"); await settle(); expect(executed("hotlist.go")[0]).toMatchObject({ pair_mode: "current_tabs" }); expect(starts()).toHaveLength(0);
});
it.each(["new_tab", "other_new_tab", "switch_tab"])("6.2 %s retains the exact displayed native target", async mode => {
  const query = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? { FolderSearch: { ...page(q.FolderSearch.query), rows: [{ ...rows[0]!, existing_tabs: [{ pane: "left", tab: 55, route_generation: 12 }] }] } } : query(q));
  const view = await picker(); dispose = view.dispose; press(view.input, "ArrowUp"); await settle();
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  button(mode === "new_tab" ? "New tab" : mode === "other_new_tab" ? "New tab in other pane" : "Switch to existing tab").click(); await settle();
  expect(executed("folders.open")[0]).toMatchObject({ mode, expected: native });
  if (mode === "switch_tab") expect(executed("folders.open")[0].existing_tab.tab).toBe(55);
});
