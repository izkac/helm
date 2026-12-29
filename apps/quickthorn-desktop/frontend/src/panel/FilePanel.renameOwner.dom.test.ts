/** @vitest-environment jsdom */
// UX-08 (native CDP check, 2026-11-21): with the panes in different folders,
// F2 / Shift+F6 in the left pane parked the draft at once ("no longer in the
// listing") and then looped into "Maximum call stack size exceeded". Both
// panels receive the one draft; the panel that does NOT own it reported its
// own (missing) row at the captured index as `null`, which the shell read as
// "the row is gone". Only the owning pane and tab may report.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Command, PaneChromeSnapshot, Query, QueryResult, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { CoreCommandGateway } from "../coreCommandGateway";
import type { RenameTarget } from "./inlineRename";

const boundary = vi.hoisted(() => ({ query: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));
const { FilePanel } = await import("./FilePanel");
let dispose: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 40; i++) await Promise.resolve(); };
const file = { name: "yankee.txt", is_dir: false, is_hidden: false, is_symlink: false, selected: false, size: 1 };
const current: WindowResult = { source_id: 1, complete: true, enumeration_phase: "Complete", total: 1, rows: [file], generation: 1, initial_read_count: null };
const chrome: PaneChromeSnapshot = { path: "/fixture", provider_kind: "Virtual", provider_label: "Fixture", breadcrumbs: [], sort_key: "Name", sort_direction: "Asc" };

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockReset();
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PaneChrome" in q) return { PaneChrome: chrome };
    return { Window: current };
  });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });

function mount(target: RenameTarget) {
  const onRenameRowResolved = vi.fn();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(FilePanel, {
    tab: 3, total: 1, side: "right", chromeIdentity: "folder-a", revision: 0,
    commandGateway: new CoreCommandGateway(vi.fn(async (_: Command) => null)),
    refreshWorkspace: async () => ({ active_side: "left", left: { active_tab: 4 }, right: { active_tab: 3 } } as WorkspaceSnapshot),
    onDriveMenu: vi.fn(), onFavorites: vi.fn(),
    onRowClick: vi.fn(), onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(), onBackgroundClick: vi.fn(),
    onBackgroundContextMenu: vi.fn(), onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
    renaming: { target, text: target.name, error: null },
    onRenameRowResolved,
  }), host);
  return onRenameRowResolved;
}

// The draft lives on row 6 of the LEFT pane (tab 4); this right pane holds one row.
const leftDraft: RenameTarget = { pane: "left", tab: 4, index: 6, generation: 9, source_id: 2, name: "beta.txt", is_dir: false, entry_token: "t" };

it("a pane that does not own the draft never reports a row for it", async () => {
  const reported = mount(leftDraft);
  await settle();
  expect(reported).not.toHaveBeenCalled();
});

it("the owning pane still reports a missing captured row", async () => {
  const reported = mount({ ...leftDraft, pane: "right", tab: 3 });
  await settle();
  expect(reported).toHaveBeenCalledWith(null);
});
