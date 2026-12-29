/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import { CoreError } from "../api";
import { routeCoreEvent } from "../events";
import type { FolderTreeResult, FolderTreeRow, FolderTreeView, Query } from "../generated/api";

const view = { side: "left" } as const;
const root: FolderTreeRow = {
  depth: 0, has_cursor: true, is_expanded: true, is_followed: true, is_hidden: false,
  kind: "folder", name: "Work", node_id: "root", path: "/work",
  state: { kind: "loading", phase: "stalled" },
};
const child: FolderTreeRow = {
  ...root, depth: 1, has_cursor: false, is_followed: false, is_expanded: false,
  is_hidden: true, kind: "archive", name: "Backup", node_id: "child", path: "/work/backup.zip",
  state: { kind: "truncated", omitted: 14 },
};
const rows = [root, child, ...Array.from({ length: 270 }, (_, index): FolderTreeRow => ({
  ...child, node_id: String(index), name: String(index), state: { kind: "not_loaded" },
}))];
let cleanup: (() => void) | undefined;
afterEach(() => {
  cleanup?.();
  document.body.replaceChildren();
});

it("routes tree invalidations by their view without refreshing the file listing", () => {
  const treeChanged = vi.fn();
  const onListing = vi.fn();
  routeCoreEvent({ FolderTreeChanged: { view, generation: 4 } }, {
    onListing, onJob: vi.fn(), onLocations: vi.fn(), onFolderTree: treeChanged,
  });
  expect(treeChanged).toHaveBeenCalledWith(view, 4);
  expect(onListing).not.toHaveBeenCalled();
});

it("renders one viewport of core rows and addresses node actions to the rendered view", async () => {
  const component = "./FolderTree";
  const { FolderTree } = await import(component) as typeof import("./FolderTree");
  const execute = vi.fn().mockResolvedValue(null);
  const visibleRows = 6;
  let present = true;
  const query = vi.fn(async (request: Query) => {
    if (!present) throw new CoreError({ kind: "FolderTargetStale", reason: "Tree closed", target: null, action: null });
    if (typeof request === "string" || !("FolderTree" in request)) throw new Error("Expected tree query");
    const { offset, len } = request.FolderTree;
    return { FolderTree: {
      cursor_index: 0, focused: false, followed_pane: "left", followed_tab: 4, generation: 4,
      pending_loads: 1, root_label: "Work", root_path: "/work", status: "folder",
      total: rows.length, rows: rows.slice(offset, offset + len),
    } satisfies FolderTreeResult };
  });
  const invalidations = new Map<string, () => void>();
  const host = document.createElement("div");
  document.body.append(host);
  const pane = document.createElement("button");
  document.body.append(pane);
  cleanup = render(() => createComponent(FolderTree, {
    view, side: "left", canFocus: true, temporary: true, gateway: { execute }, query,
    onTemporaryClosedWithFocus: () => pane.focus(),
    subscribe: (_view: FolderTreeView, refresh: () => void) => {
      invalidations.set("left", refresh);
      return () => { invalidations.delete("left"); };
    },
    viewportRows: () => visibleRows,
  }), host);

  await vi.waitFor(() => expect(host.querySelectorAll('[role="treeitem"]')).toHaveLength(visibleRows));
  expect(query).toHaveBeenLastCalledWith({ FolderTree: { view, offset: 0, len: visibleRows } });
  const items = host.querySelectorAll<HTMLElement>('[role="treeitem"]');
  const rootItem = items.item(0);
  const childItem = items.item(1);
  expect(rootItem.getAttribute("aria-expanded")).toBe("true");
  expect(rootItem.getAttribute("aria-current")).toBe("location");
  expect(rootItem.getAttribute("aria-selected")).toBe("true");
  expect(rootItem.tabIndex).toBe(0);
  expect(childItem.getAttribute("aria-level")).toBe("2");
  expect(childItem.tabIndex).toBe(-1);
  expect(rootItem.textContent).toContain("Stalled");
  expect(childItem.textContent).toContain("Open in pane");
  expect(childItem.textContent).toContain("Mounted archive");
  expect(childItem.textContent).toContain("Hidden folder");
  const collapse = rootItem.querySelector<HTMLButtonElement>('[aria-label="Collapse to cancel"]')!;
  collapse.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
  expect(document.activeElement).toBe(rootItem);
  collapse.click();
  childItem.querySelector<HTMLButtonElement>('[aria-label="Open in pane to see all subfolders"]')!.click();
  await vi.waitFor(() => expect(execute.mock.calls).toEqual([
    ["tree.focus"],
    ["tree.collapse", { view: "left", node: root.node_id }],
    ["tree.open", { view: "left", node: child.node_id, target: "default" }],
  ]));
  const before = query.mock.calls.length;
  invalidations.get("left")!();
  await vi.waitFor(() => expect(query.mock.calls).toHaveLength(before + 1));
  present = false;
  invalidations.get("left")!();
  await vi.waitFor(() => expect(host.querySelector('[role="tree"]')).toBeNull());
  expect(document.activeElement).toBe(pane);
});
