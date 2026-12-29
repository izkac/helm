/** @vitest-environment jsdom */
import { readFileSync } from "node:fs";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Event, GitWindow, SvnWindow, Query, Row, WindowResult } from "../generated/api";
import { CoreCommandGateway } from "../coreCommandGateway";
import { onListingInvalidated, routeCoreEvent } from "../events";
import { FilePanel } from "./FilePanel";

const boundary = vi.hoisted(() => ({ query: vi.fn(), listen: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("@tauri-apps/api/event", () => ({ listen: boundary.listen }));

const names = ["changed", "conflict", "folder", "ignored"];
const rows: Row[] = names.map(name => ({
  name, is_dir: name === "folder", is_hidden: false, is_symlink: false, selected: false, size: 0,
}));
const ahead = names.length;
const behind = rows.filter(row => row.is_dir).length;
const git: GitWindow = {
  state: "current", branch: "marker-fixture", ahead_behind: { ahead, behind },
  markers: [
    { change: { index: "M", worktree: ".", conflicted: false } },
    { change: { index: "U", worktree: "U", conflicted: true } },
    { folder: { changed_descendants: ahead } },
    "ignored",
  ],
};
let current: GitWindow;
let svn: SvnWindow | undefined;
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
    const window: WindowResult = {
      source_id: 1, generation: 1, complete: true, enumeration_phase: "Complete",
      total: rows.length, rows, cursor_index: 0, git: svn ? undefined : current, svn,
    };
    return { Window: window };
  });
  current = git;
  svn = undefined;
});

afterEach(() => {
  cleanups.splice(0).forEach(dispose => dispose());
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function mount(
  tab = 3,
  initialPosition: "right" | "left" = "right",
  callbacks: { onOpenGitChanges?: () => void; onOpenSvnChanges?: () => void } = {},
) {
  const [revision, setRevision] = createSignal(0);
  const [gitRevision, setGitRevision] = createSignal(0);
  const [dim, setDim] = createSignal(false);
  const [badgePosition, setBadgePosition] = createSignal<"right" | "left">(initialPosition);
  const host = document.body.appendChild(document.createElement("div"));
  cleanups.push(render(() => createComponent(FilePanel, {
    tab, total: rows.length, side: tab === 3 ? "left" : "right", chromeIdentity: "fixture",
    get revision() { return revision(); },
    get gitRevision() { return gitRevision(); },
    get gitDimIgnored() { return dim(); },
    get gitBadgePosition() { return badgePosition(); },
    onOpenGitChanges: callbacks.onOpenGitChanges,
    onOpenSvnChanges: callbacks.onOpenSvnChanges,
    commandGateway: new CoreCommandGateway(async () => null),
    refreshWorkspace: vi.fn(), onDriveMenu: vi.fn(), onFavorites: vi.fn(), onRowClick: vi.fn(),
    onRowToggle: vi.fn(), onRowActivate: vi.fn(), onContextMenu: vi.fn(), onBackgroundClick: vi.fn(),
    onBackgroundContextMenu: vi.fn(), onPointerDragDown: vi.fn(), onCursorRow: vi.fn(),
  }), host));
  return { host, setDim, setBadgePosition, refresh: () => setRevision(n => n + 1), refreshGit: () => setGitRevision(n => n + 1) };
}

it("renders each marker as text and describes it from the file option", async () => {
  const panel = mount();
  await settle();
  const labels = ["Staged: Modified, Unstaged: no change", "Staged: Unmerged, Unstaged: Unmerged, conflict", `${ahead} changed descendants`, "Ignored"];
  const options = [...panel.host.querySelectorAll('[role="option"]')];
  expect(options.map(row => row.querySelector(".row__git-marker")?.textContent)).toEqual(["M ", "!", `+${ahead}`, "I"]);
  expect(options.map(row => {
    const description = row.getAttribute("aria-describedby");
    const marker = row.querySelector(".row__git-marker");
    return description?.split(" ").includes(marker?.id ?? "") ? marker?.getAttribute("aria-label") : null;
  })).toEqual(labels);
  panel.setDim(true);
  expect(panel.host.querySelector(".row--git-ignored")?.getAttribute("aria-label")).toBe(names.at(-1));
  const styles = readFileSync("src/styles/base.css", "utf8");
  const dimStyle = styles.match(/\.row--git-ignored \.row__name\s*\{([^}]+)\}/)?.[1];
  expect(dimStyle?.trim()).toBe("color: var(--text-secondary);");
  panel.setDim(false);
  expect(panel.host.querySelector(".row--git-ignored")).toBeNull();
  expect(options.at(-1)?.querySelector(".row__git-marker")?.textContent).toBe("I");
});

it.each(["right", "left"] as const)("shows the new-file badge in the %s position", async position => {
  current = { ...git, markers: [{change: {index: "?", worktree: "?", conflicted: false}}] };
  const {host} = mount(3, position);
  await settle();
  const badge = host.querySelector(".row__git-marker");
  expect(badge?.textContent).toBe("N");
  expect(badge?.getAttribute("title")).toBe("Untracked");
  expect(badge?.querySelector('[data-vcs-mark="N"]')).toBeTruthy();
});

it.each(["right", "left"] as const)("shows SVN markers and accessible meanings in the %s position", async position => {
  const change = (content: string, properties = " ") => ({ change: { content, properties, tree_conflicted: false } });
  svn = { state: "current", markers: [change(" ", "M"), change("C"), change("?"), { folder: { changed_descendants: 2 } }] };
  const { host } = mount(3, position);
  await settle();
  const badges = [...host.querySelectorAll(".row__git-marker")];
  expect(badges.map(b => b.textContent)).toEqual(["M", "!", "N", "+2"]);
  expect(badges.map(b => b.getAttribute("aria-label"))).toEqual(["Properties: Modified", "Conflicted", "Unversioned", "2 changed descendants"]);
  expect(badges.map(b => b.getAttribute("data-vcs-provider"))).toEqual(Array(4).fill("SVN"));
  expect(badges[2]?.querySelector('[data-vcs-mark="N"]')).toBeTruthy();
});

it("shows scan state, branch or detached commit in the pane footer, and suppresses pending and unavailable markers", async () => {
  const onOpenGitChanges = vi.fn();
  current = { ...git, state: "pending" };
  const panel = mount(3, "right", { onOpenGitChanges });
  await settle();
  const statusEl = () => panel.host.querySelector<HTMLButtonElement>(".panel__footer .panel__vcs-status");
  const markers = () => panel.host.querySelectorAll(".row__git-marker");
  expect(statusEl()).toBeNull();
  expect(panel.host.querySelector(".panel__sort .panel__vcs-status")).toBeNull();
  expect(panel.host.querySelector(".panel__sort-label--vcs")).toBeNull();
  expect(markers()).toHaveLength(0);

  current = { ...git, state: "current", ahead_behind: { ahead: 0, behind: 0 } };
  panel.refresh();
  await settle();
  expect(statusEl()?.querySelector(".panel__vcs-label")?.textContent).toBe(git.branch);
  expect(statusEl()?.querySelector(".panel__vcs-detail")).toBeNull();
  expect(statusEl()?.getAttribute("title")).toContain("↑0 ↓0");
  statusEl()?.click();
  expect(onOpenGitChanges).toHaveBeenCalledOnce();

  current = { ...git, state: "refreshing" };
  panel.refresh();
  await settle();
  expect(statusEl()?.textContent).toContain(git.branch);
  expect(statusEl()?.textContent).toContain(`↑${ahead} ↓${behind}`);
  expect(statusEl()?.textContent).toContain("refreshing");
  expect(panel.host.querySelector(".panel__sort .panel__vcs-status")).toBeNull();

  const commit = "abd1234567890";
  current = { ...git, state: "stale", branch: null, detached_commit: commit };
  panel.refresh();
  await settle();
  expect(statusEl()?.textContent).toContain(`detached ${commit.slice(0, 7)}`);
  expect(statusEl()?.textContent).toContain("stale");
  expect(markers()).toHaveLength(rows.length);

  const reason = "Git not installed";
  current = { ...git, state: "unavailable", reason };
  panel.refresh();
  await settle();
  expect(statusEl()?.textContent).toContain("unavailable");
  expect(statusEl()?.getAttribute("title")).toContain(`unavailable (${reason})`);
  expect(markers()).toHaveLength(0);
});

it("keeps the right VCS column and footer pill stable while pending discovery runs on the same tab", async () => {
  const panel = mount(3, "right");
  await settle();
  const panelEl = panel.host.querySelector(".panel")!;
  expect(panelEl.classList.contains("panel--git-col")).toBe(true);
  expect(panel.host.querySelector(".panel__footer .panel__vcs-status")?.textContent).toContain(git.branch);

  // Entering an uncached folder reports `pending` first: column and pill stay mounted.
  current = { ...git, state: "pending", branch: null, ahead_behind: null, markers: [] };
  panel.refresh();
  await settle();
  expect(panelEl.classList.contains("panel--git-col")).toBe(true);
  expect(panel.host.querySelector('[data-testid="pane-left-vcs-header"]')?.textContent).toBe("Git");
  expect(panel.host.querySelector(".panel__footer .panel__vcs-status")?.textContent).toContain(git.branch);
});

it("renders SVN branch and revision in the pane footer and opens SVN Changes on click", async () => {
  const onOpenSvnChanges = vi.fn();
  svn = {
    state: "current",
    branch: "trunk",
    revision: 1482,
    repository_url: "https://svn.example.com/repo/trunk",
    markers: [null, null, null, null],
  };
  const panel = mount(3, "right", { onOpenSvnChanges });
  await settle();
  const pill = panel.host.querySelector<HTMLButtonElement>(".panel__footer .panel__vcs-status")!;
  expect(pill).not.toBeNull();
  expect(pill.getAttribute("data-vcs-provider")).toBe("SVN");
  expect(pill.querySelector(".panel__vcs-label")?.textContent).toBe("SVN · trunk");
  expect(pill.querySelector(".panel__vcs-detail")?.textContent).toBe("r1482");
  expect(pill.getAttribute("title")).toContain("https://svn.example.com/repo/trunk");
  pill.click();
  expect(onOpenSvnChanges).toHaveBeenCalledOnce();
});

it("updates cold Git badges without replacing the focused listing or its cursor", async () => {
  current = { ...git, state: "pending" };
  const panel = mount();
  await settle();
  const list = panel.host.querySelector<HTMLElement>('[role="listbox"]')!;
  list.focus();
  const cursor = list.getAttribute("aria-activedescendant");
  expect(cursor).toBe("pane-left-row-0");
  boundary.query.mockClear().mockResolvedValue({ Window: {
    source_id: 1, generation: 1, complete: true, enumeration_phase: "Complete",
    total: rows.length, rows, cursor_index: 2, git,
  } });
  panel.refreshGit();
  await settle();
  expect(panel.host.querySelector(".panel__footer .panel__vcs-status")?.textContent).toContain(git.branch);
  expect(boundary.query.mock.calls.map(([q]) => Object.keys(q))).toEqual([["ListWindow"]]);
  expect(list.getAttribute("aria-activedescendant")).toBe(cursor);
  expect(document.activeElement).toBe(list);
});

it("re-queries only the tab named by the Git invalidation", async () => {
  const left = mount(3);
  const right = mount(4);
  const onListingInvalidatedNormally = vi.fn();
  await onListingInvalidated(onListingInvalidatedNormally, tab => ({ 3: left, 4: right })[tab]?.refreshGit());
  await settle();
  boundary.query.mockClear();
  const listener = boundary.listen.mock.calls.find(([channel]) => channel === "quickthorn://listing")?.[1];
  const event: Event = { GitMarkersChanged: { tab: 3, generation: 1 } };
  listener({ payload: event });
  await settle();
  const queriedTabs = boundary.query.mock.calls.flatMap(([query]) =>
    typeof query === "object" && "ListWindow" in query ? [query.ListWindow.tab] : []
  );
  expect(new Set(queriedTabs)).toEqual(new Set([event.GitMarkersChanged.tab]));
  expect(onListingInvalidatedNormally).not.toHaveBeenCalled();
  const onListing = vi.fn();
  routeCoreEvent(event, { onListing, onJob: vi.fn(), onLocations: vi.fn() });
  expect(onListing).toHaveBeenCalledExactlyOnceWith(event.GitMarkersChanged.tab);
});

it("defaults to a dedicated right-side Git column and switches to a fixed left gutter when set to left", async () => {
  const mixedRows: Row[] = [
    { name: "changed", is_dir: false, is_hidden: false, is_symlink: false, selected: false, size: 0 },
    { name: "clean", is_dir: false, is_hidden: false, is_symlink: false, selected: false, size: 0 },
  ];
  const mixedGit: GitWindow = {
    state: "current",
    branch: "main",
    markers: [
      { change: { index: "M", worktree: ".", conflicted: false } },
      null,
    ],
  };
  let nextGit: GitWindow | null = mixedGit;
  boundary.query.mockImplementation(async (q: Query) => {
    if (typeof q !== "string" && "PaneChrome" in q) {
      return { PaneChrome: { path: "/fixture", provider_kind: "Local", provider_label: "Local", breadcrumbs: [], sort_key: "Name", sort_direction: "Asc", filter: null } };
    }
    return {
      Window: {
        source_id: 1, generation: 1, complete: true, enumeration_phase: "Complete",
        total: mixedRows.length, rows: mixedRows, git: nextGit,
      },
    };
  });

  const panel = mount(3, "right");
  await settle();

  // Default "right": dedicated column on the far right with header, name cell stays flush.
  const panelEl = panel.host.querySelector(".panel")!;
  expect(panelEl.classList.contains("panel--git-col")).toBe(true);
  const vcsHeader = panel.host.querySelector('[data-testid="pane-left-vcs-header"]');
  expect(vcsHeader?.textContent).toBe("Git");
  const sortBar = panel.host.querySelector<HTMLElement>(".panel__sort");
  expect(sortBar?.style.getPropertyValue("--panel-scrollbar-width")).toBe("0px");
  const options = [...panel.host.querySelectorAll('[role="option"]')];
  const [firstRow, secondRow] = options;
  expect(firstRow).toBeDefined();
  expect(secondRow).toBeDefined();
  expect(firstRow!.querySelector(".row__name-cell .row__git-marker")).toBeNull();
  expect(firstRow!.querySelector(".row__vcs-cell .row__git-marker")?.textContent).toBe("M ");
  expect(secondRow!.querySelector(".row__vcs-cell .row__git-marker")).toBeNull();

  // Unchanged refresh keeps the same badge DOM node without recreating it.
  const badgeBefore = firstRow!.querySelector(".row__git-marker");
  panel.refresh();
  await settle();
  expect(firstRow!.querySelector(".row__git-marker")).toBe(badgeBefore);

  // Switch to "left": dedicated right column disappears; fixed left gutter sits before icon and name.
  panel.setBadgePosition("left");
  await settle();
  expect(panelEl.classList.contains("panel--git-col")).toBe(false);
  expect(panel.host.querySelector('[data-testid="pane-left-vcs-header"]')).toBeNull();
  const firstCell = firstRow!.querySelector(".row__name-cell")!;
  const firstChildren = [...firstCell.children];
  const markerPos = firstChildren.findIndex(el => el.classList.contains("row__git-marker"));
  const iconPos = firstChildren.findIndex(el => el.classList.contains("row__icon"));
  const namePos = firstChildren.findIndex(el => el.classList.contains("row__name"));
  expect(markerPos).toBeGreaterThan(0);
  expect(markerPos).toBeLessThan(iconPos);
  expect(iconPos).toBeLessThan(namePos);
  expect(secondRow!.querySelector(".row__git-marker")).toBeNull();
  expect(secondRow!.querySelector(".row__git-marker-slot")).not.toBeNull();

  // Outside a repo (git: null), neither column nor gutter slot renders.
  nextGit = null;
  panel.refresh();
  await settle();
  expect(panel.host.querySelector(".row__git-marker-slot")).toBeNull();
  expect(panelEl.classList.contains("panel--git-col")).toBe(false);
});
