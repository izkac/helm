/**
 * What one keystroke does before anything is rendered.
 *
 * Extracted from `main.tsx`'s `onKeyDown` because two of the decisions in it
 * are load-bearing and neither could be tested where it was — `vitest` runs
 * `environment: "node"` and cannot render a `.tsx`, so a reviewer could move
 * either one and the whole suite stayed green:
 *
 * 1. **Where the chosen-set mark is taken.** It must be taken *before* the
 *    chord is dispatched. `routeKeyDown` is `async` and keypresses overlap, so
 *    a command dispatched a moment earlier can land while core is still
 *    answering this one; a mark taken when the refusal comes back would record
 *    that already-moved state as if it were the state core named, and the gate
 *    would then confirm a delete of something the prompt never showed. See
 *    `confirmDelete.ts`'s header.
 * 2. **That the permanent-delete prompt suppresses chords.** Its flag is
 *    *derived here* from the gate rather than passed in, so there is no
 *    separate boolean a caller could wire up wrong: while that prompt is open,
 *    a second press of the very chord that raised it would otherwise queue a
 *    second refusal, and any cursor chord would move what a confirmed delete
 *    resolves to.
 *
 * Everything else stays in the shell: this module decides nothing about *what*
 * a command means, and renders nothing.
 */
import { shouldSuppressChords, type OverlayChordState } from "../overlays/suppress";
import type { ChosenSetMark, ConfirmDeleteRequest } from "./confirmDelete";
import type { KeyEventLike } from "./chord";
import type { ExecutedPane, FeedOutcome } from "./resolver";
import type { FolderOpenResult, HotlistGoArgs } from "../generated/api";
import type { CoreError } from "../coreError";
import { isEditableTarget, isTextEntryKey } from "./textInput";

/** A key event this can both read and claim. */
export type RoutableKeyEvent = KeyEventLike & {
  preventDefault: () => void;
  target?: unknown;
};

/** The part of `ConfirmDeleteGate` the route touches. */
export interface ChordConfirmGate {
  mark: (tab: number | null) => ChosenSetMark;
  noteExecution: () => void;
  pending: () => ConfirmDeleteRequest | null;
  request: (request: ConfirmDeleteRequest, mark: ChosenSetMark) => boolean;
}

export interface KeyboardRouteDeps {
  /**
   * Live overlay state. Deliberately without `confirmDeleteOpen` — that one is
   * derived from {@link ChordConfirmGate.pending} below, so it cannot
   * disagree with whether the prompt is really up.
   */
  overlays: () => Omit<OverlayChordState, "confirmDeleteOpen">;
  /** The tab a file command would resolve in — core's active tab, as the
   *  shell last saw it. `null` when it cannot say. */
  activeTab: () => number | null;
  gate: ChordConfirmGate;
  /** `ChordResolver.feed`. */
  feed: (event: KeyEventLike) => Promise<FeedOutcome>;
  /**
   * `ChordResolver.lastConfirmationReason`, read once a `feed` resolves to
   * `needsConfirmation` — core's `reason` does not fit on `FeedOutcome`
   * itself (see that getter's doc), so this is how it reaches
   * {@link ConfirmDeleteRequest.reason}. Absent callers get an undefined
   * reason, which the prompt simply shows nothing extra for.
   */
  confirmationReason?: () => string | null;
  /** Narrow escape hatch for a product-owned chord from one known input. */
  allowEditableTarget?: (event: RoutableKeyEvent) => boolean;
  /** Shell-owned shortcut offered only after editable/modal ownership checks. */
  routeLocalShortcut?: (event: RoutableKeyEvent) => boolean;
  /**
   * True when this event's target is the focused quick-view preview
   * (`overlays/quickview.ts`'s `isQuickViewPreviewFocusTarget`).
   * While true: nav keys ({@link QUICK_VIEW_PREVIEW_SCROLL_KEYS}) skip both
   * the eager native-default claim and the keymap feed, so native scrolling
   * handles them; Esc/Tab are swallowed and call
   * {@link KeyboardRouteDeps.restoreQuickViewFocus} instead of feeding core
   * (`panel.switch` must never fire from a focus move); every other key
   * falls through to the normal route below.
   */
  isQuickViewPreviewFocused?: (event: RoutableKeyEvent) => boolean;
  /** Return DOM focus to the active pane rows — the focused preview's Esc/Tab exit. */
  restoreQuickViewFocus?: () => void;
  setPending: (sequence: readonly string[]) => void;
  onExecuted: (id: string, pane?: ExecutedPane, rows?: number, folderOpen?: FolderOpenResult, comparisonArgs?: Record<string, unknown>, dockInsert?: string) => void;
  onNeedsName: (id: string) => void;
  /** `file.rename` — open the row's inline editor (captured identity). */
  onNeedsRename: (id: string) => void;
  onNeedsHotlist: (args?: HotlistGoArgs) => void;
  onRelocation?: (handoff: import("../overlays/favoriteRelocation").FavoriteRelocationHandoff) => void;
  onFailed: (message: string, pane?: ExecutedPane, error?: CoreError, favoriteArgs?: HotlistGoArgs) => void;
  onUnbound: () => void;
  /** Keys typed while a command key resolves wait for it (see {@link CommandKeyHold}). */
  hold?: CommandKeyHold;
  /** A held key that finds modal chrome open once it may run is offered to it instead of being dropped. */
  handOverToModal?: (event: RoutableKeyEvent) => void;
}

/**
 * Keeps keys typed while a command key (F5, Enter, Ctrl+…) is still being
 * resolved by core from overtaking it. Core opens a dialog only after the
 * round trip, so an Enter typed ~50 ms after F5 used to reach the pane, open
 * the row under the cursor and leave the dialog with a stale selection (UX
 * audit 2026-11-17, D1). Cursor and selection keys neither wait nor make
 * others wait: under key repeat each would add a round trip of lag.
 */
export class CommandKeyHold {
  #busy: Promise<void> | null = null;

  get busy(): Promise<void> | null {
    return this.#busy;
  }

  track(work: Promise<void>): void {
    // ponytail: a fixed cap, so a command core never answers cannot freeze
    // every later key; make it adaptive only if real dialogs need longer.
    const capped = new Promise<void>((resolve) => setTimeout(resolve, 1500));
    const settled = Promise.race([work, capped]).then(() => undefined, () => undefined);
    this.#busy = settled;
    void settled.then(() => {
      if (this.#busy === settled) this.#busy = null;
    });
  }
}

/** Keys that move the cursor or marks: they neither wait for nor hold others. */
const UNHELD_KEYS = new Set(["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "PageUp", "PageDown", "Home", "End", " ", "Insert"]);
function holdsOthers(event: KeyEventLike): boolean {
  return !UNHELD_KEYS.has(event.key) || event.ctrlKey || event.altKey || event.metaKey === true;
}

/** Feed one key event to core and act on what comes back. */
export async function routeKeyDown(
  event: RoutableKeyEvent,
  deps: KeyboardRouteDeps,
): Promise<void> {
  if (isTextEntryKey(event)) return;
  // Before every early return: an unclaimed F5/Ctrl+R reloads the WebView2
  // page (white window while it reboots), and Tauri then replays the
  // in-flight `file.copy` over postMessage — two jobs from one keypress.
  if (claimsBrowserAccelerator(event)) event.preventDefault();
  const editableTarget = isEditableTarget(event.target);
  const allowedEditableTarget = editableTarget && deps.allowEditableTarget?.(event) === true;
  if (editableTarget && !allowedEditableTarget) {
    return;
  }

  const earlier = deps.hold?.busy;
  if (earlier != null && holdsOthers(event)) {
    // Claimed now: once it waits, its default can no longer be cancelled.
    event.preventDefault();
    await earlier;
    if (shouldSuppressChords({ ...deps.overlays(), confirmDeleteOpen: deps.gate.pending() !== null })) {
      deps.handOverToModal?.(event);
      return;
    }
  }

  // While any modal chrome owns focus, do not feed chords (Esc/Enter belong to
  // the dialog — cancel must never dispatch a workspace command). This has to
  // come before `feed` below: feeding the resolver mutates its pending-chord
  // state even when the outcome is then discarded, and a half-consumed prefix
  // chord would survive the dialog and change what the user's next keypress
  // does.
  if (
    shouldSuppressChords({
      ...deps.overlays(),
      confirmDeleteOpen: deps.gate.pending() !== null,
    })
  ) {
    return;
  }

  if (deps.routeLocalShortcut?.(event) === true) {
    return;
  }

  // Focused quick-view preview (TC-style click-to-focus): nav keys must
  // reach native scrolling untouched (no claim, no feed — core's
  // active_side and cursor must never move from a focus-driven scroll),
  // Esc/Tab exit back to the active pane rows without dispatching a chord
  // (a Tab that reached `feed` below could resolve to `panel.switch`), and
  // every other key (chords like Ctrl+P, F5) falls through to route below.
  if (deps.isQuickViewPreviewFocused?.(event) === true) {
    if (isQuickViewPreviewScrollKey(event)) {
      return;
    }
    if (event.key === "Escape" || event.key === "Tab") {
      event.preventDefault();
      deps.restoreQuickViewFocus?.();
      return;
    }
  }

  // `preventDefault()` after `await feed()` cannot beat the browser's native
  // action. Quick View's editable-target Ctrl+G was already claimed by the
  // local route above; Ctrl+F continues to core, so claim it synchronously.
  if (allowedEditableTarget) event.preventDefault();

  // Claim the browser default NOW, inside the synchronous dispatch of the
  // keydown. `preventDefault()` after the `await` below is a no-op — the
  // event has finished dispatching — so a real ArrowDown on the focused
  // pane scroller both moved the cursor one row AND natively scrolled the
  // scroller (~3 rows in WebKitGTK), which read as the view scrolling the
  // wrong way. Synthetic (untrusted) test events never trigger native
  // defaults, which is why no automated run ever saw it. Pane selection
  // and clipboard chords need the same early claim. Otherwise Ctrl+A can
  // select the text of the next dialog as well as the files.
  if (claimsNativeDefault(event)) {
    event.preventDefault();
  }

  // Taken *before* the dispatch, not when a refusal comes back — see this
  // module's header, decision 1.
  const mark = deps.gate.mark(deps.activeTab());

  const routed = feedAndAct(event, deps, mark, allowedEditableTarget);
  if (holdsOthers(event)) deps.hold?.track(routed);
  await routed;
}

async function feedAndAct(
  event: RoutableKeyEvent,
  deps: KeyboardRouteDeps,
  mark: ChosenSetMark,
  allowedEditableTarget: boolean,
): Promise<void> {
  const outcome = await deps.feed(event);
  if (outcome.kind === "ignored") {
    return;
  }
  // Post-resolution this cannot cancel native defaults any more (see the
  // eager claim above) — it remains for callers that pass long-lived
  // event-like objects and to document that core claimed the key.
  if (outcome.kind !== "unbound" && !allowedEditableTarget) {
    event.preventDefault();
  }

  deps.setPending(outcome.kind === "pending" ? outcome.sequence : []);
  switch (outcome.kind) {
    case "executed":
      // Any executed command may have moved the cursor or the selection, and
      // so what a permanent delete would resolve to.
      deps.gate.noteExecution();
      if (outcome.folderOpen) deps.onExecuted(outcome.id, outcome.pane, outcome.rows, outcome.folderOpen);
      else if (outcome.comparisonArgs) deps.onExecuted(outcome.id, outcome.pane, outcome.rows, undefined, outcome.comparisonArgs);
      else if (outcome.dockInsert !== undefined) deps.onExecuted(outcome.id, outcome.pane, outcome.rows, undefined, undefined, outcome.dockInsert);
      else deps.onExecuted(outcome.id, outcome.pane, outcome.rows);
      break;
    case "needsRelocation":
      deps.onRelocation?.(outcome.handoff);
      break;
    case "needsName":
      deps.onNeedsName(outcome.id);
      break;
    case "needsRename":
      deps.onNeedsRename(outcome.id);
      break;
    case "needsHotlist":
      if (outcome.args) deps.onNeedsHotlist(outcome.args);
      else deps.onNeedsHotlist();
      break;
    case "needsConfirmation":
      // Core refused and submitted nothing; the shell asks. It does not decide
      // whether to ask — with the confirmation setting off this outcome never
      // occurs, because core stops refusing.
      deps.gate.request(
        {
          commandId: outcome.id,
          target: outcome.target,
          reason: deps.confirmationReason?.() ?? undefined,
        },
        mark,
      );
      break;
    case "failed":
      if (outcome.favoriteArgs) deps.onFailed(outcome.message, outcome.pane, outcome.error, outcome.favoriteArgs);
      else deps.onFailed(outcome.message, outcome.pane);
      break;
    case "unbound":
      deps.onUnbound();
      break;
    default:
      break;
  }
}


/**
 * Bare keys whose browser default scrolls or re-focuses the pane and which
 * the default keymap binds to pane navigation (`Up`/`Down` cursor steps,
 * `PgUp`/`PgDn` pages, `Home`/`End` jumps, `Space` select, `Tab` pane
 * switch, `Backspace` parent). Their defaults must die during dispatch;
 * everything else waits for core's resolution as before.
 */
const NATIVE_DEFAULT_NAV_KEYS = new Set([
  "ArrowUp",
  "ArrowDown",
  "PageUp",
  "PageDown",
  "Home",
  "End",
  " ",
  "Tab",
  "Backspace",
]);

/**
 * Browser-level Ctrl accelerators whose native webview actions (print preview,
 * reload, downloads, save page, view source) never belong in a file manager
 * and collide with Quickthorn's own chords (`Ctrl+P`, `Ctrl+R`, `Ctrl+U`). Excludes
 * text-editing keys (`Ctrl+C/V/X/A/Z/Y`) and Quick View's explicit `Ctrl+F`/`Ctrl+G`
 * editable-target routing.
 */
const BROWSER_CTRL_ACCELERATORS = new Set(["j", "p", "r", "s", "u"]);

/**
 * F1–F11 (any modifier but Alt — Alt+F4 closes the window) and Ctrl+J/P/R/S/U:
 * keys a file manager owns whose webview defaults open print preview, reload,
 * downloads, save-page, view-source or caret-browse.
 * ponytail: F12 left to devtools.
 */
export function claimsBrowserAccelerator(event: KeyEventLike): boolean {
  if (event.altKey) return false;
  if (/^F([1-9]|1[01])$/.test(event.key)) return true;
  return event.ctrlKey && BROWSER_CTRL_ACCELERATORS.has(event.key.toLowerCase());
}

/** Must this key's browser default be cancelled before core resolves it? */
export function claimsNativeDefault(event: KeyEventLike): boolean {
  if (event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey && ["a", "c", "x", "v"].includes(event.key.toLowerCase())) return true;
  const rangeNavKeys = new Set([
    "ArrowUp",
    "ArrowDown",
    "PageUp",
    "PageDown",
    "Home",
    "End",
  ]);
  if (
    event.shiftKey &&
    !event.altKey &&
    event.metaKey !== true &&
    rangeNavKeys.has(event.key)
  ) {
    return true;
  }
  if (event.ctrlKey || event.altKey || event.metaKey === true || event.shiftKey) {
    return false;
  }
  return NATIVE_DEFAULT_NAV_KEYS.has(event.key);
}

/**
 * Bare keys the focused quick-view preview scrolls natively (design.md:
 * "Focus is DOM focus, routed around"). Tab and Backspace are deliberately
 * excluded — Tab is the focused preview's own exit (handled separately,
 * below), and Backspace has no scrolling role inside a preview.
 */
const QUICK_VIEW_PREVIEW_SCROLL_KEYS = new Set([
  "ArrowUp",
  "ArrowDown",
  "PageUp",
  "PageDown",
  "Home",
  "End",
  "ArrowLeft",
  "ArrowRight",
  " ",
]);

/**
 * Bare nav key over the focused quick-view preview — let native scrolling
 * run. Shift+Space is the one modified key: it scrolls back a page.
 */
function isQuickViewPreviewScrollKey(event: KeyEventLike): boolean {
  if (event.ctrlKey || event.altKey || event.metaKey === true || (event.shiftKey && event.key !== " ")) {
    return false;
  }
  return QUICK_VIEW_PREVIEW_SCROLL_KEYS.has(event.key);
}
