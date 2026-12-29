/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import { CoreError } from "../coreError";
const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.execute, coreCommands: { capture: (read: () => unknown) => read() } }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));
const { FavoritesManagerOverlay } = await import("./FavoritesManagerOverlay");
let dispose: (() => void) | undefined;
HTMLDialogElement.prototype.showModal = function () { this.open = true; };
HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
async function settle() { for (let i = 0; i < 40; i++) await Promise.resolve(); }
const button = (name: string, root: ParentNode = document) => [...root.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === name)!;
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
it("exports through manager controls with an explicit overwrite confirmation and dropped counts", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockImplementation(async q => q === "Connections" ? { Connections: [] } : { Hotlist: { revision: "r1", entries: [], total: 0, offset: 0, groups: [], mutations_available: true } });
  boundary.execute.mockRejectedValueOnce(new CoreError({ kind: { FavoritesInterchange: { error: { kind: "destination_exists" } } }, reason: "safe", action: null, target: null }));
  boundary.execute.mockResolvedValue({ FavoritesExported: { format: "gtk", written: 7, dropped: { groups: 2, aliases: 1, quick_keys: 3, pairs: 4, dynamic_targets: 5, unresolved: 0 } } });
  dispose = render(() => FavoritesManagerOverlay({ onClose: () => {} }), document.body); await settle(); const launch = button("Export…"); expect(launch).toBeDefined(); launch.click(); await settle();
  const dialog = document.querySelector<HTMLDialogElement>('[data-testid="favorites-interchange"]')!; const path = dialog.querySelector<HTMLInputElement>('[aria-label="Export destination"]')!; path.value = "existing-bookmarks"; path.dispatchEvent(new Event("input", { bubbles: true }));
  const format = dialog.querySelector<HTMLSelectElement>('[aria-label="Export format"]')!; format.value = "gtk"; format.dispatchEvent(new Event("change", { bubbles: true }));
  button("Export favorites", dialog).click(); await settle(); expect(dialog.textContent).toContain("Replace existing file?"); expect(boundary.execute).toHaveBeenCalledTimes(1);
  button("Replace file", dialog).click(); await settle(); expect(dialog.textContent).toContain("Exported 7 favorites."); expect(dialog.textContent).toContain("Groups: 2"); expect(dialog.textContent).toContain("Pairs: 4"); expect(path.value).toBe("existing-bookmarks");
});
