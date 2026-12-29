/**
 * The inline rename editor's lifecycle — what happens to an unfinished draft
 * when the user leaves the row, when the listing refreshes under it, and when
 * the submitted job comes back.
 *
 * `inlineRename.ts` owns *what the editor means* for one keypress. This module
 * owns the draft's existence: at most one per workspace, suspended rather than
 * committed or dropped, never retargeted onto whatever the listing put in the
 * captured row's place.
 *
 * # Why the state lives out here
 *
 * Rows render through Solid's `<Index>`, so a recycled row is a real hazard:
 * the same DOM node and the same position can hold a different object a moment
 * later. The draft therefore carries the captured {@link RenameTarget} — the
 * identity core's `RenameArgs` accepts — and the shell holds it, not the row.
 * A row renders the editor only when that captured identity still resolves to
 * it (`isRenameRow`); everything else is a suspend.
 *
 * # Suspend is not discard
 *
 * Every "the user went somewhere else" transition — click-away, a scroll that
 * recycles the edited row, a pane or tab switch, the originating tab closing —
 * produces `suspended` and keeps the `text` and the `target`. Only an explicit
 * {@link discardPaneRenameDraft} (the Discard button, or Escape in the live
 * editor) clears it. That is what makes "at most one draft per workspace"
 * meaningful: the second rename asks which one wins instead of quietly
 * choosing.
 *
 * Pure by construction: no DOM, no core calls, no clock. Everything the shell
 * needs to decide is a value in and a value out, so the whole lifecycle is
 * testable under vitest's `node` environment.
 */
import type { ApiError, ApiErrorKind, PaneSide } from "../generated/api";
import {
  createInlineRenameDraft,
  editingKey,
  expectedRenameError,
  type InlineRenameDraft,
  type InlineRenameKey,
  type InlineRenameKeyOutcome,
  type RenameTarget,
} from "./inlineRename";

/**
 * Why a draft is not on screen right now. Kept as a closed set so the shell
 * cannot invent a reason and the copy for each one lives in one place.
 *
 * Every member is produced by a real call site (`main.tsx`'s `suspendRename`
 * for the navigation reasons, `reconcilePaneRename` for `missing`/`recycled`);
 * an unreachable member would mean copy no user can ever read.
 */
export type PaneRenameSuspendReason =
  | "left-the-row"
  | "scrolled"
  | "pane-navigation"
  | "tab-navigation"
  | "tab-closed"
  | "missing"
  | "recycled";

export type PaneRenameState = "live" | "submitting" | "suspended" | "cancelled";

/**
 * The workspace's one rename draft: the captured identity, the editable text,
 * and where the draft currently stands.
 *
 * `submittedText` is the name the one permitted submission carried. It is what
 * makes a second Enter inert, and it is the name a successful job renamed to —
 * the destination the shell follows afterwards.
 */
export interface PaneRenameDraft {
  target: RenameTarget;
  text: string;
  state: PaneRenameState;
  reason: PaneRenameSuspendReason | null;
  error: string | null;
  submittedText: string | null;
  /** The queue job the submission produced, once core has answered with one. */
  job: number | null;
}

/**
 * What opening a rename decided: either a fresh live draft, or "the workspace
 * already has one — resolve it first".
 */
export interface PaneRenameOpen {
  draft: PaneRenameDraft | null;
  decision: "resolve-existing" | null;
  /** The draft that blocked the open, so the shell can offer Resume/Discard. */
  existing: PaneRenameDraft | null;
}

/** A discarded workspace has no draft — the one way the slot empties. */
export interface PaneRenameClear {
  draft: null;
  command: null;
}

/**
 * Open the editor on `target`, unless the workspace already has a draft.
 *
 * At most one draft per workspace: an existing draft is returned untouched and
 * the caller must resolve it (Resume or Discard) before this can open another.
 * Deliberately *not* "replace the old one" — the old draft's text may be the
 * only copy of what the user typed.
 *
 */
export function beginPaneRename(
  existing: PaneRenameDraft | null,
  target: RenameTarget,
): PaneRenameOpen {
  if (existing !== null && existing.state !== "cancelled") {
    return { draft: existing, decision: "resolve-existing", existing };
  }
  const opened = createInlineRenameDraft(target);
  return {
    draft: {
      target,
      text: opened.text,
      state: "live",
      reason: null,
      error: null,
      submittedText: null,
      job: null,
    },
    decision: null,
    existing: null,
  };
}

/** The workspace's one live editor, or `null` when no row should render one. */
export function paneRenameEditorFor(
  draft: PaneRenameDraft | null,
): { target: RenameTarget; text: string; error: string | null } | null {
  if (draft === null || draft.state !== "live") {
    return null;
  }
  return { target: draft.target, text: draft.text, error: draft.error };
}

/**
 * Park an edited draft so it can be resumed. Close an unchanged draft.
 * A submitting draft stays active so the shell can follow its queued job.
 */
export function suspendPaneRenameDraft(
  draft: PaneRenameDraft,
  reason: PaneRenameSuspendReason,
): PaneRenameDraft {
  if (draft.state === "suspended" || draft.state === "submitting" || draft.state === "cancelled") {
    return draft;
  }
  if (draft.text === draft.target.name) {
    return { ...draft, state: "cancelled", reason: null, error: null };
  }
  return { ...draft, state: "suspended", reason, error: null };
}

/**
 * Return a suspended draft to the editor. The caller is responsible for having
 * validated that `draft.target` still resolves; this only moves the state, so
 * a draft can never be retargeted here — the captured identity is unchanged.
 */
export function resumePaneRenameDraft(draft: PaneRenameDraft): PaneRenameDraft {
  if (draft.state !== "suspended") {
    return draft;
  }
  return { ...draft, state: "live", reason: null, error: null };
}

/** The explicit discard decision: the only transition that empties the slot. */
export function discardPaneRenameDraft(): PaneRenameClear {
  return { draft: null, command: null };
}

/**
 * What a listing refresh did to the draft.
 *
 * `keep` means the captured row's object is still the one under the captured
 * index — possibly under a newer listing generation — and the draft stays
 * editable. `suspend` means the object went away or something else took its
 * place: the draft parks with its text and its *original* identity.
 */
export interface PaneRenameReconcile {
  draft: PaneRenameDraft;
  action: "keep" | "suspend";
  reason: PaneRenameSuspendReason | null;
}

/**
 * Decide whether a refresh moved the draft.
 *
 * `row` is the identity the listing now holds at the draft's captured index,
 * or `null` when that index no longer resolves. `coreConfirms` is the caller's
 * *already-awaited* authoritative answer that the row at that index is still
 * the object the draft was opened on; it is a value here, not a predicate,
 * because the check itself is a core round trip and this module stays pure.
 * It is computed by [`sameCapturedRenameTarget`] — the real production check —
 * never by a name comparison at the call site.
 *
 * # Why a matching basename is not enough
 *
 * `crates/quickthorn-core/src/workspace/reconcile.rs` documents the trap this mirrors
 * for rename reconciliation: *"A matching basename is not evidence of a
 * rename"*. The same holds in this direction. A refresh can put a different
 * object at the captured index, and a recycled `<Index>` row can present the
 * same basename, pane, tab and even listing source while being a different file
 * entirely — `EntryId`s are slot numbers and a freed slot is recycled by the
 * next insert. Only core's object token reattaches a draft; anything else
 * suspends it, and the draft keeps the object it was opened on rather than
 * adopting the impostor.
 */
export function reconcilePaneRename(
  draft: PaneRenameDraft,
  row: RenameTarget | null,
  coreConfirms: boolean,
): PaneRenameReconcile {
  // A parked draft stays parked: a refresh must not resurrect it, and it must
  // not be retargeted either.
  if (draft.state !== "live") {
    return { draft, action: "keep", reason: null };
  }
  if (row == null) {
    return {
      draft: suspendPaneRenameDraft(draft, "missing"),
      action: "suspend",
      reason: "missing",
    };
  }
  if (!coreConfirms) {
    return {
      draft: suspendPaneRenameDraft(draft, "recycled"),
      action: "suspend",
      reason: "recycled",
    };
  }
  return {
    // The confirmed row's fresh generation is what a later submit must carry:
    // the captured one has been superseded by the batch that just landed.
    // The token is adopted with it, so a later refresh compares against what
    // core last proved rather than a token this generation has outgrown, and
    // so is the index: a sibling arriving or leaving moves the same object to
    // another row (UX-08), and the editor follows it there.
    draft: {
      ...draft,
      target: {
        ...draft.target,
        index: row.index,
        generation: row.generation,
        entry_token: row.entry_token ?? draft.target.entry_token,
      },
    },
    action: "keep",
    reason: null,
  };
}

/**
 * Core's authoritative answer to "is the row at the captured index still the
 * object the draft was opened on?" — `Query::RenameTargetValidate`'s payload.
 *
 * `resolved` is core's own `same_object`, already false for an index that no
 * longer resolves, a superseded generation or a foreign listing source.
 */
export interface PaneRenameContinuity {
  /** Core's answer for the captured token under the claimed enumeration. */
  resolved: boolean;
  /** The pane the validated row was resolved in. */
  pane: PaneSide;
  /** The tab the validated row was resolved in. */
  tab: number;
  /** The generation core resolved under — the one a reattach must adopt. */
  generation: number;
  /** The listing source core resolved under. */
  source_id: number;
  /** The basename core read for the row now at the captured index. */
  name: string;
  /** The token core derived for the row now at the captured index. */
  entry_token: string;
  /**
   * Where core found the captured object: the captured index, or the row it
   * moved to when siblings arrived or left (UX-08).
   */
  index: number;
}

/**
 * Whether core's answer still names the object the draft was opened on.
 *
 * This is the production check `main.tsx`'s `confirmRenameContinuity` runs
 * after every refresh, and it is deliberately **not** a basename comparison.
 * Three things must agree:
 *
 * 1. core resolved the captured token as the same object (`resolved`);
 * 2. the row is still in the pane/tab/source the draft was captured from —
 *    core is asked per TAB, so a row in another tab or pane is not the
 *    captured one even when every identity field agrees;
 * 3. the token core derived is the captured one.
 *
 * A missing token on either side is not proof of continuity, so it does not
 * reattach: a row the listing cannot identify is a row the draft must not be
 * moved onto. The generation is *not* required to match — a landed batch
 * supersedes it for the same object, which is exactly what reattachment is for.
 */
export function sameCapturedRenameTarget(
  draft: PaneRenameDraft,
  answer: PaneRenameContinuity,
): boolean {
  const captured = draft.target;
  if (!answer.resolved) return false;
  // Scope first: core answers per tab, so a row in another tab or pane is not
  // the captured row even when every identity field agrees.
  if (answer.pane !== captured.pane || answer.tab !== captured.tab) return false;
  if (answer.source_id === 0 || answer.source_id !== captured.source_id) return false;
  // The basename is the cheap gate — never the identity itself.
  if (answer.name !== captured.name) return false;
  // And the token is what decides. A missing token on either side is not proof
  // of continuity, so a row the listing cannot identify never reattaches.
  const token = captured.entry_token;
  if (token == null || token === "" || answer.entry_token === "") return false;
  return answer.entry_token === token;
}

/**
 * The submitted job's state as the queue reports it. A string union rather
 * than quickthorn-api's `JobState` so this module stays free of the wire crate; the
 * shell passes the state it read.
 */
export type PaneRenameJobState =
  | "Queued"
  | "Running"
  | "Paused"
  | "AwaitingDecision"
  | "Completed"
  | "CompletedWithErrors"
  | "Failed"
  | "Cancelled";

/**
 * What the queue reported for the submitted job — the state plus the two
 * honest counters `quickthorn-api::JobInfo` carries beside it
 * (`crates/quickthorn-api/src/lib.rs`).
 *
 * A state NAME cannot answer "did this rename actually happen": `quickthorn-ops`
 * settles a single-target rename as `CompletedWithErrors` whenever anything
 * failed OR was skipped (`crates/quickthorn-ops/src/engine.rs`). Only a terminal
 * state with no failures and no skips is success.
 */
export interface PaneRenameJobReport {
  state: PaneRenameJobState;
  /** `JobInfo::failure_count` — things that actually failed. */
  failure_count: number;
  /** `JobInfo::skipped` — things the job was told, or forced, to leave alone. */
  skipped: number;
}

/** What the queue's answer did to the draft. */
export interface PaneRenameJobOutcome {
  draft: PaneRenameDraft | null;
  /** The job parked on a conflict and the existing conflict card owns it. */
  parked: boolean;
  /** Copy for the existing conflict surface. `null` when nothing is parked. */
  message: string | null;
  error: string | null;
}

/**
 * Apply the queue's authoritative report for the submitted job.
 *
 * Success is a **clean** terminal outcome and nothing else — never "the
 * submission returned Ok", and never a bare `CompletedWithErrors`. `quickthorn-ops`
 * settles a single-target rename that way whenever its one target failed or was
 * skipped, so for this draft it means the file was not renamed; clearing on it
 * told the user a failed rename worked. The honest predicate is the queue's own
 * two counters (`JobInfo::is_clean_outcome` reads exactly `failure_count`),
 * plus `skipped`, which is the fact that separates "finished" from "did what
 * was asked" for a one-target job.
 *
 * A late collision is *not* a submit-time error: core submits the job and it
 * parks as `AwaitingDecision`, so this reports `parked` and leaves the draft
 * attached while the existing `ConflictCard` resolves it. A refusal, a failed
 * job, or a job that renamed nothing returns the draft to the editor with the
 * entered text, the same target, and an inline message.
 */
export function settlePaneRenameJob(
  draft: PaneRenameDraft,
  report: PaneRenameJobReport,
): PaneRenameJobOutcome {
  if (draft.state !== "submitting") {
    return { draft, parked: false, message: null, error: draft.error };
  }
  switch (report.state) {
    case "Completed":
    case "CompletedWithErrors": {
      const clean =
        report.state === "Completed" || (report.failure_count === 0 && report.skipped === 0);
      if (clean) {
        return {
          draft: { ...draft, state: "cancelled", error: null },
          parked: false,
          message: null,
          error: null,
        };
      }
      return recoverFailedJob(draft, "The rename did not complete.");
    }
    case "AwaitingDecision":
      return {
        draft,
        parked: true,
        message:
          "The rename needs a conflict decision. Resolve it in the queue; the entered name is kept.",
        error: null,
      };
    case "Failed":
    case "Cancelled":
      return recoverFailedJob(draft, "The rename did not complete.");
    default:
      // Queued / Running / Paused: still in flight, nothing decided yet.
      return { draft, parked: false, message: null, error: null };
  }
}

/**
 * Return a terminal failed/not-renamed job's draft to the editor.
 *
 * The job id is cleared because the previous job is over and settled: a retry
 * that kept it would be re-settled by the completion effect reading the OLD
 * terminal job (see `applyPaneRenameKey`, which also drops it on the way back
 * out), and the new job would never be followed.
 *
 * The captured `entry_token` is **kept**, deliberately. It is the draft's only
 * proof of which object it belongs to, and the retry checks it in core under
 * the same lock hold that resolves the row (`quickthorn_core`'s
 * `resolve_context_row`). Dropping it would make the retry reattach by name,
 * which is the impostor-adoption defect this whole unit exists to close.
 */
function recoverFailedJob(draft: PaneRenameDraft, lead: string): PaneRenameJobOutcome {
  const error = `${lead} ${draft.text} is kept here — retry or discard.`;
  return {
    draft: { ...draft, state: "live", error, job: null },
    parked: false,
    message: null,
    error,
  };
}

/** Apply a text-input event to the one live draft. */
export function setPaneRenameText(draft: PaneRenameDraft, text: string): PaneRenameDraft {
  if (draft.state !== "live") {
    return draft;
  }
  return { ...draft, text };
}

/**
 * Apply one keypress to the draft through `inlineRename.ts`'s decision layer,
 * translating the editor's draft onto this lifecycle's state.
 *
 * A non-live draft is inert: no second submit, no late cancel. Enter on a live
 * draft produces exactly one `submit`; Escape produces exactly one `cancel`.
 */
export function applyPaneRenameKey(
  draft: PaneRenameDraft,
  pressed: InlineRenameKey,
): { draft: PaneRenameDraft; command: InlineRenameKeyOutcome["command"] } {
  if (draft.state !== "live") {
    return { draft, command: null };
  }
  const outcome = editingKey(toEditorDraft(draft), pressed);
  if (outcome.command === null) {
    // No decision: the panel's own text events are what edit the draft, so
    // the decision layer must not overwrite them with its prefilled copy.
    return { draft, command: null };
  }
  if (outcome.command.kind === "cancel") {
    return { draft: { ...draft, state: "cancelled" }, command: outcome.command };
  }
  // The submission carries `draft.text` — what the user actually typed — and
  // not the decision layer's prefill. This is the name `RenameArgs` receives
  // and the name a successful job renamed to.
  //
  // `job` is dropped on the way out. A recovery returns a failed job's draft to
  // `live` with its id cleared, but a draft recovered by any other route (or an
  // older build's state) must not be able to poison the NEW submission: the
  // completion effect reads `queue.job(draft.job)`, and a stale terminal id
  // there would settle this attempt before core has even named its job.
  return {
    draft: { ...draft, state: "submitting", submittedText: draft.text, job: null },
    command: { kind: "submit", name: draft.text },
  };
}

/** Record the queue job a submission produced, so its outcome can be followed. */
export function attachPaneRenameJob(draft: PaneRenameDraft, job: number | null): PaneRenameDraft {
  if (draft.state !== "submitting") {
    return draft;
  }
  return { ...draft, job };
}

/**
 * Apply what core answered for the submitted rename.
 *
 * `job` is the queue id core named, or `null` when core answered `Ok` without
 * queueing anything. That second case is not "no answer": `file.rename` names
 * the job it queued and answers `Ok(None)` only for the submission that queues
 * nothing at all — an unchanged name, which the spec closes without a job. It
 * is therefore already terminal, and the draft clears here instead of staying
 * `submitting` with nothing to follow. A draft left in that state is invisible
 * (no editor, no banner) yet still blocks every later rename in the workspace
 * with `resolve-existing`, which is the defect this closes.
 *
 * This is not a second, weaker success path: only `file.rename`'s own
 * completed answer reaches here, a real rename always names its job, and a
 * failed submission never reaches this transition at all (it is the `catch`
 * branch's). Nothing is reported as renamed on the strength of a submit
 * returning.
 */
export function settlePaneRenameSubmission(
  draft: PaneRenameDraft,
  job: number | null,
): PaneRenameDraft {
  if (draft.state !== "submitting") {
    return draft;
  }
  if (job != null) {
    return attachPaneRenameJob(draft, job);
  }
  return { ...draft, state: "cancelled", error: null };
}

/**
 * The submitted job's outcome arrived.
 *
 * A failure is recoverable: the draft returns to `live` with the entered text
 * and the target unchanged, plus an inline message. Success ends the draft —
 * the renamed item is named by `submittedText`, which the shell follows to its
 * new sorted position.
 *
 * `job` is cleared on every recovery, exactly as `settlePaneRenameJob` does:
 * the draft is no longer following anything, and a stale terminal id would let
 * the completion effect re-settle the retry before core names its job. The
 * captured `entry_token` is deliberately KEPT — see `recoverFailedJob`.
 */
export function settlePaneRename(draft: PaneRenameDraft, outcome: unknown): PaneRenameDraft {
  if (outcome === null) {
    return { ...draft, state: "cancelled", error: null };
  }
  return { ...draft, state: "live", error: paneRenameErrorFor(draft, outcome), job: null };
}

/**
 * Derive the inline message for a refusal. Reuses `inlineRename.ts`'s copy
 * table so a stale scope reads the same whether it came from the editor's own
 * guard or from core's refusal of the submitted job.
 */
function paneRenameErrorFor(draft: PaneRenameDraft, outcome: unknown): string | null {
  if (outcome === null) {
    return null;
  }
  if (typeof outcome === "object" && "api" in outcome) {
    return messageForKind((outcome as { api: ApiError }).api.kind);
  }
  if (typeof outcome === "object" && "kind" in outcome) {
    return messageForKind((outcome as { kind: ApiErrorKind }).kind);
  }
  return `The rename could not be confirmed. ${draft.text} is kept here — retry or cancel.`;
}

function messageForKind(kind: ApiErrorKind): string {
  return (
    expectedRenameError(kind) ??
    "The rename could not be confirmed. The text is kept here — retry or cancel."
  );
}

/** The copy for a suspended draft's banner, or `null` when nothing is parked. */
export function paneRenameStatus(
  draft: PaneRenameDraft | null,
): { text: string; canResume: boolean; canDiscard: boolean } | null {
  if (draft === null || draft.state !== "suspended") {
    return null;
  }
  const where = draft.target.pane === "left" ? "left" : "right";
  const reason = draft.reason ?? "left-the-row";
  const explanation: Record<PaneRenameSuspendReason, string> = {
    "left-the-row": "paused when the selection moved away from it",
    scrolled: "paused because the rows moved; the item may have changed",
    "pane-navigation": "paused when the panes changed",
    "tab-navigation": "paused when the tabs changed",
    "tab-closed": "paused because its tab was closed",
    missing: "no longer in the listing",
    recycled: "changed underneath it; the item may no longer be there",
  };
  return {
    text: `Rename of ${draft.text} in the ${where} pane ${explanation[reason]} — Resume rename or Discard.`,
    canResume: true,
    canDiscard: true,
  };
}

/** Translate this lifecycle's draft into `inlineRename.ts`'s editor shape. */
function toEditorDraft(draft: PaneRenameDraft): InlineRenameDraft {
  return {
    identity: draft.target,
    text: draft.text,
    selection: { start: 0, end: draft.text.length, anchor: 0 },
    state: "editing",
    submittedText: draft.submittedText,
  };
}
