/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { readFileSync } from "node:fs";
import type { PaneChromeSnapshot, Query, QueryResult, SavedFolderState } from "../generated/api";
import { CoreCommandGateway } from "../coreCommandGateway";
import { routeKeyDown, type KeyboardRouteDeps } from "../keys/keyboardRoute";
const boundary = vi.hoisted(() => ({ query: vi.fn(), listeners: new Set<() => void>(), unlisten: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async (run: () => void) => {
  boundary.listeners.add(run); return () => { boundary.listeners.delete(run); boundary.unlisten(); };
} }));
const { FilePanel } = await import("./FilePanel");
let dispose: (() => void) | undefined;
let saved: SavedFolderState | null;
let queries: Query[];
const settle = async () => { for (let i = 0; i < 35; i++) await Promise.resolve(); };
const chrome = (): PaneChromeSnapshot => ({ path: "/fixture", provider_kind: "Virtual", provider_label: "Fixture", breadcrumbs: [], sort_key: "Name", sort_direction: "Asc", saved_folder: saved });
beforeEach(() => {
  queries = []; saved = null; boundary.listeners.clear(); boundary.unlisten.mockClear();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    queries.push(q);
    if (typeof q !== "string" && "PaneChrome" in q) return { PaneChrome: chrome() };
    return { Window: { complete: true, enumeration_phase: "Complete", total: 0, rows: [], generation: 1 } };
  });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });
function mount() {
  const onFavorites = vi.fn();
  const [identity, setIdentity] = createSignal("folder-a");
  const [revision, setRevision] = createSignal(0);
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(FilePanel, {
    tab: 3, total: 0, side: "right", get chromeIdentity() { return identity(); }, get revision() { return revision(); },
    commandGateway: new CoreCommandGateway(async () => null), refreshWorkspace: vi.fn(), onDriveMenu: vi.fn(), onFavorites,
    onRowClick: vi.fn(), onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(), onBackgroundClick: vi.fn(),
    onBackgroundContextMenu: vi.fn(), onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
  }), host);
  return { onFavorites, setIdentity, setRevision, entrance: () => host.querySelector<HTMLButtonElement>('[data-testid="pane-right-favorites"]')! };
}
it("5.5 keeps the same pane picker action while displaying cached saved truth and bounded names", async () => {
  saved = { kind: "saved", id: "first-id", name: "Archive", group: "Work", other_names: ["Second", "Third", "Fourth"], other_count: 6 };
  const panel = mount(); await settle();
  const button = panel.entrance();
  expect(button.getAttribute("aria-label")).toBe("Favorites for right pane, current folder saved as Archive");
  expect(button.querySelector(".panel__favorites-label")?.textContent).toBe("Archive");
  expect(button.dataset.saved).toBe("true");
  expect(button.title).toContain("Archive (Work)");
  expect(button.title).toContain("Second, Third, Fourth");
  expect(button.title).toContain("3 more");
  button.click(); expect(panel.onFavorites).toHaveBeenCalledTimes(1);
  expect(boundary.query.mock.calls.some(([q]) => typeof q !== "string" && "Favorite" in q)).toBe(false);
  saved = null; panel.setIdentity("folder-b"); await settle();
  expect(panel.entrance()).toBe(button);
  expect(button.getAttribute("aria-label")).toBe("Favorites for right pane");
  expect(button.querySelector(".panel__favorites-label")).toBeNull();
});
it("5.5 refreshes only chrome on local/external invalidation and unregisters on disposal", async () => {
  const panel = mount(); await settle(); queries = [];
  saved = { kind: "saved", id: "own-save", name: "Own save", other_count: 0, other_names: [] };
  boundary.listeners.forEach(run => run()); await settle();
  expect(panel.entrance().textContent).toContain("Own save");
  expect(queries).toEqual([{ PaneChrome: { tab: 3 } }, { SelectionSummary: { tab: 3 } }]);
  saved = { kind: "unavailable", diagnostic: "Repair favorites" };
  boundary.listeners.forEach(run => run()); await settle();
  expect(panel.entrance().getAttribute("aria-label")).toContain("saved state unavailable");
  expect(panel.entrance().dataset.saved).toBe("false");
  saved = null; boundary.listeners.forEach(run => run()); await settle();
  expect(panel.entrance().getAttribute("aria-label")).toBe("Favorites for right pane");
  queries = []; panel.setRevision(1); await settle();
  expect(queries.some(q => typeof q !== "string" && "ListWindow" in q)).toBe(true);
  expect(queries.some(q => typeof q !== "string" && "PaneChrome" in q)).toBe(false);
  dispose?.(); dispose = undefined; await settle();
  expect(boundary.listeners.size).toBe(0); expect(boundary.unlisten).toHaveBeenCalledTimes(1);
});
it("5.5 caps the saved label and hides it at the actual pane container threshold", () => {
  const cssPath = "../styles/favorites.css";
  const css = readFileSync(new URL(cssPath, import.meta.url), "utf8");
  expect(css).toMatch(/\.panel__favorites-label\s*\{[^}]*max-width:\s*12rem[^}]*text-overflow:\s*ellipsis/s);
  expect(css).toMatch(/@container file-pane \(max-width: 30rem\)\s*\{[^}]*\.panel__favorites-label[^}]*display:\s*none/s);
  expect(css).toMatch(/@container file-pane \(max-width: 30rem\)\s*\{[^}]*\.panel__favorites-chevron[^}]*display:\s*none/s);
});
for (const key of [" ", "Enter"]) it(`5.7 native saved entrance ${JSON.stringify(key)} keeps button activation out of the workspace key route`, async () => {
  saved = { kind: "saved", id: "saved-current", name: "Current", other_count: 0, other_names: [] };
  const panel = mount(); await settle();
  const feed = vi.fn(async () => ({ kind: "unbound" as const, sequence: [] }));
  const deps: KeyboardRouteDeps = {
    overlays: () => ({ introOpen: false, namePromptOpen: false, paletteOpen: false, helpOpen: false,
      hotlistOpen: false, historyOpen: false, locationsOpen: false, settingsOpen: false,
      viewerOpen: false, findOpen: false, multiRenameOpen: false, connectionsOpen: false, contextMenuOpen: false }),
    activeTab: () => 3, gate: { mark: () => ({ tab: 3, executions: 0, invalidations: 0 }),
      pending: () => null, request: () => false, noteExecution: vi.fn() },
    feed, setPending: vi.fn(), onExecuted: vi.fn(), onFailed: vi.fn(), onUnbound: vi.fn(),
    onNeedsName: vi.fn(), onNeedsRename: vi.fn(), onNeedsHotlist: vi.fn(),
  };
  const route = (event: KeyboardEvent) => { void routeKeyDown(event, deps); };
  window.addEventListener("keydown", route);
  try {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    panel.entrance().dispatchEvent(event); await settle();
    expect(event.defaultPrevented, "native button activation must remain available").toBe(false);
    expect(feed, "a focused entrance must not dispatch pane selection or file activation").not.toHaveBeenCalled();
    // jsdom does not synthesize a button click from keyboard input. The native
    // Windows regression exercises that browser default; this proves its route.
    panel.entrance().click(); expect(panel.onFavorites).toHaveBeenCalledTimes(1);
  } finally { window.removeEventListener("keydown", route); }
});
