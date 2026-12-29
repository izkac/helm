/** @vitest-environment jsdom */
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ColumnWindow, Command, Query, Row, ThumbnailWindow, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { CoreCommandGateway } from "../coreCommandGateway";
import { FilePanel } from "./FilePanel";

const boundary = vi.hoisted(() => ({ query: vi.fn(), listen: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("@tauri-apps/api/event", () => ({ listen: boundary.listen }));

const names = ["photo.png", "broken.png", "notes.txt"];
const rows: Row[] = names.map(name => ({
  name, is_dir: false, is_hidden: false, is_symlink: false, selected: false, size: 1,
}));
let columns: ColumnWindow | undefined;
let thumbnails: ThumbnailWindow | undefined;
let mode: WindowResult["view_mode"];
let usage: WindowResult["usage"];
let sections: WindowResult["sections"];
let timeline: WindowResult["timeline"];
const sent: Command[] = [];
const cleanups: (() => void)[] = [];
const settle = async () => { for (let i = 0; i < 40; i++) await Promise.resolve(); };

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.listen.mockReset().mockResolvedValue(() => {});
  boundary.query.mockReset().mockImplementation(async (q: Query) => {
    if (typeof q !== "string" && "PaneChrome" in q) {
      return { PaneChrome: { path: "/fixture", provider_kind: "Local", provider_label: "Local", breadcrumbs: [], sort_key: "Name", sort_direction: "Asc", filter: null } };
    }
    if (typeof q !== "string" && "Thumbnail" in q) {
      return { Thumbnail: { key: q.Thumbnail.key, width: 2, height: 1, png_base64: "iVBORw0KGgo=" } };
    }
    const window: WindowResult = {
      source_id: 1, generation: 1, complete: true, enumeration_phase: "Complete",
      total: rows.length, rows, cursor_index: 0, columns, thumbnails, view_mode: mode, usage, timeline, sections,
    };
    return { Window: window };
  });
  columns = undefined;
  thumbnails = undefined;
  mode = undefined;
  usage = undefined;
  sections = undefined;
  timeline = undefined;
  sent.length = 0;
});

afterEach(() => {
  cleanups.splice(0).forEach(dispose => dispose());
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function mount() {
  const [gitRevision, setGitRevision] = createSignal(0);
  const host = document.body.appendChild(document.createElement("div"));
  cleanups.push(render(() => createComponent(FilePanel, {
    tab: 3, total: rows.length, side: "left", chromeIdentity: "fixture", revision: 0,
    get gitRevision() { return gitRevision(); },
    gitDimIgnored: false, gitBadgePosition: "right",
    commandGateway: new CoreCommandGateway(async command => { sent.push(command); return null; }),
    refreshWorkspace: vi.fn(async () => ({ active_side: "left", left: { active_tab: 3 }, right: { active_tab: 4 } } as WorkspaceSnapshot)),
    onDriveMenu: vi.fn(), onFavorites: vi.fn(), onRowClick: vi.fn(),
    onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(), onBackgroundClick: vi.fn(),
    onBackgroundContextMenu: vi.fn(), onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
  }), host));
  return { host, refreshDecorations: () => setGitRevision(n => n + 1) };
}

const cellTexts = (host: HTMLElement) =>
  [...host.querySelectorAll('[role="option"]')].map(row => row.querySelector(".row__set-cell")?.textContent);

it.each(["compact", "tiles"] as const)("renders %s with grid navigation and no picture reads", async layout => {
  mode = layout;
  const { host } = mount();
  await settle();
  expect(host.querySelector(`.panel--${layout}`)).toBeTruthy();
  expect(host.querySelectorAll(".row__thumb")).toHaveLength(layout === "tiles" ? 3 : 0);
  expect(host.querySelector(".row__tile-extension")?.textContent).toBe(".png");
  expect(host.querySelector(".row__size")?.textContent).toContain("1");
  const reads = boundary.query.mock.calls.length;
  await settle();
  expect(boundary.query).toHaveBeenCalledTimes(reads);
  expect(sent).toContainEqual({ Execute: { id: "view.grid_columns", args: { columns: 1, pane: "left" } } });
  expect(boundary.query).not.toHaveBeenCalledWith(expect.objectContaining({ Thumbnail: expect.anything() }));
});

it("groups Timeline entries without inserting extra cursor positions", async () => {
  mode = "timeline";
  timeline = ["today", "today", "last_week"];
  sections = { groups: [
    { label: "Today", count: 2, bytes: 2, collapsed: false },
    { label: "Last week", count: 1, bytes: 1, collapsed: false },
  ] };
  const { host, refreshDecorations } = mount();
  await settle();
  const labels = () => [...host.querySelectorAll(".section-heading__label")].map(el => el.textContent);
  expect(labels()).toEqual(["Today", "Last week"]);
  const entries = host.querySelectorAll('[role="option"]');
  expect(entries).toHaveLength(3);
  expect(entries[1]?.getAttribute("aria-description")).toBe("Today");
  expect(host.querySelector(".panel__view-picker")?.getAttribute("aria-label")).toContain("Timeline");
  expect(host.querySelector(".row__thumb")).toBeNull();
  expect(host.querySelector(".timeline-period")).toBeNull();
  host.querySelector<HTMLButtonElement>(".section-heading")!.click();
  await settle();
  expect(sent).toContainEqual({ Execute: { id: "view.fold", args: { group: "Today", collapsed: true } } });
  timeline = ["yesterday", "this_month", "unknown"];
  sections = { groups: ["Yesterday", "This month", "Unknown date"].map(label =>
    ({ label, count: 1, bytes: 1, collapsed: false })) };
  refreshDecorations();
  await settle();
  expect(labels()).toEqual(["Yesterday", "This month", "Unknown date"]);
});

it("chooses Grouped criteria and expands folded sections without file clicks", async () => {
  mode = "grouped";
  sections = { by: "extension", groups: [{ label: ".png", count: 2, bytes: 2, collapsed: true }] };
  const { host } = mount();
  await settle();
  const by = host.querySelector<HTMLSelectElement>('select[aria-label="Group by"]')!;
  expect(by.value).toBe("extension");
  by.value = "size";
  by.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(sent).toContainEqual({ Execute: { id: "view.grouped", args: { by: "size" } } });
  host.querySelector<HTMLButtonElement>(".section-controls__fold")!.click();
  await settle();
  expect(sent).toContainEqual({ Execute: { id: "view.fold", args: { collapsed: false } } });
});

it("shows space shares from the scan and updates the picker when the layout changes", async () => {
  mode = "space_usage";
  usage = {
    scan: "finished", detail_retained: true, subfolders_done: 0, subfolders_total: 0,
    folder: { state: "done", bytes: 4, approximate: false },
    rows: rows.map(() => ({ state: "done", bytes: 1, share_bps: 2500, approximate: false })),
  };
  const panel = mount();
  await settle();
  expect(panel.host.querySelector(".panel--usage .usage-percent")?.textContent).toBe("25.0%");
  expect(panel.host.querySelector<HTMLElement>(".usage-share-fill")?.style.width).toBe("25%");
  mode = "tiles";
  panel.refreshDecorations();
  await settle();
  expect(panel.host.querySelector(".panel--tiles .panel__view-picker")?.getAttribute("aria-label")).toContain("Tiles");
});

it("adds the Media column and fills a pending cell when core says it changed", async () => {
  columns = { set: "media", cells: [{ media: "pending" }, { media: { ready: {} } }, {}] };
  const panel = mount();
  await settle();
  expect(panel.host.querySelector(".panel")?.classList.contains("panel--set-col")).toBe(true);
  expect(panel.host.querySelector('[data-testid="pane-left-set-header"]')?.textContent).toBe("Dimensions");
  expect(cellTexts(panel.host)).toEqual(["…", "", ""]);

  columns = { set: "media", cells: [{ media: { ready: { width: 300, height: 150 } } }, { media: { ready: {} } }, {}] };
  panel.refreshDecorations();
  await settle();
  expect(cellTexts(panel.host)).toEqual(["300 × 150", "", ""]);
});

it("lays rows out as tiles, shows ready thumbnails, falls back to icons, and reports its grid width", async () => {
  thumbnails = {
    size: "small",
    cells: [{ ready: { key: "photo-key", width: 64, height: 32 } }, "unavailable", null],
  };
  const panel = mount();
  await settle();
  await settle();
  const root = panel.host.querySelector<HTMLElement>(".panel");
  expect(root?.classList.contains("panel--thumbnails")).toBe(true);
  expect(root?.style.getPropertyValue("--tile-image")).toBe("64px");
  const tiles = [...panel.host.querySelectorAll('[role="option"]')];
  expect(tiles.map(tile => tile.querySelector(".row__thumb-image")?.getAttribute("src") ?? null))
    .toEqual(["data:image/png;base64,iVBORw0KGgo=", null, null]);
  expect(tiles[1]?.querySelector(".row__thumb .row__icon")).toBeTruthy();
  expect(panel.host.querySelector(".row__set-cell")).toBeNull();
  expect(sent).toContainEqual({ Execute: { id: "view.grid_columns", args: { columns: 1, pane: "left" } } });
});
