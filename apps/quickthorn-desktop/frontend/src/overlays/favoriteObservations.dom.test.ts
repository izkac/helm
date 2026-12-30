/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import type { FavoriteHealthObservation, HotlistEntry } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn(), execute: vi.fn(), invalidate: () => {} }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../coreCommandGateway", async importOriginal => ({ ...await importOriginal<typeof import("../coreCommandGateway")>(), execute: boundary.execute }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async (callback: () => void) => { boundary.invalidate = callback; return () => {}; }, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, row, page } = await import("./dynamicPickerFixture");
const { FavoritesManagerOverlay } = await import("./FavoritesManagerOverlay");
let dispose: (() => void) | undefined;
const health: FavoriteHealthObservation = { last_outcome: "failure", last_success: "2026-11-14", last_failure: "2026-11-14", last_failure_cause: "not_found" };
beforeEach(() => { setup(boundary); vi.useFakeTimers(); vi.setSystemTime(new Date(2026, 10, 14, 12)); });
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.useRealTimers(); vi.unstubAllGlobals(); });
it.each(["night", "daylight"])("6.1 %s picker renders recorded health accessibly with only cached browse queries", async theme => {
  document.documentElement.dataset.theme = theme;
  const items = [{ ...row("failed", "{home}"), health }, { ...row("opened", "{home}"), health: { last_outcome: "success" as const, last_success: "2026-11-13", last_failure: "2026-11-14", last_failure_cause: "access_denied" as const } }, row("unrecorded", "{home}")];
  const original = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => q.FolderSearch ? { FolderSearch: page(q.FolderSearch.query, items) } : original(q));
  const view = await picker(); dispose = view.dispose;
  const options = [...document.querySelectorAll<HTMLElement>('[role="option"]')];
  // The row warns in two words; the detail line and the accessible name say the rest.
  expect(options[0]!.querySelector(".favorites-picker__warning")?.textContent).toBe("Not found");
  expect(document.querySelector('[data-testid="favorites-detail"]')?.textContent).toContain("Couldn't open · Folder not found · today");
  expect(options[0]!.getAttribute("aria-label")).toContain("Couldn't open · Folder not found · today");
  expect(options[1]!.getAttribute("aria-label")).toContain("Opened yesterday");
  expect(options[1]!.querySelector(".favorites-picker__warning")).toBeNull(); expect(options[1]!.textContent).not.toContain("Opened");
  expect(options[2]!.getAttribute("aria-label")).not.toMatch(/Opened|Couldn't open/);
  view.input.value = "folder"; view.input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  expect(boundary.query.mock.calls.filter(([q]) => !(q === "FolderPickerBindings" || q.Commands || q.PlaceAvailability || q.Hotlist || q.FolderSearch || q.FolderSuggestions || q.FolderFavoriteDraft)).map(([q]) => q)).toEqual([]);
  expect(boundary.send).not.toHaveBeenCalled();
});
it("6.1 manager displays recorded identity and updates observations without replacing an unsaved draft", async () => {
  let entry: HotlistEntry = { id: "saved", name: "Saved folder", path: "C:/folder", target: { kind: "local", segments: [] }, health, identity: { status: "unsupported", reason: "file_system" } };
  boundary.query.mockImplementation(async (q: any) => q === "Connections" ? { Connections: [] } : { Hotlist: { entries: [entry], groups: [], total: 1, revision: "metadata-unchanged", offset: 0, mutations_available: true } });
  dispose = render(() => FavoritesManagerOverlay({ initialId: entry.id, onClose: () => {} }), document.body); await settle();
  expect(document.body.textContent).toContain("Cannot follow renames or moves on this file system");
  expect(document.querySelector('[role="option"]')!.getAttribute("aria-label")).toContain("Couldn't open · Folder not found · today");
  const input = document.getElementById("favorite-name") as HTMLInputElement;
  input.value = "My unsaved name"; input.dispatchEvent(new Event("input", { bubbles: true }));
  entry = { ...entry, health: { last_outcome: "success", last_success: "2026-11-14" }, identity: { status: "recorded" } };
  boundary.invalidate(); await settle();
  expect(document.body.textContent).toContain("Follows renames and moves on this volume");
  expect(document.body.textContent).not.toContain("Cannot follow renames or moves on this file system");
  expect(input.value).toBe("My unsaved name");
  expect(boundary.execute).not.toHaveBeenCalled();
});
