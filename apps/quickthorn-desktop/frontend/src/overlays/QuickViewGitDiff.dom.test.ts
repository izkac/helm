/** @vitest-environment jsdom */
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { QuickViewGitDiff } from "./QuickViewGitDiff";

const { query, dispatch } = vi.hoisted(() => ({ query: vi.fn(), dispatch: vi.fn() }));
vi.mock("../api", () => ({ query }));
vi.mock("../coreCommandGateway", () => ({ dispatch }));

let dispose: (() => void) | undefined;
beforeEach(() => {
  query.mockReset();
  dispatch.mockReset().mockResolvedValue(null);
});
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

const window = {
  session: 5, left: "/repo/a.txt", right: "/repo/a.txt", status: "ready", mode: "text",
  bytes_read: [4, 4], total_rows: 1, hunk_count: 1, window_pending: false,
  labels: ["Staged: a.txt", "On disk: a.txt"],
  window: { kind: "text", rows: [{ left: { number: 1, text: "old" }, right: { number: 1, text: "new" }, hunk: 0 }] },
};
const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);

it("offers the file's diffs, shows the chosen one and hides the preview body", async () => {
  query.mockResolvedValue({ QuickViewGitDiff: { kind: null, available: ["staged", "unstaged"], window: null } });
  const shown = vi.fn();
  dispose = render(() => QuickViewGitDiff({ revision: 0, gitRevision: "", onShown: shown }), document.body);
  await vi.waitFor(() => expect(byId("quick-view-git-unstaged")).not.toBeNull());
  expect(byId("quick-view-git-diff")).toBeNull();

  query.mockResolvedValue({ QuickViewGitDiff: { kind: "unstaged", available: ["staged", "unstaged"], window } });
  byId("quick-view-git-unstaged")!.click();
  await vi.waitFor(() => expect(byId("quick-view-git-diff")?.textContent).toContain("new"));
  expect(dispatch).toHaveBeenCalledWith({ SetQuickViewGitDiff: { kind: "unstaged" } });
  expect(byId("quick-view-git-diff")!.textContent).toContain("On disk: a.txt");
  expect(shown).toHaveBeenLastCalledWith(true);
  expect(byId("quick-view-git-unstaged")!.getAttribute("aria-pressed")).toBe("true");
});

it("stays out of the way on a file without Git changes and re-reads after a cursor move", async () => {
  query.mockResolvedValue({ QuickViewGitDiff: { kind: "unstaged", available: [], window: null } });
  const [revision, setRevision] = createSignal(0);
  const shown = vi.fn();
  dispose = render(() => QuickViewGitDiff({ get revision() { return revision(); }, gitRevision: "", onShown: shown }), document.body);
  await vi.waitFor(() => expect(query).toHaveBeenCalledTimes(1));
  expect(byId("quick-view-git")).toBeNull();
  expect(shown).toHaveBeenLastCalledWith(false);
  setRevision(1);
  await vi.waitFor(() => expect(query).toHaveBeenCalledTimes(2));
});

// git-quick-view-diff group 3 review: a Git scan that lands, or Git switched
// off in Settings, must re-read the diff mode without a cursor move.
it("re-reads when a Git scan lands or Git is switched off", async () => {
  query.mockResolvedValue({ QuickViewGitDiff: { kind: null, available: [], window: null } });
  const [git, setGit] = createSignal("true:0");
  const shown = vi.fn();
  dispose = render(() => QuickViewGitDiff({ revision: 0, get gitRevision() { return git(); }, onShown: shown }), document.body);
  await vi.waitFor(() => expect(query).toHaveBeenCalledTimes(1));
  expect(byId("quick-view-git")).toBeNull();

  query.mockResolvedValue({ QuickViewGitDiff: { kind: "unstaged", available: ["unstaged"], window } });
  setGit("true:1");
  await vi.waitFor(() => expect(byId("quick-view-git-diff")).not.toBeNull());
  expect(shown).toHaveBeenLastCalledWith(true);

  query.mockResolvedValue({ QuickViewGitDiff: { kind: null, available: [], window: null } });
  setGit("false:1");
  await vi.waitFor(() => expect(byId("quick-view-git")).toBeNull());
  expect(shown).toHaveBeenLastCalledWith(false);
});

it("drops a late answer for the previous cursor file", async () => {
  let late: (value: unknown) => void = () => {};
  query.mockReturnValueOnce(new Promise((resolve) => { late = resolve; }));
  query.mockResolvedValue({ QuickViewGitDiff: { kind: "unstaged", available: [], window: null } });
  const [revision, setRevision] = createSignal(0);
  const shown = vi.fn();
  dispose = render(() => QuickViewGitDiff({ get revision() { return revision(); }, gitRevision: "", onShown: shown }), document.body);
  setRevision(1);
  await vi.waitFor(() => expect(shown).toHaveBeenLastCalledWith(false));
  late({ QuickViewGitDiff: { kind: "unstaged", available: ["unstaged"], window } });
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(byId("quick-view-git")).toBeNull();
  expect(shown).not.toHaveBeenCalledWith(true);
});
