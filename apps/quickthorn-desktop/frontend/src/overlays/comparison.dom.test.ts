/** @vitest-environment jsdom */
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { query } from "../api";
import { applyReviewedSync, execute, executeComparisonControl } from "../coreCommandGateway";
import type { Event as CoreEvent } from "../generated/api";
import { ComparisonOverlay } from "./ComparisonOverlay";
import { shellOverlayForCommand } from "./routing";

vi.mock("../api", () => ({ query: vi.fn() }));
vi.mock("../coreCommandGateway", () => ({ execute: vi.fn(), applyReviewedSync: vi.fn(), executeComparisonControl: vi.fn() }));

const events = vi.hoisted(() => ({ notify: (_event: { payload: CoreEvent }) => {} }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_channel, callback) => { events.notify = callback; return () => {}; }),
}));

beforeEach(() => {
  vi.mocked(executeComparisonControl).mockResolvedValue(null);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
});

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  vi.resetAllMocks();
});

function mount(kind: "diff" | "sync", onClose = () => {}) {
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => ComparisonOverlay({ kind, onClose }), host);
  const button = (label: string) =>
    [...host.querySelectorAll("button")].find((node) => node.textContent === label);
  return { host, button };
}

it("routes file comparison to aligned rows, jumps to a hunk and retries a failed hex window", async () => {
  expect(shellOverlayForCommand("compare.files")).toBe("diff");
  const text = {
    session: 11, left: "/before", right: "/after", status: "ready", mode: "text",
    bytes_read: [10, 10], total_rows: 100, next_hunk: 47,
    window: { kind: "text", rows: [{ left: { number: 1, text: "old line" }, right: { number: 2, text: "new line" }, hunk: 0 }] },
  };
  vi.mocked(query).mockResolvedValue({ DiffWindow: text } as never);
  const { host, button } = mount("diff");
  await vi.waitFor(() => expect(host.textContent).toContain("new line"));
  expect(host.textContent).toContain("old line");
  button("Next change")!.click();
  await vi.waitFor(() => expect(query).toHaveBeenLastCalledWith({ DiffWindow: { offset: 47, len: 32 } }));

  vi.mocked(query).mockResolvedValueOnce({ DiffWindow: {
    ...text, mode: "binary", window: null, error: { reason: "Read interrupted" },
  } } as never);
  events.notify({ payload: { DiffChanged: { session: 11 } } });
  await vi.waitFor(() => expect(host.textContent).toContain("Read interrupted"));
  vi.mocked(query).mockResolvedValue({ DiffWindow: {
    ...text, mode: "binary", window: { kind: "binary", rows: [{ offset: 32, left: [0, 255], right: [0, 16], different_offsets: [33] }] },
  } } as never);
  button("Retry window")!.click();
  await vi.waitFor(() => expect(host.textContent).toContain("ff"));
  expect(host.textContent).toContain("10");
});

it("invalidates a reviewed sync preview on selection changes and applies only the newly reviewed digest", async () => {
  expect(shellOverlayForCommand("sync.start")).toBe("sync");
  expect(shellOverlayForCommand("sync.apply")).toBeNull();
  const scan = {
    session: 21, left: "/left", right: "/right", status: "ready", observed_entries: [2, 0],
    bytes_read: [0, 0], unreadable: 0, offset: 0, total_rows: 2, counts: { all: 2, different: 2, issues: 0 }, plan_status: "idle", completed_jobs: 0,
    rows: ["a.txt", "b.txt"].map(relative_path => ({ relative_path, classification: "left_only", action: "copy_left_to_right",
      kinds: ["file", null], mtimes: [42, null], size_bytes: [6, null] })),
  };
  const preview = (plan_digest: string) => ({ ...scan, plan_status: "previewed", preview: {
    plan_digest, copy_count: 2, overwrite_count: 0, delete_count: 2, permanent_delete_count: 1,
    create_directories: 0, known_bytes: 12, skipped_unreadable: 0, deletions_blocked: false,
  } });
  vi.mocked(query).mockResolvedValue({ SyncWindow: scan } as never);
  const { host, button } = mount("sync");
  await vi.waitFor(() => expect(host.querySelector('[aria-label="Left: a.txt"]')).toBeTruthy());
  expect(button("Approve and apply")).toBeUndefined();
  vi.mocked(query).mockResolvedValue({ SyncWindow: preview("first") } as never);
  button("Preview plan")!.click();
  await vi.waitFor(() => expect(button("Approve and apply")?.disabled).toBe(false));
  expect(host.textContent).toContain("Permanently delete 1");
  expect(host.textContent).toContain("Move to Trash 1");
  host.querySelector<HTMLButtonElement>('[aria-label="Left: b.txt"]')!.click();
  expect(button("Approve and apply")).toBeUndefined();
  const edited = { ...scan, rows: [scan.rows[0], { ...scan.rows[1], action: "skip" }] };
  vi.mocked(query).mockResolvedValue({ SyncWindow: edited } as never);
  const action = host.querySelector<HTMLSelectElement>('[aria-label="Action for b.txt"]')!;
  action.value = "skip";
  action.dispatchEvent(new Event("change", { bubbles: true }));
  await vi.waitFor(() => expect(executeComparisonControl).toHaveBeenLastCalledWith(21, "sync.set_action", { relative_path: "b.txt", action: "skip" }));
  await vi.waitFor(() => expect(host.querySelector<HTMLSelectElement>('[aria-label="Action for b.txt"]')?.value).toBe("skip"));
  const reviewed = preview("reviewed");
  vi.mocked(query).mockResolvedValue({ SyncWindow: { ...reviewed, rows: edited.rows, preview: { ...reviewed.preview, copy_count: 1 } } } as never);
  button("Preview plan")!.click();
  await vi.waitFor(() => expect(button("Approve and apply")?.disabled).toBe(false));
  button("Approve and apply")!.click();
  await vi.waitFor(() => expect(applyReviewedSync).toHaveBeenLastCalledWith(21, "reviewed"));
});

const paired = {
  session: 8, left: "/work", right: "/backup", status: "ready", observed_entries: [32, 12],
  bytes_read: [0, 0], unreadable: 1, offset: 0, total_rows: 70, plan_status: "idle", completed_jobs: 0,
  counts: { all: 70, different: 6, issues: 1 },
  rows: [
    { relative_path: "docs/a", classification: "right_newer", action: "copy_left_to_right",
      kinds: ["file", "file"], mtimes: [500, 600], size_bytes: [1024, 17] },
    { relative_path: "b", classification: "right_only", action: "copy_right_to_left",
      kinds: [null, "file"], mtimes: [null, 100], size_bytes: [null, 0] },
    { relative_path: "c", classification: "unreadable", issue: "Permission denied", action: "skip",
      kinds: [null, null], mtimes: [null, null], size_bytes: [null, null] },
  ],
};

it("shows preview checks and opens the requested review after browsing during preparation", async () => {
  vi.mocked(query).mockResolvedValue({ SyncWindow: paired } as never);
  const { host, button } = mount("sync");
  await vi.waitFor(() => expect(button("Preview plan")?.disabled).toBe(false));
  const pending = { ...paired, plan_status: "preparing" };
  vi.mocked(query).mockResolvedValue({ SyncWindow: pending } as never);
  button("Preview plan")!.click();
  await vi.waitFor(() => expect(host.textContent).toContain("Preparing sync plan"));
  expect(host.textContent).not.toContain("jobs completed");
  expect(host.querySelector("progress")?.hasAttribute("value")).toBe(false);
  vi.mocked(query).mockResolvedValue({ SyncWindow: { ...pending, plan_progress: {
    checked_actions: 2, copy_count: 3, overwrite_count: 1, create_directories: 1, delete_count: 1,
  } } } as never);
  events.notify({ payload: { SyncChanged: { session: paired.session } } });
  await vi.waitFor(() => expect(host.querySelector("progress")?.value).toBe(2));
  expect(host.querySelector("progress")?.max).toBe(6);
  expect(host.textContent).toContain("Copy 3");
  expect(button("Approve and apply")).toBeUndefined();
  host.querySelector<HTMLButtonElement>('[aria-label="Right: docs/a"]')!.click();
  host.querySelector<HTMLButtonElement>('[aria-label="Different"]')!.click();
  vi.mocked(query).mockResolvedValue({ SyncWindow: { ...paired, plan_status: "previewed", preview: {
    plan_digest: "complete", copy_count: 3, overwrite_count: 1, create_directories: 1,
    delete_count: 1, permanent_delete_count: 1, known_bytes: 4096, skipped_unreadable: 1,
  } } } as never);
  events.notify({ payload: { SyncChanged: { session: paired.session } } });
  await vi.waitFor(() => expect(button("Approve and apply")?.disabled).toBe(false));
  expect(host.querySelector("progress")).toBeNull();
  expect(applyReviewedSync).not.toHaveBeenCalled();
});

it("aligns paired observations around a constrained action and identifies a newer destination", async () => {
  vi.mocked(query).mockResolvedValue({ SyncWindow: paired } as never);
  const { host } = mount("sync");
  await vi.waitFor(() => expect(host.textContent).toContain("Right newer"));
  const cells = host.querySelectorAll(".comparison-sync tbody tr:first-child td");
  expect(cells[0]!.textContent).toContain("1.0 KB");
  expect(cells[1]!.textContent).toContain("Overwrites newer");
  expect(cells[2]!.textContent).toContain("17 B");
  expect(host.textContent).toContain("Not on left");
  expect(host.textContent).toContain("0 B");
  expect(host.textContent).toContain("Permission denied");
  const choices = host.querySelector<HTMLSelectElement>('[aria-label="Action for b"]')!;
  expect([...choices.options].map(option => option.value)).toEqual(["automatic", "copy_right_to_left", "skip"]);
  expect(host.querySelector('[aria-label="Action for c"]')).toBeNull();
  host.querySelector<HTMLButtonElement>('[aria-label="Right: docs/a"]')!.click();
  expect(host.textContent).toContain("Overwrite the newer file on the right");
  vi.mocked(query).mockResolvedValue({ SyncWindow: { ...paired, total_rows: 1, rows: [paired.rows[2]] } } as never);
  host.querySelector<HTMLButtonElement>('[aria-label="Issues"]')!.click();
  await vi.waitFor(() => expect(query).toHaveBeenLastCalledWith({ SyncWindow: { offset: 0, len: 96, show: "issues" } }));
  await vi.waitFor(() => expect(host.textContent).not.toContain("docs/a"));
  expect(host.textContent).toContain("Permission denied");
});

it("explains a truncated scan and blocks changes while retaining navigation", async () => {
  vi.mocked(query).mockResolvedValue({ SyncWindow: { ...paired, status: "truncated" } } as never);
  const { host, button } = mount("sync");
  await vi.waitFor(() => expect(host.textContent).toContain("Incomplete comparison"));
  expect(button("Preview plan")?.disabled).toBe(true);
  expect(host.querySelector(".comparison-sync select")).toBeNull();
  expect(button("Next page")).toBeUndefined();
  expect(button("Previous page")).toBeUndefined();
});

it("keeps a bounded scroll window, ignores stale replies and finds remote issues", async () => {
  const total = 1_000_000;
  const result = (offset: number, issues = false) => ({ SyncWindow: {
    ...paired, offset, total_rows: issues ? 1 : total, counts: { all: total, different: total, issues: 1 },
    rows: issues ? [paired.rows[2]] : Array.from({ length: 96 }, (_, i) =>
      ({ ...paired.rows[0], relative_path: "file-" + (offset + i) })),
  } });
  let release!: () => void;
  vi.mocked(query).mockResolvedValueOnce(result(0) as never)
    .mockImplementationOnce(() => new Promise(resolve => { release = () => resolve(result(total - 96) as never); }))
    .mockResolvedValueOnce(result(0, true) as never);
  const { host } = mount("sync");
  await vi.waitFor(() => expect(host.textContent).toContain("file-0"));
  const list = host.querySelector<HTMLElement>(".comparison-window")!;
  Object.defineProperty(list, "clientHeight", { value: 520 });
  list.scrollTop = 90;
  list.dispatchEvent(new Event("scroll"));
  expect(query).toHaveBeenCalledTimes(1);
  list.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
  await vi.waitFor(() => expect(query).toHaveBeenLastCalledWith({ SyncWindow: { offset: total - 96, len: 96, show: "all" } }));
  expect(host.querySelectorAll(".sync-file").length).toBeLessThanOrEqual(192);
  host.querySelector<HTMLButtonElement>('[aria-label="Issues"]')!.click();
  release();
  await vi.waitFor(() => expect(host.textContent).toContain("Permission denied"));
  expect(host.textContent).not.toContain("file-999999");
  expect(list.scrollTop).toBe(0);
  expect(query).toHaveBeenLastCalledWith({ SyncWindow: { offset: 0, len: 96, show: "issues" } });
});

it("keeps the distinguishing end of a long path and restores keyboard focus after an override", async () => {
  const path = "reports/long-project-folder/archive-2026-monthly-export-count.final";
  const row = { ...paired.rows[0], relative_path: path };
  vi.mocked(query).mockResolvedValue({ SyncWindow: { ...paired, rows: [row] } } as never);
  const { host } = mount("sync");
  await vi.waitFor(() => expect(host.querySelector(".sync-name-end")?.textContent).toMatch(/count\.final$/));
  const action = host.querySelector<HTMLSelectElement>(".sync-choice select")!;
  action.focus();
  vi.mocked(query).mockResolvedValue({ SyncWindow: { ...paired, rows: [{ ...row, action: "skip" }] } } as never);
  action.value = "skip";
  action.dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(host.querySelector<HTMLSelectElement>(".sync-choice select")?.value).toBe("skip"));
  expect(document.activeElement).toBe(host.querySelector(".sync-choice select"));
  expect(host.querySelector(".sync-detail")?.textContent).toContain(path);
});

it("requires a fresh comparison after changing direction or content settings", async () => {
  vi.mocked(query).mockResolvedValue({ SyncWindow: paired } as never);
  const { host, button } = mount("sync");
  await vi.waitFor(() => expect(host.textContent).toContain("docs/a"));
  for (const label of ["Sync mode", "Compare by"]) {
    const select = host.querySelector<HTMLSelectElement>(`[aria-label="${label}"]`)!;
    select.selectedIndex = 1;
    select.dispatchEvent(new Event("change"));
  }
  expect(host.textContent).toContain("delete right-only");
  expect(button("Preview plan")?.disabled).toBe(true);
  button("Compare")!.click();
  await vi.waitFor(() => expect(execute).toHaveBeenCalledWith("sync.start", {
    asymmetric: true, by_content: true, left: "/work", right: "/backup", subdirs: true,
  }));
});

it("restarts diff options on the displayed session", async () => {
  vi.mocked(execute).mockResolvedValue(null);
  vi.mocked(query).mockResolvedValue({ DiffWindow: {
    session: 12, left: "/bad\uFFFD.txt", right: "/other.txt", status: "ready", mode: "text",
    bytes_read: [4, 5], total_rows: 0, window: { kind: "text", rows: [] },
  } } as never);
  const { host } = mount("diff");
  await vi.waitFor(() => expect(host.textContent).toContain("/bad\uFFFD.txt"));
  const ignoreCase = [...host.querySelectorAll("label")]
    .find((label) => label.textContent?.includes("Ignore case"))!.querySelector("input")!;
  ignoreCase.click();
  await vi.waitFor(() => expect(execute).toHaveBeenLastCalledWith("compare.files", {
    session: 12, ignore_whitespace: false, ignore_case: true, text_limit_bytes: undefined,
  }));
});


it("cancels a live comparison on Escape and does not act on a replacement session", async () => {
  const inFlight = { session: 30, left: "/left", right: "/right", status: "comparing",
    bytes_read: [2, 3], window_pending: false };
  vi.mocked(query).mockResolvedValue({ DiffWindow: inFlight } as never);
  const close = vi.fn();
  const first = mount("diff", close);
  const dialog = first.host.querySelector("dialog")!;
  await vi.waitFor(() => expect(dialog.textContent).toContain("bytes read"));
  expect(document.activeElement?.tagName).toBe("H2");
  dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
  expect(executeComparisonControl).toHaveBeenCalledWith(30, "compare.cancel");
  expect(close).toHaveBeenCalledOnce();
  dispose?.();

  vi.mocked(executeComparisonControl).mockClear();
  const replacement = mount("diff", close);
  await vi.waitFor(() => expect(replacement.host.textContent).toContain("bytes read"));
  vi.mocked(query).mockResolvedValue({ DiffWindow: { ...inFlight, session: 31 } } as never);
  events.notify({ payload: { DiffChanged: { session: 31 } } });
  await vi.waitFor(() => expect(replacement.host.textContent).toContain("comparison was replaced"));
  replacement.button("Close")!.click();
  expect(executeComparisonControl).not.toHaveBeenCalled();
});

it("names Git comparison sides by their labels (git-quick-view-diff)", async () => {
  expect(shellOverlayForCommand("git.file_history")).toBe("git-history");
  vi.mocked(query).mockResolvedValue({ DiffWindow: {
    session: 3, left: "/repo/a.txt", right: "/repo/a.txt", status: "ready", mode: "text",
    bytes_read: [4, 4], total_rows: 1, labels: ["Staged: a.txt", "On disk: a.txt"],
    window: { kind: "text", rows: [{ left: { number: 1, text: "old" }, right: { number: 1, text: "new" }, hunk: 0 }] },
  } } as never);
  const { host } = mount("diff");
  await vi.waitFor(() => expect(host.querySelector('[data-testid="comparison-roots"]')?.textContent).toBe("Staged: a.txtOn disk: a.txt"));
});
