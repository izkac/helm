/** @vitest-environment jsdom */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { PaneChromeSnapshot, Query, QueryResult, Row, WindowResult } from "../generated/api";
import { CoreCommandGateway } from "../coreCommandGateway";
import { FilePanel } from "./FilePanel";
import { visibleFileWindow } from "./fileSource";

const boundary = vi.hoisted(() => ({ query: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));

const file: Row = {
  name: "archive.zip", is_dir: false, is_symlink: false, is_hidden: true,
  selected: true, pending_cut: true, size: 10,
  file_color: { slot: "orange", rule_id: "archives" },
};
const parent: Row = { ...file, name: "..", is_dir: true, is_parent: true, selected: false };
const minute = 60_000;
let current: WindowResult;
let dispose: (() => void) | undefined;

const settle = async () => {
  for (let i = 0; i < 40; i++) await Promise.resolve();
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const chrome: PaneChromeSnapshot = {
    path: "/fixture", provider_kind: "Virtual", provider_label: "Fixture",
    breadcrumbs: [], sort_key: "Name", sort_direction: "Asc",
  };
  current = {
    source_id: 7, generation: 1, total: 1, complete: true, enumeration_phase: "Complete", rows: [parent, file],
    has_parent_entry: true, cursor_index: 1,
  };
  boundary.query.mockReset();
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PaneChrome" in q) return { PaneChrome: chrome };
    return { Window: { ...current } };
  });
});

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function mount(options: { gitDimIgnored?: boolean } = {}) {
  const [chromeIdentity, setChromeIdentity] = createSignal("first folder");
  const [revision, setRevision] = createSignal(0);
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(FilePanel, {
    tab: 3, total: 1, side: "right",
    get revision() { return revision(); },
    get chromeIdentity() { return chromeIdentity(); },
    gitDimIgnored: options.gitDimIgnored,
    commandGateway: new CoreCommandGateway(vi.fn()),
    refreshWorkspace: vi.fn(),
    onDriveMenu: vi.fn(), onFavorites: vi.fn(), onRowClick: vi.fn(),
    onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(),
    onBackgroundClick: vi.fn(), onBackgroundContextMenu: vi.fn(),
    onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
  }), host);
  await settle();
  return { host, setChromeIdentity, setRevision };
}

function windowReads() {
  return boundary.query.mock.calls.filter(([q]) =>
    typeof q === "object" && q !== null && "ListWindow" in q).length;
}

it("exposes the slot beside selection, cursor and opacity states but omits it on the parent", async () => {
  const { host } = await mount();
  const row = host.querySelector('.row[aria-label="archive.zip"]');
  expect(row?.getAttribute("data-file-color")).toBe(file.file_color?.slot);
  expect([...row!.classList]).toEqual(expect.arrayContaining([
    "row--selected", "row--cursor", "row--hidden", "row--pending-cut",
  ]));
  expect(host.querySelector(".row--parent")?.hasAttribute("data-file-color")).toBe(false);
});

it("refreshes once at the core deadline, keeps the row mounted and stops when the deadline clears", async () => {
  const delay = 5 * minute;
  current = { ...current, file_colors_recheck_at: Math.ceil((Date.now() + delay) / 1000) };
  const { host } = await mount();
  const row = host.querySelector('.row[aria-label="archive.zip"]');
  const reads = windowReads();
  current = { ...current, file_colors_recheck_at: null };
  await vi.advanceTimersByTimeAsync(delay - 1);
  expect(windowReads()).toBe(reads);
  await vi.advanceTimersByTimeAsync(1001);
  expect(windowReads()).toBe(reads + 1);
  expect(host.querySelector('.row[aria-label="archive.zip"]')).toBe(row);
  await vi.advanceTimersByTimeAsync(delay);
  expect(windowReads()).toBe(reads + 1);
});

it.each(["navigation", "unmount"])("clears the pending colour refresh on %s", async (action) => {
  current = { ...current, file_colors_recheck_at: Math.ceil((Date.now() + minute) / 1000) };
  const { setChromeIdentity } = await mount();
  if (action === "navigation") {
    current = { ...current, source_id: 8, file_colors_recheck_at: null };
    setChromeIdentity("next folder");
    await settle();
  } else {
    dispose?.();
    dispose = undefined;
  }
  const reads = windowReads();
  await vi.advanceTimersByTimeAsync(2 * minute);
  expect(windowReads()).toBe(reads);
});

it("enforces the 60-second floor on file_colors_recheck_at and re-queries on FileColorsChanged revision bump", async () => {
  current = { ...current, file_colors_recheck_at: Math.floor(Date.now() / 1000) + 5 };
  const { setRevision } = await mount();
  const reads = windowReads();
  await vi.advanceTimersByTimeAsync(59_000);
  expect(windowReads()).toBe(reads);
  current = { ...current, file_colors_recheck_at: null };
  await vi.advanceTimersByTimeAsync(1_500);
  expect(windowReads()).toBe(reads + 1);

  const beforeEvent = windowReads();
  setRevision(r => r + 1);
  await settle();
  expect(windowReads()).toBe(beforeEvent + 1);
});

it("exposes the active pane visible window for live preview and clears it on unmount", async () => {
  await mount();
  expect(visibleFileWindow("right")).toMatchObject({ tab: 3, path: "/fixture", generation: 1, offset: 0 });
  dispose?.();
  dispose = undefined;
  expect(visibleFileWindow("right")).toBeNull();
});

it("applies CSS precedence: selection (incl. soft/inactive) > git ignored > slot > kind, only on name and extension", () => {
  const css = readFileSync(resolve(__dirname, "../styles/base.css"), "utf8");
  for (const slot of ["red", "orange", "yellow", "green", "teal", "blue", "purple", "pink", "muted"]) {
    expect(css).toContain(`[data-file-color="${slot}"] { --file-color-ink: var(--file-color-${slot}); }`);
  }
  const slotRule = css.match(/\.row\[data-file-color\][^\{]+\{[^}]+\}/)?.[0] ?? "";
  expect(slotRule).toContain(":not(.row--selected, .row--git-ignored)");
  expect(slotRule).toContain(":is(.row__name, .row__extension)");
  expect(slotRule).toContain("color: var(--file-color-ink);");
  expect(slotRule).not.toMatch(/row__icon|row__size|row__modified|row__git|row__cut|row--cursor/);

  const ignoredPos = css.indexOf(".row--git-ignored .row__name");
  const selectedPos = css.indexOf(".row--selected .row__name,");
  const softPos = css.indexOf(':root[data-selection-soft="true"] .row--selected .row__name');
  const inactivePos = css.indexOf('.pane[data-active="false"] .row--selected .row__name');
  expect(ignoredPos).toBeGreaterThan(-1);
  expect(selectedPos).toBeGreaterThan(ignoredPos);
  expect(softPos).toBeGreaterThan(selectedPos);
  expect(inactivePos).toBeGreaterThan(softPos);
});

it("adds .row--git-ignored only when gitDimIgnored is enabled", async () => {
  current = {
    ...current,
    git: { state: "current", branch: "main", markers: [null, "ignored"] },
  };
  const dimmed = await mount({ gitDimIgnored: true });
  expect(dimmed.host.querySelector('.row[aria-label="archive.zip"]')?.classList.contains("row--git-ignored")).toBe(true);
  dispose?.();
  dispose = undefined;

  const undimmed = await mount({ gitDimIgnored: false });
  expect(undimmed.host.querySelector('.row[aria-label="archive.zip"]')?.classList.contains("row--git-ignored")).toBe(false);
});
