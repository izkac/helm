/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, button, page, rows } = await import("./dynamicPickerFixture");
let dispose: (() => void) | undefined;
beforeEach(() => setup(boundary));
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });
it("6.1 renders canonical dynamic tokens and accessible markers while escaped braces and literal punctuation stay literal", async () => {
  const view = await picker(); dispose = view.dispose;
  const options = [...document.querySelectorAll<HTMLElement>('[role="option"]')];
  expect(options[0]!.getAttribute("aria-label")).toContain("Dynamic");
  expect(options[0]!.textContent).toContain(rows[0]!.dynamic!.template);
  expect([...options[0]!.querySelectorAll(".favorites-picker__token")].map(n => n.textContent)).toEqual(["{home}", "{yyyy}"]);
  expect(options[2]!.querySelector(".favorites-picker__token")).toBeNull();
  expect(options[2]!.getAttribute("aria-label")).not.toContain("Dynamic");
  expect(boundary.query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget)).toHaveLength(0);
  expect(boundary.query.mock.calls.filter(([q]) => q.ResolveTransferDestination)).toHaveLength(0);
});
it("6.1 opening, typing, source changes, paging and initial no-I/O highlighting make zero resolve calls", async () => {
  const view = await picker(); dispose = view.dispose;
  view.input.value = "home"; view.input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  button("Favorites").click(); await settle(); button("Next").click(); await settle();
  expect(boundary.query.mock.calls.filter(([q]) => q.FolderSearch)).toHaveLength(4);
  expect(boundary.query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget)).toHaveLength(0);
  expect(boundary.query.mock.calls.filter(([q]) => q.ResolveTransferDestination)).toHaveLength(0);
  expect(boundary.send.mock.calls.filter(([q]) => q.Execute?.id === "folders.resolve")).toHaveLength(0);
});
it("6.1 renders cached dynamic metadata for both pair sides without resolving either", async () => {
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? { FolderSearch: { ...page(q.FolderSearch.query, []), pairs: [{ id: "pair", name: "Pair", left: { side: "left", path: "old", target: rows[0]!.target, availability: { kind: "ready" }, dynamic: rows[0]!.dynamic }, right: { side: "right", path: "old", target: rows[1]!.target, availability: { kind: "ready" }, dynamic: rows[1]!.dynamic } }] } } : original(q));
  const view = await picker(); dispose = view.dispose;
  const option = document.querySelector('[role="option"]')!;
  expect(option.getAttribute("aria-label")).toContain("Dynamic");
  expect(option.textContent).toContain(rows[0]!.dynamic!.template); expect(option.textContent).toContain(rows[1]!.dynamic!.template);
  expect(boundary.query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget)).toHaveLength(0);
});
