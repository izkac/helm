/**
 * The expanded queue drawer — task 4.2, OPERATIONS.md "Expanded queue".
 *
 * Sticky `Active N` / `History N` tabs, an attention summary and a collapse
 * control sit above two independently paginated lists. Opens on Active for
 * unfinished work, or History when idle (the whole subtree unmounts on close via the outer
 * `<Show when={props.open}>`, same as before this task — see this module's
 * previous doc comment/`base.css`'s `.job-panel` comment — so no local signal
 * needs an explicit reset): task 4.2 exists because the old flat list let 100
 * finished jobs bury the running one.
 *
 * Active/History pages come from `Query::QueueWindow` (bounded, independent
 * per view — `drawerPaging.ts`), never from treating "the latest N jobs" as
 * the whole queue. Every row lays its controls out through the fixed
 * three-slot contract (`actionSlots.ts`) and guards activation against a
 * mid-gesture regroup (`activation.ts`'s `resolveActivation`) exactly like
 * the band (`ActivityRow.tsx`) does — the same already-tested rules, not a
 * second copy of them. Row order/anchor stability across a regroup is
 * `drawerAnchor.ts`'s `resolveDrawerAnchor`, applied to the Active tab's
 * ordered id list.
 *
 * Terminal failures/errors stay linked from the attention summary
 * (`attentionCount.ts`) without inflating the Active count — that summary
 * counts awaiting-decision jobs and terminal-unreviewed jobs both exactly,
 * straight from `QueueSummary.counts.awaiting_decision`/
 * `unreviewed_issue_total` (see that module's doc comment). History rows use
 * `historyRow.ts`'s presentation, which renders `JobInfo.finish_time` when
 * the wire has one and "Time unavailable" for a genuinely legacy/recovered
 * job that does not.
 *
 * Runtime caller: `src/main.tsx`'s `<JobPanel>` usage, fed by
 * `createQueueStore`'s `queueWindow`/`refreshQueueWindow` (`store.ts`).
 */
import { displayPathText } from "../nativePath";
import { query } from "../api";
import type { StorageProgress } from "../generated/api";
import { Index, Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";

import type { JobErrorWindow, JobInfo, Observation, QueueSummary, QueueView, RevealWhich, UndoInfo } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { actionSlots, type ActionSlot } from "./actionSlots";
import { resolveActivation } from "./activation";
import { canActivateUndo, undoPresentation } from "./activityRow";
import { isActiveJob } from "./aggregate";
import { attentionCount, firstAttentionJobId } from "./attentionCount";
import { isAttentionState } from "./attentionState";
import { operationIcon, rowPresentation, stateCountsSummary, track } from "./bandText";
import type { JobAction } from "./controls";
import { createDrawerResizeInteraction } from "./DrawerResizeInteraction";
import { resolveDrawerAnchor } from "./drawerAnchor";
import { ACTIVE_PAGE_SIZE, HISTORY_PAGE_SIZE, hasMore, loadedOfTotalText, type QueueWindowState } from "./drawerPaging";
import { MIN_DRAWER_HEIGHT_PX, defaultDrawerHeight, clampDrawerHeight, maxDrawerHeight } from "./drawerResize";
import { DEFAULT_FILTER, type HistoryCountsView, type HistoryFilterState } from "./historyFilter";
import { HistoryTab } from "./HistoryTab";
import { operationTitle } from "./operationTitle";
import { routeDestination } from "./routeDestination";
import { jobActionBusy, type PendingAction } from "./store";
import { trackLabelText } from "./trackLabel";
import { upNextJobId } from "./upNext";
import { RedoControl, StepTooltip } from "./UndoStackControls";

/** `window.innerHeight` when available; a stable fallback keeps this module import-safe outside a browser (tests, SSR-shaped tooling). */
function getClientHeight(): number {
  return typeof window !== "undefined" ? window.innerHeight : 800;
}

type QueueCommand = "PauseAllJobs" | "ResumeAllJobs" | { MoveQueuedJob: { job: number; target: number } };

function movable(job: JobInfo) {
  return job.state === "Queued" && !job.awaiting_resume;
}

export interface JobPanelProps {
  onQueueCommand?: (command: QueueCommand) => Promise<void>;
  open: boolean;
  /** Already-resident `Query::Jobs` — used only to resolve `QueueSummary.featured` ids for the attention summary, per `attentionCount.ts`. */
  jobs: JobInfo[];
  queueSummary: QueueSummary | undefined;
  activeWindow: QueueWindowState | undefined;
  historyWindow: QueueWindowState | undefined;
  remainingParked: number;
  errorsFor: (id: number) => JobErrorWindow | undefined;
  observation: (jobId: number) => Observation | undefined;
  onNeedTransferDetail: (jobId: number) => void;
  pendingActions: Record<number, PendingAction>;
  /** Details-addressed job; undefined when Queue opened the drawer with no row target. */
  focusJobId?: number;
  onAction: (job: JobInfo, action: JobAction) => void;
  /** Ask the caller to fetch/append one `Query::QueueWindow` page for a view. */
  onLoadWindow: (view: QueueView, offset: number, len: number) => void;
  onOpenDetails: (jobId: number) => void;
  onClose: () => void;
  /** Clear all finished jobs from History (never touches active jobs or Undo). */
  onClearHistory?: () => void;
  /** Remove one finished job from History. */
  onDismissHistoryJob?: (jobId: number) => void;
  /** The History filter (`store.historyFilter`); the default when absent. */
  historyFilter?: HistoryFilterState;
  /** The filter the History window was loaded under (`store.historyWindowFilter`). */
  historyWindowFilter?: HistoryFilterState;
  /** Status counts from the latest History reply (`store.historyCounts`). */
  historyCounts?: HistoryCountsView;
  /** Ask core for History under a new filter (`store.setHistoryFilter`). */
  onHistoryFilterChange?: (next: HistoryFilterState) => void;
  /** Fetch a job's failed items (`Query::JobErrors`) for the History failure peek. */
  onNeedJobErrors?: (jobId: number) => void;
  /** Retry a finished job's failed items (`store.retryFailed`). */
  onRetryFailed?: (jobId: number) => void;
  /** Show a job's source or destination in a pane (`store.revealJobPath`). */
  onRevealJobPath?: (jobId: number, which: RevealWhich) => void;
  /** A job outside the loaded History window (`store.job`), for "Retry of …" links. */
  lookupJob?: (jobId: number) => JobInfo | null | undefined;
  /** Ask core about a job outside the loaded window (`store.refreshJob`). */
  onNeedJob?: (jobId: number) => void;
  /**
   * Task 8.3 — the footer's Undo addresses the same one global undo
   * action the band's Undo does (`ActivityRow.tsx`'s `undo`/`onUndo`), not a
   * second undo concept: one action, two surfaces, same availability rules
   * (`activityRow.ts`'s `undoPresentation`/`canActivateUndo`). The action
   * keeps several steps; Redo (`onRedo`) reapplies the last undone one.
   */
  undo: UndoInfo | undefined;
  onUndo: () => void;
  /** Global redo, beside Undo; the footer shows Redo only when it is given. */
  onRedo?: () => void;
}

/**
 * The empty job-queue icon — an empty tray from the vendored Phosphor set
 * (ADR-0072): "the queue is clear" rather than "nothing to see here".
 */
function EmptyQueueIcon() {
  return (
    <svg class="empty-state__icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
      <path d={phosphorPaths.emptyQueue} />
    </svg>
  );
}

function findJob(jobs: JobInfo[] | undefined, id: number): JobInfo | undefined {
  return jobs?.find((job) => job.id === id);
}

function slotLabel(slot: ActionSlot): string {
  switch (slot.kind) {
    case "pause":
      return "Pause";
    case "resume":
    case "resumeRecovered":
      return "Resume";
    case "review":
      return "Review";
    case "cancel":
      return "Cancel";
    case "details":
      return "Details";
    case "empty":
      return "";
  }
}

function slotAction(slot: ActionSlot): JobAction | undefined {
  switch (slot.kind) {
    case "pause":
      return "pause";
    case "resume":
      return "resume";
    case "resumeRecovered":
      return "resumeRecovered";
    case "review":
      return "reopenConflict";
    case "cancel":
      return "cancel";
    case "details":
    case "empty":
      return undefined;
  }
}

/** One action-cluster cell. Empty occupies the column; Details and commands capture the live job id. */
function RowActionButton(props: {
  jobId: number;
  slot: ActionSlot;
  getCurrentJobId: () => number | undefined;
  pending?: PendingAction;
  onJobAction: (jobId: number, action: JobAction) => void;
  onOpenDetails: (jobId: number) => void;
}) {
  let captured: number | undefined;
  const action = () => slotAction(props.slot);
  const isPending = () => props.pending?.action === action() && !props.pending?.error;

  function onPointerDown(event: { currentTarget: { setPointerCapture: (id: number) => void }; pointerId: number }): void {
    captured = props.getCurrentJobId();
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function onKeyDown(event: { key: string }): void {
    if (event.key === "Enter" || event.key === " ") {
      captured = props.getCurrentJobId();
    }
  }

  if (props.slot.kind === "empty") {
    return <span class="job-panel__slot-empty" aria-hidden="true" />;
  }

  if (props.slot.kind === "details") {
    return (
      <button
        type="button"
        class="job-panel__btn"
        data-action="details"
        data-job-id={props.jobId}
        onPointerDown={onPointerDown}
        onKeyDown={onKeyDown}
        onClick={() => {
          const current = props.getCurrentJobId();
          if (captured === undefined || captured !== current) return;
          props.onOpenDetails(captured);
        }}
      >
        <span>Details</span>
      </button>
    );
  }

  return (
    <button
      type="button"
      class="job-panel__btn"
      classList={{
        "job-panel__btn--danger": action() === "cancel",
        "job-panel__btn--pending": isPending(),
      }}
      data-action={action()}
      data-job-id={props.jobId}
      aria-busy={isPending()}
      aria-disabled={jobActionBusy(props.pending)}
      onPointerDown={onPointerDown}
      onKeyDown={onKeyDown}
      onClick={() => {
        const resolvedAction = action();
        if (!resolvedAction || captured === undefined) return;
        const command = resolveActivation(captured, props.getCurrentJobId(), resolvedAction);
        if (command || (resolvedAction === "reopenConflict" && captured === props.getCurrentJobId())) {
          props.onJobAction(captured, resolvedAction);
        }
      }}
    >
      <Show when={isPending()}>
        <span class="action-spinner" aria-hidden="true" />
      </Show>
      {slotLabel(props.slot)}
    </button>
  );
}

/** One Active row — track, destination, current file/speed/ETA from Observation when fetched. */
function ActiveRow(props: {
  highlight: (id: number | undefined) => void;
  dropTarget?: number;
  move: (id: number, target: number) => void;
  jobId: number;
  jobs: JobInfo[];
  getCurrentJobId: () => number | undefined;
  observation: (jobId: number) => Observation | undefined;
  onNeedTransferDetail: (jobId: number) => void;
  pendingActions: Record<number, PendingAction>;
  registerRow: (jobId: number, el: HTMLElement | null) => void;
  onJobAction: (jobId: number, action: JobAction) => void;
  onOpenDetails: (jobId: number) => void;
}) {
  let row: HTMLLIElement | undefined;
  createEffect(() => {
    const id = props.jobId;
    if (row) props.registerRow(id, row);
    onCleanup(() => props.registerRow(id, null));
  });
  const job = () => findJob(props.jobs, props.jobId);
  // Keep the gesture inside the webview. Native file drops belong to the OS.
  let drag: { pointer: number; job: number } | undefined;
  function targetAt(event: PointerEvent) {
    const element = document.elementFromPoint(event.clientX, event.clientY);
    const id = Number(element?.closest<HTMLElement>(".job-panel__row--active")?.dataset.jobId);
    const target = findJob(props.jobs, id);
    return target && movable(target) && id !== drag?.job ? id : undefined;
  }
  function endDrag() {
    drag = undefined;
    props.highlight(undefined);
  }
  onCleanup(() => { if (drag) endDrag(); });
  const upNext = () => upNextJobId(props.jobs) === props.jobId;
  const obs = () => props.observation(props.jobId);
  const title = () => {
    const j = job();
    return j ? operationTitle(j, obs()) : "";
  };
  const presentation = () => {
    const j = job();
    return j ? rowPresentation(j, obs(), { upNext: upNext() }) : undefined;
  };
  const rowTrack = () => {
    const j = job();
    return j ? track(j, obs()) : { kind: "indeterminate" as const };
  };
  const percent = () => {
    const t = rowTrack();
    return t.kind === "known" ? t.percent : 0;
  };
  const slots = () => {
    const j = job();
    return j ? actionSlots(j) : undefined;
  };
  const pending = () => props.pendingActions[props.jobId];

  createEffect(() => {
    const id = props.getCurrentJobId() ?? props.jobId;
    if (id !== undefined) props.onNeedTransferDetail(id);
  });

  return (
    <Show when={job()}>
      {(currentJob) => (
        <li
          class="job-panel__row job-panel__row--active"
          classList={{
            "job-panel__row--attention": isAttentionState(currentJob()),
            "job-panel__row--drop": props.dropTarget === props.jobId,
          }}
          data-job-id={currentJob().id}
          data-job-state={currentJob().state}
          ref={row}
          tabindex="-1"
        >
          {/* Task 8.5 — one cell per column of `.job-panel__row--active`'s
              grid, and no wrapper in between: `operations-queue.png` draws no
              `#id` and no destination column, because `operationTitle` already
              names the destination ("Copy to Backup"). The full route stays
              reachable as the title's tooltip rather than as a column that
              crowded the row it belonged to. */}
          <Show when={movable(currentJob())} fallback={
            <svg class="job-panel__icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths[operationIcon(currentJob().verb)]} />
            </svg>
          }>
            <button type="button" class="job-panel__grip"
              aria-label={`Reorder ${title()} with Alt and arrow keys`}
              title="Drag to reorder or press Alt+Up / Alt+Down"
              onPointerDown={event => {
                if (!event.isPrimary || event.button !== 0) return;
                event.currentTarget.setPointerCapture(event.pointerId);
                drag = { job: props.jobId, pointer: event.pointerId };
              }}
              onPointerMove={event => {
                if (drag?.pointer === event.pointerId) props.highlight(targetAt(event));
              }}
              onPointerUp={event => {
                if (drag?.pointer !== event.pointerId) return;
                const target = targetAt(event);
                if (target !== undefined && drag.job === props.jobId) props.move(drag.job, target);
                endDrag();
              }}
              onLostPointerCapture={endDrag}
              onPointerCancel={endDrag}
              onKeyDown={event => {
                if (!event.altKey || !["ArrowUp", "ArrowDown"].includes(event.key)) return;
                event.preventDefault();
                event.stopPropagation();
                const rows = props.jobs.filter(movable);
                const index = rows.findIndex(row => row.id === props.jobId);
                const target = rows[index + (event.key === "ArrowUp" ? -1 : 1)];
                if (target) props.move(props.jobId, target.id);
              }}>
              <svg viewBox="0 0 16 16" aria-hidden="true" fill="currentColor">
                <path d="M4 2h3v3H4zm5 0h3v3H9zM4 7h3v3H4zm5 0h3v3H9zM4 12h3v3H4zm5 0h3v3H9z" />
              </svg>
            </button>
          </Show>
          <div class="job-panel__title-state">
            <button
              type="button"
              class="job-panel__title"
              data-action="details"
              title={routeDestination(obs())}
              aria-label={`Details for ${title()} (job ${currentJob().id})`}
              onClick={() => props.onOpenDetails(currentJob().id)}
            >
              {title()}
            </button>
            <span
              class="job-panel__state"
              classList={{
                "job-panel__state--attention": isAttentionState(currentJob()),
                "job-panel__state--waiting": presentation()?.waiting != null,
              }}
            >
              <Show when={isAttentionState(currentJob())}>
                <svg class="job-panel__attention-icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                  <path d={phosphorPaths.warning} />
                </svg>
              </Show>
              {isAttentionState(currentJob()) ? `Needs attention · ${presentation()?.headline}` : presentation()?.headline}
            </span>
          </div>
          <span class="job-panel__track-wrap">
            <span
              class="job-panel__track"
              classList={{
                "job-panel__track--not-started": rowTrack().kind === "not-started",
                "job-panel__track--attention": isAttentionState(currentJob()),
              }}
              role="progressbar"
              aria-label={`${currentJob().verb} job ${currentJob().id}`}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={rowTrack().kind === "known" ? percent() : undefined}
              aria-valuetext={
                rowTrack().kind === "not-started"
                  ? "Not started"
                  : rowTrack().kind === "indeterminate"
                    ? "Indeterminate"
                    : `${percent()}%`
              }
            >
              <Show when={rowTrack().kind === "indeterminate"}>
                <span class="job-panel__bar job-panel__bar--indeterminate" />
              </Show>
              <Show when={rowTrack().kind === "known"}>
                <span class="job-panel__bar" style={{ width: `${percent()}%` }} />
              </Show>
            </span>
            <span class="job-panel__track-label">{trackLabelText(rowTrack())}</span>
          </span>
          {/* One metadata column, not three cells that each moved the track
              when their text changed length (task 8.6). Nothing is invented
              to fill it: a paused job renders no speed and no ETA, and the
              column simply carries less. */}
          <div class="job-panel__metrics">
            <Show when={presentation()?.bytesText}>{(text) => <span class="job-panel__bytes">{text()}</span>}</Show>
            <Show when={presentation()?.currentFile}>
              {(name) => <span class="job-panel__current-file" title={name()}><bdi>{name()}</bdi></span>}
            </Show>
            <Show when={presentation()?.speedEta}>
              {(text) => <span class="job-panel__speed-eta">{text()}</span>}
            </Show>
          </div>
          <Show when={slots()}>
            {(resolvedSlots) => (
              <div class="job-panel__actions">
                <RowActionButton
                  jobId={currentJob().id}
                  slot={resolvedSlots()[0]}
                  getCurrentJobId={props.getCurrentJobId}
                  pending={pending()}
                  onJobAction={props.onJobAction}
                  onOpenDetails={props.onOpenDetails}
                />
                <RowActionButton
                  jobId={currentJob().id}
                  slot={resolvedSlots()[1]}
                  getCurrentJobId={props.getCurrentJobId}
                  pending={pending()}
                  onJobAction={props.onJobAction}
                  onOpenDetails={props.onOpenDetails}
                />
                <RowActionButton
                  jobId={currentJob().id}
                  slot={resolvedSlots()[2]}
                  getCurrentJobId={props.getCurrentJobId}
                  pending={pending()}
                  onJobAction={props.onJobAction}
                  onOpenDetails={props.onOpenDetails}
                />
              </div>
            )}
          </Show>
          <Show when={pending()?.error}>
            {(error) => <div class="job-panel__error">{displayPathText(error())}</div>}
          </Show>
        </li>
      )}
    </Show>
  );
}

export function JobPanel(props: JobPanelProps) {
  return (
    <Show when={props.open}>
      <JobPanelOpen {...props} />
    </Show>
  );
}

/** Split out so every local signal below is freshly created on each open (the outer `<Show>` unmounts on close). */
function JobPanelOpen(props: JobPanelProps) {
  const [storage, setStorage] = createSignal<StorageProgress>();
  function monitorStorage() {
    let closed = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function refresh() {
      try {
        const response = await query({ DeveloperStorage: { request: { action: "status" } } });
        if (!closed && "DeveloperStorage" in response) setStorage(response.DeveloperStorage.progress ?? undefined);
      } catch {
        if (!closed) setStorage(undefined);
      } finally {
        if (!closed) timer = setTimeout(() => void refresh(), storage()?.active ? 2000 : 15000);
      }
    }
    void refresh();
    onCleanup(() => { closed = true; clearTimeout(timer); });
  }
  const [tab, setTab] = createSignal<QueueView>("Active");
  const [confirmingClear, setConfirmingClear] = createSignal(false);
  const [focusedJobId, setFocusedJobId] = createSignal<number | undefined>(props.focusJobId);
  const [pendingFocus, setPendingFocus] = createSignal(props.focusJobId !== undefined);
  const rowEls = new Map<number, HTMLElement>();
  let previousActiveOrder: number[] = [];

  // Task 8.3 — the footer's Undo is the same global action the band's Undo
  // is (`ActivityRow.tsx`), projected through the same pure presentation
  // (`activityRow.ts`), not a second undo concept re-derived here.
  const undo = () => undoPresentation(props.undo);

  const [dropTarget, setDropTarget] = createSignal<number>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string>();
  async function run(command: QueueCommand) {
    if (busy() || !props.onQueueCommand) return;
    setBusy(true);
    setError(undefined);
    try {
      await props.onQueueCommand(command);
    } catch (reason) {
      setError(displayPathText(reason instanceof Error ? reason.message : String(reason)));
    } finally { setBusy(false); }
  }
  async function move(job: number, target: number) {
    if (job === target || busy()) return;
    setFocusedJobId(job);
    await run({ MoveQueuedJob: { job, target } });
    if (document.activeElement?.closest("#job-panel")) {
      rowEls.get(job)?.querySelector<HTMLButtonElement>(".job-panel__grip")?.focus();
    }
  }

  const [manualHeight, setHeightPx] = createSignal<number>();
  const [viewport, setViewport] = createSignal(getClientHeight());
  const resizeWindow = () => setViewport(getClientHeight());
  onCleanup(() => window.removeEventListener("resize", resizeWindow));
  const heightPx = () => {
    const rows = props.activeWindow?.total ?? props.queueSummary?.active_total ?? 0;
    const auto = tab() === "History" ? defaultDrawerHeight(viewport())
      : Math.min(defaultDrawerHeight(viewport()), 104 + Math.max(1, rows) * (window.innerWidth < 980 ? 106 : 76));
    return clampDrawerHeight(manualHeight() ?? auto, viewport());
  };
  const resize = createDrawerResizeInteraction({
    getValue: heightPx,
    getClientHeight,
    onPreview: setHeightPx,
    onComplete: (px) => setHeightPx(clampDrawerHeight(px, getClientHeight())),
  });

  onMount(() => {
    window.addEventListener("resize", resizeWindow);
    props.onLoadWindow("Active", 0, ACTIVE_PAGE_SIZE);
    props.onLoadWindow("History", 0, HISTORY_PAGE_SIZE);
    monitorStorage();
    const incoming = props.focusJobId;
    if (incoming === undefined) {
      // The idle band's disclosure is labelled History; open that view.
      // Choose once on entry, never switch tabs during progress updates.
      if (props.queueSummary?.active_total === 0) setTab("History");
      return;
    }
    const found =
      findJob(props.jobs, incoming) ??
      findJob(props.activeWindow?.jobs, incoming) ??
      findJob(props.historyWindow?.jobs, incoming);
    if (found && !isActiveJob(found.state)) setTab("History");
  });

  const activeIds = () => props.activeWindow?.jobs.map((job) => job.id) ?? [];

  function focusRowIfAllowed(jobId: number): void {
    if (typeof document === "undefined") return;
    const panel = document.getElementById("job-panel");
    const active = document.activeElement;
    const inside = !!(panel && active && panel.contains(active));
    if (!inside && !pendingFocus()) return;
    rowEls.get(jobId)?.focus();
    setPendingFocus(false);
  }

  // Stable anchors through regrouping (queue-ui spec: "Regrouping SHALL
  // preserve keyboard focus and scroll anchors by job ID"). Ordinary
  // progress updates keep the same id order, so this is a no-op most of the
  // time; when the order/membership actually changes, move focus only if
  // the user is already in the drawer or just invoked Queue/Details/attention.
  createEffect(() => {
    const nextOrder = activeIds();
    const resolution = resolveDrawerAnchor(previousActiveOrder, nextOrder, focusedJobId());
    previousActiveOrder = nextOrder;
    if (resolution.anchorJobId !== focusedJobId()) setFocusedJobId(resolution.anchorJobId);
    if (resolution.regrouped && resolution.anchorJobId !== undefined) {
      focusRowIfAllowed(resolution.anchorJobId);
    }
  });

  const attention = () => (props.queueSummary ? attentionCount(props.queueSummary) : 0);
  const historyTotal = () => props.queueSummary?.history_total ?? props.historyWindow?.total ?? 0;
  const unreviewedErrors = () => props.queueSummary?.unreviewed_issue_total ?? 0;

  createEffect(() => {
    if (tab() !== "History" || historyTotal() === 0) {
      setConfirmingClear(false);
    }
  });

  function handleClearHistoryClick(): void {
    if (!props.onClearHistory || historyTotal() === 0) return;
    if (unreviewedErrors() > 0 && !confirmingClear()) {
      setConfirmingClear(true);
      return;
    }
    setConfirmingClear(false);
    props.onClearHistory();
  }

  function jumpToAttention(): void {
    const jobId = props.queueSummary ? firstAttentionJobId(props.queueSummary, props.jobs) : undefined;
    if (jobId === undefined) return;
    const job = findJob(props.jobs, jobId);
    setPendingFocus(true);
    setTab(job && job.state === "AwaitingDecision" ? "Active" : "History");
    setFocusedJobId(jobId);
    queueMicrotask(() => focusRowIfAllowed(jobId));
  }

  return (
    <aside id="job-panel" class="job-panel" aria-label="Operations" style={{ height: `${heightPx()}px` }}
      onKeyDown={event => {
        if (event.key === "Escape" && !event.isComposing) {
          event.preventDefault(); event.stopPropagation();
          if (confirmingClear()) {
            setConfirmingClear(false);
            return;
          }
          props.onClose();
        }
      }}>
      <div
        class="job-panel__resize-handle"
        role="separator"
        aria-label="Resize operations drawer"
        aria-orientation="horizontal"
        aria-valuemin={MIN_DRAWER_HEIGHT_PX}
        aria-valuemax={maxDrawerHeight(getClientHeight())}
        aria-valuenow={heightPx()}
        aria-valuetext={`${heightPx()}px`}
        tabindex="0"
        onPointerDown={resize.onPointerDown}
        onPointerMove={resize.onPointerMove}
        onPointerUp={resize.onPointerUp}
        onPointerCancel={resize.onPointerCancel}
        onKeyDown={resize.onKeyDown}
      />
      <div class="job-panel__header">
        <span class="job-panel__heading">Operations</span>
        <Show when={storage()}>{p => (
          <span role="status" title={p().path}>
            {p().active ? "Storage cleanup" : "Cleanup interrupted"} · {p().removed} removed
          </span>
        )}</Show>
        <div class="job-panel__tabs" role="tablist" aria-label="Operations views">
          <button
            type="button"
            role="tab"
            aria-selected={tab() === "Active"}
            class="job-panel__tab"
            classList={{ "job-panel__tab--active": tab() === "Active" }}
            onClick={() => setTab("Active")}
          >
            Active
            <span class="job-panel__tab-count" classList={{ "job-panel__tab-count--active": tab() === "Active" }}>
              {props.queueSummary?.active_total ?? props.activeWindow?.total ?? 0}
            </span>
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab() === "History"}
            class="job-panel__tab"
            classList={{ "job-panel__tab--active": tab() === "History" }}
            onClick={() => setTab("History")}
          >
            History
            <span class="job-panel__tab-count" classList={{ "job-panel__tab-count--active": tab() === "History" }}>
              {props.queueSummary?.history_total ?? props.historyWindow?.total ?? 0}
            </span>
          </button>
        </div>
        <div class="job-panel__header-actions">
          <Show when={tab() === "Active" && props.onQueueCommand}>
            <Show when={props.jobs.some(job => job.state === "Running" || movable(job))}>
              <button type="button" class="job-panel__btn" disabled={busy()} onClick={() => void run("PauseAllJobs")}>Pause all</button>
            </Show>
            <Show when={props.queueSummary?.counts.paused}>
              <button type="button" class="job-panel__btn" disabled={busy()} onClick={() => void run("ResumeAllJobs")}>Resume all</button>
            </Show>
          </Show>
          <Show when={tab() === "History" && historyTotal() > 0 && props.onClearHistory}>
            <Show
              when={confirmingClear()}
              fallback={
                <button
                  type="button"
                  class="job-panel__btn job-panel__clear-btn"
                  data-testid="clear-history"
                  onClick={handleClearHistoryClick}
                >
                  Clear history
                </button>
              }
            >
              <div class="job-panel__clear-confirm" role="group" aria-label="Confirm clearing history">
                <span class="job-panel__clear-prompt">
                  Clear {historyTotal()} ({unreviewedErrors()} unreviewed)?
                </span>
                <button
                  type="button"
                  class="job-panel__btn job-panel__btn--danger"
                  data-testid="confirm-clear-history"
                  onClick={handleClearHistoryClick}
                >
                  Clear all
                </button>
                <button
                  type="button"
                  class="job-panel__btn"
                  data-testid="cancel-clear-history"
                  onClick={() => setConfirmingClear(false)}
                >
                  Cancel
                </button>
              </div>
            </Show>
          </Show>
          <Show when={attention() > 0}>
            <button type="button" class="job-panel__attention-summary" onClick={jumpToAttention}>
              <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                <path d={phosphorPaths.warning} />
              </svg>
              <span>
                {attention()} needs attention
              </span>
            </button>
          </Show>
          {/* The Queue disclosure in its EXPANDED state (task 8.5). While the
              drawer is open the band is not rendered, so the band's toggle is
              not on screen to carry `aria-expanded`; this control is the same
              disclosure and carries it, still naming the region it closes.
              `ActivityRow.tsx` hands focus between the two halves. */}
          <button
            type="button"
            class="job-panel__collapse"
            aria-label="Collapse operations"
            aria-expanded={true}
            aria-controls="job-panel"
            onClick={() => props.onClose()}
          >
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths.caretUp} />
            </svg>
          </button>
        </div>
      </div>

      <Show when={props.remainingParked > 0}>
        <p class="job-panel__badge" role="status">
          {props.remainingParked} awaiting decision
        </p>
      </Show>

      <Show when={error()}>{message => <div role="alert" class="job-panel__error">{message()}</div>}</Show>
      <div class="job-panel__body" classList={{ "job-panel__body--history": tab() === "History" }} role="tabpanel">
        <Show when={tab() === "Active"}>
          <Show
            when={activeIds().length > 0}
            fallback={
              <div class="empty-state">
                <EmptyQueueIcon />
                <p class="empty-state__title">No active operations</p>
                <p class="empty-state__hint">
                  <button type="button" class="job-panel__link" onClick={() => setTab("History")}>
                    View History
                  </button>
                </p>
              </div>
            }
          >
            <ul class="job-panel__list">
              <Index each={activeIds()}>
                {(jobId, index) => (
                  <ActiveRow
                    highlight={setDropTarget}
                    dropTarget={dropTarget()}
                    move={(job, target) => void move(job, target)}
                    jobId={jobId()}
                    jobs={props.activeWindow?.jobs ?? []}
                    getCurrentJobId={() => activeIds()[index]}
                    observation={props.observation}
                    onNeedTransferDetail={props.onNeedTransferDetail}
                    pendingActions={props.pendingActions}
                    registerRow={(id, el) => {
                      if (el) rowEls.set(id, el);
                      else rowEls.delete(id);
                    }}
                    onJobAction={(id, action) => {
                      const job = findJob(props.activeWindow?.jobs, id);
                      if (job) props.onAction(job, action);
                    }}
                    onOpenDetails={props.onOpenDetails}
                  />
                )}
              </Index>
            </ul>
            <Show when={props.activeWindow && hasMore(props.activeWindow)}>
              <button
                type="button"
                class="job-panel__load-more"
                onClick={() => props.onLoadWindow("Active", props.activeWindow?.jobs.length ?? 0, ACTIVE_PAGE_SIZE)}
              >
                Load more ({props.activeWindow ? loadedOfTotalText(props.activeWindow) : "0 loaded"})
              </button>
            </Show>
          </Show>
        </Show>

        <Show when={tab() === "History"}>
          {/* The History tab owns its strip, list scroller and hint line
              (`HistoryTab.tsx`); the drawer keeps the shell around it. */}
          <HistoryTab
            window={props.historyWindow}
            filter={props.historyFilter ?? DEFAULT_FILTER}
            windowFilter={props.historyWindowFilter}
            counts={props.historyCounts}
            errorsFor={props.errorsFor}
            onNeedJobErrors={props.onNeedJobErrors}
            onFilterChange={(next) => props.onHistoryFilterChange?.(next)}
            onLoadMore={() => props.onLoadWindow("History", props.historyWindow?.jobs.length ?? 0, HISTORY_PAGE_SIZE)}
            onOpenDetails={props.onOpenDetails}
            onRetry={props.onRetryFailed}
            onReveal={props.onRevealJobPath}
            lookupJob={props.lookupJob}
            onNeedJob={props.onNeedJob}
            onRemove={props.onDismissHistoryJob}
            registerRow={(id, el) => {
              if (el) rowEls.set(id, el);
              else rowEls.delete(id);
            }}
          />
        </Show>
      </div>
      <div class="job-panel__footer">
        <span class="job-panel__footer-counts">
          {props.queueSummary ? stateCountsSummary(props.queueSummary.counts) : ""}
        </span>
        <span class="job-panel__footer-steps">
          <span class="activity-row__undo-control">
            <button
              type="button"
              class="job-panel__footer-undo"
              classList={{ "job-panel__footer-undo--ready": undo().enabled }}
              data-testid="drawer-undo"
              aria-disabled={!undo().enabled}
              aria-label={undo().explanation}
              aria-describedby="drawer-undo-explanation"
              title={undo().explanation}
              onClick={() => {
                if (canActivateUndo(props.undo)) props.onUndo();
              }}
            >
              <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                <path d={phosphorPaths.arrowCounterClockwise} />
              </svg>
              <span>Undo</span>
            </button>
            <StepTooltip id="drawer-undo-explanation" explanation={undo().explanation} undo={props.undo} side="undo" />
          </span>
          <Show when={props.onRedo}>
            {(onRedo) => <RedoControl surface="drawer" undo={props.undo} onRedo={onRedo()} />}
          </Show>
        </span>
      </div>
    </aside>
  );
}
