/**
 * Feeding chords to core and acting on what comes back.
 *
 * Core owns resolution, including the multi-key prefix state — a sequence
 * like `Ctrl+K, Ctrl+S` resolves only once its second chord arrives. What the
 * frontend owns is the *accumulating sequence*: which chords have been fed
 * and not yet resolved. That is not a keymap, it is a cursor into one, and
 * core tells it on every feed whether to keep going.
 */
import { isDockEntry } from "../commandDockState";
import { query } from "../api";
import { execute, executeFavoriteActivation } from "../coreCommandGateway";
import type { FavoriteRelocationHandoff } from "../overlays/favoriteRelocation";
import type {
  ChordResolution,
  FolderOpenResult,
  HotlistGoArgs,
  QueryResult,
  UserCommandRunOutcome,
} from "../generated/api";
import { requiresHotlistPicker, targetedFavoriteArgs, waitForFolderOpen } from "../overlays/hotlist";
import { CoreError } from "../coreError";
import { isComparisonControl, opensFindPanelWithoutExecute, opensQuickMenuWithoutExecute } from "../overlays/routing";
import {
  combinedCursorMovementCommand,
  cursorMovementDispatch,
  isCursorMovementCommand,
  type CursorMovementDispatch,
} from "../panel/cursorMovement";
import { isPageCommand, treePageRows } from "../panel/viewports";
import { chordFromEvent, type KeyEventLike } from "./chord";
import {
  confirmableDeleteCommand,
  confirmationRequiredReason,
  confirmationRequiredTarget,
} from "./confirmDelete";
import { requiresInlineRename, requiresNamePrompt } from "./namePrompt";

/** The answers of pair and group activation and of Undo open. */
export type PlaceActivationResult = Extract<QueryResult, { PairOpen: unknown } | { GroupOpen: unknown } | { UndoOpen: unknown }>;

/** Pane side carried on executed outcomes when chord args include `pane`. */
export type ExecutedPane = "left" | "right";

/** Optional collaborators a `ChordResolver` consults at execute time. */
export interface ChordResolverOptions {
  execute?: typeof execute;
  /** Capture rendered identity synchronously, before asynchronous chord resolution. */
  captureShellAction?: () => (id: string) => Promise<boolean>;
  onFolderOpenProgress?: (progress: FolderOpenResult | null, args: HotlistGoArgs) => void;
  /** A pair, group or Undo open answer to a command run from a chord; the shell shows its outcome. */
  onPlaceResult?: (result: PlaceActivationResult) => void;
  /** Outcome returned by a keybinding to `user_command.run` (confirmation prompt, capture run id, or launch notice). */
  onUserCommandOutcome?: (outcome: UserCommandRunOutcome) => void;
  /**
   * The active pane's current page size in rows, consulted when a resolved
   * `cursor.page_up`/`cursor.page_down` carries no `rows` of its own. Core
   * defaults a missing page size to 1 — "PgUp moves one row" — because
   * viewport geometry is the frontend's to supply (see `PageArgs` in
   * `command/args.rs`). Returning `undefined` (panel not mounted yet) keeps
   * that core default.
   */
  pageRows?: (pane?: ExecutedPane) => number | undefined;
  /**
   * Entries one Up/Down moves in a pane (the grid width in Thumbnails view),
   * so combined held-key movement pages by whole grid rows. Default 1.
   */
  verticalStep?: (pane?: ExecutedPane) => number;
  /**
   * Optional scope key for caching core's `ResolveChord` answers across
   * repeated key presses. Returning `null` (or omitting the option) bypasses
   * the cache and queries core every time. Call {@link ChordResolver.invalidateCache}
   * whenever the keymap or tree focus state may have changed.
   */
  cacheKey?: () => string | null;
  /**
   * Invoked when a resolved command contributes to the optimistic preview.
   * Absorbed movement calls it at absorption time; the later combined
   * dispatch does not call it again. `discardQueued` marks Home/End replacing
   * earlier queued movement, while `inFlight` names the one landing that can
   * still arrive first. An optional completion receives the dispatch outcome,
   * including combined moves. Preview preparation must stay cheap.
   */
  onWillExecute?: (
    id: string,
    rows?: number,
    discardQueued?: boolean,
    inFlight?: MovementPreviewInFlight,
    pane?: ExecutedPane,
    args?: unknown,
  ) => unknown;
}

export interface MovementPreviewInFlight {
  id: string;
  rows?: number;
  pane?: ExecutedPane;
}

interface ResolvedChord {
  resolution: ChordResolution;
  cacheableMovement: boolean;
}

interface HeldResolution {
  generation: number;
  request: Promise<ResolvedChord>;
}

/** What happened to a key press, for a caller that wants to show something. */
export type FeedOutcome =
  | { kind: "ignored" }
  | { kind: "pending"; sequence: readonly string[] }
  | { kind: "executed"; id: string; pane?: ExecutedPane; rows?: number; folderOpen?: FolderOpenResult; comparisonArgs?: Record<string, unknown>; dockInsert?: string; userCommandOutcome?: UserCommandRunOutcome }
  /** mkdir / create — collect a name in the UI dialog before Execute. */
  | { kind: "needsName"; id: string }
  /**
   * `file.rename` — open the row's inline editor. It carries the captured row
   * identity and submits `RenameArgs` through the same gateway; it is not the
   * generic `NameArgs` dialog.
   */
  | { kind: "needsRename"; id: string }
  /** hotlist.go without a name — open the hotlist picker, not NamePrompt. */
  | { kind: "needsHotlist"; args?: HotlistGoArgs }
  | { kind: "needsRelocation"; handoff: FavoriteRelocationHandoff }
  /**
   * Core refused the command for want of confirmation
   * (`ApiErrorKind::ConfirmationRequired`) and submitted nothing. `target` is
   * core's own naming of what would have been deleted; the shell asks, and on
   * acceptance re-issues `id` confirmed (`keys/confirmDelete.ts`).
   *
   * Reached only because core refused: the command is dispatched first, with
   * exactly the args its chord carries.
   */
  | { kind: "needsConfirmation"; id: string; target: string }
  | { kind: "unbound"; sequence: readonly string[] }
  | { kind: "failed"; message: string; pane?: ExecutedPane; error?: CoreError; favoriteArgs?: HotlistGoArgs };

/**
 * Accumulates chords until core resolves them.
 *
 * Deliberately a tiny class rather than free functions: the pending sequence
 * is state, and making it explicit is what stops it being smuggled into a
 * module-level variable that two panes would then share.
 */
type MovementDispatch = CursorMovementDispatch & { bindingChord: string };

interface QueuedMovement extends MovementDispatch {
  previews: Array<(accepted: boolean) => void>;
  finish: (outcome: FeedOutcome) => void;
}

interface MovementDelivery {
  before: Promise<void>;
  blocked: boolean;
  repeat: boolean;
  release: () => void;
}

export class ChordResolver {
  #captureShellAction: ChordResolverOptions["captureShellAction"];
  #onFolderOpenProgress: ChordResolverOptions["onFolderOpenProgress"];
  #onPlaceResult: ChordResolverOptions["onPlaceResult"];
  #onUserCommandOutcome: ChordResolverOptions["onUserCommandOutcome"];
  #folderOperation = 0;
  #sequence: string[] = [];
  #pageRows: ((pane?: ExecutedPane) => number | undefined) | undefined;
  #verticalStep: ((pane?: ExecutedPane) => number) | undefined;
  #cacheKey: (() => string | null) | undefined;
  #cacheGeneration = 0;
  #resolutionCache = new Map<string, ChordResolution>();
  #onWillExecute: ChordResolverOptions["onWillExecute"];
  #heldMovement = new Map<string, HeldResolution>();
  #holdGeneration = 0;
  #ordinaryBarrierGeneration = 0;
  #movementInFlight = false;
  #movementQueue: QueuedMovement[] = [];
  #movementDeliveryTail = Promise.resolve();
  #movementDeliveriesReserved = 0;
  #activeMovement: MovementDispatch | null = null;
  // Once the browser marks a movement keydown as auto-repeat, its local
  // previews keep moving but queued core work waits for keyup. Otherwise a
  // fast core drains many tiny batches, and each landing triggers another
  // window query that starves the WebKit input loop.
  #deferMovementDrain = false;
  /**
   * Core's `reason` for the most recently resolved `needsConfirmation`
   * outcome, or `null`.
   *
   * Deliberately not a field on {@link FeedOutcome} itself: callers assert
   * that outcome's exact shape (`resolver.test.ts`), and adding a field there
   * would change what a `toEqual` on it already checks. This is the side
   * channel `keys/keyboardRoute.ts` reads it through instead, to fill
   * {@link ConfirmDeleteRequest.reason}. Reset on every feed, so a stale
   * reason from an earlier refusal can never attach to a later, unrelated
   * one.
   */
  #lastConfirmationReason: string | null = null;

  readonly #execute: typeof execute;

  constructor(options: ChordResolverOptions = {}) {
    this.#execute = options.execute ?? execute;
    this.#captureShellAction = options.captureShellAction;
    this.#onFolderOpenProgress = options.onFolderOpenProgress;
    this.#onPlaceResult = options.onPlaceResult;
    this.#onUserCommandOutcome = options.onUserCommandOutcome;
    this.#pageRows = options.pageRows;
    this.#verticalStep = options.verticalStep;
    this.#cacheKey = options.cacheKey;
    this.#onWillExecute = options.onWillExecute;
  }

  /** Chords fed so far and not yet resolved — for a "pending" indicator. */
  get sequence(): readonly string[] {
    return this.#sequence;
  }

  /** See {@link ChordResolver.#lastConfirmationReason}. */
  get lastConfirmationReason(): string | null {
    return this.#lastConfirmationReason;
  }

  /** Drop cached core chord resolutions after keymap or focus-context changes. */
  invalidateCache(): void {
    this.#cacheGeneration += 1;
    this.#resolutionCache.clear();
    this.#heldMovement.clear();
  }

  /** Abandon a partial sequence (a click elsewhere, a lost focus). */
  reset(): void {
    this.#holdGeneration += 1;
    this.#sequence = [];
    this.#heldMovement.clear();
    this.#drainAfterDeliveredInputs();
  }

  /** Forget the cached resolution for one physical key hold. */
  release(event: KeyEventLike): void {
    this.#holdGeneration += 1;
    this.#heldMovement.delete(physicalHoldKey(event));
    this.#drainAfterDeliveredInputs();
  }

  /**
   * Feed one key event.
   *
   * Every outcome clears or extends the sequence explicitly. An `Unbound`
   * result clears it rather than holding on: a user who typed a prefix and
   * then something unrelated has abandoned the sequence, and keeping it would
   * make the *next* unrelated key resolve strangely.
   */
  async feed(event: KeyEventLike, beforeDockEntry?: () => boolean | Promise<boolean>, dockOnly = false): Promise<FeedOutcome> {
    const shellAction = this.#captureShellAction?.();
    const generation = ++this.#holdGeneration;
    const chord = chordFromEvent(event);
    if (chord === null) {
      this.#heldMovement.clear();
      this.#drainAfterDeliveredInputs();
      return { kind: "ignored" };
    }

    const holdKey =
      !dockOnly && this.#sequence.length === 0 && isBareKey(event) ? physicalHoldKey(event) : undefined;
    if (holdKey === undefined) {
      this.#heldMovement.clear();
      this.#drainAfterDeliveredInputs();
    }

    const delivery = holdKey === undefined
      ? undefined
      : this.#reserveMovementDelivery(event.repeat === true);
    return await this.#resolveAndExecute(chord, generation, holdKey, delivery, shellAction, beforeDockEntry, dockOnly);
  }

  async #resolveAndExecute(
    chord: string,
    generation: number,
    holdKey?: string,
    delivery?: MovementDelivery,
    shellAction?: (id: string) => Promise<boolean>,
    beforeDockEntry?: () => boolean | Promise<boolean>,
    dockOnly = false,
  ): Promise<FeedOutcome> {
    this.#lastConfirmationReason = null;
    let candidate: string[] | undefined;
    let resolved: ResolvedChord;
    let held = holdKey === undefined ? undefined : this.#heldMovement.get(holdKey);
    let ownsHeldRequest = false;
    try {
      if (held !== undefined) {
        resolved = await held.request;
        if (!resolved.cacheableMovement) {
          // The first delivery owns a Pending/Unbound/non-movement answer.
          // Later repeats wait until it has updated the ordinary chord state,
          // then resolve again from that state rather than consuming the same
          // answer twice.
          await delivery?.before;
          return await this.#resolveAndExecute(chord, generation, undefined, delivery, shellAction, beforeDockEntry);
        }
      } else {
        // A new physical key cannot build its candidate ahead of an earlier
        // bare key whose answer may turn into a multi-chord prefix. Same-hold
        // repeats still share the request above and pay no extra round trip.
        if (delivery?.blocked) {
          await delivery.before;
        }
        candidate = dockOnly ? [chord] : [...this.#sequence, chord];
        const request = this.#resolve(candidate);
        if (holdKey !== undefined) {
          held = { generation, request };
          this.#heldMovement.set(holdKey, held);
          ownsHeldRequest = true;
        }
        resolved = await request;
      }
    } catch (err) {
      if (!ownsHeldRequest && delivery?.blocked) {
        await delivery?.before;
      }
      delivery?.release();
      if (holdKey !== undefined && this.#heldMovement.get(holdKey) === held) {
        this.#heldMovement.delete(holdKey);
      }
      this.#ordinaryBarrierGeneration = Math.max(
        this.#ordinaryBarrierGeneration,
        generation,
      );
      this.#sequence = [];
      return { kind: "failed", message: err instanceof Error ? err.message : String(err) };
    }

    const resolution = resolved.resolution;
    if (!resolved.cacheableMovement) {
      this.#ordinaryBarrierGeneration = Math.max(
        this.#ordinaryBarrierGeneration,
        generation,
      );
      this.#clearHeldThrough(generation);
      delivery?.release();
      this.#drainAfterDeliveredInputs();
    }

    if (resolution === "Pending") {
      delivery?.release();
      if (dockOnly) {
        this.#sequence = [];
        return { kind: "ignored" };
      }
      const pending = candidate ?? [...this.#sequence, chord];
      this.#sequence = pending;
      return { kind: "pending", sequence: pending };
    }
    if (resolution === "Unbound") {
      delivery?.release();
      this.#sequence = [];
      const unbound = candidate ?? [...this.#sequence, chord];
      return { kind: "unbound", sequence: unbound };
    }

    const bindingChord = (candidate ?? [...this.#sequence, chord]).join(", ");
    this.#sequence = [];
    const { id, args } = resolution.Command;
    if (dockOnly && !isDockEntry(id)) return { kind: "ignored" };
    if (isComparisonControl(id)) {
      delivery?.release();
      return { kind: "failed", message: "Use the controls on the comparison screen." };
    }
    if (shellAction !== undefined && await shellAction(id)) {
      delivery?.release();
      return { kind: "executed", id };
    }
    // Ctrl+D resolves to hotlist.go with no name — open the picker, never
    // Execute with a missing argument (and never the generic NamePrompt).
    if (requiresHotlistPicker(id, args)) {
      delivery?.release();
      const pickerArgs = isRecord(args) && (args.context != null || args.mode != null) ? args as HotlistGoArgs : undefined;
      return { kind: "needsHotlist", ...(pickerArgs ? { args: pickerArgs } : {}) };
    }
    // Chord bindings for mkdir/create omit the name; the shell prompts first.
    if (requiresNamePrompt(id)) {
      delivery?.release();
      return { kind: "needsName", id };
    }
    // Shift+F6's rename chord omits the name too, but its name comes from the
    // row's inline editor — a captured-identity edit, not a dialog.
    if (requiresInlineRename(id)) {
      delivery?.release();
      return { kind: "needsRename", id };
    }
    // Alt+F7 opens the find panel; only the panel's form dispatches
    // find.start (see overlays/routing.ts, opensFindPanelWithoutExecute).
    if (opensFindPanelWithoutExecute(id, isRecord(args) ? args : undefined) || opensQuickMenuWithoutExecute(id, args)) {
      delivery?.release();
      return { kind: "executed", id };
    }
    const record = isRecord(args) ? args : undefined;
    const movement = cursorMovementDispatch(id, record, this.#verticalStep?.(paneFromArgs(record)));
    if (movement !== null && holdKey !== undefined) {
      await delivery?.before;
      if (
        !ownsHeldRequest &&
        held !== undefined &&
        this.#ordinaryBarrierGeneration > held.generation &&
        this.#ordinaryBarrierGeneration < generation
      ) {
        // Drop the stale hold before retrying. A hold stored after the
        // barrier was raised (its press waited behind an earlier movement
        // delivery) survives `#clearHeldThrough`; retrying with it kept
        // meeting this same condition, an endless chain of resolved awaits
        // that starved the page until the renderer died (UX audit R1).
        if (this.#heldMovement.get(holdKey) === held) this.#heldMovement.delete(holdKey);
        return await this.#resolveAndExecute(chord, generation, holdKey, delivery, shellAction, beforeDockEntry);
      }
      const outcome = this.#queueOrExecuteMovement({ ...movement, bindingChord }, delivery?.repeat === true);
      delivery?.release();
      return await outcome;
    }
    delivery?.release();
    // Core computes inserts during Execute, using the active pane and cursor.
    if (isDockEntry(id) && beforeDockEntry && !await beforeDockEntry()) return { kind: "ignored" };
    return await this.#executeResolved(id, args, undefined, true, bindingChord);
  }

  #clearHeldThrough(generation: number): void {
    for (const [key, held] of this.#heldMovement) {
      if (held.generation <= generation) {
        this.#heldMovement.delete(key);
      }
    }
  }

  #reserveMovementDelivery(repeat: boolean): MovementDelivery {
    const before = this.#movementDeliveryTail;
    const blocked = this.#movementDeliveriesReserved > 0;
    this.#movementDeliveriesReserved += 1;
    let release!: () => void;
    let released = false;
    this.#movementDeliveryTail = new Promise<void>((resolve) => {
      release = () => {
        if (released) return;
        released = true;
        this.#movementDeliveriesReserved -= 1;
        resolve();
      };
    });
    return { before, blocked, repeat, release };
  }

  #drainAfterDeliveredInputs(): void {
    const delivered = this.#movementDeliveryTail;
    void delivered.then(() => this.#drainMovementQueue());
  }

  #drainMovementQueue(): void {
    if (
      this.#activeMovement !== null ||
      (this.#deferMovementDrain && this.#heldMovement.size > 0)
    ) {
      return;
    }
    const next = this.#movementQueue.shift();
    if (next === undefined) {
      this.#movementInFlight = false;
      this.#deferMovementDrain = false;
      return;
    }
    const dispatch =
      next.direction === undefined
        ? next
        : {
            ...next,
            id: next.gridWidth ? next.id : combinedCursorMovementCommand(next.direction),
            args: { ...next.args, rows: (next.rows ?? 0) / (next.gridWidth ?? 1) },
          };
    void this.#executeMovement(dispatch, false, next.id).then(outcome => {
      for (const settled of next.previews) settled(outcome.kind === "executed");
      next.finish(outcome);
    });
  }

  #queueOrExecuteMovement(
    movement: MovementDispatch,
    deferUntilRelease: boolean,
  ): Promise<FeedOutcome> {
    if (!this.#movementInFlight && !deferUntilRelease) {
      this.#movementInFlight = true;
      return this.#executeMovement(movement, true);
    }
    if (!this.#movementInFlight) {
      this.#movementInFlight = true;
    }
    if (deferUntilRelease) {
      this.#deferMovementDrain = true;
    }

    const movementPane = paneFromArgs(movement.args);
    const activePane = paneFromArgs(this.#activeMovement?.args);
    const samePaneInFlight =
      this.#activeMovement !== null && activePane === movementPane
        ? {
            id: this.#activeMovement.id,
            rows: this.#activeMovement.rows,
            ...(activePane === undefined ? {} : { pane: activePane }),
          }
        : undefined;
    const offered = this.#onWillExecute?.(
      movement.id,
      movement.rows,
      movement.direction === undefined,
      samePaneInFlight,
      movementPane,
      movement.args,
    );
    const settled = typeof offered === "function" ? offered as (accepted: boolean) => void : undefined;
    if (movement.direction === undefined) {
      const retained: QueuedMovement[] = [];
      for (const queued of this.#movementQueue) {
        if (sameMovementPane(queued.args, movement.args)) {
          for (const settle of queued.previews) settle(false);
          queued.finish({ kind: "ignored" });
        } else {
          retained.push(queued);
        }
      }
      this.#movementQueue = retained;
    } else {
      const last = this.#movementQueue[this.#movementQueue.length - 1];
      if (
        last?.direction === movement.direction &&
        last.gridWidth === movement.gridWidth &&
        sameMovementTarget(last.args, movement.args)
      ) {
        last.rows = (last.rows ?? 0) + (movement.rows ?? 0);
        last.args = { ...last.args, rows: last.rows };
        if (settled) last.previews.push(settled);
        return Promise.resolve({ kind: "ignored" });
      }
    }

    return new Promise<FeedOutcome>((finish) => {
      this.#movementQueue.push({ ...movement, finish, previews: settled ? [settled] : [] });
    });
  }

  async #executeMovement(
    movement: MovementDispatch,
    preview = false,
    outcomeId = movement.id,
  ): Promise<FeedOutcome> {
    this.#activeMovement = movement;
    const outcome = await this.#executeResolved(
      movement.id,
      movement.args,
      movement.rows,
      preview,
      movement.bindingChord,
    );
    // A later keydown may already have been delivered while its shared core
    // resolution is still settling. Let every delivery reserved before this
    // landing enter the ordered queue before choosing the next run.
    const deliveredBeforeLanding = this.#movementDeliveryTail;
    await deliveredBeforeLanding;
    this.#activeMovement = null;
    this.#drainMovementQueue();
    // Relative Arrow repeats use a page command only as a compact core
    // transport. Report the original command to the shell, or it will apply
    // PageDown/PageUp viewport scrolling on top of the local arrow preview.
    return outcome.kind === "executed" && outcome.id !== outcomeId
      ? { ...outcome, id: outcomeId }
      : outcome;
  }

  async #executeResolved(
    id: string,
    args: unknown,
    rows?: number,
    preview = true,
    bindingChord?: string,
  ): Promise<FeedOutcome> {
    let favoriteArgs: HotlistGoArgs | undefined;
    let folderOperation: number | undefined;
    let settlePreview: void | ((accepted: boolean) => void) = undefined;
    try {
      favoriteArgs = targetedFavoriteArgs(id, args);
      if (favoriteArgs) {
        // Omitted context belongs to core's one capture at dispatch. Preserve
        // stored args verbatim; supplied captures are already explicit.
        folderOperation = ++this.#folderOperation;
      }
      if (preview) {
        const offered = this.#onWillExecute?.(id, rows, false, undefined, paneFromArgs(isRecord(args) ? args : undefined), args);
        settlePreview = typeof offered === "function" ? offered as (accepted: boolean) => void : undefined;
      }
      const captured = favoriteArgs ? await executeFavoriteActivation(favoriteArgs, bindingChord) : undefined;
      const response = captured ? captured.response : await this.#execute(id, args, bindingChord);
      settlePreview?.(true);
      settlePreview = undefined;
      // Dispatch owns the short queue turn; provider/connection polling stays
      // outside it so another key or modal can run while this intent is held.
      if (response && ("PairOpen" in response || "GroupOpen" in response || "UndoOpen" in response)) this.#onPlaceResult?.(response);
      if (response && "UserCommandOutcome" in response) this.#onUserCommandOutcome?.(response.UserCommandOutcome);
      const folderOpen = response && "FolderOpen" in response
        ? await waitForFolderOpen(response.FolderOpen, undefined, progress => {
          if (favoriteArgs && folderOperation === this.#folderOperation) this.#onFolderOpenProgress?.(progress, favoriteArgs);
        }) : undefined;
      if (folderOpen?.relocation && captured && favoriteArgs) {
        if (folderOperation !== this.#folderOperation) return { kind: "ignored" };
        return { kind: "needsRelocation", handoff: { result: folderOpen, context: captured.context, args: favoriteArgs } };
      }
      const pane = favoriteArgs?.context
        ? (favoriteArgs.mode === "other" || favoriteArgs.mode === "other_new_tab" ? favoriteArgs.context.other.pane : favoriteArgs.context.source.pane)
        : paneFromArgs(isRecord(args) ? args : undefined);
      return {
        kind: "executed",
        id,
        ...(pane === undefined ? {} : { pane }),
        ...(rows === undefined ? {} : { rows }),
        ...(folderOpen ? { folderOpen } : {}),
        ...(response && "CmdlineInsertText" in response ? { dockInsert: response.CmdlineInsertText } : {}),
        ...(response && "UserCommandOutcome" in response ? { userCommandOutcome: response.UserCommandOutcome } : {}),
        ...((id === "compare.files" || id === "sync.start") && isRecord(args) ? { comparisonArgs: args } : {}),
      };
    } catch (err) {
      settlePreview?.(false);
      const target = confirmableDeleteCommand(id) ? confirmationRequiredTarget(err) : null;
      if (target !== null) {
        this.#lastConfirmationReason = confirmationRequiredReason(err);
        return { kind: "needsConfirmation", id, target };
      }
      const pane = favoriteArgs?.context?.source.pane ?? paneFromArgs(isRecord(args) ? args : undefined);
      const message = err instanceof Error ? err.message : String(err);
      return {
        kind: "failed",
        message: favoriteArgs && bindingChord && !message.startsWith(`Shortcut \`${bindingChord}\`:`)
          ? `Shortcut \`${bindingChord}\`: ${message}` : message,
        ...(pane === undefined ? {} : { pane }),
        ...(favoriteArgs ? { favoriteArgs, ...(err instanceof CoreError ? { error: err } : {}) } : {}),
      };
    } finally {
      if (favoriteArgs && folderOperation === this.#folderOperation) this.#onFolderOpenProgress?.(null, favoriteArgs);
    }
  }

  async #resolve(candidate: string[]): Promise<ResolvedChord> {
    const scope = this.#cacheKey?.() ?? null;
    const cacheId = scope === null ? null : `${scope}\0${candidate.join("\0")}`;
    if (cacheId !== null) {
      const cached = this.#resolutionCache.get(cacheId);
      if (cached !== undefined) {
        return this.#applyResolution(cached);
      }
    }
    const generation = this.#cacheGeneration;
    const result: QueryResult = await query({ ResolveChord: { sequence: candidate } });
    if (!("ChordResolution" in result)) {
      throw new Error(`expected a ChordResolution, got ${Object.keys(result)[0]}`);
    }
    const resolution = result.ChordResolution;
    if (
      cacheId !== null
      && generation === this.#cacheGeneration
      && (this.#cacheKey?.() ?? null) === scope
    ) {
      this.#resolutionCache.set(cacheId, resolution);
    }
    return this.#applyResolution(resolution);
  }

  #applyResolution(resolution: ChordResolution): ResolvedChord {
    if (resolution === "Pending" || resolution === "Unbound") {
      return { resolution, cacheableMovement: false };
    }
    const { id, args } = resolution.Command;
    const record = this.#withPageRows(id, isRecord(args) ? args : undefined);
    return {
      resolution: { Command: { id, args: isPageCommand(id, record) ? record : args } },
      cacheableMovement: isCursorMovementCommand(id),
    };
  }

  /**
   * Supply the page size for the paging commands when the binding carried
   * none — the one piece of viewport geometry core cannot know
   * (`panel/viewports.ts` owns the id set; the key layer may not name it).
   * An explicit `rows` in the keymap binding always wins.
   */
  #withPageRows(
    id: string,
    args: Record<string, unknown> | undefined,
  ): Record<string, unknown> | undefined {
    if (!isPageCommand(id, args)) {
      return args;
    }
    if (args != null && args.rows != null) {
      return args;
    }
    const rows = treePageRows(id, args) ?? this.#pageRows?.(paneFromArgs(args));
    if (rows == null) {
      return args;
    }
    return { ...args, rows };
  }
}

function isBareKey(event: KeyEventLike): boolean {
  return !event.ctrlKey && !event.altKey && !event.shiftKey && event.metaKey !== true;
}

function physicalHoldKey(event: KeyEventLike): string {
  if (event.code != null && event.code.length > 0) {
    return `code:${event.code}`;
  }
  const key = [...event.key].length === 1 ? event.key.toLowerCase() : event.key;
  return `key:${key}`;
}

/** Same movement destination/options, ignoring the row count being combined. */
function sameMovementTarget(
  left: Record<string, unknown> | undefined,
  right: Record<string, unknown> | undefined,
): boolean {
  const leftKeys = Object.keys(left ?? {}).filter((key) => key !== "rows");
  const rightKeys = Object.keys(right ?? {}).filter((key) => key !== "rows");
  if (leftKeys.length !== rightKeys.length) return false;
  return leftKeys.every(
    (key) =>
      Object.prototype.hasOwnProperty.call(right, key) &&
      sameNormalizedValue(left?.[key], right?.[key]),
  );
}

/** Whether two movement commands address the same pane. */
function sameMovementPane(
  left: Record<string, unknown> | undefined,
  right: Record<string, unknown> | undefined,
): boolean {
  return paneFromArgs(left) === paneFromArgs(right);
}

function sameNormalizedValue(left: unknown, right: unknown): boolean {
  if (Object.is(left, right)) return true;
  if (Array.isArray(left) || Array.isArray(right)) {
    return (
      Array.isArray(left) &&
      Array.isArray(right) &&
      left.length === right.length &&
      left.every((value, index) => sameNormalizedValue(value, right[index]))
    );
  }
  if (!isRecord(left) || !isRecord(right)) return false;
  const leftKeys = Object.keys(left);
  const rightKeys = Object.keys(right);
  return (
    leftKeys.length === rightKeys.length &&
    leftKeys.every(
      (key) =>
        Object.prototype.hasOwnProperty.call(right, key) &&
        sameNormalizedValue(left[key], right[key]),
    )
  );
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Extract `pane` from command args when it is a valid side. */
function paneFromArgs(args: Record<string, unknown> | undefined): ExecutedPane | undefined {
  if (args === undefined) return undefined;
  const pane = args.pane;
  if (pane === "left" || pane === "right") return pane;
  return undefined;
}
