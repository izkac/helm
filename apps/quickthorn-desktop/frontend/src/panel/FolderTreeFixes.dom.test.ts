/** @vitest-environment jsdom */
import { createComponent, createSignal, Show } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import { CoreError } from "../api";
import type { FolderTreeResult, FolderTreeRow, Query } from "../generated/api";
import { focusPaneRows } from "../overlays/viewer";
import { activePaneNeedsFocus } from "./activePaneFocus";
import { paneRowsTestId, paneTestId } from "./paneTestIds";
import { FolderTree, type FolderTreeProps } from "./FolderTree";
import { FolderTreeColumn } from "./FolderTreeColumn";

const view = { tab: 4 } as const;
const problem = { kind: "FolderTargetStale", reason: "Permission denied", target: null, action: null } as const;
const root: FolderTreeRow = {
  depth: 0, has_cursor: false, is_expanded: true, is_followed: false, is_hidden: false,
  kind: "folder", name: "Root", node_id: "root", path: "/work", state: { kind: "expanded" },
};
let dispose: (() => void) | undefined;

afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function fixture(options: Partial<FolderTreeProps> = {}) {
  const pane = document.createElement("section");
  pane.className = "pane";
  pane.dataset.testid = paneTestId("left");
  const chrome = document.createElement("button");
  const scroller = document.createElement("div");
  scroller.tabIndex = 0;
  scroller.dataset.testid = paneRowsTestId("left");
  const host = document.createElement("div");
  pane.append(chrome, scroller, host);
  document.body.append(pane);

  let cursor = 0;
  let focused = false;
  let status: FolderTreeResult["status"] = "folder";
  let invalidate = () => {};
  let rows = [root];
  let stale = false;
  const execute = vi.fn().mockResolvedValue(null);
  const query = vi.fn(async (request: Query) => {
    if (stale) throw new CoreError(problem);
    if (typeof request === "string" || !("FolderTree" in request)) throw new Error("Expected tree query");
    const { offset, len } = request.FolderTree;
    return { FolderTree: {
      cursor_index: cursor, focused, followed_pane: "left", followed_tab: 4, generation: 1,
      pending_loads: 0, root_label: "Root", root_path: "/work", status,
      total: rows.length, rows: rows.slice(offset, offset + len).map((row, index) => ({
        ...row, has_cursor: offset + index === cursor,
      })),
    } satisfies FolderTreeResult };
  });
  const props: FolderTreeProps = {
    view, side: "left", canFocus: true, gateway: { execute }, query,
    subscribe: (_view, refresh) => { invalidate = refresh; return () => {}; },
    onTemporaryClosedWithFocus: () => queueMicrotask(() => focusPaneRows("left")),
    ...options,
  };
  return {
    pane, chrome, scroller, host, props, execute, query,
    tree: () => host.querySelector<HTMLElement>('[role="tree"]')!,
    items: () => [...host.querySelectorAll<HTMLElement>('[role="treeitem"]')],
    setRows: (next: FolderTreeRow[]) => { rows = next; },
    setCursor: (next: number) => { cursor = next; },
    setFocused: (next: boolean) => { focused = next; },
    setStale: () => { stale = true; invalidate(); },
    setStatus: (next: FolderTreeResult["status"]) => { status = next; invalidate(); },
    refresh: () => invalidate(),
    mount: () => { dispose = render(() => createComponent(FolderTree, props), host); },
  };
}

function openMenu(item: HTMLElement) {
  item.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
}

function key(target: HTMLElement, value: string) {
  target.dispatchEvent(new KeyboardEvent("keydown", { key: value, bubbles: true, cancelable: true }));
}

it("selects either Open entry by keyboard and names the addressed panes", async () => {
  const onMenuOpenChange = vi.fn();
  const f = fixture({ onMenuOpenChange });
  f.mount();
  await vi.waitFor(() => expect(f.items()).toHaveLength(1));
  for (const [title, target] of [["Open in right pane", "default"], ["Open in left pane", "other"]]) {
    openMenu(f.items()[0]!);
    expect(onMenuOpenChange).toHaveBeenLastCalledWith(true);
    const first = document.querySelector<HTMLElement>('[data-testid="tree-menu-open"]')!;
    await vi.waitFor(() => expect(document.activeElement).toBe(first));
    if (target === "other") key(first, "ArrowDown");
    await vi.waitFor(() => expect(document.activeElement?.textContent).toContain(title));
    key(document.activeElement as HTMLElement, "Enter");
    await vi.waitFor(() => expect(f.execute).toHaveBeenLastCalledWith("tree.open", {
      view: "tab:4", node: "root", target,
    }));
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(onMenuOpenChange).toHaveBeenLastCalledWith(false);
  }
});

it("shows why both Open items are unavailable on the clicked row", async () => {
  const f = fixture({ viewportRows: () => 2 });
  f.setRows([root, { ...root, node_id: "gone", state: { kind: "unavailable", reason: { kind: "mount_removed" } } }]);
  f.mount();
  await vi.waitFor(() => expect(f.items()).toHaveLength(2));
  openMenu(f.items()[1]!);
  const items = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
  expect(items.slice(0, 2).map(item => item.getAttribute("aria-disabled"))).toEqual(["true", "true"]);
  expect(items[0]!.textContent).toContain("The location is no longer mounted.");
  items[0]!.click();
  items[1]!.click();
  expect(f.execute).not.toHaveBeenCalled();
  items[2]!.click();
  expect(f.execute).toHaveBeenCalledWith("tree.reload", { view: "tab:4", node: "gone" });
});

it("keeps the reveal path in view after measuring and scrolls to the first whole page containing the cursor", async () => {
  const viewportHeight = 3 * 27 + 5;
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) {
    return this.matches('[role="tree"]') ? viewportHeight : 0;
  });
  const f = fixture();
  f.setRows([root, ...Array.from({ length: 10 }, (_, index): FolderTreeRow => ({
    ...root, depth: index + 1, name: "Child " + index, node_id: String(index),
  }))]);
  f.setCursor(2);
  f.setFocused(true);
  f.mount();
  await vi.waitFor(() => expect(f.items()).toHaveLength(4));
  expect(f.items().map(item => item.textContent)).toEqual(["Root", "Child 0", "Child 1", "Child 2"]);
  expect(f.tree().scrollTop).toBe(0);
  expect(document.activeElement).toBe(f.items()[2]);
  f.setCursor(3);
  f.refresh();
  await vi.waitFor(() => expect(f.tree().scrollTop).toBe(27));
  await vi.waitFor(() => expect(document.activeElement).toBe(f.items()[2]));
  expect(f.query).toHaveBeenLastCalledWith({ FolderTree: { view, offset: 1, len: 4 } });
});

it.each(["shared", view] as const)("restores focus inside the active pane when tree %j becomes stale", async closedView => {
  const f = fixture({
    view: closedView,
    onPresence: present => f.host.classList.toggle("panel--folder-tree", present && closedView === view),
  });
  f.setFocused(true);
  f.mount();
  await vi.waitFor(() => expect(document.activeElement).toBe(f.items()[0]));
  f.setStale();
  await vi.waitFor(() => expect(document.activeElement).toBe(f.scroller));
});

it("restores focus inside the active pane when a focused column unmounts", async () => {
  const f = fixture({ view: { side: "left" } });
  f.setFocused(true);
  const [present, setPresent] = createSignal(true);
  dispose = render(() => createComponent(Show, {
    keyed: true,
    get when() { return present(); },
    get children() { return createComponent(FolderTreeColumn, { ...f.props, onWidth: vi.fn() }); },
  }), f.host);
  await vi.waitFor(() => expect(document.activeElement).toBe(f.items()[0]));
  setPresent(false);
  await vi.waitFor(() => expect(document.activeElement).toBe(f.scroller));
});

it("restores to the in-pane cursor and treats focus in the old tree as pane focus", async () => {
  const f = fixture();
  f.host.className = "panel--folder-tree";
  f.mount();
  await vi.waitFor(() => expect(f.items()).toHaveLength(1));
  focusPaneRows("left");
  expect(document.activeElement).toBe(f.items()[0]);
  const name = f.items()[0]!.querySelector<HTMLButtonElement>(".folder-tree__name")!;
  name.focus();
  expect(activePaneNeedsFocus(document, "right", true)).toBe(true);
});

it("keeps the active in-pane tree focused in core when focus moves to its own chrome", async () => {
  const f = fixture();
  f.setFocused(true);
  f.mount();
  await vi.waitFor(() => expect(document.activeElement).toBe(f.items()[0]));
  f.chrome.focus();
  expect(f.execute).not.toHaveBeenCalled();
});

it("focuses the in-pane cursor when the tree result arrives before pane activation", async () => {
  const f = fixture();
  f.setFocused(true);
  f.chrome.focus();
  const [active, setActive] = createSignal(false);
  dispose = render(() => createComponent(FolderTree, {
    ...f.props,
    get canFocus() { return active(); },
  }), f.host);
  await vi.waitFor(() => expect(f.items()).toHaveLength(1));
  expect(document.activeElement).toBe(f.chrome);
  setActive(true);
  await vi.waitFor(() => expect(document.activeElement).toBe(f.items()[0]));
  expect(f.execute).not.toHaveBeenCalled();
});

it("shows node badges and keeps the full cursor detail outside the fixed-height row", async () => {
  const f = fixture({ viewportRows: () => 12 });
  const states: FolderTreeRow["state"][] = [
    { kind: "not_loaded" }, { kind: "expanded" }, { kind: "loading", phase: "streaming" },
    { kind: "loading", phase: "slow" }, { kind: "loading", phase: "stalled" },
    { kind: "no_subfolders" }, { kind: "truncated", omitted: 12 }, { kind: "failed", error: problem },
    { kind: "unavailable", reason: { kind: "mount_removed" } }, { kind: "collapsed" },
  ];
  f.setRows(states.map((state, index) => ({
    ...root, kind: index === 1 ? "link" : index === 6 ? "archive" : "folder",
    is_hidden: index === 6, node_id: String(index), state,
  })));
  f.setCursor(4);
  f.mount();
  await vi.waitFor(() => expect(f.items()).toHaveLength(states.length));
  expect(f.items().map(item => item.dataset.state)).toEqual([
    "not_loaded", "expanded", "streaming", "slow", "stalled", "no_subfolders", "truncated", "failed", "unavailable", "collapsed",
  ]);
  const badge = (index: number) => f.items()[index]!.querySelector(".folder-tree__status")?.textContent ?? "";
  expect(badge(0)).toBe("");
  const description = (index: number) =>
    document.getElementById(f.items()[index]!.getAttribute("aria-describedby") ?? "")?.textContent;
  expect(description(0)).toBe("Not loaded");
  expect(description(9)).toBeUndefined();
  expect(badge(5)).toBe("No subfolders");
  expect(f.items()[1]!.dataset.kind).toBe("link");
  expect(f.items()[6]!.dataset.kind).toBe("archive");
  expect(f.items()[6]!.hasAttribute("data-hidden")).toBe(true);
  const detail = () => f.host.querySelector(".folder-tree__detail")?.textContent;
  expect(detail()).toContain("Collapse to cancel");
  for (const [cursor, expected] of [[0, "Not loaded"], [3, "Taking longer…"], [6, "12 more subfolders"], [7, "Permission denied"], [8, "The location is no longer mounted."]] as const) {
    f.setCursor(cursor);
    f.refresh();
    await vi.waitFor(() => expect(detail()).toContain(expected));
  }
  f.setStatus("no_folder_tree");
  await vi.waitFor(() => expect(f.host.textContent).toContain("Network shows connections. Open a shared folder to see its tree."));
  f.setStatus({ unavailable: { cause: "missing_credentials" } });
  await vi.waitFor(() => expect(f.host.querySelector('[role="status"]')?.textContent).toContain("Sign in required"));
});

it("sizes the separator to its controlled tree and clamps keyboard and drag resizing", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  const f = fixture({ view: { side: "left" } });
  const [width, setWidth] = createSignal<number>();
  dispose = render(() => createComponent(FolderTreeColumn, {
    ...f.props, get width() { return width(); }, onWidth: setWidth,
  }), f.host);
  const separator = f.host.querySelector<HTMLElement>('[role="separator"]')!;
  const slot = separator.parentElement!;
  const pointer = (type: string, clientX: number) => {
    separator.dispatchEvent(new MouseEvent(type, { bubbles: true, button: 0, clientX }));
  };
  separator.setPointerCapture = vi.fn();
  expect(separator.getAttribute("aria-label")).toBe("Resize left folder tree");
  expect(separator.getAttribute("aria-valuenow")).toBe("166");
  await vi.waitFor(() => expect(document.getElementById(separator.getAttribute("aria-controls")!)).toBe(f.tree()));
  const measure = vi.spyOn(slot, "getBoundingClientRect");
  measure.mockReturnValue({ width: 113 } as DOMRect);
  key(separator, "ArrowLeft");
  expect(width()).toBe(112);
  measure.mockReturnValue({ width: 359 } as DOMRect);
  key(separator, "ArrowRight");
  expect(width()).toBe(360);
  measure.mockReturnValue({ width: 166 } as DOMRect);
  pointer("pointerdown", 50);
  pointer("pointermove", -1000);
  expect(width()).toBe(112);
  pointer("pointermove", 1000);
  expect(width()).toBe(360);
  pointer("lostpointercapture", 1000);
  pointer("pointermove", -1000);
  expect(width()).toBe(360);
});
