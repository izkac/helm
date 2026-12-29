/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { ManagedFolderGroup, ManagedFolderReport, ManagedPlanWindow, Query } from "../generated/api";
import { ManagedFoldersOverlay } from "./ManagedFoldersOverlay";

const { query, execute } = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query }));
vi.mock("../coreCommandGateway", () => ({ execute }));

let dispose: (() => void) | undefined;
const pageSize = 25;
const defaultView = { sort: "size", descending: true, filter: "" };
const folder: ManagedFolderReport = {
  path: "/managed/expired",
  kind: "scratch",
  producer: "forge",
  ageSeconds: 86400 * 12,
  retainUntil: "2026-10-12T00:00:00Z",
  size: { state: "known", bytes: 2048 },
  pins: [],
  state: "bound",
  reasons: ["keep time elapsed"],
};

function report(group: ManagedFolderGroup, offset: number, pinned = false) {
  return { ManagedReportWindow: {
    offset, total: group === "reclaimable" ? pageSize + 1 : 1,
    counts: { reclaimable: pageSize + 1, active: 1, blocked: 1 }, issues: [], pending: false,
    rows: [{ root: "managed", group, folder: {
      ...folder,
      path: offset ? "/managed/later-page" : folder.path,
      pins: pinned ? ["user"] : [],
    } }],
  } };
}

const plan: Extract<ManagedPlanWindow, { state: "ready" }> = {
  state: "ready", planId: "reviewed-original", expires: "2100-01-01T00:00:00Z",
  bytes: 2048, keepCount: 1, quarantineCount: 1, reportOnlyCount: 0,
  offset: 0, total: pageSize + 1,
  rows: [{ path: "/managed/recent", root: "managed", verdict: "keep",
    reasons: ["still within its keep time"], checks: {} }],
};

function mount() {
  const callbacks = { onClose: vi.fn(), onOpenFolder: vi.fn(), onOperations: vi.fn() };
  dispose = render(() => createComponent(ManagedFoldersOverlay, callbacks), document.body);
  return callbacks;
}

function button(name: string) {
  const result = Array.from(document.querySelectorAll("button")).find(node => node.textContent?.trim() === name);
  expect(result, name).toBeDefined();
  return result!;
}

function key(name: string) {
  const list = document.querySelector('[role="listbox"]');
  expect(list).not.toBeNull();
  const event = new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true });
  list!.dispatchEvent(event);
  expect(event.defaultPrevented).toBe(true);
}

function textOnScreen() {
  return document.querySelector("dialog")?.textContent;
}

beforeEach(() => {
  query.mockReset().mockImplementation(async (request: Query) => {
    if (request === "ManagedMutation") return { ManagedMutation: { state: "idle" } };
    if (typeof request === "object" && "ManagedReportWindow" in request) {
      const { group, offset } = request.ManagedReportWindow;
      return report(group ?? "reclaimable", offset ?? 0);
    }
    throw new Error("Unexpected query");
  });
  execute.mockReset().mockResolvedValue(null);
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value: () => {} });
  Object.defineProperty(HTMLElement.prototype, "scrollIntoView", { configurable: true, value: () => {} });
});

afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

it("loads one bounded report page, keeps native actions on the selected folder and switches groups", async () => {
  const callbacks = mount();
  await vi.waitFor(() => expect(textOnScreen()).toContain("keep time elapsed"));
  expect(button("Worktrees 0").disabled).toBe(false);
  for (const detail of ["scratch", "forge", "12 days", "2.0 KB", "Keep until"]) {
    expect(textOnScreen()).toContain(detail);
  }
  expect(document.activeElement).toBe(document.querySelector('[role="listbox"]'));
  key("PageDown");
  await vi.waitFor(() => expect(textOnScreen()).toContain("later-page"));
  expect(textOnScreen()).not.toContain("expired");
  key("Enter");
  await vi.waitFor(() => expect(callbacks.onOpenFolder).toHaveBeenCalledOnce());
  expect(execute).toHaveBeenCalledExactlyOnceWith("managed.open", { path: "/managed/later-page" });
  button("Active 1").click();
  await vi.waitFor(() => expect(textOnScreen()).toContain("expired"));
  expect(query.mock.calls.filter(([request]) => request.ManagedReportWindow).map(([request]) => request.ManagedReportWindow))
    .toEqual([
      { group: "reclaimable", offset: 0, limit: pageSize, view: defaultView },
      { group: "reclaimable", offset: pageSize, limit: pageSize, view: defaultView },
      { group: "active", offset: 0, limit: pageSize, view: defaultView },
    ]);
});

it("compares measured sizes, keeps reasons in the inspector and shows the global estimate while filtering", async () => {
  query.mockImplementation(async (request: Query) => {
    if (request === "ManagedMutation") return { ManagedMutation: { state: "idle" } };
    const data = report("reclaimable", 0).ManagedReportWindow;
    return { ManagedReportWindow: { ...data,
      summary: {
        matching: { bytes: 4096, unknown: 1, largest: 4096, largestThree: 4096 },
        reclaimable: { bytes: 8192, unknown: 2 },
      },
      rows: [...data.rows, { group: "reclaimable", root: "managed",
        folder: { ...folder, path: "S:\\tmp\\second", size: { state: "pending" }, reasons: ["Scan incomplete"] } }],
    } };
  });
  mount();
  await vi.waitFor(() => expect(textOnScreen()).toContain("8.0 KB"));
  const options = document.querySelectorAll('[role="option"]');
  expect(options.item(0).textContent).not.toContain("keep time elapsed");
  expect(options.item(0).querySelector("meter")?.value).toBe(2048);
  expect(options.item(0).querySelector("meter")?.max).toBe(4096);
  expect(options.item(1).textContent).toContain("Unknown");
  expect(options.item(1).querySelector("meter")).toBeNull();
  expect(document.querySelector("aside")?.textContent).not.toContain("% of reclaimable space");
  key("ArrowDown");
  expect(document.querySelector("aside")?.textContent).toContain("Scan incomplete");
  expect(textOnScreen()).toContain("2 unknown");
  button("Age").click();
  const input = document.querySelector<HTMLInputElement>('input[type=search]')!;
  input.focus();
  input.value = "second";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await vi.waitFor(() => expect(query).toHaveBeenCalledWith({ ManagedReportWindow: {
    group: "reclaimable", offset: 0, limit: pageSize, view: { sort: "age", descending: true, filter: "second" },
  } }));
  expect(document.activeElement).toBe(input);
  expect(textOnScreen()).toContain("8.0 KB");
  key("Escape");
  expect(input.value).toBe("");
  expect(document.querySelector('[aria-label="Sort by Age, descending"]')).not.toBeNull();
  input.value = "second";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  button("Review Plan").click();
  expect(execute).toHaveBeenCalledWith("managed.plan", {});
});

it("pages on scroll without appending and discards a late page from a different group", async () => {
  let finishPage: (() => void) | undefined;
  query.mockImplementation(async (request: Query) => {
    if (request === "ManagedMutation") return { ManagedMutation: { state: "idle" } };
    if (typeof request !== "object" || !("ManagedReportWindow" in request)) throw new Error("Unexpected query");
    const { group, offset } = request.ManagedReportWindow;
    if (group === "reclaimable" && offset === pageSize) {
      return new Promise(resolve => { finishPage = () => resolve(report(group, offset)); });
    }
    return report(group ?? "reclaimable", offset ?? 0);
  });
  mount();
  await vi.waitFor(() => expect(textOnScreen()).toContain("expired"));
  const list = document.querySelector('[role="listbox"]')!;
  list.dispatchEvent(new WheelEvent("wheel", { deltaY: 32, bubbles: true }));
  await vi.waitFor(() => expect(finishPage).toBeDefined());
  expect(textOnScreen()).toContain("Loading managed folders");
  button("Active 1").click();
  await vi.waitFor(() => expect(textOnScreen()).toContain("expired"));
  finishPage?.();
  await Promise.resolve();
  await Promise.resolve();
  expect(textOnScreen()).not.toContain("later-page");
  expect(document.querySelectorAll('[role="option"]')).toHaveLength(1);
});

it("shows a folder's share only when the overall estimate is complete", async () => {
  const data = report("reclaimable", 0).ManagedReportWindow;
  const sizes = { bytes: 8192, largest: 4096, largestThree: 7168, unknown: 0 };
  query.mockImplementation(async (request: Query) => request === "ManagedMutation"
    ? { ManagedMutation: { state: "idle" } }
    : { ManagedReportWindow: { ...data, summary: { matching: sizes, reclaimable: sizes } } });
  mount();
  await vi.waitFor(() => expect(textOnScreen()).toContain("Largest 3 folders"));
  expect(textOnScreen()).toContain("7.0 KB");
  expect(document.querySelector("aside")?.textContent).toContain("25% of reclaimable space");
  button("Active 1").click();
  await vi.waitFor(() => expect(textOnScreen()).toContain("8.0 KB measured"));
  expect(textOnScreen()).not.toContain("Largest 3 folders");
});

it("offers an immediate undo for a keep without depending on the new selection", async () => {
  mount();
  await vi.waitFor(() => button("Keep folder"));
  button("Keep folder").click();
  await vi.waitFor(() => button("Undo"));
  button("Undo").click();
  await vi.waitFor(() => expect(execute.mock.calls).toEqual([
    ["managed.pin", { path: folder.path }],
    ["managed.unpin", { path: folder.path }],
  ]));
});

it("refreshes the report after keep and release commands", async () => {
  let pinned = false;
  query.mockImplementation(async (request: Query) => {
    if (request === "ManagedMutation") return { ManagedMutation: { state: "idle" } };
    if (typeof request !== "object" || !("ManagedReportWindow" in request)) throw new Error("Unexpected query");
    const group = request.ManagedReportWindow.group ?? "reclaimable";
    const result = report(group, 0, pinned).ManagedReportWindow;
    result.counts = { reclaimable: pinned ? 0 : 1, active: 0, blocked: pinned ? 1 : 0 };
    if (group !== (pinned ? "blocked" : "reclaimable")) {
      result.rows = [];
    }
    return { ManagedReportWindow: { ...result, total: result.rows.length } };
  });
  execute.mockImplementation(async (id: string) => { pinned = id === "managed.pin"; });
  mount();
  await vi.waitFor(() => expect(button("Keep folder").disabled).toBe(false));
  button("Keep folder").click();
  await vi.waitFor(() => button("Blocked 1"));
  button("Blocked 1").click();
  await vi.waitFor(() => expect(button("Release folder").disabled).toBe(false));
  button("Release folder").click();
  await vi.waitFor(() => button("Blocked 0"));
  button("Reclaimable 1").click();
  await vi.waitFor(() => expect(button("Keep folder").disabled).toBe(false));
  expect(execute.mock.calls).toEqual([
    ["managed.pin", { path: folder.path }],
    ["managed.unpin", { path: folder.path }],
  ]);
});

it("shows the reviewed totals and reasons and requires explicit confirmation of that plan", async () => {
  let applied = false;
  let planQueries = 0;
  query.mockImplementation(async (request: Query) => {
    if (request === "ManagedMutation") return { ManagedMutation: applied ? {
      state: "applied", quarantinedCount: 1, skippedCount: 0, quarantinedBytes: 2048,
      notAttempted: 1, skips: [], stopReason: "Permission refused for another folder.",
    } : { state: "idle" } };
    if (typeof request === "object" && "ManagedPlanWindow" in request) {
      return { ManagedPlanWindow: planQueries++ === 0 ? { state: "pending" } : plan };
    }
    return report("reclaimable", 0);
  });
  execute.mockImplementation(async (id: string) => { if (id === "managed.apply") applied = true; });
  const callbacks = mount();
  await vi.waitFor(() => button("Review Plan"));
  button("Review Plan").click();
  await vi.waitFor(() => expect(textOnScreen()).toContain("Preparing the plan"));
  expect(button("Confirm Set Aside").disabled).toBe(true);
  await vi.waitFor(() => expect(textOnScreen()).toContain("still within its keep time"));
  expect(textOnScreen()).toContain("1 to set aside");
  expect(textOnScreen()).toContain("1 to keep");
  key("Enter");
  expect(execute.mock.calls).toEqual([["managed.plan", {}]]);
  button("Confirm Set Aside").click();
  await vi.waitFor(() => expect(textOnScreen()).toContain("Set aside 1 folder"));
  expect(textOnScreen()).toContain("Permission refused for another folder.");
  expect(execute.mock.calls).toEqual([["managed.plan", {}], ["managed.apply", { planId: plan.planId }]]);
  button("Operations").click();
  expect(callbacks.onOperations).toHaveBeenCalledOnce();
});

it("rejects a replaced plan instead of using its new digest on another page", async () => {
  query.mockImplementation(async (request: Query) => {
    if (request === "ManagedMutation") return { ManagedMutation: { state: "idle" } };
    if (typeof request === "object" && "ManagedPlanWindow" in request) {
      const offset = request.ManagedPlanWindow.offset ?? 0;
      return { ManagedPlanWindow: { ...plan, offset, planId: offset ? "unexpected-replacement" : plan.planId } };
    }
    return report("reclaimable", 0);
  });
  mount();
  await vi.waitFor(() => button("Review Plan"));
  button("Review Plan").click();
  await vi.waitFor(() => button("Confirm Set Aside"));
  key("PageDown");
  await vi.waitFor(() => expect(document.querySelector('[role="alert"]')?.textContent).toContain("plan changed"));
  expect(button("Confirm Set Aside").disabled).toBe(true);
  expect(execute.mock.calls).toEqual([["managed.plan", {}]]);
});

it("restores the selected receipt and passes its actual queue job to Operations", async () => {
  let restored = false;
  query.mockImplementation(async (request: Query) => {
    if (request === "ManagedMutation") return { ManagedMutation: restored ? {
      state: "restored", job: 89, report: { restored: folder.path },
    } : { state: "idle" } };
    if (typeof request === "object" && "ManagedQuarantineWindow" in request) {
      return { ManagedQuarantineWindow: { offset: 0, pending: false, issues: [], total: restored ? 0 : 1,
        rows: restored ? [] : [{ bytes: 2048, original: folder.path, quarantinedAt: "2026-10-13", receipt: "/exact.receipt" }],
      } };
    }
    return report("reclaimable", 0);
  });
  execute.mockImplementation(async () => { restored = true; });
  const callbacks = mount();
  await vi.waitFor(() => button("Quarantine"));
  button("Quarantine").click();
  await vi.waitFor(() => expect(button("Restore").disabled).toBe(false));
  button("Restore").click();
  await vi.waitFor(() => expect(textOnScreen()).toContain("Restored"));
  expect(execute).toHaveBeenCalledExactlyOnceWith("managed.restore", { receipt: "/exact.receipt" });
  button("Operations").click();
  expect(callbacks.onOperations).toHaveBeenCalledExactlyOnceWith(89);
});
