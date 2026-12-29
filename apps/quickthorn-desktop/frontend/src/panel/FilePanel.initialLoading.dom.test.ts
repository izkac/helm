/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { Command, PaneChromeSnapshot, Query, QueryResult, WindowResult, WorkspaceSnapshot } from "../generated/api";
import { CoreCommandGateway } from "../coreCommandGateway";

const boundary = vi.hoisted(() => ({ query: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));
const { FilePanel } = await import("./FilePanel");
let dispose: (() => void) | undefined;
let current: WindowResult;
const settle = async () => { for (let i = 0; i < 40; i++) await Promise.resolve(); };
const file = { name: "000-file", is_dir: false, is_hidden: false, is_symlink: false, selected: false, size: 1 };
const folder = { ...file, name: "folder", is_dir: true };
let chrome: PaneChromeSnapshot;

beforeEach(() => {
  current = { source_id: 1, complete: false, enumeration_phase: "Streaming", total: 1, rows: [file], generation: 1, initial_read_count: 1 };
  chrome = { path: "/fixture", provider_kind: "Virtual", provider_label: "Fixture", breadcrumbs: [], sort_key: "Name", sort_direction: "Asc" };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  boundary.query.mockReset();
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PaneChrome" in q) return { PaneChrome: chrome };
    return { Window: current };
  });
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); vi.unstubAllGlobals(); });

function mount() {
  const [revision, setRevision] = createSignal(0);
  const send = vi.fn(async (command: Command) => {
    if (command === "CancelListing") current = { ...current, complete: true, enumeration_phase: "Cancelled", initial_read_count: null };
    return null;
  });
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(FilePanel, {
    tab: 3, total: 0, side: "right", chromeIdentity: "folder-a", get revision() { return revision(); },
    commandGateway: new CoreCommandGateway(send),
    refreshWorkspace: async () => ({ active_side: "right", left: { active_tab: 4 }, right: { active_tab: 3 } } as WorkspaceSnapshot),
    onDriveMenu: vi.fn(), onFavorites: vi.fn(),
    onRowClick: vi.fn(), onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(), onBackgroundClick: vi.fn(),
    onBackgroundContextMenu: vi.fn(), onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
  }), host);
  return { host, send, advance: async () => { setRevision(n => n + 1); await settle(); }, names: () => Array.from(host.querySelectorAll(".row__name"), node => node.textContent) };
}

it("initial loading holds files and scroll extent until folders and the completed sorted window arrive", async () => {
  const panel = mount(); await settle();
  const scroller = panel.host.querySelector(".panel__scroller");
  expect(panel.names()).toEqual([]);
  expect(panel.host.textContent).toContain("Reading folder…");
  expect(panel.host.querySelector(".panel__listing-count")?.textContent).toBe("1 entry read");
  expect(panel.host.querySelector<HTMLElement>(".panel__spacer")?.style.height).toBe("0px");
  current = { ...current, generation: 2, initial_read_count: 135318, total: 2, rows: [folder, file] };
  await panel.advance();
  expect(panel.names()).toEqual([]);
  expect(panel.host.querySelector(".panel__listing-count")?.textContent).toMatch(/135\D318 entries read/);
  current = { ...current, complete: true, enumeration_phase: "Complete", initial_read_count: null, generation: 3 };
  await panel.advance();
  expect(panel.names()).toEqual(["folder", "000-file"]);
  expect(panel.host.querySelector(".panel__scroller")).toBe(scroller);
  expect(panel.host.querySelector(".panel__listing-count")).toBeNull();
});

it.each(["Failed", "Cancelled"] as const)("reveals retained rows and explicit %s state after an initial read stops", async phase => {
  const panel = mount(); await settle();
  expect(panel.names()).toEqual([]);
  current = { ...current, complete: true, enumeration_phase: phase, initial_read_count: null, generation: 2 };
  await panel.advance();
  expect(panel.names()).toEqual(["000-file"]);
  expect(panel.host.textContent).not.toContain("This folder is empty");
  expect(panel.host.querySelector(phase === "Failed" ? '[role="alert"]' : '.panel__listing-stopped')).not.toBeNull();
});

it("keeps a completed cache visible throughout refresh", async () => {
  current = { ...current, rows: [folder, file], total: 2, initial_read_count: null };
  const panel = mount(); await settle();
  expect(panel.names()).toEqual(["folder", "000-file"]);
  expect(panel.host.querySelector(".panel__listing-count")).toBeNull();
});

it("initial loading exposes Cancel and forwards it to the same addressed core listing", async () => {
  const panel = mount(); await settle();
  panel.host.querySelector<HTMLButtonElement>(".panel__cancel")!.click();
  await settle();
  expect(panel.send.mock.calls.map(([command]) => command)).toContain("CancelListing");
  expect(panel.names()).toEqual(["000-file"]);
  expect(panel.host.querySelector(".panel__listing-stopped")?.textContent).toBe("Loading stopped");
});

it("Find remains progressive even before its first complete window", async () => {
  chrome = { ...chrome, listing_kind: "find_results" };
  current = { ...current, initial_read_count: null };
  const panel = mount(); await settle();
  expect(Array.from(panel.host.querySelectorAll(".row__hit-name"), node => node.textContent)).toEqual(["000-file"]);
  expect(panel.host.querySelector(".panel__listing-count")).toBeNull();
});

it("zero entries is active reading and complete zero is an empty folder", async () => {
  current = { ...current, rows: [], total: 0, initial_read_count: 0 };
  const panel = mount(); await settle();
  expect(panel.host.querySelector(".panel__listing-count")?.textContent).toBe("0 entries read");
  expect(panel.host.textContent).not.toContain("This folder is empty");
  current = { ...current, complete: true, enumeration_phase: "Complete", initial_read_count: null };
  await panel.advance();
  expect(panel.host.textContent).toContain("This folder is empty");
  expect(panel.host.querySelector(".panel__listing-count")).toBeNull();
});

it.each(["Slow", "Stalled"] as const)("initial %s reading retains its distinct lifecycle explanation", async phase => {
  current = { ...current, enumeration_phase: phase };
  const panel = mount(); await settle();
  expect(panel.names()).toEqual([]);
  expect(panel.host.textContent).toContain(phase === "Slow" ? "Reading is taking longer than usual…" : "Reading has stalled.");
  expect(panel.host.querySelector(".panel__listing-count")?.textContent).toBe("1 entry read");
  expect(panel.host.querySelector(".panel__cancel")).not.toBeNull();
});

it("mid-stream initial-reading refreshes send zero-row probes, defer SelectionSummary, and fetch rows once on completion", async () => {
  const listLens: number[] = [];
  let summaryQueries = 0;
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PaneChrome" in q) return { PaneChrome: chrome };
    if (typeof q !== "string" && "SelectionSummary" in q) {
      summaryQueries += 1;
      return { SelectionSummary: { selected_count: 0, known_bytes: 0, unknown_size_count: 0, hidden_selected_count: 0, revision: 0 } };
    }
    if (typeof q !== "string" && "ListWindow" in q) {
      listLens.push(q.ListWindow.len);
      return { Window: q.ListWindow.len === 0 ? { ...current, rows: [] } : current };
    }
    return { Window: current };
  });

  const panel = mount(); await settle();
  expect(summaryQueries).toBe(0);

  // Mid-stream progress updates must use `len: 0` so core skips mid-stream sorting.
  listLens.length = 0;
  current = { ...current, generation: 2, initial_read_count: 50000, total: 50000, rows: [folder, file] };
  await panel.advance();
  expect(listLens).toEqual([0]);
  expect(summaryQueries).toBe(0);
  expect(panel.names()).toEqual([]);
  expect(panel.host.querySelector(".panel__listing-count")?.textContent).toMatch(/50\D000 entries read/);

  // Completion probe (`len: 0`) sees `initial_read_count == null`, immediately
  // fetches the real viewport window (`len > 0`), publishes rows, and runs SelectionSummary once.
  listLens.length = 0;
  current = { ...current, complete: true, enumeration_phase: "Complete", initial_read_count: null, total: 2, generation: 3, rows: [folder, file] };
  await panel.advance();
  expect(listLens.length).toBe(2);
  expect(listLens[0]).toBe(0);
  expect(listLens[1]).toBeGreaterThan(0);
  expect(panel.names()).toEqual(["folder", "000-file"]);
  expect(summaryQueries).toBe(1);
});

it("draws the rows on screen first and reads the overscan once after the paint", async () => {
  const lens: number[] = [];
  current = { ...current, complete: true, enumeration_phase: "Complete", initial_read_count: null, total: 1000 };
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PaneChrome" in q) return { PaneChrome: chrome };
    if (typeof q !== "string" && "ListWindow" in q) {
      lens.push(q.ListWindow.len);
      return { Window: { ...current, rows: Array.from({ length: q.ListWindow.len }, (_, i) => ({ ...file, name: `file-${i}` })) } };
    }
    return { Window: current };
  });
  const height = vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(440);
  try {
    const panel = mount(); await settle();
    expect(lens).toHaveLength(1);
    const first = panel.host.querySelector(".row");
    expect(panel.names()).toHaveLength(lens[0]!);
    await vi.waitFor(() => expect(lens).toHaveLength(2));
    expect(lens[1]! - lens[0]!, "the overscan above and below").toBe(80);
    await settle();
    expect(panel.names()).toHaveLength(lens[1]!);
    expect(panel.host.querySelector(".row"), "the rows on screen are kept").toBe(first);
    await new Promise(done => setTimeout(done, 60));
    expect(lens).toHaveLength(2);
  } finally { height.mockRestore(); }
});

it("does not re-measure breadcrumbs on mid-stream progress ticks or duplicate projections when chromeIdentity and total change together", async () => {
  chrome = {
    ...chrome,
    breadcrumbs: [
      { label: "/", target: "/" },
      { label: "S", target: "/S" },
      { label: "hb", target: "/S/hb" },
      { label: "list", target: "/S/hb/list" },
    ],
  };
  let navScrollWidthReads = 0;
  Object.defineProperty(HTMLElement.prototype, "scrollWidth", {
    configurable: true,
    get(this: HTMLElement) {
      if (this.tagName === "NAV") navScrollWidthReads += 1;
      return 100;
    },
  });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", {
    configurable: true,
    get(this: HTMLElement) { return this.tagName === "NAV" ? 400 : 400; },
  });
  try {
    const [revision, setRevision] = createSignal(0);
    const [total, setTotal] = createSignal(1);
    const [identity, setIdentity] = createSignal("folder-a");
    let chromeQueries = 0;
    let windowQueries = 0;
    boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
      if (typeof q !== "string" && "PaneChrome" in q) { chromeQueries += 1; return { PaneChrome: chrome }; }
      if (typeof q !== "string" && "ListWindow" in q) { windowQueries += 1; return { Window: current }; }
      return { Window: current };
    });
    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(FilePanel, {
      tab: 3, get total() { return total(); }, side: "right",
      get chromeIdentity() { return identity(); },
      get revision() { return revision(); },
      commandGateway: new CoreCommandGateway(async () => null),
      refreshWorkspace: async () => ({ active_side: "right", left: { active_tab: 4 }, right: { active_tab: 3 } } as WorkspaceSnapshot),
      onDriveMenu: vi.fn(), onFavorites: vi.fn(),
      onRowClick: vi.fn(), onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(), onBackgroundClick: vi.fn(),
      onBackgroundContextMenu: vi.fn(), onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
    }), host);
    await settle();

    // Mid-stream progress updates must not re-measure breadcrumb widths.
    navScrollWidthReads = 0;
    current = { ...current, generation: 2, initial_read_count: 50000 };
    setRevision(1);
    await settle();
    current = { ...current, generation: 3, initial_read_count: 90000 };
    setRevision(2);
    await settle();
    expect(navScrollWidthReads).toBe(0);

    // Navigating updates chromeIdentity and total together in one Workspace
    // snapshot: it must issue one PaneChrome + one ListWindow, not two.
    chromeQueries = 0;
    windowQueries = 0;
    current = { ...current, source_id: 2, complete: true, enumeration_phase: "Complete", initial_read_count: null, total: 5, rows: [folder, file] };
    chrome = { ...chrome, source_id: 2, path: "/S/hb/src" };
    setIdentity("folder-b");
    setTotal(5);
    await settle();
    expect(chromeQueries).toBe(1);
    expect(windowQueries).toBe(1);
  } finally {
    delete (HTMLElement.prototype as { scrollWidth?: number }).scrollWidth;
    delete (HTMLElement.prototype as { clientWidth?: number }).clientWidth;
  }
});

it("keeps forced refreshes from revision bumps, file-color recheck timers, and density settings while a projection is in flight", async () => {
  vi.useFakeTimers();
  try {
    const [revision, setRevision] = createSignal(0);
    const [total, setTotal] = createSignal(2);
    const [identity, setIdentity] = createSignal("folder-a");
    const pendingProjections: Array<() => void> = [];
    let windowQueries = 0;

    current = {
      source_id: 1,
      complete: true,
      enumeration_phase: "Complete",
      total: 2,
      rows: [folder, file],
      generation: 1,
      initial_read_count: null,
      file_colors_recheck_at: Math.floor(Date.now() / 1000) + 60,
    };

    boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
      if (typeof q !== "string" && "PaneChrome" in q) {
        if (chrome.path === "/folder-b") {
          await new Promise<void>((resolve) => { pendingProjections.push(resolve); });
        }
        return { PaneChrome: chrome };
      }
      if (typeof q !== "string" && "ListWindow" in q) {
        windowQueries += 1;
        return { Window: current };
      }
      return { Window: current };
    });

    const host = document.createElement("div"); document.body.append(host);
    dispose = render(() => createComponent(FilePanel, {
      tab: 3, get total() { return total(); }, side: "right",
      get chromeIdentity() { return identity(); },
      get revision() { return revision(); },
      commandGateway: new CoreCommandGateway(async () => null),
      refreshWorkspace: async () => ({ active_side: "right", left: { active_tab: 4 }, right: { active_tab: 3 } } as WorkspaceSnapshot),
      onDriveMenu: vi.fn(), onFavorites: vi.fn(),
      onRowClick: vi.fn(), onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(), onBackgroundClick: vi.fn(),
      onBackgroundContextMenu: vi.fn(), onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
    }), host);
    await settle();

    // Start a navigation whose PaneChrome stays in flight (projection unsettled).
    windowQueries = 0;
    chrome = { ...chrome, source_id: 2, path: "/folder-b" };
    current = { ...current, source_id: 2, total: 5 };
    setIdentity("folder-b");
    setTotal(5);
    await settle();
    expect(pendingProjections).toHaveLength(1);
    // Only the navigation's own ListWindow ran; the bundled total change did not add a second one.
    expect(windowQueries).toBe(1);

    // 1) A revision bump (e.g., FileColorsChanged / ListingInvalidated) must still fetch.
    setRevision(1);
    await settle();
    expect(windowQueries).toBe(2);

    // 2) A file_colors_recheck_at timer firing while projection is unsettled must still fetch.
    vi.advanceTimersByTime(60_000);
    await settle();
    expect(windowQueries).toBe(3);

    // 3) A settings/density attribute mutation while projection is unsettled must still fetch.
    const beforeDensity = windowQueries;
    document.documentElement.style.setProperty("--row-height", "24px");
    document.documentElement.dataset.density = "compact";
    await settle();
    expect(windowQueries).toBeGreaterThan(beforeDensity);

    for (const resolve of pendingProjections) resolve();
    await settle();
  } finally {
    document.documentElement.style.removeProperty("--row-height");
    delete document.documentElement.dataset.density;
    vi.useRealTimers();
  }
});

it("does not duplicate PaneChrome + ListWindow when Workspace lands during an in-flight source transition, but refetches on mismatch", async () => {
  const [revision, setRevision] = createSignal(0);
  const [total, setTotal] = createSignal(2);
  const [identity, setIdentity] = createSignal("/folder-a\u0000directory\u0000Name\u0000Asc");
  let chromeQueries = 0;
  const pendingChrome: Array<() => void> = [];

  chrome = { ...chrome, source_id: 1, path: "/folder-a", listing_kind: "directory" };
  current = {
    source_id: 1,
    complete: true,
    enumeration_phase: "Complete",
    total: 2,
    rows: [folder, file],
    generation: 1,
    initial_read_count: null,
  };

  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PaneChrome" in q) {
      chromeQueries += 1;
      if (chrome.source_id === 2) {
        await new Promise<void>((resolve) => { pendingChrome.push(resolve); });
      }
      return { PaneChrome: chrome };
    }
    return { Window: current };
  });

  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(FilePanel, {
    tab: 3, get total() { return total(); }, side: "right",
    get chromeIdentity() { return identity(); },
    get revision() { return revision(); },
    commandGateway: new CoreCommandGateway(async () => null),
    refreshWorkspace: async () => ({ active_side: "right", left: { active_tab: 4 }, right: { active_tab: 3 } } as WorkspaceSnapshot),
    onDriveMenu: vi.fn(), onFavorites: vi.fn(),
    onRowClick: vi.fn(), onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(), onBackgroundClick: vi.fn(),
    onBackgroundContextMenu: vi.fn(), onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
  }), host);
  await settle();

  // 1) ListingInvalidated triggers fetchWindow -> sees new source_id 2 -> starts source transition.
  chromeQueries = 0;
  chrome = { ...chrome, source_id: 2, path: "/folder-b", listing_kind: "directory" };
  current = { ...current, source_id: 2, generation: 2, total: 5 };
  setRevision(1);
  await settle();
  expect(chromeQueries).toBe(1);
  expect(pendingChrome).toHaveLength(1);

  // 2) Workspace lands with matching chromeIdentity while the transition is still in flight.
  setIdentity("/folder-b\u0000directory\u0000Name\u0000Asc");
  setTotal(5);
  await settle();
  // Must NOT launch a duplicate PaneChrome while the transition is in flight.
  expect(chromeQueries).toBe(1);

  // 3) Transition settles with matching chrome -> still only 1 PaneChrome!
  pendingChrome.shift()!();
  await settle();
  expect(chromeQueries).toBe(1);

  // 4) If Workspace moved on to folder-c while folder-b2's transition was in flight,
  //    settling must immediately refetch folder-c.
  chromeQueries = 0;
  const staleBChrome = { ...chrome, source_id: 3, path: "/folder-b2", listing_kind: "directory" as const };
  const folderCChrome = { ...chrome, source_id: 4, path: "/folder-c", listing_kind: "directory" as const };
  chrome = staleBChrome;
  current = { ...current, source_id: 3, generation: 3, total: 7 };
  boundary.query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PaneChrome" in q) {
      chromeQueries += 1;
      if (chromeQueries === 1) {
        await new Promise<void>((resolve) => { pendingChrome.push(resolve); });
        return { PaneChrome: staleBChrome };
      }
      return { PaneChrome: folderCChrome };
    }
    return { Window: chromeQueries <= 1 ? { ...current, source_id: 3 } : { ...current, source_id: 4 } };
  });
  setRevision(2);
  await settle();
  expect(chromeQueries).toBe(1);
  setIdentity("/folder-c\u0000directory\u0000Name\u0000Asc");
  await settle();
  expect(chromeQueries).toBe(1);

  // Settle transition with folder-b2 (mismatch with folder-c) -> triggers refetch for folder-c.
  pendingChrome.shift()!();
  await settle();
  expect(chromeQueries).toBe(2);
});
