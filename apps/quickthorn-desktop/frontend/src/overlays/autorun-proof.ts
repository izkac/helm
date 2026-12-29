import type { CommandInfo, LocationInfo, ThemeChoice, WorkspaceSnapshot } from "../generated/api";
import type { ExecutedPane } from "../keys/resolver";
import { themeAttribute } from "../theme";

/**
 * Did `QUICKTHORN_UI_AUTORUN=overlays` actually land a domain side effect?
 *
 * The autorun opens the palette via `palette.open`, then executes
 * `hotlist.add` the same way a palette confirm would, and re-queries
 * `Query::Hotlist`. `afterCount > beforeCount` is the whole rule — a
 * dialog that only opened, or an execute that never landed, leaves the
 * counts equal and must read as failure. Opening the overlay alone must
 * never pass.
 */
export function overlaysAutorunSucceeded(
  beforeCount: number,
  afterCount: number,
): boolean {
  return afterCount > beforeCount;
}

/**
 * Active tab path for a pane column — same field the locations autorun
 * asserts against after `locations.open`.
 */
export function activePanePath(
  workspace: WorkspaceSnapshot,
  pane: ExecutedPane,
): string | null {
  const column = pane === "left" ? workspace.left : workspace.right;
  const tab = column.tabs.find((t) => t.tab === column.active_tab);
  return tab?.path ?? null;
}

/**
 * Pick a location whose root is not the pane's current path — so a
 * successful `locations.open` must change the path. Prefer the first
 * differing entry (typically system `/` when the shell opened on a
 * subdirectory).
 */
export function pickLocationDifferingFrom(
  locations: LocationInfo[],
  currentPath: string,
): LocationInfo | null {
  return locations.find((loc) => loc.root !== currentPath) ?? null;
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=locations-menu` actually navigate the target pane?
 *
 * Success requires the post-open path to equal the chosen location root
 * *and* differ from the path before the pick. Opening the overlay alone
 * (or skipping `locations.open`) leaves `afterPath === beforePath` and
 * must fail — never stub success from dialog-open.
 */
export function locationsAutorunSucceeded(
  beforePath: string,
  afterPath: string,
  chosenRoot: string,
): boolean {
  return afterPath === chosenRoot && afterPath !== beforePath;
}

/**
 * Pick a theme for `QUICKTHORN_UI_AUTORUN=config-ui` to switch *to*, given what
 * `Query::Settings` currently holds.
 *
 * Two candidates are refused rather than one. The stored theme, obviously —
 * picking it would make "did the theme change" unfalsifiable. And `"system"`,
 * which deliberately resolves to **no** `data-theme` attribute at all
 * (`theme.ts`'s `ThemeAttribute`, ADR-0049): landing there, the autorun could
 * not tell a live re-apply from a shell that never touched the DOM, since
 * both leave the attribute absent. So the pick is always a theme with a
 * concrete attribute of its own, and the target value is read off the app's
 * own option list rather than hardcoded here.
 */
export function pickThemeDifferingFrom(
  options: readonly ThemeChoice[],
  current: ThemeChoice,
): ThemeChoice | null {
  return options.find((theme) => theme !== "system" && theme !== current) ?? null;
}

/**
 * Pick a chord from `candidates` that **no** command in `commands` is
 * currently bound at.
 *
 * A rebind onto an already-live chord would displace whatever held it, and
 * more importantly would make `Query::ResolveChord` answer with a command id
 * before the rebind as well as after — so a `RebindKey` that never reached
 * the keymap file (this slice's third live defect) would still look like a
 * success. Scanning **every** command's `bindings`, not just the row being
 * rebound: the chord only has to be free somewhere in the composed keymap.
 */
export function pickUnboundChord(
  candidates: readonly string[],
  commands: readonly Pick<CommandInfo, "bindings">[],
): string | null {
  const taken = new Set(commands.flatMap((command) => command.bindings));
  return candidates.find((chord) => !taken.has(chord)) ?? null;
}

/**
 * Pick a command the keymap editor can actually rebind to a bare chord.
 *
 * A chord carries no arguments, so `Command::RebindKey` dispatches with
 * `args: null` and refuses — as a typed `InvalidArguments` — any command
 * whose handler needs more (31 of the catalog's commands, per
 * `dispatch.rs`'s `RebindKey` arm). `CommandInfo.args_schema` is that
 * catalog's own answer travelling on the wire: a command registered with
 * `quickthorn_core::NoArgs` describes `null`, so `type: "null"` is read straight
 * off what core published rather than re-deriving the rule here or naming a
 * command id the autorun hopes is safe.
 *
 * Deliberately a *sufficient* test, not a complete one: three commands whose
 * argument types happen to deserialize from `null` are bindable too, and are
 * simply passed over. Picking a command that cannot be rebound would make
 * the run fail for a reason that is the fixture's fault, not the shell's.
 */
export function pickRebindableCommand<T extends Pick<CommandInfo, "args_schema">>(
  commands: readonly T[],
): T | null {
  return commands.find((command) => command.args_schema.type === "null") ?? null;
}

/** What `QUICKTHORN_UI_AUTORUN=config-ui` observed, re-read from core (and, for
 *  `themeAttr`, off the live document) after driving the overlay. */
export interface ConfigUiObservation {
  /** `ui.theme` as `Query::Settings` answered *before* the pick. */
  themeBefore: ThemeChoice;
  /** …and on a fresh `Query::Settings` after it — never the value asked for. */
  themeAfter: ThemeChoice;
  /** `document.documentElement`'s `data-theme` after the pick. */
  themeAttr: string | null;
  /** The chord the keymap editor's real rebind path recorded. */
  chord: string;
  /** The command it was asked to bind that chord to. */
  command: string;
  /** What a fresh `Query::ResolveChord` for `chord` answers now — `null` for
   *  `Unbound`/`Pending`, i.e. the chord still reaches nothing. */
  resolvedTo: string | null;
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=config-ui` actually reach the two capabilities the
 * Config UI exists to add, or did it merely open a dialog?
 *
 * Every clause is a distinct way the run could look green while the feature
 * stayed broken:
 *
 * - `themeAfter !== themeBefore` — the pick reached the settings store. A
 *   `Command::UpdateSettings` that silently failed leaves a re-query
 *   answering the old theme, exactly as `INTRO_UI_OK`'s "write that never
 *   landed" case did.
 * - `themeAttr === themeAttribute(themeAfter)` — and it reached the *DOM*,
 *   live, with no restart. A store that moved while the attribute did not is
 *   the F23 defect itself.
 * - `themeAttr !== null` — the landing theme is an explicit one; see
 *   `pickThemeDifferingFrom` for why "system" would prove nothing.
 * - `resolvedTo === command`, with both non-empty — the rebound chord now
 *   really reaches that command through `Query::ResolveChord`, the same
 *   resolution path a keypress uses. A `RebindKey` the shell accepted but
 *   never wrote to the keymap file leaves this `null`; two empty strings
 *   ("nothing was attempted") must not read as agreement.
 */
export function configUiAutorunSucceeded(observed: ConfigUiObservation): boolean {
  const themeMoved = observed.themeAfter !== observed.themeBefore;
  const themeReachedDom =
    observed.themeAttr !== null && observed.themeAttr === themeAttribute(observed.themeAfter);
  const rebindLanded =
    observed.chord.length > 0 &&
    observed.command.length > 0 &&
    observed.resolvedTo === observed.command;
  return themeMoved && themeReachedDom && rebindLanded;
}

/**
 * What `QUICKTHORN_UI_AUTORUN=viewer` observed after driving F3/`view.open` and
 * re-reading core — never the overlay's open signal alone.
 */
export interface ViewerAutorunObservation {
  /** Payload kind from a fresh `Query::View` after open; `null` if none. */
  openedPayloadKind: "text" | "hex" | "image" | null;
  /** Resolved mode from a fresh `Query::View` after `view.set_mode` hex. */
  modeAfterSwitch: "hex" | null;
  /** Fresh `Query::View` after dismiss failed with `NoViewerSession`. */
  closedClearedSession: boolean;
  /** Frame intervals sampled while paging the large fixture through View. */
  scrollFrameCount: number;
  /** Successful View page advances during the scroll segment. */
  scrollPages: number;
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=viewer` prove the viewer loop via fresh core re-queries?
 *
 * - `openedPayloadKind !== null` — a real View window arrived; dialog-open
 *   alone must never pass.
 * - `modeAfterSwitch === "hex"` — `view.set_mode` + re-query landed hex.
 * - `closedClearedSession` — after dismiss, View fails with NoViewerSession.
 * - `scrollFrameCount > 0` and `scrollPages > 0` — the scroll segment ran
 *   windowed View reads (not a no-op timer).
 */
export function viewerAutorunSucceeded(observed: ViewerAutorunObservation): boolean {
  return (
    observed.openedPayloadKind !== null &&
    observed.modeAfterSwitch === "hex" &&
    observed.closedClearedSession &&
    observed.scrollFrameCount > 0 &&
    observed.scrollPages > 0
  );
}

/**
 * What `QUICKTHORN_UI_AUTORUN=quick-view` observed after driving Ctrl+Q /
 * `view.quick_toggle` and re-reading core — never the local enable flag alone.
 */
export interface QuickViewAutorunObservation {
  /** Path from a fresh `Query::QuickView` after enable; `null` if none. */
  pathAfterEnable: string | null;
  /** Path from a fresh `Query::QuickView` after cursor move; `null` if none. */
  pathAfterCursorMove: string | null;
  /** Fresh `Query::QuickView` after toggle-off failed with `QuickViewDisabled`. */
  disabledAfterToggleOff: boolean;
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=quick-view` prove the loop via fresh core re-queries?
 *
 * - `pathAfterEnable !== null` — a real QuickView session arrived; flipping
 *   the local shell flag alone must never pass.
 * - `pathAfterCursorMove !== null` and differs from `pathAfterEnable` — cursor
 *   move synced the session to another file (discriminating fixture).
 * - `disabledAfterToggleOff` — after toggle-off, QuickView fails with
 *   `QuickViewDisabled`.
 */
export function quickViewAutorunSucceeded(observed: QuickViewAutorunObservation): boolean {
  return (
    observed.pathAfterEnable !== null &&
    observed.pathAfterCursorMove !== null &&
    observed.pathAfterCursorMove !== observed.pathAfterEnable &&
    observed.disabledAfterToggleOff
  );
}

/**
 * What `QUICKTHORN_UI_AUTORUN=find` observed after driving Alt+F7 / `find.start`
 * and re-reading core — never the overlay's open signal alone.
 */
export interface FindAutorunObservation {
  /** Hit count from a fresh `Query::Find` after the walk completed. */
  hitCountAfterComplete: number | null;
  /** Absolute path of the jumped hit (from the Find window before jump). */
  jumpedHitPath: string | null;
  /**
   * Cursor entry basename from a fresh `Query::Workspace` after jump —
   * must equal the jumped hit's leaf name.
   */
  cursorNameAfterJump: string | null;
  /** Fresh Find after Esc-cancel failed with `NoFindSession`. */
  cancelledClearedSession: boolean;
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=find` prove the find loop via fresh core re-queries?
 *
 * - `hitCountAfterComplete > 0` — form start + poll completed with real hits;
 *   dialog-open alone must never pass.
 * - `jumpedHitPath` and `cursorNameAfterJump` agree on the leaf — `find.jump`
 *   landed the pane cursor (discriminating: a no-op jump leaves cursor null
 *   or on a different name).
 * - `cancelledClearedSession` — after dismiss-with-cancel, Find fails with
 *   `NoFindSession`.
 */
export function findAutorunSucceeded(observed: FindAutorunObservation): boolean {
  if (
    observed.hitCountAfterComplete == null ||
    observed.hitCountAfterComplete <= 0
  ) {
    return false;
  }
  if (observed.jumpedHitPath == null || observed.cursorNameAfterJump == null) {
    return false;
  }
  const leaf = observed.jumpedHitPath.split(/[/\\]/).filter(Boolean).pop() ?? "";
  if (leaf === "" || leaf !== observed.cursorNameAfterJump) {
    return false;
  }
  return observed.cancelledClearedSession;
}

/**
 * What `QUICKTHORN_UI_AUTORUN=multi-rename` observed after driving Ctrl+M /
 * preview → apply → undo and re-reading core listings — never the overlay
 * open signal alone.
 */
export interface MultiRenameAutorunObservation {
  /** Basenames from a fresh ListWindow after apply settled. */
  namesAfterApply: string[] | null;
  /** Basenames from a fresh ListWindow after undo settled. */
  namesAfterUndo: string[] | null;
  /** True when Jobs reported the apply multi-rename job Completed. */
  applyJobCompleted: boolean;
  /** True when Query::Undo reported Ready for that exact apply job id. */
  globalUndoOwnedApply: boolean;
  /** True when the ordinary `undo` job reached Completed. */
  undoJobCompleted: boolean;
  /** True when a fresh Query::Undo after completion reported Empty. */
  globalUndoSpent: boolean;
  /** Expected renamed basenames (from the seed fixture constants). */
  expectedRenamed: readonly string[];
  /** Expected original basenames restored after undo. */
  expectedOriginals: readonly string[];
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=multi-rename` prove the loop via fresh listing queries?
 *
 * - `applyJobCompleted` — apply actually finished (not dialog-open alone).
 * - `namesAfterApply` contains every expected renamed name and none of the
 *   originals (discriminating: a no-op apply leaves originals).
 * - `namesAfterUndo` contains every original and none of the renamed names.
 * - global `Query::Undo` named that exact apply job before `file.undo`.
 * - the shared command produced a completed ordinary undo job.
 * - a fresh global query reported the one-shot slot spent.
 */
export function multiRenameAutorunSucceeded(
  observed: MultiRenameAutorunObservation,
): boolean {
  if (
    !observed.applyJobCompleted ||
    !observed.globalUndoOwnedApply ||
    !observed.undoJobCompleted ||
    !observed.globalUndoSpent
  ) {
    return false;
  }
  if (observed.namesAfterApply == null || observed.namesAfterUndo == null) {
    return false;
  }
  const afterApply = new Set(observed.namesAfterApply);
  const afterUndo = new Set(observed.namesAfterUndo);
  for (const name of observed.expectedRenamed) {
    if (!afterApply.has(name)) return false;
    if (afterUndo.has(name)) return false;
  }
  for (const name of observed.expectedOriginals) {
    if (afterApply.has(name)) return false;
    if (!afterUndo.has(name)) return false;
  }
  // Discriminating: renamed destinations must differ from each other and
  // from the originals so a collapse-to-one-name bug cannot pass.
  if (observed.expectedRenamed.length < 2) return false;
  if (new Set(observed.expectedRenamed).size !== observed.expectedRenamed.length) {
    return false;
  }
  return true;
}

/**
 * What `QUICKTHORN_UI_AUTORUN=connections` observed after driving the manager
 * through save → first-time connect + TOFU → listing → disconnect → delete
 * plus a host-key-mismatch refusal — never overlay-open alone.
 */
export interface ConnectionsAutorunObservation {
  saved: boolean;
  tofuAccepted: boolean;
  connected: boolean;
  credentialPresent: boolean;
  /** True when a fresh ListWindow through the connected remote saw the marker. */
  remoteListingOk: boolean;
  /** Provider kind from a fresh PaneChrome query below the mounted remote. */
  paneKind: string | null;
  /** Core-owned provider label from that same PaneChrome query. */
  paneLabel: string | null;
  /** Saved nickname supplied by the deterministic fixture. */
  expectedPaneLabel: string;
  disconnected: boolean;
  deleted: boolean;
  /** True when mismatch surfaced as a refusal (no accept affordance). */
  mismatchRefused: boolean;
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=connections` prove the full auth-aware loop?
 *
 * Every flag must be true — a connect that skipped TOFU, skipped listing,
 * or treated mismatch as acceptable cannot pass.
 */
export function connectionsAutorunSucceeded(
  observed: ConnectionsAutorunObservation,
): boolean {
  return (
    observed.saved &&
    observed.tofuAccepted &&
    observed.connected &&
    observed.credentialPresent &&
    observed.remoteListingOk &&
    observed.paneKind === "Sftp" &&
    observed.expectedPaneLabel.length > 0 &&
    observed.paneLabel === observed.expectedPaneLabel &&
    observed.disconnected &&
    observed.deleted &&
    observed.mismatchRefused
  );
}
