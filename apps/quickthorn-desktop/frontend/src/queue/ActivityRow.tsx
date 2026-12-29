/**
 * The closed activity band — OPERATIONS.md "Closed activity band".
 *
 * Mode (idle/single/two/many) and which job(s) it addresses come from
 * `Query::QueueSummary` (`bandSelectionFromSummary`), not from re-deriving a
 * target out of a full job list: the engine computes `active_total`/
 * `featured` with the identical priority `bandMode.ts` pins for tests, and
 * this component reads that summary as the one live authority — see
 * `bandSelection.ts`'s doc comment for why that is the deliberate choice
 * (the alternative, calling `bandMode` over a fetched job list here too,
 * would be a second live copy of the same rule).
 *
 * Every job's row lays out through the fixed three-slot contract
 * (`actionSlots.ts`: Details, then Pause/Resume/Review/empty, then
 * Cancel/empty) so "missing Pause" never shifts Cancel. Every slot's
 * activation is guarded by `resolveActivation` against the row regrouping
 * between pointer-down and pointer-up (queue-ui spec: "a pointer gesture
 * spanning a moved row MUST NOT activate a different job").
 *
 * Queue and global Undo (`BandTrailing`) belong to the band's FIRST line, not
 * to the band as a whole — single mode's title/controls line, two and many
 * mode's shared header line, idle's one line (task 8.4, from a live run: as
 * siblings of `.activity-row__progress` they were centred against every line
 * at once and grew a stacked, full-height Undo).
 *
 * Queue (always present, labelled "History" when idle) opens the drawer.
 * Each row's own title/Details opens that job's transfer-details dialog —
 * a separate button on purpose (queue-ui/OPERATIONS.md: "no nested clickable
 * controls and no ambiguous whole-row action"). Today's giant
 * `.activity-row__progress` toggle button is retired; `.activity-row__progress`
 * is now a plain, non-interactive container. The caller (`main.tsx`) points
 * `onOpenDetails` at `queue.openDetails`, not at the drawer.
 *
 * Truthful per-row text/track/current-file/speed-ETA comes from
 * `bandText.ts`'s pure helpers, fed `Query::TransferDetail`'s `Observation`
 * for single mode's job, both of a two-mode band's jobs (task 4.1 fix brief,
 * gap 1 — OPERATIONS.md's Running state, "current filename and measured
 * rate when available"), and many mode's one featured job (task 8.1 — the
 * shared `operationTitle.ts` prose title needs it same as every other row).
 * `transferDetailIds` (`bandSelection.ts`) is the one bounded, tested source
 * of which ids that is — at most two live at once, never one per queued job;
 * many mode's queued jobs behind the featured row still render from the
 * already-resident `Query::Jobs` `JobInfo` alone (`bandText`/`operationTitle`
 * both degrade correctly with `observation` absent).
 *
 * "Queued · Up next" (task 4.1 fix brief, gap 2) comes from `upNext.ts`'s
 * `upNextJobId`, applied uniformly in single, two and many mode — the first
 * plain-Queued job in the Active window's already-resident ordering, which a
 * source read of `Engine::start_next`/`start_ready` confirms really is the
 * next job the engine will start, not a guess (see `upNext.ts`'s doc
 * comment). Where that ordering does not make a row's own job the first
 * queued one, the row falls back to plain "Queued", per OPERATIONS.md.
 */
import { displayPathText } from "../nativePath";
import { Index, Show, createEffect, on } from "solid-js";

import type { JobInfo, Observation, QueueSummary, UndoInfo } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths } from "../icons/phosphor";
import { actionSlots, type ActionSlot } from "./actionSlots";
import { resolveActivation } from "./activation";
import { canActivateUndo, undoPresentation } from "./activityRow";
import { isAttentionState } from "./attentionState";
import { bandSelectionFromSummary, transferDetailIds, type BandSelection } from "./bandSelection";
import {
  OVERALL_TRACK_LABEL,
  operationIcon,
  percentText,
  rowPresentation,
  stateCountsSummary,
  type RowTrack,
} from "./bandText";
import type { JobAction } from "./controls";
import { operationTitle } from "./operationTitle";
import { startingOperation } from "./starting";
import { jobActionBusy, type PendingAction } from "./store";
import { upNextJobId } from "./upNext";
import { RedoControl, StackSummary } from "./UndoStackControls";

export interface ActivityRowProps {
  queueSummary: QueueSummary | undefined;
  /** Already-resident `Query::Jobs` — a cheap local lookup, never a new page. */
  jobs: JobInfo[];
  /** `Query::TransferDetail` for one job, when the band has fetched it. */
  observation: (jobId: number) => Observation | undefined;
  /** Ask the caller to fetch `Query::TransferDetail` for this job id. */
  onNeedTransferDetail: (jobId: number) => void;
  pendingActions: Record<number, PendingAction>;
  panelOpen: boolean;
  undo: UndoInfo | undefined;
  onTogglePanel: () => void;
  onUndo: () => void;
  /** Global redo, beside Undo; the band shows Redo only when it is given. */
  onRedo?: () => void;
  /** Run a control against the addressed job — the job panel's dispatch route. */
  onJobAction: (jobId: number, action: JobAction) => void;
  /** Open the addressed job's detail surface (today: focuses the drawer on it). */
  onOpenDetails: (jobId: number) => void;
}

function findJob(jobs: JobInfo[], id: number | undefined): JobInfo | undefined {
  if (id === undefined) return undefined;
  return jobs.find((job) => job.id === id);
}

function queueToggleLabel(selection: BandSelection, summary: QueueSummary | undefined): string {
  if (selection.kind === "idle") return "History";
  return `Queue ${summary?.active_total ?? 0}`;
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

function slotGlyph(slot: ActionSlot): string {
  switch (slot.kind) {
    case "pause":
      return phosphorPaths.pause;
    case "resume":
    case "resumeRecovered":
      return phosphorPaths.caretRight;
    case "review":
      return phosphorPaths.warning;
    case "cancel":
      return phosphorPaths.close;
    case "details":
    case "empty":
      return phosphorPaths.info;
  }
}

/**
 * One action-cluster cell. Empty occupies the column. Details and command
 * buttons capture the live job id at pointer-down / Enter-Space, then
 * `resolveActivation` (commands) or an id match (Details) decides whether
 * the captured id is still the one under this row.
 */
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
    return <span class="activity-row__slot-empty" aria-hidden="true" />;
  }

  if (props.slot.kind === "details") {
    return (
      <button
        type="button"
        class="activity-row__control"
        data-action="details"
        data-job-id={props.jobId}
        aria-label={`Details job ${props.jobId}`}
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
      class="activity-row__control"
      classList={{
        "activity-row__control--danger": action() === "cancel",
        "activity-row__control--pending": isPending(),
      }}
      data-action={action()}
      data-job-id={props.jobId}
      aria-label={`${slotLabel(props.slot)} job ${props.jobId}`}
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
      <Show
        when={isPending()}
        fallback={
          <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
            <path d={slotGlyph(props.slot)} />
          </svg>
        }
      >
        <span class="action-spinner" aria-hidden="true" />
      </Show>
      <span>{slotLabel(props.slot)}</span>
    </button>
  );
}

/**
 * The row's own title, doubling as a Details opener — OPERATIONS.md: "the
 * operation title and Details open that operation's dialog. These are
 * separate buttons" (this one, plus `RowSlots`' own addressed Details
 * button). `props.label` is now the prose `operationTitle` text (task 8.1),
 * which is not guaranteed unique across jobs of the same kind — the job id
 * still identifies the job unambiguously in `aria-label`, even though it no
 * longer appears in the visible text.
 */
function DetailsButton(props: {
  jobId: number;
  label: string;
  onOpenDetails: (jobId: number) => void;
}) {
  return (
    <button
      type="button"
      class="activity-row__control activity-row__title"
      data-action="details"
      data-job-id={props.jobId}
      aria-label={`Details for ${props.label} (job ${props.jobId})`}
      onClick={() => props.onOpenDetails(props.jobId)}
    >
      {props.label}
    </button>
  );
}

/**
 * The band's progress track — bar/indeterminate only. Task 8.2: the visible
 * percent used to render *inside* this element's filled bar
 * (`.activity-row__bar`), so a narrow fill clipped its own digits (the
 * user's screenshot of an 8%-complete copy showing a bare "%"). Callers now
 * render the percent themselves, outside this element, from `percentText`
 * (`bandText.ts`) fed the same `track` prop — so it can never be clipped by
 * the fill it used to sit inside.
 */
function Track(props: { track: RowTrack; attention?: boolean; label: string }) {
  const percent = () => (props.track.kind === "known" ? props.track.percent : 0);
  const valueText = () => {
    if (props.track.kind === "not-started") return "Not started";
    if (props.track.kind === "indeterminate") return "Indeterminate";
    return `${percent()}%`;
  };
  return (
    <span
      class="activity-row__track"
      classList={{
        "activity-row__track--not-started": props.track.kind === "not-started",
        "activity-row__track--attention": !!props.attention,
      }}
      role="progressbar"
      aria-label={props.label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={props.track.kind === "known" ? percent() : undefined}
      aria-valuetext={valueText()}
    >
      <Show when={props.track.kind === "indeterminate"}>
        <span class="activity-row__bar activity-row__bar--indeterminate" />
      </Show>
      <Show when={props.track.kind === "known"}>
        <span class="activity-row__bar" style={{ width: `${percent()}%` }} />
      </Show>
    </span>
  );
}

/** The outside-the-fill percent text a `Track` caller renders beside it (task 8.2). */
function TrackPercent(props: { track: RowTrack; attention?: boolean }) {
  return (
    <Show when={percentText(props.track)}>
      {(text) => (
        <span
          class="activity-row__percent"
          classList={{ "activity-row__percent--attention": !!props.attention }}
        >
          {text()}
        </span>
      )}
    </Show>
  );
}

/**
 * The per-row operation glyph (task 8.2) — `operationIcon` (`bandText.ts`) is
 * the one place that maps a verb to a vendored Phosphor icon. Task 8.4 sizes
 * and tints it in CSS instead of leaving it at the shared chrome-glyph size in
 * `--text-secondary`: both mockups draw it as a control-height accent mark
 * (`.activity-row--single .activity-row__icon`), which is what makes the left
 * block read as "one operation" rather than as a bullet.
 */
function OperationGlyph(props: { verb: string }) {
  return (
    <svg class="activity-row__icon" viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
      <path d={phosphorPaths[operationIcon(props.verb)]} />
    </svg>
  );
}

/** What `BandTrailing` needs; built once in `ActivityRow` and handed to whichever mode renders. */
interface BandTrailingProps {
  label: string;
  panelOpen: boolean;
  undo: UndoInfo | undefined;
  onTogglePanel: () => void;
  onUndo: () => void;
  onRedo?: () => void;
}

/**
 * The Queue disclosure and global Undo — task 8.4.
 *
 * These used to be siblings of `.activity-row__progress`, centred against the
 * *whole* multi-line band, with Undo's word stacked under its glyph. Both
 * mockups put them on ONE control line with the addressed buttons: after
 * Details/Pause/Cancel and a short divider in `operations-single.png`, and on
 * the shared "Operations" header line in `operations-two.png`. A sibling of
 * the whole band cannot know how tall that first line is, so each mode renders
 * this cluster *inside* its own first line instead — which is what makes
 * "same baseline, same control height" a fact rather than a coincidence of
 * matching paddings.
 */
function BandTrailing(props: BandTrailingProps) {
  const undo = () => undoPresentation(props.undo);
  return (
    <div class="activity-row__trailing">
      <button
        type="button"
        class="activity-row__queue-toggle"
        classList={{ "activity-row__queue-toggle--open": props.panelOpen }}
        aria-expanded={props.panelOpen}
        aria-controls="job-panel"
        onClick={() => props.onTogglePanel()}
      >
        <span>{props.label}</span>
        <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
          <path d={phosphorPaths.caretUp} />
        </svg>
      </button>

      <span class="activity-row__undo-control">
        <button
          type="button"
          class="activity-row__undo-button"
          classList={{ "activity-row__undo-button--ready": undo().enabled }}
          data-testid="global-undo"
          aria-disabled={!undo().enabled}
          aria-label={undo().explanation}
          aria-describedby="global-undo-explanation"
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
        <span id="global-undo-explanation" class="activity-row__undo-tooltip" role="tooltip">
          {undo().explanation}
          <StackSummary undo={props.undo} side="undo" />
        </span>
      </span>
      <Show when={props.onRedo}>
        {(onRedo) => <RedoControl surface="band" undo={props.undo} onRedo={onRedo()} />}
      </Show>
    </div>
  );
}

/** All three slots in order: Details, Pause/Resume/Review/empty, Cancel/empty. */
function RowSlots(props: {
  job: JobInfo;
  getCurrentJobId: () => number | undefined;
  pending?: PendingAction;
  onJobAction: (jobId: number, action: JobAction) => void;
  onOpenDetails: (jobId: number) => void;
}) {
  const slots = () => actionSlots(props.job);
  return (
    <div class="activity-row__controls">
      <RowActionButton
        jobId={props.job.id}
        slot={slots()[0]}
        getCurrentJobId={props.getCurrentJobId}
        pending={props.pending}
        onJobAction={props.onJobAction}
        onOpenDetails={props.onOpenDetails}
      />
      <RowActionButton
        jobId={props.job.id}
        slot={slots()[1]}
        getCurrentJobId={props.getCurrentJobId}
        pending={props.pending}
        onJobAction={props.onJobAction}
        onOpenDetails={props.onOpenDetails}
      />
      <RowActionButton
        jobId={props.job.id}
        slot={slots()[2]}
        getCurrentJobId={props.getCurrentJobId}
        pending={props.pending}
        onJobAction={props.onJobAction}
        onOpenDetails={props.onOpenDetails}
      />
    </div>
  );
}

function IdleRow(props: { selection: BandSelection; jobs: JobInfo[]; trailing: BandTrailingProps; onOpenDetails: (jobId: number) => void }) {
  const starting = startingOperation;
  const issueJob = () => {
    const sel = props.selection;
    return sel.kind === "idle" ? findJob(props.jobs, sel.issueJobId) : undefined;
  };
  return (
    <div class="activity-row__idle-line">
      <span class="activity-row__idle-status" role="status">
        <Show
          when={starting()}
          fallback={
            <>
              <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
                <path d={phosphorPaths.emptyQueue} />
              </svg>
              No active operations
            </>
          }
        >
          {(text) => (
            <>
              <span class="panel__listing-spinner" aria-hidden="true" />
              {text()}
            </>
          )}
        </Show>
      </span>
      <Show when={issueJob()}>
        {(job) => (
          <button
            type="button"
            class="activity-row__issue"
            onClick={() => props.onOpenDetails(job().id)}
            title={`Review ${job().verb} job ${job().id}: ${rowPresentation(job(), undefined).headline}`}
          >
            <svg viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
              <path d={phosphorPaths.warning} />
            </svg>
            <span class="activity-row__issue-text">
              {job().verb.charAt(0).toUpperCase() + job().verb.slice(1)} · {rowPresentation(job(), undefined).headline}
            </span>
            <span class="activity-row__issue-action">Review</span>
          </button>
        )}
      </Show>
      <BandTrailing {...props.trailing} />
    </div>
  );
}

function SingleRow(props: {
  jobId: number;
  jobs: JobInfo[];
  observation: (jobId: number) => Observation | undefined;
  pendingActions: Record<number, PendingAction>;
  trailing: BandTrailingProps;
  onJobAction: (jobId: number, action: JobAction) => void;
  onOpenDetails: (jobId: number) => void;
}) {
  const job = () => findJob(props.jobs, props.jobId);
  const upNext = () => upNextJobId(props.jobs) === props.jobId;
  const presentation = () => {
    const j = job();
    return j ? rowPresentation(j, props.observation(props.jobId), { upNext: upNext() }) : undefined;
  };
  const pending = () => props.pendingActions[props.jobId];

  return (
    <Show when={job()}>
      {(currentJob) => (
        <div class="activity-row__single">
          <div class="activity-row__single-line">
            <OperationGlyph verb={currentJob().verb} />
            <div class="activity-row__title-state">
              <DetailsButton
                jobId={currentJob().id}
                label={operationTitle(currentJob(), props.observation(props.jobId))}
                onOpenDetails={props.onOpenDetails}
              />
              {/* Task 8.4: single mode's state is plain secondary text under
                  the title in `operations-single.png`, NOT the tinted pill —
                  the pill belongs to the compact rows, where it has to
                  separate two titles sharing one line. */}
              <span
                class="activity-row__state"
                classList={{
                  "activity-row__state--attention": isAttentionState(currentJob()),
                  "activity-row__state--waiting": presentation()?.waiting != null,
                }}
                title={presentation()?.headline}
              >
                {presentation()?.headline}
              </span>
            </div>
            <RowSlots
              job={currentJob()}
              getCurrentJobId={() => props.jobId}
              pending={pending()}
              onJobAction={props.onJobAction}
              onOpenDetails={props.onOpenDetails}
            />
            <BandTrailing {...props.trailing} />
          </div>
          <div class="activity-row__single-line activity-row__single-line--detail">
            <span class="activity-row__current-file" title={presentation()?.currentFile}>{presentation()?.currentFile ?? ""}</span>
            <Track
              track={presentation()?.track ?? { kind: "indeterminate" }}
              attention={isAttentionState(currentJob())}
              label={OVERALL_TRACK_LABEL}
            />
            <TrackPercent track={presentation()?.track ?? { kind: "indeterminate" }} attention={isAttentionState(currentJob())} />
            <Show when={presentation()?.bytesText}>
              {(text) => <span class="activity-row__bytes">{text()}</span>}
            </Show>
            <Show when={presentation()?.speedEta}>
              {(text) => <span class="activity-row__speed-eta">{text()}</span>}
            </Show>
          </div>
          <Show when={pending()?.error}>
            {(error) => <div class="activity-row__error">{displayPathText(error())}</div>}
          </Show>
        </div>
      )}
    </Show>
  );
}

function CompactRow(props: {
  jobId: number;
  jobs: JobInfo[];
  upNext?: boolean;
  /** `Query::TransferDetail` for this job, when the band has fetched it (two mode only — see `transferDetailIds`). */
  observation?: (jobId: number) => Observation | undefined;
  getCurrentJobId: () => number | undefined;
  pendingActions: Record<number, PendingAction>;
  onJobAction: (jobId: number, action: JobAction) => void;
  onOpenDetails: (jobId: number) => void;
}) {
  const job = () => findJob(props.jobs, props.jobId);
  const presentation = () => {
    const j = job();
    return j
      ? rowPresentation(j, props.observation?.(props.jobId), { upNext: props.upNext })
      : undefined;
  };
  const pending = () => props.pendingActions[props.jobId];

  return (
    <Show when={job()}>
      {(currentJob) => (
        <div class="activity-row__compact-row">
          <OperationGlyph verb={currentJob().verb} />
          {/* Task 8.4: `--inline` puts the title and its state badge on ONE
              line, as `operations-two.png` draws them; the stacked variant is
              single mode's, where the row has a second line to breathe into. */}
          <div class="activity-row__title-state activity-row__title-state--inline">
            <DetailsButton
              jobId={currentJob().id}
              label={operationTitle(currentJob(), props.observation?.(props.jobId))}
              onOpenDetails={props.onOpenDetails}
            />
            <span
              class="activity-row__state activity-row__state--badge"
              classList={{
                "activity-row__state--attention": isAttentionState(currentJob()),
                "activity-row__state--waiting": presentation()?.waiting != null,
              }}
              title={presentation()?.headline}
            >
              {presentation()?.headline}
            </span>
          </div>
          <Track
            track={presentation()?.track ?? { kind: "indeterminate" }}
            attention={isAttentionState(currentJob())}
            label={`${currentJob().verb} job ${currentJob().id}`}
          />
          <TrackPercent track={presentation()?.track ?? { kind: "indeterminate" }} attention={isAttentionState(currentJob())} />
          <Show when={presentation()?.bytesText}>
            {(text) => <span class="activity-row__bytes">{text()}</span>}
          </Show>
          <Show when={presentation()?.speedEta}>
            {(text) => <span class="activity-row__speed-eta">{text()}</span>}
          </Show>
          <RowSlots
            job={currentJob()}
            getCurrentJobId={props.getCurrentJobId}
            pending={pending()}
            onJobAction={props.onJobAction}
            onOpenDetails={props.onOpenDetails}
          />
          <Show when={pending()?.error}>
            {(error) => <span class="activity-row__error">{displayPathText(error())}</span>}
          </Show>
        </div>
      )}
    </Show>
  );
}

function TwoRows(props: {
  jobIds: [number, number];
  jobs: JobInfo[];
  observation: (jobId: number) => Observation | undefined;
  counts: QueueSummary["counts"] | undefined;
  pendingActions: Record<number, PendingAction>;
  trailing: BandTrailingProps;
  onJobAction: (jobId: number, action: JobAction) => void;
  onOpenDetails: (jobId: number) => void;
}) {
  const upNextId = () => upNextJobId(props.jobs);
  return (
    <div class="activity-row__two">
      <div class="activity-row__two-header">
        <span class="activity-row__two-title">Operations</span>
        <span>{props.counts ? stateCountsSummary(props.counts) : ""}</span>
        <BandTrailing {...props.trailing} />
      </div>
      <Index each={props.jobIds}>
        {(jobId, index) => (
          <CompactRow
            jobId={jobId()}
            jobs={props.jobs}
            upNext={upNextId() === jobId()}
            observation={props.observation}
            getCurrentJobId={() => props.jobIds[index]}
            pendingActions={props.pendingActions}
            onJobAction={props.onJobAction}
            onOpenDetails={props.onOpenDetails}
          />
        )}
      </Index>
    </div>
  );
}

function ManyRow(props: {
  featuredJobId: number;
  jobs: JobInfo[];
  /** `Query::TransferDetail` for the featured job, when the band has fetched it (task 8.1 — `transferDetailIds` bounds many mode to this one id). */
  observation: (jobId: number) => Observation | undefined;
  counts: QueueSummary["counts"] | undefined;
  pendingActions: Record<number, PendingAction>;
  trailing: BandTrailingProps;
  onJobAction: (jobId: number, action: JobAction) => void;
  onOpenDetails: (jobId: number) => void;
}) {
  const upNext = () => upNextJobId(props.jobs) === props.featuredJobId;
  return (
    <div class="activity-row__many">
      {/* Task 8.4: the counts move above the featured row so many mode has the
          same first line two mode has — one header carrying the summary, Queue
          and Undo, with the addressed row beneath it. */}
      <div class="activity-row__many-counts">
        <span>{props.counts ? stateCountsSummary(props.counts) : ""}</span>
        <BandTrailing {...props.trailing} />
      </div>
      <CompactRow
        jobId={props.featuredJobId}
        jobs={props.jobs}
        upNext={upNext()}
        observation={props.observation}
        getCurrentJobId={() => props.featuredJobId}
        pendingActions={props.pendingActions}
        onJobAction={props.onJobAction}
        onOpenDetails={props.onOpenDetails}
      />
    </div>
  );
}

export function ActivityRow(props: ActivityRowProps) {
  const selection = (): BandSelection =>
    props.queueSummary ? bandSelectionFromSummary(props.queueSummary) : { kind: "idle" };

  // Fetch Observation for single mode's one job and both of a two-mode
  // band's jobs — `transferDetailIds` bounds this at two, never one per
  // queued job (task 4.1 fix brief, gap 1).
  createEffect(() => {
    for (const jobId of transferDetailIds(selection())) props.onNeedTransferDetail(jobId);
  });

  // The Queue disclosure has two halves and only one is mounted at a time
  // (task 8.5: the open drawer REPLACES the band, so the state counts and
  // Undo are drawn once — `operations-queue.png` has no band under the open
  // drawer). Swapping one half for the other detaches whichever one held
  // focus, which would drop a keyboard user on `<body>`. This moves focus to
  // the surviving half, and ONLY when the vanished half really held it: the
  // check runs in a microtask, after the swap has settled, and returns
  // without touching focus if anything else still owns it. Ordinary progress
  // does not change `panelOpen`, so this never fires on a progress update.
  createEffect(
    on(
      () => props.panelOpen,
      (open) => {
        if (typeof document === "undefined") return;
        queueMicrotask(() => {
          const active = document.activeElement;
          if (active && active !== document.body) return;
          const selector = open ? ".job-panel__collapse" : ".activity-row__queue-toggle";
          document.querySelector<HTMLElement>(selector)?.focus();
        });
      },
      { defer: true },
    ),
  );

  // One trailing cluster, described once and rendered by whichever mode owns
  // the band's first line (task 8.4). Getters, not a snapshot: the object is
  // built once, but `panelOpen`/`undo`/the Queue label stay live reads of
  // this component's props.
  const trailing: BandTrailingProps = {
    get label() {
      return queueToggleLabel(selection(), props.queueSummary);
    },
    get panelOpen() {
      return props.panelOpen;
    },
    get undo() {
      return props.undo;
    },
    onTogglePanel: () => props.onTogglePanel(),
    onUndo: () => props.onUndo(),
    get onRedo() {
      return props.onRedo;
    },
  };

  // Task 8.5: while the drawer is open the band is not rendered at all —
  // `operations-queue.png` runs the function-key bar straight after the
  // drawer footer, and leaving the band mounted underneath drew the state
  // counts and Undo twice. This component stays mounted so the focus handoff
  // above can observe both edges of the swap.
  return (
    <Show when={!props.panelOpen}>
      <div
        class="activity-row"
        classList={{
          "activity-row--idle": selection().kind === "idle",
          "activity-row--single": selection().kind === "single",
          "activity-row--two": selection().kind === "two",
          "activity-row--many": selection().kind === "many",
        }}
        data-testid="global-activity-row"
        data-activity={selection().kind}
      >
        <div
          class="activity-row__progress"
          classList={{ "activity-row__progress--idle": selection().kind === "idle" }}
        >
          <Show when={selection().kind === "idle"}>
            <IdleRow selection={selection()} jobs={props.jobs} trailing={trailing} onOpenDetails={props.onOpenDetails} />
          </Show>

          <Show when={selection().kind === "single"}>
            <SingleRow
              jobId={(selection() as { kind: "single"; jobId: number }).jobId}
              jobs={props.jobs}
              observation={props.observation}
              pendingActions={props.pendingActions}
              trailing={trailing}
              onJobAction={props.onJobAction}
              onOpenDetails={props.onOpenDetails}
            />
          </Show>

          <Show when={selection().kind === "two"}>
            <TwoRows
              jobIds={(selection() as { kind: "two"; jobIds: [number, number] }).jobIds}
              jobs={props.jobs}
              observation={props.observation}
              counts={props.queueSummary?.counts}
              pendingActions={props.pendingActions}
              trailing={trailing}
              onJobAction={props.onJobAction}
              onOpenDetails={props.onOpenDetails}
            />
          </Show>

          <Show when={selection().kind === "many"}>
            <ManyRow
              featuredJobId={(selection() as { kind: "many"; featuredJobId: number }).featuredJobId}
              jobs={props.jobs}
              observation={props.observation}
              counts={props.queueSummary?.counts}
              pendingActions={props.pendingActions}
              trailing={trailing}
              onJobAction={props.onJobAction}
              onOpenDetails={props.onOpenDetails}
            />
          </Show>
        </div>
      </div>
    </Show>
  );
}
