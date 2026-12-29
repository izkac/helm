/** @vitest-environment jsdom */
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { GitHistoryOverlay } from "./GitHistoryOverlay";

const { query, dispatch } = vi.hoisted(() => ({ query: vi.fn(), dispatch: vi.fn() }));
vi.mock("../api", () => ({ query }));
vi.mock("../coreCommandGateway", () => ({ coreCommands: { dispatch } }));

let dispose: (() => void) | undefined;
beforeEach(() => {
  query.mockReset();
  dispatch.mockReset().mockResolvedValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  Element.prototype.scrollIntoView = () => {};
});
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

const commit = (oid: string, summary: string, path = "new.txt", parent_path = path) =>
  ({ oid: oid.repeat(40), parent: null, author: "Ana", time: 1_700_000_000, summary, path, parent_path });
function answers(history: unknown, blame: unknown = "Idle") {
  query.mockImplementation(async (request: unknown) =>
    request === "GitBlame" ? { GitBlame: blame } : { GitFileHistory: history });
}
const ready = { Ready: {
  file: "new.txt", generation: 4, total: 2, has_more: false, loading: false, error: null,
  commits: [commit("a", "rename", "new.txt", "old.txt"), commit("b", "create", "old.txt")],
} };
const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);
function key(key: string, init: KeyboardEventInit = {}) {
  byId("git-history")!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }));
}

it("lists commits with their paths; Enter views and F3 compares the highlighted one", async () => {
  answers(ready);
  const onViewer = vi.fn();
  const onDiff = vi.fn();
  dispose = render(() => GitHistoryOverlay({ onClose: () => {}, onViewer, onDiff }), document.body);
  await vi.waitFor(() => expect(byId("git-history-row-1")).not.toBeNull());
  expect(byId("git-history-row-0")!.textContent).toContain("new.txt ← old.txt");
  expect(dispatch).not.toHaveBeenCalledWith(expect.objectContaining({ OpenGitFileHistory: expect.anything() }));

  key("ArrowDown");
  key("Enter");
  await vi.waitFor(() => expect(onViewer).toHaveBeenCalled());
  expect(dispatch).toHaveBeenCalledWith({ ViewGitHistoryCommit: { generation: 4, index: 1 } });
  key("F3");
  await vi.waitFor(() => expect(onDiff).toHaveBeenCalled());
  expect(dispatch).toHaveBeenCalledWith({ DiffGitHistoryCommit: { generation: 4, index: 1 } });
});

it("runs blame only when asked, for 40 lines, and shows who changed each line", async () => {
  answers(ready);
  dispose = render(() => GitHistoryOverlay({ onClose: () => {}, onViewer: () => {}, onDiff: () => {} }), document.body);
  await vi.waitFor(() => expect(byId("git-history-row-0")).not.toBeNull());
  expect(dispatch).not.toHaveBeenCalledWith(expect.objectContaining({ BlameGitFile: expect.anything() }));

  answers(ready, { Ready: { file: "new.txt", start: 1, end: 40, lines: [
    { line: 1, oid: "a".repeat(40), author: "Ana", time: 1_700_000_000, summary: "rename" },
    { line: 2, oid: "0".repeat(40), author: "Not Committed Yet", time: 1_700_000_000, summary: "" },
  ] } });
  byId("git-blame-run")!.click();
  await vi.waitFor(() => expect(byId("git-blame-lines")?.textContent).toContain("Not committed"));
  expect(dispatch).toHaveBeenCalledWith({ BlameGitFile: { path: null, start: 1, end: 40 } });
});

it("loads the next page of commits when paging past the last one", async () => {
  answers({ Ready: { ...ready.Ready, total: 50, has_more: true,
    commits: Array.from({ length: 50 }, (_, index) => commit("c", `commit ${index}`)) } });
  dispose = render(() => GitHistoryOverlay({ onClose: () => {}, onViewer: () => {}, onDiff: () => {} }), document.body);
  await vi.waitFor(() => expect(byId("git-history-row-49")).not.toBeNull());
  key("PageDown");
  await vi.waitFor(() => expect(dispatch).toHaveBeenCalledWith("LoadMoreGitFileHistory"));
  await vi.waitFor(() => expect(query).toHaveBeenCalledWith({ GitFileHistory: { offset: 50, limit: 50 } }));
});

// git-quick-view-diff group 3 review: loading more keeps the current page
// painted, and Enter on the next page names the commit's absolute index.
it("keeps the page on screen while more commits load", async () => {
  const first = { Ready: { ...ready.Ready, total: 50, has_more: true,
    commits: Array.from({ length: 50 }, (_, index) => commit("c", `commit ${index}`)) } };
  answers(first);
  dispose = render(() => GitHistoryOverlay({ onClose: () => {}, onViewer: () => {}, onDiff: () => {} }), document.body);
  await vi.waitFor(() => expect(byId("git-history-row-49")).not.toBeNull());

  answers({ Ready: { ...first.Ready, commits: [], loading: true } });
  key("PageDown");
  await vi.waitFor(() => expect(query).toHaveBeenCalledWith({ GitFileHistory: { offset: 50, limit: 50 } }));
  await new Promise((resolve) => setTimeout(resolve, 20));
  expect(byId("git-history-row-49")).not.toBeNull();
  expect(byId("git-history-range")!.textContent).toBe("1–50 of 50+");

  answers({ Ready: { ...first.Ready, total: 51, has_more: false, commits: [commit("d", "oldest")] } });
  await vi.waitFor(() => expect(byId("git-history-range")!.textContent).toBe("51–51 of 51"));
  key("Enter");
  await vi.waitFor(() => expect(dispatch).toHaveBeenCalledWith({ ViewGitHistoryCommit: { generation: 4, index: 50 } }));
});

it("offers blame only once the history is ready", async () => {
  answers("Disabled");
  dispose = render(() => GitHistoryOverlay({ onClose: () => {}, onViewer: () => {}, onDiff: () => {} }), document.body);
  await vi.waitFor(() => expect(byId("git-history-disabled")).not.toBeNull());
  expect(byId("git-blame-run")).toBeNull();
});
