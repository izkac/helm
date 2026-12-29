/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { diffKind, GitChangesOverlay, markerLabel, rowLabel } from "./GitChangesOverlay";

const { query, dispatch } = vi.hoisted(() => ({ query: vi.fn(), dispatch: vi.fn() }));
vi.mock("../api", () => ({ query }));
vi.mock("../coreCommandGateway", () => ({ coreCommands: { dispatch } }));

let dispose: (() => void) | undefined;

beforeEach(() => {
  query.mockReset();
  dispatch.mockReset().mockResolvedValue(null);
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value: () => {} });
  Object.defineProperty(HTMLDialogElement.prototype, "close", { configurable: true, value: () => {} });
  Element.prototype.scrollIntoView = () => {};
});

afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

type Row = { path: string; original?: string | null; staged?: string; unstaged?: string; conflict?: boolean; can_jump?: boolean };
function page(rows: Row[], generation: number, { total = 26, refreshing = false, error = null as string | null } = {}) {
  return { GitChanges: { Ready: {
    branch: "main", total, generation, refreshing, error,
    rows: rows.map(row => ({ original: null, staged: "M", unstaged: ".", conflict: false, can_jump: true, ...row })),
  } } };
}
function ready(path: string, generation: number, refreshing = false, error: string | null = null, canJump = true) {
  return page([{ path, can_jump: canJump }], generation, { refreshing, error });
}

function mount(onDiff: () => void = () => {}) {
  dispose = render(() => createComponent(GitChangesOverlay, { onClose: () => {}, onJump: () => {}, onDiff }), document.body);
}

const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);
function row(path: string) {
  const match = [...document.querySelectorAll<HTMLElement>('[role="option"]')]
    .find(node => node.getAttribute("aria-label")?.startsWith(`${path}.`) || node.getAttribute("aria-label")?.startsWith(`${path},`));
  expect(match).toBeDefined();
  return match!;
}
const blocked = (element: HTMLElement) => element.getAttribute("aria-disabled") === "true";
function key(key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  byId("git-changes")!.dispatchEvent(event);
  return event;
}

it("keeps the painted page and blocks its rows until a delayed page arrives", async () => {
  let deliver!: (answer: ReturnType<typeof ready>) => void;
  query.mockResolvedValueOnce(ready("first", 1))
    .mockImplementationOnce(() => new Promise(resolve => { deliver = resolve; }));
  dispatch.mockImplementation(() => new Promise(() => {}));
  mount();
  await vi.waitFor(() => row("first"));
  byId("git-changes-next")!.click();
  expect(blocked(row("first"))).toBe(true);
  expect((byId("git-changes-previous") as HTMLButtonElement).disabled).toBe(true);
  row("first").click();
  expect(dispatch).not.toHaveBeenCalled();

  deliver(ready("second", 2));
  await vi.waitFor(() => row("second").click());
  expect(dispatch).toHaveBeenCalledWith({ JumpGitChange: { generation: 2, index: 25 } });
  expect(byId("git-changes-range")!.textContent).toBe("26–26 of 26");
});

it("announces refresh and failure with nonempty stale rows and clears errors on retry", async () => {
  query.mockResolvedValueOnce(ready("old", 1))
    .mockResolvedValueOnce(ready("old", 0, true))
    .mockRejectedValueOnce(new Error("query interrupted"))
    .mockResolvedValueOnce(ready("old", 2, false, "Git timed out"))
    .mockResolvedValueOnce(ready("unrepresentable", 3, false, null, false));
  mount();
  await vi.waitFor(() => row("old"));
  byId("git-changes-refresh")!.click();
  await vi.waitFor(() => expect(document.querySelector('[role="status"]')?.textContent).toMatch(/Refreshing/));
  expect(blocked(row("old"))).toBe(true);
  await vi.waitFor(() => expect(document.querySelector('[role="alert"]')?.textContent).toMatch(/query interrupted/));
  byId("git-changes-refresh")!.click();
  await vi.waitFor(() => expect(document.querySelector('[role="alert"]')?.textContent).toMatch(/Git timed out/));
  expect(blocked(row("old"))).toBe(true);
  byId("git-changes-refresh")!.click();
  expect(document.querySelector('[role="alert"]')).toBeNull();
  await vi.waitFor(() => expect(blocked(row("unrepresentable"))).toBe(true));
  expect(row("unrepresentable").title).toBe("This name cannot be opened on this system.");
  expect(document.querySelector('[role="alert"]')).toBeNull();
});

it("moves with the arrow keys and opens the highlighted file with Enter", async () => {
  query.mockResolvedValue(page([{ path: "a.txt" }, { path: "src/b.rs" }, { path: "c.md" }], 4, { total: 3 }));
  mount();
  await vi.waitFor(() => row("c.md"));
  key("ArrowDown");
  key("ArrowDown");
  key("ArrowDown");
  expect(row("c.md").getAttribute("aria-selected")).toBe("true");
  key("ArrowUp");
  expect(byId("git-changes-list")!.getAttribute("aria-activedescendant")).toBe("git-change-row-1");
  key("Enter");
  expect(dispatch).toHaveBeenCalledWith({ JumpGitChange: { generation: 4, index: 1 } });
});

it("pages with PageDown and refreshes with Ctrl+R instead of reloading the window", async () => {
  query.mockResolvedValueOnce(ready("first", 1)).mockResolvedValue(ready("second", 1));
  mount();
  await vi.waitFor(() => row("first"));
  key("PageDown");
  await vi.waitFor(() => row("second"));
  expect(query).toHaveBeenLastCalledWith({ GitChanges: { offset: 25, limit: 25 } });
  const reload = key("r", { ctrlKey: true });
  expect(reload.defaultPrevented).toBe(true);
  expect(dispatch).toHaveBeenCalledWith("RefreshGitChanges");
});

it("says each status in words and splits the name from its folder", async () => {
  query.mockResolvedValue(page([
    { path: "src/app/main.rs", staged: "R", unstaged: "M", original: "src/main.rs" },
    { path: "notes.txt", staged: "?", unstaged: "?" },
    { path: "lib.rs", staged: "U", unstaged: "U", conflict: true },
  ], 1, { total: 3 }));
  mount();
  await vi.waitFor(() => row("lib.rs"));
  expect(row("src/app/main.rs").getAttribute("aria-label"))
    .toBe("src/app/main.rs, renamed from src/main.rs. Staged: Renamed, Unstaged: Modified");
  expect(row("src/app/main.rs").querySelector(".git-changes__name")!.textContent).toBe("main.rs");
  expect(row("src/app/main.rs").querySelector(".git-changes__folder")!.textContent).toBe("src/app/");
  expect(row("lib.rs").textContent).toContain("Conflict");
  expect(rowLabel({ path: "x", staged: ".", unstaged: "D", conflict: false, can_jump: true }))
    .toBe("x. Staged: no change, Unstaged: Deleted");
  expect(markerLabel("Unstaged", "?")).toBe("Unstaged: Untracked");
  expect(byId("git-changes-branch")!.textContent).toBe("main");
});

it("explains the empty, disabled and unavailable states", async () => {
  query.mockResolvedValueOnce(page([], 1, { total: 0 }));
  mount();
  await vi.waitFor(() => expect(byId("git-changes-clean")!.textContent).toBe("Working tree is clean."));
  expect(byId("git-changes-range")).toBeNull();
  dispose?.();

  query.mockResolvedValueOnce({ GitChanges: "Disabled" });
  mount();
  await vi.waitFor(() => expect(byId("git-changes-disabled")!.textContent).toMatch(/Settings → Version control/));
  dispose?.();

  query.mockResolvedValueOnce({ GitChanges: { Unavailable: "git exited with status 128" } });
  mount();
  await vi.waitFor(() => expect(byId("git-changes-unavailable")!.textContent).toMatch(/status 128/));
});

it("keeps Refresh steadily disabled without flickering across pending polls", async () => {
  vi.useFakeTimers();
  try {
    query
      .mockResolvedValueOnce({ GitChanges: "Pending" })
      .mockResolvedValueOnce({ GitChanges: "Pending" })
      .mockResolvedValueOnce({ GitChanges: "Pending" })
      .mockResolvedValueOnce(ready("done.rs", 1));
    mount();

    const refreshBtn = byId("git-changes-refresh") as HTMLButtonElement;
    const states: boolean[] = [refreshBtn.disabled];
    const observer = new MutationObserver(() => states.push(refreshBtn.disabled));
    observer.observe(refreshBtn, { attributes: true, attributeFilter: ["disabled"] });

    await vi.advanceTimersByTimeAsync(250);
    expect(refreshBtn.disabled).toBe(true);
    expect(states).toEqual([true]);

    await vi.advanceTimersByTimeAsync(150);
    observer.disconnect();
    expect(refreshBtn.disabled).toBe(false);
    expect(states).toEqual([true, false]);
  } finally {
    vi.useRealTimers();
  }
});

it("does not flicker buttons or recreate rows across identical refresh polls", async () => {
  vi.useFakeTimers();
  try {
    query
      .mockResolvedValueOnce(page([{ path: "a.rs" }], 1, { total: 60 }))
      .mockResolvedValueOnce(page([{ path: "a.rs" }], 0, { total: 60, refreshing: true }))
      .mockResolvedValueOnce(page([{ path: "a.rs" }], 0, { total: 60, refreshing: true }))
      .mockResolvedValueOnce(page([{ path: "a.rs" }], 0, { total: 60, refreshing: true }))
      .mockResolvedValueOnce(page([{ path: "a.rs" }], 2, { total: 60, refreshing: false }));
    mount();
    await vi.advanceTimersByTimeAsync(10);

    const refreshBtn = byId("git-changes-refresh") as HTMLButtonElement;
    const nextBtn = byId("git-changes-next") as HTMLButtonElement;
    expect(refreshBtn.disabled).toBe(false);
    expect(nextBtn.disabled).toBe(false);

    refreshBtn.click();
    await vi.advanceTimersByTimeAsync(10);
    expect(refreshBtn.disabled).toBe(true);

    const rowNodeDuringRefresh = row("a.rs");
    const refreshTransitions: boolean[] = [];
    const nextTransitions: boolean[] = [];
    const refreshObserver = new MutationObserver(() => refreshTransitions.push(refreshBtn.disabled));
    const nextObserver = new MutationObserver(() => nextTransitions.push(nextBtn.disabled));
    refreshObserver.observe(refreshBtn, { attributes: true, attributeFilter: ["disabled"] });
    nextObserver.observe(nextBtn, { attributes: true, attributeFilter: ["disabled"] });

    await vi.advanceTimersByTimeAsync(250);
    expect(refreshTransitions).toEqual([]);
    expect(nextTransitions).toEqual([]);
    expect(row("a.rs")).toBe(rowNodeDuringRefresh);

    await vi.advanceTimersByTimeAsync(150);
    refreshObserver.disconnect();
    nextObserver.disconnect();
    expect(refreshBtn.disabled).toBe(false);
    expect(refreshTransitions).toEqual([false]);
    expect(nextTransitions).toEqual([]);
  } finally {
    vi.useRealTimers();
  }
});

it("F3 compares the unstaged edits and Shift+F3 the staged ones (git-quick-view-diff)", async () => {
  query.mockResolvedValue(page([{ path: "a.txt", staged: "M", unstaged: "M" }], 7, { total: 1 }));
  const onDiff = vi.fn();
  mount(onDiff);
  await vi.waitFor(() => row("a.txt"));
  key("F3");
  await vi.waitFor(() => expect(onDiff).toHaveBeenCalledTimes(1));
  expect(dispatch).toHaveBeenLastCalledWith({ DiffGitChange: { generation: 7, index: 0, kind: "unstaged" } });
  key("F3", { shiftKey: true });
  await vi.waitFor(() => expect(onDiff).toHaveBeenCalledTimes(2));
  expect(dispatch).toHaveBeenLastCalledWith({ DiffGitChange: { generation: 7, index: 0, kind: "staged" } });
});

it("picks the staged diff for a row whose edits are all staged", () => {
  const row = { path: "a", original: null, staged: "A", unstaged: ".", conflict: false, can_jump: true };
  expect(diffKind(row, false)).toBe("staged");
  expect(diffKind(row, true)).toBe("unstaged");
  expect(diffKind({ ...row, staged: "?", unstaged: "?" }, false)).toBe("unstaged");
});
