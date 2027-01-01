/**
 * The permanent-delete confirmation prompt's whole decision logic (tasks
 * 7.1-7.3).
 *
 * # The shell renders; core keeps the policy
 *
 * > When a permanent delete is refused for want of confirmation, the shell
 * > SHALL present a prompt naming what would be deleted, and on acceptance
 * > SHALL re-issue the same delete as confirmed.
 * > *(specs/desktop-config-ui/spec.md)*
 *
 * Nothing here reads `[safety] confirm_permanent_delete`. The shell dispatches
 * `file.delete_permanent` exactly as the chord binds it — no args at all, which
 * core reads as unconfirmed — and a prompt exists only because core answered
 * with the typed `ConfirmationRequired` refusal
 * ({@link confirmationRequiredTarget}, matching on `ApiErrorKind`, never on the
 * message text). With the setting off core stops refusing and there is no
 * prompt to reach: the "no prompt when it is off" behaviour is core's, not a
 * flag this file consults.
 *
 * # Why acceptance re-issues the same command id
 *
 * The row menu attaches a core capture to both attempts. Chords pass only
 * `confirmed`: core remembers what its refusal named and refuses the
 * confirmation when that changed (F118). The witnesses below catch the common
 * cases earlier, with a clearer message.
 *
 * # What is actually guarded, and what is not
 *
 * The gate therefore does not verify the targets; it refuses the confirmation
 * whenever it has seen anything that could have moved them. Deleting something
 * other than what the prompt named is a serious defect; refusing a stale
 * confirmation costs one keypress. Three witnesses:
 *
 * 1. **User input.** While the prompt is open, workspace chords do not reach
 *    the resolver (`keys/keyboardRoute.ts` derives that suppression from
 *    {@link ConfirmDeleteGate.pending}), and the panes carry no mouse
 *    affordances — so no user input can move the cursor or the selection.
 * 2. **Commands.** One prompt exists at a time, and a command that executes
 *    after a delete was dispatched can still land after core named its targets
 *    (`onKeyDown` is async and keypresses overlap: an ArrowDown issued just
 *    before can complete just after). Each prompt remembers the
 *    {@link ConfirmDeleteGate.mark} taken **before** its delete was dispatched,
 *    and any execution since ({@link ConfirmDeleteGate.noteExecution})
 *    disqualifies it — at raise time and again at accept time.
 * 3. **Listing changes.** A watch rescan can re-point the chosen set with **no
 *    command executing at all** (see the hazard below), so a listing
 *    invalidation for the tab a delete would resolve in
 *    ({@link ConfirmDeleteGate.noteListingInvalidated}) disqualifies it the
 *    same way. Scoped to that tab: any-tab invalidation would let a busy
 *    background pane make the chord unusable again, which is the defect this
 *    group exists to fix.
 *
 * ## The hazard these witnesses narrow — now closed in core
 *
 * `quickthorn_core::listing::EntryId` is a bare slot index with no generation tag,
 * and `Session::rescan` rebuilds the table without preserving ids. A rescan
 * landing under an open prompt could therefore leave stale ids pointing at
 * unrelated rows, and a confirmed delete would remove *those* — the case
 * ADR-0011 legislates ("`EntryId` stability is scoped to one enumeration;
 * holders reconcile by epoch") and which `Workspace::chosen_paths` violated by
 * reading an unreconciled tab.
 *
 * **Fixed in core** by the `fix-stale-entry-id-targets` change (finding
 * **F60**, resolved): target resolution now compares the tab's cached
 * enumeration epoch against its listing session's *under the same table-lock
 * acquisition that resolves the ids*, so a superseded id resolves to nothing
 * and the command is refused with `NothingChosen` rather than acting on an
 * alias. Note the fix is **not** the `&mut self` an earlier revision of this
 * comment predicted — it is a read-only comparison, which is why
 * `Query::CursorPath` is covered by the same mechanism rather than a second
 * one.
 *
 * The witnesses below are therefore no longer the only thing between a
 * confirmed delete and an aliased target — but keep them. Witness 3 turns the
 * common shapes into a refusal at the shell (`ListingInvalidated` for the tab),
 * which is a better user experience than a core refusal arriving after Enter,
 * and it is the layer that would notice if core's guard ever regressed.
 * Ordinary patches remain safe by construction: non-rescan batches preserve
 * surviving ids, so an externally deleted target simply drops out of the chosen
 * set — a subset of what was named, never a substitute.
 */
import { displayPathText } from "../nativePath";
import type { ApiError, ChosenScope, TrashCapture } from "../generated/api";

/** An open prompt: the command core refused, and what it named. */
export interface ConfirmDeleteRequest {
  /** The command id to re-issue verbatim — never a rewritten one. */
  commandId: string;
  /** Core's own display form of what would be deleted: up to five paths,
   *  comma-joined, else core's "N items in <folder>" summary. Shown whole;
   *  see {@link confirmDeleteTargetText}. */
  target: string;
  /**
   * Core's own explanation of the refusal (`ApiError.reason`), extracted
   * alongside `target` by {@link confirmationRequiredReason}. Shown whole,
   * same no-elision rule as `target` — when `file.trash` falls back to a
   * permanent delete for a target the OS trash cannot take (ADR-0029), this
   * is the only place that says so.
   *
   * Optional rather than always populated: a caller that never extracted it
   * (or a refusal shaped without one) leaves the prompt to say nothing extra
   * rather than a placeholder that would be a false claim of its own.
   */
  reason?: string;
  capture?: ChosenScope;
  /** Captured Trash inventory generation & selection revision for `trash.purge` / `trash.empty`. */
  trashCapture?: TrashCapture;
}

/**
 * What the shell had observed at the moment a delete was dispatched.
 *
 * Not a clock: only *changes* to these counts matter, as "something that could
 * have moved the chosen set happened since".
 */
export interface ChosenSetMark {
  /** The tab the delete would resolve in, or `null` when the shell could not
   *  say — an unknown tab counts every invalidation, failing safe. */
  readonly tab: number | null;
  readonly executions: number;
  readonly invalidations: number;
}

/**
 * `true` for the two commands whose confirmation this prompt is about:
 * `file.delete_permanent` and `file.trash`.
 *
 * Keyed on the id as well as on the error kind: two producers of
 * `ConfirmationRequired` exist today (`workspace/commands.rs`, one per
 * command), and each re-dispatches `{confirmed: true}` into its own
 * deny-unknown-fields schema (`DeletePermanentArgs` / `TrashArgs`, the latter
 * mirroring the former). A third command inheriting this check unexamined
 * would get a prompt whose wording ({@link confirmDeleteWording}) is wrong
 * for it and a re-dispatch its schema may refuse outright.
 */
export function confirmableDeleteCommand(id: string): boolean {
  return id === "file.delete_permanent" || id === "file.trash" || id === "trash.purge" || id === "trash.empty";
}

/**
 * The typed `ConfirmationRequired` refusal inside `err`, else `null`.
 *
 * Matched on `ApiErrorKind`, so an unrelated failure whose text happens to
 * mention confirmation can never raise a delete prompt. Shared by
 * {@link confirmationRequiredTarget} and {@link confirmationRequiredReason} so
 * the match itself is written once.
 */
function confirmationRequiredError(err: unknown): ApiError | null {
  if (typeof err !== "object" || err === null || !("api" in err)) {
    return null;
  }
  const api = (err as { api: unknown }).api;
  if (typeof api !== "object" || api === null || !("kind" in api)) {
    return null;
  }
  const typed = api as ApiError;
  return typed.kind === "ConfirmationRequired" ? typed : null;
}

/**
 * Core's target when `err` is the typed `ConfirmationRequired` refusal, else
 * `null`.
 *
 * A refusal of the right kind that names nothing — absent or empty — is
 * declined too: a prompt that cannot say what it would delete has no
 * business asking.
 */
export function confirmationRequiredTarget(err: unknown): string | null {
  const api = confirmationRequiredError(err);
  if (api === null) return null;
  const { target } = api;
  return typeof target === "string" && target.length > 0 ? target : null;
}

/**
 * Core's `reason` when `err` is the typed `ConfirmationRequired` refusal,
 * else `null` — the text {@link ConfirmDeleteRequest.reason} carries. When
 * `file.trash` falls back to a permanent delete for a target the OS trash
 * cannot take, this is core's wording of that fact, not the shell's.
 *
 * Same absent-or-empty decline as {@link confirmationRequiredTarget}: a
 * reason with nothing to say is not worth showing as if it did.
 */
export function confirmationRequiredReason(err: unknown): string | null {
  const api = confirmationRequiredError(err);
  if (api === null) return null;
  const { reason } = api;
  return typeof reason === "string" && reason.length > 0 ? reason : null;
}

/**
 * Args for the confirmed re-dispatch.
 *
 * No capture is needed: core applies a plain confirmation only to what its
 * last refusal named. Captured clients retain the scope from
 * Query::ChosenScope through both unconfirmed and confirmed dispatch instead.
 */
export function confirmedDeleteArgs(): { confirmed: true } {
  return { confirmed: true };
}

/**
 * The text the prompt puts on screen for `target` — the whole thing.
 *
 * A destructive prompt that elides part of what it is about to delete shows
 * the user something untrue, and the abridgement cannot be repaired with a
 * count: the wire carries one `String`, and a file name may itself contain
 * ", ", so a count derived by splitting it would be a second false claim. Long
 * lists scroll instead (`.confirm-delete__targets` inside the overlay body).
 *
 * Identity today, deliberately: it exists so that "what is shown" is a decision
 * this suite can hold, rather than an expression inside a `.tsx` that
 * `environment: "node"` cannot render.
 */
export function confirmDeleteTargetText(target: string): string {
  return displayPathText(target);
}

/**
 * The text the prompt puts on screen for `reason`, or `null` to render
 * nothing — same identity/no-elision rule as {@link confirmDeleteTargetText},
 * pulled out here for the same reason: a `.tsx` under `environment: "node"`
 * cannot hold this decision itself.
 *
 * Scoped to `file.trash` (F-group-3 review finding): `file.delete_permanent`'s
 * prompt must render exactly what it rendered before `reason` existed — core's
 * `ConfirmationSubject::PermanentDelete` wording is already the prompt's own
 * title/warning restated, so showing it too would be a redundant paragraph,
 * not new information. `file.trash`'s reason, by contrast, is the only place
 * that says a target fell into ADR-0029's permanent-delete fallback, so it is
 * shown whenever core sent one.
 *
 * `null` for an absent or empty reason (a refusal shape that never carried
 * one) rather than an empty paragraph, which would be noise between the
 * target list and the actions.
 */
export function confirmDeleteReasonText(commandId: string, reason: string | undefined): string | null {
  if (typeof reason !== "string" || reason.length === 0) return null;
  if (commandId === "trash.purge" || commandId === "trash.empty") {
    return displayPathText(reason);
  }
  if (commandId === "file.delete_permanent") {
    // On a Trash route, Shift+Delete (`file.delete_permanent`) returns core's
    // Trash purge confirmation text naming Trash — show it whole.
    return reason.includes("Trash") ? displayPathText(reason) : null;
  }
  if (commandId !== "file.trash") return null;
  // Core's ordinary setting-gated refusal (`ConfirmationSubject::Trash`) is an
  // internal sentence — "delete to trash of `/C/…` requires confirmation" —
  // that only restates the prompt itself (UX-14). Only a reason that adds
  // something (a permanent fallback, a large set) is shown.
  if (ORDINARY_TRASH_REFUSAL.test(reason)) return null;
  return displayPathText(reason);
}

const ORDINARY_TRASH_REFUSAL = /^delete to trash of `[\s\S]*` requires confirmation$/;

/** The prompt's copy and tone, keyed on the command id the gate is confirming. */
export interface ConfirmDeleteWording {
  /** The dialog's heading. */
  title: string;
  /** Compact mode pill beside the heading so Trash vs Permanent is unmistakable at a glance. */
  badge: string;
  /** The line under the heading describing explicitly what pressing Enter does. */
  warning: string;
  /** Keyboard hint summarizing what Enter, arrows, and Esc do. */
  hint: string;
  /** Label on the default focused accept button. */
  acceptLabel: string;
  /** True only for the irreversible prompt: its chrome, warning, badge and accept
   *  button are styled as danger. A trash prompt is recoverable and stays calm (UX-14). */
  danger: boolean;
}

/** Core's reason when some chosen items sit where there is no Trash, such as a
 *  network share (`ConfirmationSubject::TrashPermanentFallback`, ADR-0029).
 *  Matched on its end: the item names before it can contain anything. */
const NO_TRASH_REFUSAL = /cannot go to the OS trash and would be permanently deleted; confirmation is required$/;

function isNoTrashConfirmation(commandId: string, reason?: string): boolean {
  return commandId === "file.trash" && typeof reason === "string" && NO_TRASH_REFUSAL.test(reason);
}

function isTrashPurgeConfirmation(commandId: string, reason?: string): boolean {
  if (isNoTrashConfirmation(commandId, reason)) return false;
  return (
    commandId === "trash.purge" ||
    ((commandId === "file.delete_permanent" || commandId === "file.trash") &&
      typeof reason === "string" &&
      reason.includes("Trash"))
  );
}

/**
 * The wording for the command being confirmed. An ordinary `file.trash` never
 * claims permanence, because it is recoverable. `reason` changes the wording
 * only where core says the outcome differs: a purge from inside Trash, or
 * items that have no Trash to go to.
 */
export function confirmDeleteWording(commandId: string, reason?: string): ConfirmDeleteWording {
  if (commandId === "trash.empty") {
    return {
      title: "Empty Trash permanently?",
      badge: "Permanent · Cannot be undone",
      warning:
        "Press Enter to permanently delete every item currently in Trash (including items hidden by any active filter). This cannot be undone.",
      hint: "Enter empties Trash · Left/Right chooses · Esc cancels",
      acceptLabel: "Empty Trash",
      danger: true,
    };
  }
  if (isTrashPurgeConfirmation(commandId, reason)) {
    return {
      title: "Delete permanently from Trash?",
      badge: "Permanent · Cannot be undone",
      warning: "Press Enter to permanently delete the chosen items from Trash. This cannot be undone.",
      hint: "Enter deletes permanently · Left/Right chooses · Esc cancels",
      acceptLabel: "Delete permanently",
      danger: true,
    };
  }
  if (isNoTrashConfirmation(commandId, reason)) {
    return {
      title: "Delete permanently?",
      badge: "Permanent · No Trash here",
      warning:
        "Press Enter to permanently delete the items named below as unable to go to Trash. This cannot be undone; any other selected items go to Trash.",
      hint: "Enter deletes · Left/Right chooses · Esc cancels",
      acceptLabel: "Delete",
      danger: true,
    };
  }
  if (commandId === "file.trash") {
    return {
      title: "Delete to Trash?",
      badge: "Recoverable · Trash",
      warning: "Press Enter to move the selected items to Trash. You can restore them from Trash later.",
      hint: "Enter moves to Trash · Left/Right chooses · Esc cancels",
      acceptLabel: "Move to Trash",
      danger: false,
    };
  }
  return {
    title: "Delete permanently?",
    badge: "Permanent · Skips Trash",
    warning: "Press Enter to permanently delete the selected items. They skip Trash and cannot be undone.",
    hint: "Enter deletes permanently · Left/Right chooses · Esc cancels",
    acceptLabel: "Delete permanently",
    danger: true,
  };
}

/**
 * Whether the prompt offers "Delete permanently" beside its own accept — on
 * every recoverable `file.trash` prompt (not when `file.trash` is already
 * confirming a permanent delete, inside Trash or where there is no Trash).
 */
export function offersPermanentDelete(commandId: string, reason?: string): boolean {
  return (
    commandId === "file.trash" &&
    !isNoTrashConfirmation(commandId, reason) &&
    !isTrashPurgeConfirmation(commandId, reason)
  );
}

/** The part of `HTMLDialogElement` the prompt drives — structural, so this
 *  stays testable without a DOM. */
export interface ConfirmDeleteDialog {
  showModal: () => void;
  focus: () => void;
}

/**
 * Show the prompt and give it focus.
 *
 * Both halves matter and both live here rather than in the component: the user
 * reached this prompt with the keyboard, so a modal that appears without focus
 * is one they cannot answer without a mouse.
 *
 * Focus goes to the default action (`Delete`) when it is given, so the focus
 * ring sits on the button Enter will press rather than around the whole
 * dialog (UX-14). Enter keeps its one meaning: it activates Delete.
 */
export function openConfirmDeletePrompt(
  dialog: ConfirmDeleteDialog | undefined | null,
  defaultAction?: { focus: () => void } | null,
): void {
  if (!dialog) return;
  dialog.showModal();
  (defaultAction ?? dialog).focus();
}

/** Callbacks the gate reports through — solid signals in `main.tsx`, plain
 *  recorders in tests. */
export interface ConfirmDeleteCallbacks {
  /** The prompt to show, or `null` to close it. Synchronous: the prompt is
   *  never derived from the round trip it triggers. */
  onPromptChange: (request: ConfirmDeleteRequest | null) => void;
  /** A reason to show, or `null` to clear one. */
  onError: (message: string | null) => void;
  /** A confirmed delete really landed — run the shell's ordinary
   *  post-execute routing for `commandId`. */
  onDeleted: (commandId: string) => void;
}

/** What a confirmation is refused with when the chosen set may have moved. It
 *  names no kind of delete: a move to the Trash is refused the same way. */
function staleMessage(target: string): string {
  return (
    `Deleting ${target} was not confirmed: the listing changed, ` +
    `so this may no longer be what would be deleted. Press the delete key again.`
  );
}

/** …and when one prompt is already asking. Silence here reads as a frozen
 *  window: the keypress round-tripped to core and produced nothing. */
function alreadyAskingMessage(target: string): string {
  return `Already asking whether to delete ${target}.`;
}

/** …and when the previous confirmation is still being carried out. */
function stillDeletingMessage(): string {
  return "A confirmed delete is still running — wait for it, then try again.";
}

/**
 * Holds at most one permanent-delete confirmation, and is the only thing that
 * re-issues one.
 *
 * A tiny class rather than free functions for the same reason `ChordResolver`
 * is one: "which prompt is open, and what has happened since" is state, and
 * making it explicit is what stops it becoming two module-level variables that
 * disagree.
 */
export class ConfirmDeleteGate {
  /** Command executions the shell has observed. */
  #executions = 0;
  /** Listing invalidations, per tab, plus the total for an unknown tab. */
  readonly #invalidations = new Map<number, number>();
  #invalidationsTotal = 0;
  #open: ConfirmDeleteRequest | null = null;
  /** The mark taken before the open prompt's delete was dispatched. */
  #openMark: ChosenSetMark | null = null;
  /** An accepted prompt whose re-dispatch has not come back yet. */
  #accepting = false;

  constructor(
    /** The shell's ordinary `execute` — the same one a chord uses. */
    private readonly execute: (
      id: string,
      args?: Record<string, unknown>,
    ) => Promise<unknown>,
    private readonly callbacks: ConfirmDeleteCallbacks,
  ) {}

  /**
   * Take the witness values to attach to a dispatch about to be issued, for a
   * delete that would resolve in `tab` (`null` when the shell cannot say).
   * Cheap: callers take one per keypress.
   */
  mark(tab: number | null): ChosenSetMark {
    return {
      tab,
      executions: this.#executions,
      invalidations: this.#invalidationsFor(tab),
    };
  }

  /** Record that some command execution landed — it may have moved the
   *  cursor or the selection, and so what a delete would resolve to. */
  noteExecution(): void {
    this.#executions += 1;
  }

  /**
   * Record that `tab`'s listing was invalidated.
   *
   * The shell's only witness of a rescan, which can re-point the chosen set
   * with no command executing — see this module's header.
   */
  noteListingInvalidated(tab: number): void {
    this.#invalidations.set(tab, (this.#invalidations.get(tab) ?? 0) + 1);
    this.#invalidationsTotal += 1;
  }

  /** The open prompt, or `null`. Synchronous — the shell binds both its
   *  rendering and its chord suppression to this. */
  pending(): ConfirmDeleteRequest | null {
    return this.#open;
  }

  /**
   * Raise a prompt for a refusal whose delete was dispatched at `mark`.
   * Answers whether it was raised; every refusal to raise says why.
   */
  request(request: ConfirmDeleteRequest, mark: ChosenSetMark): boolean {
    if (this.#open !== null) {
      // A second refusal must not replace what the open prompt names.
      this.callbacks.onError(alreadyAskingMessage(this.#open.target));
      return false;
    }
    if (this.#accepting) {
      this.callbacks.onError(stillDeletingMessage());
      return false;
    }
    if (this.#moved(mark)) {
      this.callbacks.onError(staleMessage(request.target));
      return false;
    }
    this.#open = request;
    this.#openMark = mark;
    this.callbacks.onError(null);
    this.callbacks.onPromptChange(request);
    return true;
  }

  /** Escape / Cancel: close, having dispatched nothing. */
  dismiss(): void {
    if (this.#open === null) return;
    this.#open = null;
    this.#openMark = null;
    this.callbacks.onPromptChange(null);
  }

  /**
   * Enter / Delete: re-issue the very command core refused, confirmed.
   *
   * Closes the prompt synchronously before dispatching, so a second Enter on a
   * slow round trip cannot queue a second permanent delete.
   */
  async accept(): Promise<void> {
    await this.#acceptAs((request) => request.commandId);
  }

  /**
   * "Delete permanently" on a `file.trash` prompt
   * ({@link offersPermanentDelete}): dispatch `file.delete_permanent`,
   * confirmed, over the same chosen set — under the same staleness guard as
   * {@link accept}, so it can only act on exactly what the prompt named. A
   * no-op on any other prompt.
   */
  async acceptPermanent(): Promise<void> {
    if (this.#open === null || !offersPermanentDelete(this.#open.commandId, this.#open.reason)) return;
    await this.#acceptAs(() => "file.delete_permanent");
  }

  async #acceptAs(commandFor: (request: ConfirmDeleteRequest) => string): Promise<void> {
    const request = this.#open;
    const mark = this.#openMark;
    if (request === null || mark === null || this.#accepting) return;
    const commandId = commandFor(request);

    if (this.#moved(mark)) {
      this.#close();
      this.callbacks.onError(staleMessage(request.target));
      return;
    }

    this.#accepting = true;
    this.#close();
    this.callbacks.onError(null);
    try {
      const args = confirmedDeleteArgs();
      const payload = request.trashCapture != null
        ? { ...args, capture: request.trashCapture }
        : request.capture == null
          ? args
          : { ...args, capture: request.capture };
      await this.execute(commandId, payload);
      this.callbacks.onDeleted(commandId);
    } catch (err) {
      this.callbacks.onError(err instanceof Error ? err.message : String(err));
    } finally {
      this.#accepting = false;
    }
  }

  /** Whether anything the gate can witness has happened since `mark`. */
  #moved(mark: ChosenSetMark): boolean {
    return (
      mark.executions !== this.#executions ||
      mark.invalidations !== this.#invalidationsFor(mark.tab)
    );
  }

  /** An unknown tab counts every invalidation — failing safe, not open. */
  #invalidationsFor(tab: number | null): number {
    return tab === null ? this.#invalidationsTotal : (this.#invalidations.get(tab) ?? 0);
  }

  #close(): void {
    this.#open = null;
    this.#openMark = null;
    this.callbacks.onPromptChange(null);
  }
}
