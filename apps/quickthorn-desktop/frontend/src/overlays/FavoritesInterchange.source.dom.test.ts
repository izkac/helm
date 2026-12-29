/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.execute, coreCommands: { capture: (read: () => unknown) => read() } }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));
const { FavoritesManagerOverlay } = await import("./FavoritesManagerOverlay");
let dispose: (() => void) | undefined;
HTMLDialogElement.prototype.showModal = function () { this.open = true; };
HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
async function settle() { for (let i = 0; i < 25; i++) await Promise.resolve(); }
const button = (name: string, root: ParentNode = document) => [...root.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === name)!;
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} }); boundary.query.mockReset(); boundary.execute.mockReset();
  boundary.query.mockImplementation(async q => q === "Connections" ? { Connections: [] } : q.Commands ? { Commands: [] } : { Hotlist: { revision: "r1", entries: [], total: 0, offset: 0, groups: [], mutations_available: true } });
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
it("opens Import from the real manager, reads no source until confirmation, and returns focus on Escape", async () => {
  dispose = render(() => FavoritesManagerOverlay({ onClose: () => {} }), document.body); await settle();
  const launch = button("Import…"); expect(launch).toBeDefined(); launch.focus(); launch.click(); await settle();
  const dialog = document.querySelector<HTMLDialogElement>('[data-testid="favorites-interchange"]')!; expect(dialog?.open).toBe(true);
  expect(dialog.querySelector('option[value="explorer"]')).toBeNull();
  expect(dialog.querySelector('[aria-label="Source encoding"]')).toBeNull();
  const path = dialog.querySelector<HTMLInputElement>('[aria-label="Source file"]')!; path.value = "C:\\owned\\source.ini"; path.dispatchEvent(new Event("input", { bubbles: true }));
  expect(boundary.execute).not.toHaveBeenCalled();
  const closed = vi.spyOn(dialog, "close");
  const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }); dialog.dispatchEvent(event); await settle();
  expect(closed).toHaveBeenCalledTimes(1);
  expect(event.defaultPrevented).toBe(true); expect(document.querySelector('[data-testid="favorites-interchange"]')).toBeNull(); expect(document.activeElement).toBe(launch);
});
