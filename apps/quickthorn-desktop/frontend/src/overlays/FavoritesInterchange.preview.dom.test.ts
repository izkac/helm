/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import type { FavoritesImportCandidate } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.execute, coreCommands: { capture: (read: () => unknown) => read() } }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));
const { FavoritesManagerOverlay } = await import("./FavoritesManagerOverlay");
let dispose: (() => void) | undefined, rows: FavoritesImportCandidate[];
HTMLDialogElement.prototype.showModal = function () { this.open = true; };
HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
async function settle() { for (let i = 0; i < 50; i++) await Promise.resolve(); }
const button = (name: string, root: ParentNode = document) => [...root.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === name)!;
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} }); boundary.query.mockReset(); boundary.execute.mockReset();
  rows = Array.from({ length: 52 }, (_, i) => ({ id: "c" + i, label: "Source " + i, status: i === 1 ? "ambiguous_connection" : "new", selectable: i !== 1, selected: true, group: "Work / Projects", quick_key: 3, matching_connection_count: i === 1 ? 9876 : 0, notes: i === 0 ? [{ kind: "flattened_submenu", detail: "Work / Projects" }] : [], place: { kind: "folder", target: { kind: "local", segments: [{ kind: "text", value: "owned" }, { kind: "text", value: String(i) }] } } }));
  boundary.query.mockImplementation(async q => {
    if (q === "Connections") return { Connections: [] };
    if (q.Commands) return { Commands: [] };
    if (q.FavoritesImportPreview) { const { offset = 0, len = 50, status } = q.FavoritesImportPreview; const filtered = rows.filter(r => !status || r.status === status); return { FavoritesImportPreview: { preview: "p1", state: "ready", source: "total_commander", candidates: filtered.slice(offset, offset + len), offset, total: filtered.length, store_revision: "r1", options: {}, counts: { new: rows.length - 1, ambiguous_connection: 1 }, note_counts: { flattened_submenu: 1 }, reports: [], limits_exceeded: false } }; }
    return { Hotlist: { revision: "r2", entries: [], total: 0, offset: 0, groups: [], mutations_available: true } };
  });
  boundary.execute.mockImplementation(async id => id === "hotlist.import.preview" ? { FavoritesImportStarted: { preview: "p1", state: "pending" } } : id === "hotlist.import.apply" ? { FavoritesImportApplied: { preview: "p1", revision: "r2", favorite_ids: ["a", "b"], group_ids: [], undo_token: "whole" } } : id === "hotlist.undo" ? { FavoriteMutation: { revision: "r3", changed: true } } : null);
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
it("renders bounded grouped candidates and counts, selectable checks only, and a working Import and whole Undo", async () => {
  dispose = render(() => FavoritesManagerOverlay({ onClose: () => {} }), document.body); await settle(); button("Import…").click(); await settle();
  const dialog = document.querySelector<HTMLDialogElement>('[data-testid="favorites-interchange"]')!;
  const path = dialog.querySelector<HTMLInputElement>('[aria-label="Source file"]')!; path.value = "owned.ini"; path.dispatchEvent(new Event("input", { bubbles: true })); button("Preview import", dialog).click(); await settle();
  expect(dialog.querySelectorAll('[data-candidate-id]')).toHaveLength(50); expect(dialog.querySelectorAll('input[type="checkbox"]')).toHaveLength(49);
  expect(dialog.textContent).toContain("9876 matching connections"); expect(dialog.textContent).toContain("Work / Projects"); expect(dialog.textContent).toContain("Alt+3"); expect(dialog.textContent).toContain("/owned/0");
  const check = dialog.querySelector<HTMLInputElement>('[data-candidate-id="c0"] input')!; check.click(); button("Next candidates", dialog).click(); await settle(); expect(dialog.querySelectorAll('[data-candidate-id]')).toHaveLength(2);
  button("Previous candidates", dialog).click(); await settle(); expect(dialog.querySelector<HTMLInputElement>('[data-candidate-id="c0"] input')!.checked).toBe(false);
  button("Import selected", dialog).click(); await settle(); expect(dialog.textContent).toContain("Imported 2 favorites."); button("Undo import", dialog).click(); await settle(); expect(dialog.textContent).toContain("Removed every favorite from this import.");
  expect(boundary.execute).toHaveBeenCalledWith("hotlist.undo", { expected_revision: "r2", mutation: { kind: "undo", token: "whole" } });
});
