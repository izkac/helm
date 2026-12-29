/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal, Show } from "solid-js";
import { render } from "solid-js/web";
import type { FolderOpenContext, FolderQuickMenu, FolderQuickMenuRow } from "../generated/api";
import { CoreError } from "../coreError";
import type { AddNetworkLocationOverlayProps } from "./AddNetworkLocationOverlay";
import type { FavoritesManagerOverlayProps } from "./FavoritesManagerOverlay";
const queryMock = vi.fn(), executeMock = vi.fn();
const handoffs = vi.hoisted(() => ({ connection: null as AddNetworkLocationOverlayProps | null, repair: null as FavoritesManagerOverlayProps | null }));
vi.mock("../api", () => ({ query: (...args: unknown[]) => queryMock(...args) }));
vi.mock("../coreCommandGateway", () => ({ execute: (...args: unknown[]) => executeMock(...args), coreCommands: { capture: (read: () => unknown) => read() } }));
vi.mock("./AddNetworkLocationOverlay", () => ({ AddNetworkLocationOverlay: (props: AddNetworkLocationOverlayProps) => { handoffs.connection = props; return document.createElement("div"); } }));
vi.mock("./FavoritesManagerOverlay", () => ({ FavoritesManagerOverlay: (props: FavoritesManagerOverlayProps) => { handoffs.repair = props; return document.createElement("div"); } }));
import { FavoritesQuickMenu } from "./FavoritesQuickMenu";
const context: FolderOpenContext = { source: { pane: "right", tab: 27, route_generation: 4 }, other: { pane: "left", tab: 3, route_generation: 12 } };
const row: FolderQuickMenuRow = { id: "u", favorite_id: "u", name: "Documents", path: "/full/documents", target: { kind: "local", segments: [{ kind: "text", value: "documents" }] }, source: "favorites", quick_key: 2, bindings: ["Meta+H"], availability: { kind: "ready" } };
let model: FolderQuickMenu, dispose: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
function mount(edge: "first" | "last" = "first") {
  const origin = document.createElement("button"), next = document.createElement("button"), host = document.createElement("div");
  document.body.append(origin, next, host); origin.focus();
  const more = vi.fn(), opened = vi.fn(), dismiss = vi.fn();
  dispose = render(() => { const [visible, show] = createSignal(true);
    return createComponent(Show, { keyed: true, get when() { return visible(); }, get children() {
      return createComponent(FavoritesQuickMenu, { capture: Promise.resolve(context), origin, anchor: () => origin.getBoundingClientRect(), initialFocus: edge,
        onMore: more, onOpened: opened, onDismiss: (restore: boolean) => { dismiss(restore); show(false); } });
    } });
  }, host);
  return { origin, next, more, opened, dismiss };
}
function key(value: string, mods: KeyboardEventInit = {}) {
  const event = new KeyboardEvent("keydown", { key: value, bubbles: true, cancelable: true, ...mods });
  document.activeElement!.dispatchEvent(event); return event;
}
beforeEach(() => {
  model = { store_revision: "r1", store: { kind: "loaded" }, bindings: { open: "Enter", new_tab: "Ctrl+N", other: "Ctrl+O", quick_key_modifier: "Ctrl" }, favorites_total: 13, favorites_shown: 2, favorites_omitted: 11, sections: [{ kind: "group", id: "work", name: "Work", rows: [row, { ...row, id: "d2", favorite_id: "d2", name: "Downloads", quick_key: null }] }], quick_keys: [{ slot: 3, id: "hidden", name: "Hidden" }] };
  queryMock.mockReset(); executeMock.mockReset();
  handoffs.connection = null; handoffs.repair = null;
  queryMock.mockImplementation(async request => "FolderQuickMenu" in request ? { FolderQuickMenu: model } : { FolderFavoriteDraft: { source: context.source, target: row.target, name: "current" } });
  executeMock.mockResolvedValue({ FolderOpen: { intent: "opened", status: "opened", tab: 27 } });
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.useRealTimers(); });
it("renders named groups, descriptions, live chords and current state; keys move without leaking or activating letters", async () => {
  mount(); await settle();
  const menu = document.querySelector('[role="menu"]')!;
  expect(menu.getAttribute("aria-label")).toBe("Favorites");
  expect(menu.querySelector('[role="group"]')?.getAttribute("aria-label")).toBe("Work");
  const first = document.activeElement!;
  expect(first.textContent).toContain("Documents"); expect(first.textContent).toContain("Meta+H");
  expect(first.getAttribute("title")).toBe("/full/documents");
  expect(first.getAttribute("aria-current")).toBe("location"); expect(first.getAttribute("aria-keyshortcuts")).toBe("2");
  key("d"); expect(document.activeElement?.textContent).toContain("Downloads"); expect(executeMock).not.toHaveBeenCalled();
  key("End"); expect(document.activeElement?.textContent).toContain("More");
  key("ArrowDown"); expect(document.activeElement?.textContent).toContain("Documents");
  key("Home"); expect(document.activeElement?.textContent).toContain("Documents");
  const leaked = vi.fn(); window.addEventListener("keydown", leaked);
  expect(key("ArrowUp").defaultPrevented).toBe(true); expect(leaked).not.toHaveBeenCalled(); window.removeEventListener("keydown", leaked);
  expect(document.activeElement?.textContent).toContain("More");
});
it("uses full digit map, composition-specific new-tab/other chords, and keeps typed errors open", async () => {
  mount(); await settle();
  executeMock.mockRejectedValueOnce(new Error("Favorite was removed"));
  key("3"); await settle();
  expect(executeMock).toHaveBeenLastCalledWith("hotlist.go", { id: "hidden", context, mode: "current" });
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Favorite was removed");
  expect(document.querySelector('[role="menu"]')).not.toBeNull();
  key("n", { ctrlKey: true }); await settle();
  expect(executeMock).toHaveBeenLastCalledWith("hotlist.go", { id: "u", context, mode: "new_tab" });
  expect(document.querySelector('[role="menu"]')).toBeNull();
});
it("More keeps the exact capture and a background change does not refresh the open snapshot", async () => {
  const f = mount("last"); await settle();
  expect(document.activeElement?.textContent).toContain("More");
  model = { ...model, sections: [] }; document.dispatchEvent(new Event("favorites-invalidated")); await settle();
  expect(document.querySelector('[role="menu"]')?.textContent).toContain("Documents");
  key("Enter"); await settle(); expect(f.more).toHaveBeenCalledWith(context);
  expect(queryMock.mock.calls.filter(call => "FolderQuickMenu" in call[0])).toHaveLength(1);
});
it("Escape restores invoker and Tab leaves its native browser focus-order action available", async () => {
  const f = mount(); await settle(); key("Escape"); expect(document.activeElement).toBe(f.origin);
  dispose?.(); const second = mount(); await settle(); expect(key("Tab").defaultPrevented).toBe(false); expect(document.activeElement).toBe(second.origin);
});
it("native Escape retains the invoker before the owning Show accessor is disposed", async () => {
  const origin = document.createElement("button"), host = document.createElement("div");
  document.body.append(origin, host);
  dispose = render(() => {
    const [request, setRequest] = createSignal<{ origin: HTMLButtonElement } | undefined>({ origin });
    const Conditional = (props: { when: { origin: HTMLButtonElement } | undefined; children: (current: () => { origin: HTMLButtonElement }) => ReturnType<typeof FavoritesQuickMenu> }) => Show(props);
    return createComponent(Conditional, {
      get when() { return request(); },
      children: current => createComponent(FavoritesQuickMenu, {
        capture: Promise.resolve(context), get origin() { return current().origin; },
        anchor: () => origin.getBoundingClientRect(), initialFocus: "first",
        onMore: vi.fn(), onOpened: vi.fn(), onDismiss: () => setRequest(undefined),
      }),
    });
  }, host);
  await settle(); key("Escape");
  expect(document.querySelector('[role="menu"]')).toBeNull();
  expect(document.activeElement).toBe(origin);
});
it("leaves Ungrouped visually unheaded and rejects modified Enter/Space without a matching scoped binding", async () => {
  model = { ...model, sections: [{ kind: "ungrouped", rows: [row] }] };
  mount(); await settle();
  expect(document.querySelector('[role="group"]')?.getAttribute("aria-label")).toBe("Favorites");
  expect(document.querySelector(".favorites-quick-menu__heading")).toBeNull();
  key("Enter", { altKey: true }); key(" ", { ctrlKey: true }); await settle();
  expect(executeMock).not.toHaveBeenCalled();
});
it("reuses connection options for the original pending intent without opening another destination", async () => {
  vi.useFakeTimers(); let complete = false;
  queryMock.mockImplementation(async request => {
    if ("FolderQuickMenu" in request) return { FolderQuickMenu: model };
    if ("FolderFavoriteDraft" in request) return { FolderFavoriteDraft: { source: context.source, target: row.target, name: "current" } };
    if ("ConnectionAttempt" in request) return { ConnectionAttempt: { attempt: 71, endpoint: { kind: "sftp", host: "files.test", port: 22, username: "me", remote_root: "/work" } } };
    if ("FolderOpen" in request) return { FolderOpen: { intent: "original", status: complete ? "opened" : "pending", connection_attempt: 71, tab: 27 } };
    throw new Error("Unexpected query");
  });
  executeMock.mockResolvedValueOnce({ FolderOpen: { intent: "original", status: "pending", connection_attempt: 71 } });
  const f = mount(); await settle(); key("n", { ctrlKey: true }); await settle();
  const button = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(button => button.textContent?.includes("Connection options"));
  expect(button).toBeDefined(); expect(button!.disabled).toBe(false); button!.click(); await settle();
  expect(handoffs.connection?.initialAttempt).toBe(71); expect(handoffs.connection?.deferOpen).toBe(true);
  expect(handoffs.connection?.initialDraft).toMatchObject({ host: "files.test", username: "me" });
  document.dispatchEvent(new Event("scroll"));
  expect(document.querySelector('[role="menu"]')).not.toBeNull();
  complete = true; handoffs.connection?.onOpened?.(); await vi.advanceTimersByTimeAsync(20); await settle();
  expect(executeMock).toHaveBeenCalledTimes(1);
  expect(executeMock).toHaveBeenCalledWith("hotlist.go", { id: "u", context, mode: "new_tab" });
  expect(f.opened).toHaveBeenCalledWith("right");
});
it("repairs the exact refused favorite through the existing manager and retries the original mode/capture", async () => {
  executeMock.mockRejectedValueOnce(new CoreError({ kind: { FavoriteValidation: { field: "target" } }, reason: "Repair this legacy target", target: "u", action: "Edit favorite" }));
  mount(); await settle(); key("o", { ctrlKey: true }); await settle();
  const button = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(button => button.textContent?.includes("Repair favorite"));
  expect(button).toBeDefined(); button!.click(); await settle();
  expect(handoffs.repair?.initialId).toBe("u"); expect(handoffs.repair?.context).toEqual(context);
  handoffs.repair?.onClose(); await settle();
  const retry = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(button => button.textContent?.includes("Retry opening"));
  retry!.click(); await settle();
  expect(executeMock).toHaveBeenLastCalledWith("hotlist.go", { id: "u", context, mode: "other" });
});
it("outside press dismisses and consumes the following click instead of activating the background", async () => {
  const f = mount(); await settle(); const activate = vi.fn(); f.next.addEventListener("click", activate);
  f.next.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, cancelable: true }));
  f.next.click(); expect(f.dismiss).toHaveBeenCalledWith(false); expect(activate).not.toHaveBeenCalled();
});
it("claims reload/browser chords and consumes the actual other-pane binding", async () => {
  const f = mount(); await settle();
  expect(key("F5").defaultPrevented).toBe(true);
  expect(key("r", { ctrlKey: true }).defaultPrevented).toBe(true);
  expect(executeMock).not.toHaveBeenCalled();
  key("o", { ctrlKey: true }); await settle();
  expect(executeMock).toHaveBeenLastCalledWith("hotlist.go", { id: "u", context, mode: "other" });
  expect(f.opened).toHaveBeenCalledWith("left");
});
it("empty and unavailable states retain disabled diagnostics, recents and More", async () => {
  model = { ...model, store: { kind: "empty" }, sections: [], favorites_total: 0, favorites_shown: 0, favorites_omitted: 0, quick_keys: [] };
  mount(); await settle(); expect(document.querySelector('[role="menuitem"][disabled]')?.textContent).toBe("No favorites yet");
  expect(document.activeElement?.textContent).toContain("More");
  dispose?.(); model = { ...model, store: { kind: "unavailable", diagnostic: "Invalid favorites file" }, sections: [{ kind: "recent", rows: [{ ...row, id: "recent", favorite_id: null, source: "recent", name: "Recent" }] }] };
  mount(); await settle(); expect(document.querySelector('[role="menuitem"][disabled]')?.textContent).toContain("Invalid favorites file");
  expect(document.querySelector('[role="group"]')?.getAttribute("aria-label")).toBe("Recent");
  expect(document.querySelector('[role="menu"]')?.textContent).not.toContain("Suggested");
});
