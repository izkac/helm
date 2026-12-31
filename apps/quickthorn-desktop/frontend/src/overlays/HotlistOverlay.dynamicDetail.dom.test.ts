/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
const copied = vi.hoisted(() => vi.fn(async (_text: string) => {}));
vi.mock("../clipboard/text", () => ({ writeClipboardText: copied }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, press, button, resolution, context, native, page, rows } = await import("./dynamicPickerFixture");
let dispose: (() => void) | undefined;
let finish: (() => void)[] = [];
beforeEach(() => { copied.mockClear(); setup(boundary); });
afterEach(async () => { dispose?.(); dispose = undefined; finish.forEach(f => f()); finish = []; await settle(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
const starts = () => boundary.query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget).map(([q]) => q.ResolveFavoriteTarget.query);
const cancels = () => boundary.send.mock.calls.filter(([c]) => c.Execute?.id === "folders.cancel").map(([c]) => c.Execute.args.intent);
const opens = () => boundary.send.mock.calls.filter(([c]) => c.Execute?.id === "folders.open").map(([c]) => c.Execute.args);
function deferStart() {
  const original = boundary.query.getMockImplementation()!;
  let release!: () => void;
  boundary.query.mockImplementation(async (q: any) => q.ResolveFavoriteTarget ? new Promise(resolve => { release = () => resolve({ FavoriteTargetResolution: resolution(q.ResolveFavoriteTarget.query) }); finish.push(release); }) : original(q));
  return () => release();
}
it("6.2 deliberate keyboard selection resolves only no-I/O and displays the typed path for copy and every open mode", async () => {
  const view = await picker(); dispose = view.dispose;
  press(view.input, "ArrowUp"); await settle();
  expect(starts()).toHaveLength(1); expect(starts()[0]).toMatchObject({ source: { kind: "favorite", id: "date" }, context, allow_filesystem: false });
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("C:/display-only/2026");
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  button("Copy path").click(); await settle(); expect(copied).toHaveBeenCalledWith("C:/display-only/2026");
  press(view.input, "Enter", { altKey: true }); await settle();
  expect(opens()[0]).toMatchObject({ context, mode: "other", expected: native, destination: { favorite_id: "date" } });
  expect(view.confirmed).toHaveBeenCalledTimes(1);
});
it("6.2 filesystem selection waits for effective Show target multi-chord, displays core slow/stalled status and cancels", async () => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.ResolveFavoriteTarget ? { FavoriteTargetResolution: resolution(q.ResolveFavoriteTarget.query, { class: "file_system", status: "pending", progress: "stalled", outcome: null }) } : original(q));
  const view = await picker(); dispose = view.dispose; press(view.input, "ArrowDown"); await settle(); expect(starts()).toHaveLength(0);
  expect(button("Show target Ctrl+K, T")).toBeDefined();
  expect(press(view.input, "k", { ctrlKey: true }).defaultPrevented).toBe(true); press(view.input, "t"); await settle();
  expect(starts()[0]).toMatchObject({ source: { id: "newest" }, allow_filesystem: true });
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("stalled");
  button("Cancel resolution").click(); await settle(); expect(cancels()).toContain(starts()[0].intent);
  expect(button("Retry")).toBeDefined();
});
it.each(["selection", "query", "source", "close", "unmount"])("6.2 %s cancels before the initial reply and retires a late admission without publishing it", async change => {
  const release = deferStart(); const view = await picker(); dispose = view.dispose;
  press(view.input, "ArrowUp"); await settle(); expect(starts()).toHaveLength(1); const intent = starts()[0].intent;
  if (change === "selection") press(view.input, "ArrowDown");
  if (change === "query") { view.input.value = "another"; view.input.dispatchEvent(new Event("input", { bubbles: true })); }
  if (change === "source") button("Favorites").click();
  if (change === "close") document.querySelector<HTMLButtonElement>('[aria-label="Close Favorites"]')!.click();
  if (change === "unmount") { dispose(); dispose = undefined; }
  await settle(); expect(cancels()).toContain(intent); release(); await settle();
  expect(cancels().filter(i => i === intent).length).toBeGreaterThanOrEqual(2);
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent ?? "").not.toContain("C:/display-only/2026");
  expect(view.confirmed).not.toHaveBeenCalled();
});
it("6.2 late status cannot overwrite the next selected row and pending work is cancelled on unmount", async () => {
  const original = boundary.query.getMockImplementation()!; let release!: () => void;
  boundary.query.mockImplementation(async (q: any) => {
    if (q.ResolveFavoriteTarget) return { FavoriteTargetResolution: resolution(q.ResolveFavoriteTarget.query, { status: "pending", progress: "slow", outcome: null }) };
    if (q.FavoriteTargetResolution) return new Promise(resolve => { release = () => resolve({ FavoriteTargetResolution: resolution({ ...q.FavoriteTargetResolution, source: { kind: "favorite", id: "date" } }, { progress: "stalled" }) }); finish.push(release); });
    return original(q);
  });
  const view = await picker(); dispose = view.dispose; press(view.input, "ArrowUp"); await settle();
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("slow");
  await new Promise(r => setTimeout(r, 35)); press(view.input, "ArrowDown"); await settle(); release(); await settle();
  expect(cancels()).toContain(starts()[0].intent); expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).not.toContain("C:/display-only/2026");
});
it("6.2 ResolutionChanged replaces visible detail but preserves query, selection and focus until a second activation", async () => {
  const original = boundary.send.getMockImplementation()!; const changed = { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "windows_wide", hex: "01d8" }] };
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "folders.open" && opens().length === 1) return { FolderOpen: { intent: c.Execute.args.intent, status: "resolution_changed", resolution: resolution(starts()[0], { outcome: { kind: "resolved", destination: { target: changed, path: "C:/changed", source: "favorites" } } }) } };
    return original(c);
  });
  const view = await picker(); dispose = view.dispose; press(view.input, "ArrowUp"); await settle(); press(view.input, "Enter"); await settle();
  expect(view.confirmed).not.toHaveBeenCalled(); expect(view.input.value).toBe(""); expect(document.activeElement).toBe(view.input);
  expect(document.querySelector('[aria-selected="true"]')?.textContent).toContain("date");
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("C:/changed");
  press(view.input, "Enter", { ctrlKey: true }); await settle(); expect(opens()[1]).toMatchObject({ mode: "new_tab", expected: changed }); expect(view.confirmed).toHaveBeenCalledTimes(1);
});
it("6.2 typed variable refusal keeps the picker and exposes a real favorite editor action", async () => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.ResolveFavoriteTarget ? { FavoriteTargetResolution: resolution(q.ResolveFavoriteTarget.query, { outcome: { kind: "error", error: { kind: { DynamicTarget: { error: { kind: "undefined_variable", name: "BUILD_ROOT" } } }, reason: "BUILD_ROOT is undefined", action: "Edit favorite", target: null } } }) } : original(q));
  const view = await picker(); dispose = view.dispose; press(view.input, "ArrowUp"); await settle();
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("BUILD_ROOT");
  button("Edit favorite…").click(); await settle(); expect(boundary.send.mock.calls.some(([c]) => c.Execute?.id === "hotlist.manage_open")).toBe(true);
  expect(view.confirmed).not.toHaveBeenCalled();
});
it("6.2 without a concrete preview Copy template copies canonical text and Enter needs no expected target", async () => {
  const view = await picker(); dispose = view.dispose;
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle(); button("Copy template").click(); await settle();
  expect(copied).toHaveBeenCalledWith(rows[0]!.dynamic!.template);
  press(view.input, "Enter"); await settle(); expect(opens()[0].expected).toBeUndefined();
});
it("6.2 pair preview uses saved sides and sends original typed expected_pair even when swapped", async () => {
  const original = boundary.query.getMockImplementation()!;
  const remote = { kind: "saved_connection" as const, connection_id: "server", relative_path: "daily/2026" };
  boundary.query.mockImplementation(async (q: any) => {
    if (q.FolderSearch) return { FolderSearch: { ...page(q.FolderSearch.query, []), pairs: [{ id: "pair", name: "Pair", left: { side: "left", path: "left", target: rows[0]!.target, availability: { kind: "ready" }, dynamic: rows[0]!.dynamic }, right: { side: "right", path: "remote", target: { kind: "remote_template", connection_id: "server", template: "daily/{yyyy}" }, availability: { kind: "connection_required" }, dynamic: { template: "daily/{yyyy}", class: "no_io" } } }] } };
    if (q.ResolveFavoriteTarget) return { FavoriteTargetResolution: resolution(q.ResolveFavoriteTarget.query, q.ResolveFavoriteTarget.query.source.side === "right" ? { outcome: { kind: "resolved", destination: { target: remote, path: "server/daily/2026", source: "favorites" } } } : {}) };
    return original(q);
  });
  const originalSend = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => c.Execute?.id === "hotlist.go" ? { PairOpen: { id: "pair", mode: "new_tabs", swapped: true, left: { pane: "right", outcome: { kind: "opened", tab: 10 } }, right: { pane: "left", outcome: { kind: "opened", tab: 11 } }, undo_available: true } } : originalSend(c));
  const view = await picker(); dispose = view.dispose; press(view.input, "ArrowUp"); await settle();
  expect(starts().map(a => a.source)).toEqual([{ kind: "favorite", id: "pair", side: "left" }, { kind: "favorite", id: "pair", side: "right" }]);
  document.querySelector<HTMLButtonElement>('[aria-label="More folder actions"]')!.click(); await settle();
  [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.startsWith("Open swapped"))!.click(); await settle();
  expect(boundary.send.mock.calls.find(([c]) => c.Execute?.id === "hotlist.go")?.[0].Execute.args).toMatchObject({ expected_pair: { left: native, right: remote }, swap: true, context });
});
