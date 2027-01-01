/**
 * Pure logic for the Keymap section of the Config UI (group 5 / tasks 5.1-5.6).
 *
 * The list comes straight from `Query::Commands` — the same wire call the
 * palette already uses (`./palette.ts`'s `loadPaletteCommands`), reused
 * rather than duplicated, since it is one query regardless of caller. Every
 * live chord per command is already in `CommandInfo.bindings`, so the
 * listing can never disagree with what the keys actually do (it comes from
 * the composed keymap, not a hand-maintained shipped table).
 *
 * # The capture rule (task 5.2)
 *
 * `overlays/suppress.ts` exists because feeding `ChordResolver` while a
 * dialog is open mutates its pending-prefix state even when the outcome is
 * discarded. `KeymapEditorController.captureKeydown` below is the other half
 * of that rule made concrete: while a field is armed it transcribes the raw
 * event with `keys/chord.ts` (which knows no command ids — see that file's
 * own guard test) and dispatches `Command::RebindKey` directly. It never
 * constructs a `ChordResolver`, never calls `query({ResolveChord: ...})`,
 * and never runs a captured chord's command. Reusing the resolver "just for
 * the parsing" is the specific mistake this forbids — see `keymap.test.ts`'s
 * "does not execute / never feeds ChordResolver" behavioural guard, and its
 * "the keymap editor never resolves or executes what it captures" structural
 * guard, which reads this file's and `KeymapSection.tsx`'s source (behaviour
 * cannot see a resolver call whose result is discarded, and node-environment
 * vitest cannot render the `.tsx` at all).
 *
 * # Two decisions this file makes explicit (task 5.3)
 *
 * - **Excluded keys**: `CAPTURE_EXCLUDED_KEYS` is exactly `{"Escape"}`.
 *   `Escape` disarms the capture rather than being transcribed and bound —
 *   otherwise an armed field is a trap (core has no `Escape` binding at
 *   all, per `keys/chord.ts`'s own doc comment, so a field that could only
 *   be left by pressing a *real* chord could never be left cleanly).
 *   Every further exclusion is a chord the user could then never bind from
 *   this GUI, so nothing else is excluded: a bare modifier press (`Ctrl`
 *   held on its own) already produces `null` from `chordFromEvent` and is
 *   handled by staying armed — that is `keys/chord.ts`'s own grammar, not a
 *   second exclusion list here.
 * - **Single chords only, not multi-key sequences.** The keymap grammar
 *   allows `Ctrl+K, Ctrl+S` (`quickthorn_core::keymap::chord`), and `RebindKey`'s
 *   wire `chord` field is a plain string that can carry one. Capturing a
 *   full sequence needs its own pending-sequence UI (an indicator, a way to
 *   cancel mid-sequence, a rule for when the sequence is "done") that is a
 *   materially bigger feature than this pass. What keeps this a defensible
 *   *first cut* rather than a silent truncation is that the limit is stated
 *   at both ends: the armed field says "press ONE chord — multi-key
 *   sequences are not recorded here" before anything is typed, and
 *   `formatRebindNotice` names the chord that was actually recorded
 *   afterwards. Capture ends the instant one non-excluded, non-modifier key
 *   arrives, so a user reaching for `Ctrl+K, Ctrl+S` is told what happened
 *   rather than left to find out at keypress time. They cannot express that
 *   sequence here yet; nothing they type is silently accepted-and-discarded.
 */
import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import { formatBindingsForIntro } from "../intro/registry";
import { chordFromEvent, type KeyEventLike } from "../keys/chord";
import { loadPaletteCommands } from "./palette";
import { SettingChoiceController } from "./setting-controls";
import { bindingDescription, favoriteBindings } from "./favoriteBindings";
import type { CommandInfo, KeymapPreset, QueryResult } from "../generated/api";

/**
 * Keys the capture field disarms on instead of transcribing — see this
 * file's header comment for the reasoning. A `Set`, not scattered
 * conditionals, so the list is one tested value rather than something a
 * future edit could grow accidentally.
 */
export const CAPTURE_EXCLUDED_KEYS: ReadonlySet<string> = new Set(["Escape"]);

/** Keep the highlighted index inside `[0, count)` (or `0` when empty) — same
 *  clamp shape as `clampChoiceIndex`/`clampPaletteIndex`/`clampSettingsIndex`. */
export function clampKeymapIndex(index: number, count: number): number {
  if (count <= 0) return 0;
  if (index < 0) return 0;
  if (index >= count) return count - 1;
  return index;
}

/** Load the (optionally filtered) command registry for the keymap editor.
 *  Delegates to the palette's loader — `Query::Commands` is one wire call
 *  with the same shape regardless of which surface asked. */
export function loadKeymapCommands(filter: string): Promise<CommandInfo[]> {
  return loadPaletteCommands(filter);
}

/**
 * One-line label for a command's live chords — **all** of them.
 *
 * Delegates to the intro's formatter rather than inventing a second spelling
 * of the same list: `CommandInfo.bindings` exists precisely because several
 * commands are bound at more than one chord, and a surface that renders one
 * representative teaches the wrong muscle memory. The editor renders each
 * chord as its own actionable row; this is the row's accessible name, so a
 * screen-reader user hears every chord the sighted list shows.
 */
export function formatKeymapBindings(bindings: readonly string[]): string {
  return formatBindingsForIntro(bindings);
}

/**
 * The count line beside the "Commands" heading — "128 commands", or
 * "3 of 128" once the filter narrows the list.
 *
 * Pure, and here rather than inline in the `.tsx`, because it is the one
 * place the editor tells a user their filter matched *nothing*: `0 of 128`
 * has to read as a filter result, never as an empty keymap. Singular/plural
 * is handled for the same reason the rest of this file spells chords out —
 * "1 commands" reads as a bug in the surface it appears on.
 */
export function keymapCommandCountLabel(shown: number, total: number, filtered: boolean): string {
  if (filtered) return `${shown} of ${total}`;
  return shown === 1 ? "1 command" : `${shown} commands`;
}

/**
 * Copy for a Help handoff whose command has since left the registry.
 *
 * The refusal is deliberate: silently selecting a *different* command would
 * put the user's next rebind on something they never asked for. Naming the
 * id that is gone is what lets them recognise a stale reference (an
 * uninstalled provider, a renamed command) instead of guessing.
 */
export const KEYMAP_MISSING_TARGET_TITLE = "Command no longer available";

export function keymapMissingTargetDetail(commandId: string): string {
  return `Quickthorn no longer registers ${commandId}. Nothing was changed.`;
}

/** Index of an exact command id in a loaded list, or `-1` when absent. */
export function keymapTargetIndex(
  commands: readonly CommandInfo[],
  commandId: string,
): number {
  return commands.findIndex((command) => command.id === commandId);
}

/**
 * What the armed capture banner says: which command is listening, and that
 * exactly one chord is taken.
 *
 * Says the single-chord rule up front rather than after the fact — see this
 * file's header for why capture records one chord, and `formatRebindNotice`
 * for the other half of telling the truth about it.
 */
export function keymapCaptureHint(title: string): string {
  const target = title.trim() === "" ? "this command" : title;
  return (
    `Press a shortcut for ${target} — Esc cancels. ` +
    "Only the first chord is recorded; multi-key sequences are not."
  );
}

/**
 * The inline notice after a successful rebind, or `null` when the chord was
 * free (nothing to report).
 *
 * Names **every** displaced command: one binding can shadow several longer
 * sequences at once (binding `Ctrl+K` displaces `Ctrl+K, Ctrl+S` *and*
 * `Ctrl+K, Ctrl+O`), and naming only the first hides exactly the fact the
 * user needs after moving a binding.
 */
export function formatDisplacedNotice(displaced: readonly string[]): string | null {
  if (displaced.length === 0) return null;
  return `That chord no longer reaches: ${displaced.join(", ")}`;
}

/**
 * The inline notice after a successful rebind.
 *
 * Names the chord that was **actually recorded**, not just the outcome. That
 * is what makes single-chord capture (see this file's header comment) an
 * honest first cut rather than a silent truncation: a user reaching for
 * `Ctrl+K, Ctrl+S` sees "Bound Ctrl+K to …" immediately, in the same place,
 * instead of discovering at keypress time that only the first chord stuck.
 */
export function formatRebindNotice(
  chord: string,
  title: string,
  displaced: readonly string[],
): string {
  const bound = `Bound ${chord} to ${title}.`;
  const notice = formatDisplacedNotice(displaced);
  return notice === null ? bound : `${bound} ${notice}`;
}

export interface RebindOutcome {
  /** Command ids this chord no longer reaches, per `QueryResult::KeymapRebound`. */
  displaced: string[];
}

/** Dispatch `Command::RebindKey` and unwrap the `KeymapRebound` result.
 *  Throws (propagating core's `CoreError`, or a bridge-mismatch error) on
 *  any refusal — callers must not swallow it into a generic failure. */
export async function rebindChord(chord: string, command: string): Promise<RebindOutcome> {
  const result = await dispatch({ RebindKey: { chord, command } });
  if (result === null || !("KeymapRebound" in result)) {
    const got = result === null ? "null" : Object.keys(result)[0];
    throw new Error(`expected a KeymapRebound result, got ${got}`);
  }
  return result.KeymapRebound;
}

/** Dispatch `Command::UnbindKey`. */
export async function unbindChord(chord: string): Promise<void> {
  await dispatch({ UnbindKey: { chord } });
}

/** Dispatch `Command::ResetKeymap` — `chord: null` resets every override. */
export async function resetKeymapChord(chord: string | null): Promise<void> {
  await dispatch({ ResetKeymap: { chord } });
}

export interface KeymapPresetOption {
  id: KeymapPreset;
  label: string;
  /** One line under the tile's name saying what picking it changes. The
   *  wire enum's own id (`vanilla-tc`) says nothing to a user who has not
   *  read the keymap file, and the label alone is barely better. */
  description: string;
}

/** The two shipped presets (`quickthorn_api::KeymapPreset`). A short, literal list
 *  like `SETTINGS_SECTIONS` — this wire enum is as rarely extended as
 *  `SortKey`/`SortDirection`, which take the same "hand-maintained pair"
 *  shape rather than a derived one. */
export const KEYMAP_PRESET_OPTIONS: readonly KeymapPresetOption[] = [
  {
    id: "quickthorn-default",
    label: "Quickthorn Default",
    description: "Quickthorn's own shortcuts, with the F-key row.",
  },
  {
    id: "vanilla-tc",
    label: "Vanilla",
    description: "Total Commander-style shortcuts.",
  },
];

/** Index of `preset` within `KEYMAP_PRESET_OPTIONS`, or `0` if absent.
 *
 *  Used by tests, not by the shipped path: production resolves the highlight
 *  through `SettingChoiceController`, which is handed the option list and the
 *  stored value and does its own lookup. This exists so a test can say "the
 *  row for `vanilla-tc`" without hardcoding a position that a reordered
 *  option list would silently invalidate — see `appearance.ts`'s
 *  `themeOptionIndex`, its twin. */
export function keymapPresetIndex(preset: KeymapPreset | null): number {
  const found = KEYMAP_PRESET_OPTIONS.findIndex((option) => option.id === preset);
  return found === -1 ? 0 : found;
}

/** Read the persisted preset fresh from core — mirrors `appearance.ts`'s
 *  `loadTheme`, so the picker never shows a stale default. */
export async function loadKeymapPreset(): Promise<KeymapPreset> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  return result.Settings.keymap.preset;
}

/** Persist a preset pick — re-queries after the write rather than trusting
 *  `preset`, the same "show what the store actually holds" rule
 *  `appearance.ts`'s `selectTheme` follows. */
export async function selectKeymapPreset(
  preset: KeymapPreset,
  onWritten?: () => void,
): Promise<KeymapPreset> {
  await dispatch({ UpdateSettings: { preset } });
  onWritten?.();
  return loadKeymapPreset();
}

/** Callbacks `KeymapEditorController` reports through. */
export interface KeymapListCallbacks {
  /** The (re)loaded, filtered command list. */
  onCommandsChange: (commands: readonly CommandInfo[]) => void;
  /** The local, synchronous roving highlight moved — see this class's own
   *  doc comment for why this is never derived from an async result. */
  onHighlightChange: (index: number) => void;
  /** A binding field armed or disarmed. */
  onArmedChange: (armed: boolean) => void;
  /** The reset-all confirm step armed or disarmed. */
  onResetAllArmedChange: (armed: boolean) => void;
  /** A rebind just succeeded — the chord that was actually recorded, and the
   *  full list of commands it displaced. */
  onRebound: (chord: string, displaced: readonly string[]) => void;
  /** The preset list's local, synchronous roving highlight moved — bound to
   *  the preset list's `aria-activedescendant`/`--active` row, never to
   *  `onPresetApplied` (same rule as `onHighlightChange`). */
  onPresetHighlightChange: (index: number) => void;
  /** `selectPreset`'s round trip settled — what the store actually holds
   *  now, which is not necessarily what was asked for. */
  onPresetApplied: (preset: KeymapPreset) => void;
  /** `null` clears a previously-shown error. */
  onError: (message: string | null) => void;
  /** A successful keymap write changed the shared command registry. */
  onRegistryChange?: () => void;
  /**
   * Wrap every keymap write so the dialog that owns this editor can see one
   * in flight. "Back to Keyboard Help" waits on exactly this: leaving must
   * not discard a rebind core has already been asked to make.
   */
  trackWrite?: <A extends unknown[], R>(write: (...args: A) => Promise<R>) => (...args: A) => Promise<R>;
}

/**
 * Keyboard/click state machine behind the keymap editor's command list.
 *
 * Modeled on `overlays/appearance.ts`'s `ThemeListController` — the theme
 * picker shipped deriving its highlight from an *async* signal (the applied
 * theme, only current once `selectTheme`'s round trip resolves), and a
 * reviewer measured three ArrowDown presses landing two positions short.
 * `#highlightIndex` here is the same fix: a private field this class alone
 * advances, synchronously, on every `move()` call — never derived from
 * `onCommandsChange`'s (async) reload. This list is far longer (69 commands,
 * filtered) than the four-item theme list, so the same defect would be
 * worse: `move()` never awaits anything.
 *
 * `#armed` gates which keys `move()`/`captureKeydown()` each get: while
 * armed, arrow keys (themselves legitimate chords — `Up`/`Down` in
 * `keys/chord.ts`'s grammar) must be captured, not used for list
 * navigation, so `move()` is a no-op whenever `#armed` is true.
 */
export class KeymapEditorController {
  #commands: CommandInfo[] = [];
  #allCommands: CommandInfo[] = [];
  #highlightIndex = 0;
  #armed = false;
  #resetAllArmed = false;
  #query = "";
  /** Counts reloads, so a slow answer to an older filter is not shown. */
  #reloads = 0;
  /**
   * The preset list's own state machine.
   *
   * Its highlight follows the same private-field rule as `#highlightIndex`
   * above, for the same reason: `selectPreset` is a dispatch → re-query →
   * reload round trip, and a highlight derived from it would drop presses
   * made while it is in flight. It is `./setting-controls.ts`'s shared
   * `SettingChoiceController` rather than a fourth hand-rolled copy — which
   * is also what fixed this list's filed refusal-display defect (task 6.1):
   * a refused preset used to leave the highlight, and therefore
   * `aria-selected`, on the option the store had rejected, while the
   * `Preset:` line above it still read the stored one.
   */
  readonly #preset: SettingChoiceController<KeymapPreset>;

  constructor(private readonly callbacks: KeymapListCallbacks) {
    // Constructed here, not as a field initializer: native class fields
    // initialize before the constructor body, where `callbacks` is assigned.
    this.#preset = new SettingChoiceController<KeymapPreset>(
      KEYMAP_PRESET_OPTIONS,
      this.#tracked((preset: KeymapPreset) =>
        selectKeymapPreset(preset, () => callbacks.onRegistryChange?.())),
      {
        onHighlightChange: (index) => callbacks.onPresetHighlightChange(index),
        onApplied: (preset) => callbacks.onPresetApplied(preset),
        onError: (message) => callbacks.onError(message),
      },
      // The reload is the point, not a courtesy: a preset redefines what
      // chords resolve to, so a listing left as it was would disagree with
      // the keys. It runs only for a write that actually landed.
      () => this.#reload(true),
    );
  }

  /** Route one write through the owner's tracker when it supplied one. */
  #tracked<A extends unknown[], R>(write: (...args: A) => Promise<R>): (...args: A) => Promise<R> {
    const track = this.callbacks.trackWrite;
    return track ? track(write) : write;
  }

  /** The currently loaded, filtered list. */
  commands(): readonly CommandInfo[] {
    return this.#commands;
  }

  /** How many commands the unfiltered list holds; 0 until it has loaded. */
  totalCommands(): number {
    return this.#allCommands.length;
  }

  /** The local highlight's current index — synchronous, always up to date
   *  the instant `move()` returns. */
  highlightIndex(): number {
    return this.#highlightIndex;
  }

  armed(): boolean {
    return this.#armed;
  }

  resetAllArmed(): boolean {
    return this.#resetAllArmed;
  }

  /** The command the highlight currently sits on, if the list is non-empty. */
  highlightedCommand(): CommandInfo | undefined {
    return this.#commands[this.#highlightIndex];
  }

  /** Change the text filter and (re)load the list it names. Disarms any
   *  in-progress capture — a new filter changes which row index N means. */
  async setQuery(query: string): Promise<void> {
    this.#query = query;
    if (this.#armed) {
      this.#armed = false;
      this.callbacks.onArmedChange(false);
    }
    await this.#reload();
  }

  async refresh(): Promise<void> { await this.#reload(true); }

  async #reload(afterWrite = false): Promise<void> {
    const reload = ++this.#reloads;
    const query = this.#query;
    if (afterWrite && this.#query.trim() && this.#allCommands.some(command => favoriteBindings(command).length)) {
      this.#allCommands = await loadKeymapCommands("");
    }
    const ranked = await loadKeymapCommands(query);
    if (!query.trim()) this.#allCommands = ranked;
    if (reload !== this.#reloads) {
      // The filter changed meanwhile. Only the total is still of use.
      this.callbacks.onCommandsChange(this.#commands);
      return;
    }
    const tokens = query.toLocaleLowerCase().trim().split(/\s+/).filter(Boolean);
    const commands = tokens.length ? [...ranked, ...this.#allCommands.filter(command => !ranked.some(row => row.id === command.id) &&
      tokens.every(token => favoriteBindings(command).some(binding => bindingDescription(binding).toLocaleLowerCase().includes(token))))] : ranked;
    this.#commands = commands;
    this.#highlightIndex = clampKeymapIndex(this.#highlightIndex, commands.length);
    this.callbacks.onCommandsChange(commands);
    this.callbacks.onHighlightChange(this.#highlightIndex);
  }

  /** ArrowDown (`delta = 1`) / ArrowUp (`delta = -1`). No-op while armed —
   *  see the class doc comment. */
  move(delta: number): void {
    this.select(this.#highlightIndex + delta);
  }

  /** A specific row was clicked. Unlike `ThemeListController.select`, moving
   *  the highlight here has no side effect of its own — a command is not
   *  "applied" by being highlighted; the actions beside the list act on it.
   *  No-op while armed, for the same reason `move` is. */
  select(index: number): void {
    if (this.#armed) return;
    this.#highlightIndex = clampKeymapIndex(index, this.#commands.length);
    this.callbacks.onHighlightChange(this.#highlightIndex);
  }

  /** Arm the highlighted row's binding field to capture the next chord. */
  arm(): void {
    if (this.#commands.length === 0 || this.#armed) return;
    this.#armed = true;
    this.callbacks.onError(null);
    this.callbacks.onArmedChange(true);
  }

  /** Cancel an in-progress capture without binding anything. */
  disarm(): void {
    if (!this.#armed) return;
    this.#armed = false;
    this.callbacks.onArmedChange(false);
  }

  /**
   * Handle one raw keydown while a field is armed. See this file's header
   * comment for the capture rule this must follow: transcribe with
   * `chordFromEvent`, never feed `ChordResolver`, never execute anything.
   */
  async captureKeydown(event: KeyEventLike & { key: string }): Promise<void> {
    if (!this.#armed) return;

    if (CAPTURE_EXCLUDED_KEYS.has(event.key)) {
      // Escape "closes the editor" (task 5.3): exits capture rather than
      // being transcribed and bound, and rather than leaving the field
      // armed — an armed field with no way out is a trap.
      this.disarm();
      return;
    }

    const chord = chordFromEvent(event);
    if (chord === null) {
      // A bare modifier press (`Ctrl` held on its own, etc.) — keep
      // waiting; this is `keys/chord.ts`'s own grammar, not a second
      // exclusion list.
      return;
    }

    const command = this.highlightedCommand();
    // Single-chord capture: this key IS the whole captured input. Disarm
    // before dispatching so a slow round trip cannot receive a second
    // keystroke while still "armed" for the same field.
    this.disarm();
    if (!command) return;

    try {
      const result = await this.#tracked(rebindChord)(chord, command.id);
      this.callbacks.onRegistryChange?.();
      this.callbacks.onRebound(chord, result.displaced);
      await this.#reload(true);
    } catch (err) {
      this.callbacks.onError(err instanceof Error ? err.message : String(err));
    }
  }

  /** Unbind one live chord entirely. */
  async unbind(chord: string): Promise<void> {
    try {
      await this.#tracked(unbindChord)(chord);
      this.callbacks.onRegistryChange?.();
      this.callbacks.onError(null);
      await this.#reload(true);
    } catch (err) {
      this.callbacks.onError(err instanceof Error ? err.message : String(err));
    }
  }

  /** Reset one chord's override, restoring whatever the lower layer
   *  (shipped default / preset) supplies for that exact chord. */
  async resetChord(chord: string): Promise<void> {
    try {
      await this.#tracked(resetKeymapChord)(chord);
      this.callbacks.onRegistryChange?.();
      this.callbacks.onError(null);
      await this.#reload(true);
    } catch (err) {
      this.callbacks.onError(err instanceof Error ? err.message : String(err));
    }
  }

  /** Seed the preset highlight from the persisted preset — called once,
   *  after `loadKeymapPreset()` resolves (mirrors `ThemeListController`'s
   *  `initialize`). Also records the value a refused write reverts to. */
  initializePreset(preset: KeymapPreset): void {
    this.#preset.initialize(preset);
  }

  /** The preset highlight's current index — synchronous, current the instant
   *  `movePreset`/`selectPreset` returns. */
  presetIndex(): number {
    return this.#preset.highlightIndex();
  }

  /** ArrowDown (`delta = 1`) / ArrowUp (`delta = -1`) on the preset list. */
  movePreset(delta: number): void {
    this.#preset.move(delta);
  }

  /**
   * Persist the preset at `index`, reload the listing it produces, and settle
   * the highlight onto what the store actually ended up holding.
   *
   * `selectKeymapPreset` re-queries after the write, so what is reported —
   * and highlighted — is the stored preset rather than the requested one; a
   * refused write leaves both the `Preset:` line and the highlighted row on
   * the preset that is really in effect, plus the refusal's reason.
   */
  selectPreset(index: number): Promise<void> {
    return this.#preset.select(index);
  }

  /** Arm the reset-all confirm step (a destructive action gets a two-step
   *  confirm, the same "arm, then a second act confirms" shape as a binding
   *  field, rather than firing on a single click). */
  requestResetAll(): void {
    this.#resetAllArmed = true;
    this.callbacks.onResetAllArmedChange(true);
  }

  /** Cancel a pending reset-all confirm without dispatching anything. */
  cancelResetAll(): void {
    if (!this.#resetAllArmed) return;
    this.#resetAllArmed = false;
    this.callbacks.onResetAllArmedChange(false);
  }

  /** Confirm reset-all. A no-op unless `requestResetAll()` armed it first —
   *  this is what stops a single stray Enter from clearing every override. */
  async confirmResetAll(): Promise<void> {
    if (!this.#resetAllArmed) return;
    this.#resetAllArmed = false;
    this.callbacks.onResetAllArmedChange(false);
    try {
      await this.#tracked(resetKeymapChord)(null);
      this.callbacks.onRegistryChange?.();
      this.callbacks.onError(null);
      await this.#reload(true);
    } catch (err) {
      this.callbacks.onError(err instanceof Error ? err.message : String(err));
    }
  }
}
