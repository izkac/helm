/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import type { Command, JobInfo } from "../generated/api";
import { QueueConflictCard } from "./QueueConflictCard";
import { createQueueStore } from "./store";
import { routeKeyDown, type KeyboardRouteDeps } from "../keys/keyboardRoute";
import { ConfirmDeleteGate } from "../keys/confirmDelete";
const query = vi.hoisted(() => vi.fn());
const execute = vi.hoisted(() => vi.fn());
vi.mock("../api", () => ({ query }));
vi.mock("../coreCommandGateway", () => ({ execute }));
const { ChordResolver } = await import("../keys/resolver");

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.innerHTML = ""; vi.clearAllMocks(); });
function parked(failure: boolean): JobInfo {
  return { id: 4, generation: 10, verb: "copy", state: "AwaitingDecision", failure_count: 0, skipped: 0, awaiting_resume: false,
    progress: { bytes_done: 0, bytes_total: 4, items_done: 0, items_total: 1 },
    ...(failure ? { parked_failure: { source: "/src/a", target: "/out/a", reason: "Read failed", origin: "Item" as const },
      decisions: { Failure: { retry: "Available" as const, skip: "Available" as const, skip_all: "Available" as const, abort: "Available" as const } } }
    : { parked_on: { source: "/src/a", target: "/out/a", existing_size: 3, existing_is_dir: false } }) };
}
async function mount(failure: boolean, dispatch?: (command: Command) => Promise<null>) {
  const job = parked(failure); const sent: Command[] = [];
  const queue = createQueueStore({ query: async () => ({ Jobs: [job] }), dispatch: async (c) => { sent.push(c); return dispatch?.(c) ?? null; } });
  await queue.refreshJobs();
  const pane = document.createElement("button"); pane.textContent = "Pane"; document.body.append(pane); pane.focus();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(QueueConflictCard, { get job() { return queue.jobs().find((j) => j.id === queue.focusedConflictId()) ?? null; }, queue }), host);
  return { host, pane, queue, job, sent };
}
it.each([false, true])("phase5 automatic presentation focuses Skip while pane access and dismissal remain available (failure=%s)", async (failure) => {
  const { host, pane, queue, job, sent } = await mount(failure);
  await Promise.resolve();
  expect(document.activeElement).toBe(host.querySelector('[data-decision="Skip"]'));
  expect(host.querySelector('[role="dialog"]')?.getAttribute("aria-modal")).toBe("false");
  pane.focus();
  query.mockResolvedValue({ ChordResolution: { Command: { id: "cursor.down", args: {} } } }); execute.mockResolvedValue(undefined);
  const resolver = new ChordResolver();
  const noop = () => {};
  const deps: KeyboardRouteDeps = { overlays: () => ({ introOpen: false, namePromptOpen: false, paletteOpen: false, helpOpen: false,
    hotlistOpen: false, historyOpen: false, locationsOpen: false, settingsOpen: false, viewerOpen: false, findOpen: false,
    multiRenameOpen: false, connectionsOpen: false, contextMenuOpen: false }), activeTab: () => 1, gate: new ConfirmDeleteGate(async () => {}, { onPromptChange: noop, onError: noop, onDeleted: noop }),
    feed: (event) => resolver.feed(event), setPending: noop, onExecuted: noop, onNeedsName: noop, onNeedsRename: noop,
    onNeedsHotlist: noop, onFailed: noop, onUnbound: noop };
  await routeKeyDown({ key: "ArrowDown", target: pane, ctrlKey: false, shiftKey: false, altKey: false, preventDefault: noop }, deps);
  expect(execute).toHaveBeenCalledWith("cursor.down", {}, "Down");
  const dismiss = host.querySelector<HTMLButtonElement>('button[aria-label="Dismiss conflict card"]')!;
  dismiss.focus(); dismiss.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(queue.focusedConflictId()).toBeNull(); expect(sent).toEqual([]); expect(queue.jobs()[0]).toBe(job);
  queue.reopenConflict(job.id); expect(host.textContent).toContain(failure ? "Read failed" : "“a”");
  const action = host.querySelector<HTMLButtonElement>('[data-decision="Skip"]')!; action.click();
  await vi.waitFor(() => expect(sent).toHaveLength(1));
});

it("phase5 cycles Tab locally, answers by letter, and restores focus only while owned", async () => {
  const { host, pane, sent } = await mount(false);
  await Promise.resolve();
  const controls = [...host.querySelectorAll<HTMLButtonElement | HTMLInputElement>("button, input")];
  controls.at(-1)!.focus();
  expect(document.activeElement).toBe(controls.at(-1));
  const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
  controls.at(-1)!.dispatchEvent(tab);
  expect(tab.defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(controls[0]);
  controls[0]!.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true }));
  expect(document.activeElement).toBe(controls.at(-1));
  controls[0]!.dispatchEvent(new KeyboardEvent("keydown", { key: "o", bubbles: true, cancelable: true }));
  await vi.waitFor(() => expect(sent).toHaveLength(1));
  expect(sent[0]).toEqual({ ResolveConflict: { job: 4, expected_generation: 10, decision: "Overwrite", apply_to_all: false } });
  await vi.waitFor(() => expect(document.activeElement).toBe(pane));
});

it("phase5 Skip all sends one job-scoped answer and dismissal preserves outside focus", async () => {
  const { host, pane, queue, sent } = await mount(false);
  await Promise.resolve();
  pane.focus();
  host.querySelector<HTMLButtonElement>('[aria-label="Dismiss conflict card"]')!.click();
  await Promise.resolve();
  expect(document.activeElement).toBe(pane);
  queue.reopenConflict(4);
  await Promise.resolve();
  [...host.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.startsWith("Skip all"))!.click();
  await vi.waitFor(() => expect(sent).toHaveLength(1));
  expect(sent[0]).toEqual({ ResolveConflict: { job: 4, expected_generation: 10, decision: "Skip", apply_to_all: true } });
});
it("phase5 an existing modal keeps focus when a conflict arrives", async () => {
  const dialog = document.createElement("dialog"); dialog.setAttribute("open", "");
  const input = document.createElement("input"); dialog.append(input); document.body.append(dialog);
  const { host } = await mount(false);
  input.focus(); await Promise.resolve();
  expect(document.activeElement).toBe(input);
  expect(host.querySelector('.conflict-card')).not.toBeNull();
});
it("phase5 successive questions retain the original focus return target", async () => {
  const pane = document.createElement("button"); document.body.append(pane); pane.focus();
  const first = parked(false);
  const [shown, setShown] = createSignal<JobInfo | null>(first);
  const queue = createQueueStore({ query: async () => ({ Jobs: [first] }), dispatch: async () => null });
  await queue.refreshJobs();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(QueueConflictCard, { get job() { return shown(); }, queue }), host);
  await Promise.resolve();
  expect(document.activeElement).toBe(host.querySelector('[data-decision="Skip"]'));
  setShown({ ...first, generation: 11, parked_on: { ...first.parked_on!, target: "/out/next" } });
  await Promise.resolve();
  expect(document.activeElement).toBe(host.querySelector('[data-decision="Skip"]'));
  setShown(null);
  await vi.waitFor(() => expect(document.activeElement).toBe(pane));
});
it("phase5 card owns browser accelerators without forwarding file commands", async () => {
  const { host, sent } = await mount(false); await Promise.resolve();
  const skip = host.querySelector<HTMLButtonElement>('[data-decision="Skip"]')!;
  for (const options of [{ key: "F5" }, { key: "r", ctrlKey: true }]) {
    const event = new KeyboardEvent("keydown", { ...options, bubbles: true, cancelable: true });
    skip.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  }
  expect(sent).toEqual([]);
});
it("phase5 a conflict takes focus after its opening transfer dialog closes", async () => {
  const transfer = document.createElement("dialog"); transfer.className = "transfer-request";
  transfer.setAttribute("open", ""); document.body.append(transfer);
  const { host, pane } = await mount(false); await Promise.resolve();
  expect(document.activeElement).toBe(pane);
  transfer.remove();
  await vi.waitFor(() => expect(document.activeElement).toBe(host.querySelector('[data-decision="Skip"]')));
});
it("6.4 ordinary answers stay pending once and report refusal on the original question", async () => {
  let refuse!: (reason: Error) => void;
  const { host, sent } = await mount(false, () => new Promise((_resolve, reject) => { refuse = reject; }));
  const skip = host.querySelector<HTMLButtonElement>('[data-decision="Skip"]')!;
  skip.click(); skip.click(); expect(sent).toHaveLength(1); expect(skip.disabled).toBe(true);
  refuse(new Error("Stale displayed question"));
  await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain("Stale displayed question"));
  expect(sent).toHaveLength(1);
});
it("6.4 real editable name events cannot feed workspace chords", async () => {
  const job = parked(false); job.decisions = { Collision: { skip: "Available", overwrite: "Available", overwrite_older: null, rename: "Available", fail: "Available", supplied_name: "Available" } };
  const [shown] = createSignal(job); const sent: Command[] = [];
  const queue = createQueueStore({ query: async () => ({ Jobs: [job] }), dispatch: async (c) => { sent.push(c); return null; } });
  await queue.refreshJobs();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(QueueConflictCard, { get job() { return shown(); }, queue }), host);
  expect(host.querySelector('[data-decision="OverwriteOlder"]')).toBeNull();
  [...host.querySelectorAll("button")].find((b) => b.textContent === "Use another name")!.click();
  const input = host.querySelector<HTMLInputElement>('input[aria-label="Replacement name"]')!;
  await Promise.resolve();
  expect(document.activeElement).toBe(input);
  const feed = vi.fn().mockResolvedValue({ kind: "ignored" });
  const noop = () => {};
  const handler = (e: KeyboardEvent) => { void routeKeyDown(e, { overlays: () => ({} as ReturnType<KeyboardRouteDeps["overlays"]>),
    activeTab: () => 1, gate: new ConfirmDeleteGate(async () => {}, { onPromptChange: noop, onError: noop, onDeleted: noop }), feed, setPending: noop, onExecuted: noop, onNeedsName: noop, onNeedsRename: noop,
    onNeedsHotlist: noop, onFailed: noop, onUnbound: noop }); };
  window.addEventListener("keydown", handler);
  try {
    input.value = "draft"; input.dispatchEvent(new Event("input", { bubbles: true }));
    for (const options of [{ key: "Enter", isComposing: true }, { key: "Enter", repeat: true }, { key: "ArrowDown" }, { key: "F5" }]) {
      input.dispatchEvent(new KeyboardEvent("keydown", { ...options, bubbles: true }));
    }
    expect(feed).not.toHaveBeenCalled(); expect(sent).toEqual([]);
  } finally { window.removeEventListener("keydown", handler); }
});
