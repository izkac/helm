/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { JobInfo, MissingFolderCreationResult, MissingFolderPlan } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { setup, context, native, settle, button, press } = await import("./dynamicPickerFixture");
const { HotlistOverlay } = await import("./HotlistOverlay");
const { createQueueStore } = await import("../queue/store");
const { JobPanel } = await import("../queue/JobPanel");
let dispose: (() => void) | undefined;
afterEach(async () => { dispose?.(); dispose = undefined; await settle(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
it("6.3 real creation status reaches the ordinary queue owner and its authoritative unavailable Undo", async () => {
  setup(boundary);
  const plan: MissingFolderPlan = { resolved: { target: native, path: "C:/missing/2027", source: "favorites" }, existing_ancestor: native, missing: [{ kind: "text", value: "2027" }], creatable: true };
  const job: JobInfo = { id: 41, verb: "mkdir", state: "Completed", generation: 3, failure_count: 0, skipped: 0, awaiting_resume: false,
    progress: { bytes_done: 0, bytes_total: 0, items_done: 1, items_total: 1 } };
  const unavailable = { state: "Unavailable" as const, source_job_id: job.id, operation_label: "New folder", disabled_reason: "UndoUnsupported: provider cannot prove the created folder identity" };
  const originalQuery = boundary.query.getMockImplementation()!;
  boundary.query.mockImplementation(async (q: any) => {
    if (q === "Jobs") return { Jobs: [job] };
    if (q === "Undo") return { Undo: unavailable };
    if (q.QueueWindow) return { QueueWindow: { jobs: q.QueueWindow.view === "History" ? [job] : [], total: q.QueueWindow.view === "History" ? 1 : 0, order_generation: 3 } };
    return originalQuery(q);
  });
  const originalSend = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "folders.open") return { FolderOpen: { intent: c.Execute.args.intent, status: "missing_folder", error: { kind: { DynamicTarget: { error: { kind: "missing_folder", plan } } }, reason: "Missing", action: null, target: "date" } } };
    if (c.Execute?.id === "hotlist.create_missing_folder") {
      const result: MissingFolderCreationResult = { intent: c.Execute.args.intent, plan, status: "failed", created: [{ target: native, segment: plan.missing[0]!, job: job.id }], error: { kind: "FolderTargetStale", reason: "Captured tab changed after creation", action: null, target: null } };
      return { MissingFolderCreation: result };
    }
    return originalSend(c);
  });
  const queue = createQueueStore({ query: boundary.query, dispatch: boundary.send });
  await queue.refreshJobs(); await queue.refreshUndo();
  const cancelled = vi.fn();
  dispose = render(() => [createComponent(HotlistOverlay, { capture: Promise.resolve(context), onConfirm: vi.fn(), onCancel: cancelled, onOpenQueue: id => queue.openPanel(id) }),
    createComponent(JobPanel, { get open() { return queue.panelOpen(); }, get jobs() { return queue.jobs(); }, get undo() { return queue.undo(); }, get queueSummary() { return queue.queueSummary(); },
      get activeWindow() { return queue.queueWindow("Active")(); }, get historyWindow() { return queue.queueWindow("History")(); }, get remainingParked() { return queue.remainingParked(); },
      get pendingActions() { return queue.pendingActions(); }, get focusJobId() { return queue.panelFocusJobId(); }, errorsFor: id => queue.jobErrors(id)(), observation: id => queue.transferDetail(id)(),
      onNeedTransferDetail: id => { void queue.refreshTransferDetail(id).catch(() => {}); }, onAction: (target, action) => { void queue.runJobAction(target, action); },
      onLoadWindow: (view, offset, len) => { void queue.refreshQueueWindow(view, offset, len); }, onOpenDetails: id => { void queue.openDetails(id); }, onClose: queue.closePanel, onUndo: () => { void queue.runUndo(); } })], document.body);
  await settle(); press(document.querySelector('[data-testid="favorites-search"]')!, "Enter"); await settle();
  button("Create folder…").click(); await settle(); button("Confirm").click(); await settle(); button("View operations").click(); await settle();
  expect(queue.panelOpen()).toBe(true); expect(queue.panelFocusJobId()).toBe(job.id); expect(cancelled).toHaveBeenCalledTimes(1);
  const panel = document.querySelector<HTMLElement>('#job-panel')!; expect(panel).not.toBeNull();
  // A terminal job's addressed drawer switches to History through the normal owner.
  expect(panel.querySelector(`[data-job-id="${job.id}"]`)).not.toBeNull();
  const undo = panel.querySelector<HTMLButtonElement>(`[aria-label="${unavailable.disabled_reason}"]`)!;
  expect(undo.getAttribute("aria-disabled")).toBe("true"); undo.click(); await settle();
  expect(queue.undo()).toEqual(unavailable); expect(await queue.runUndo()).toBe(false);
  expect(boundary.send.mock.calls.filter(([c]) => c.Execute?.id === "file.undo")).toEqual([]);
});
