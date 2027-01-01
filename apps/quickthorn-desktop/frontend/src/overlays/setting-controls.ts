/**
 * The settings write path, and the three control state machines every
 * Config UI setting is built from (group 6 / tasks 6.1-6.2).
 *
 * # The one rule this file exists to enforce
 *
 * > After a write the UI SHALL show the value the store actually holds, so a
 * > value the store refused can never be displayed as saved.
 * > *(specs/desktop-config-ui/spec.md)*
 *
 * A settings screen that shows a value the program did not accept is worse
 * than no control at all, so every write here is a **dispatch → re-query**
 * round trip ({@link updateSettings}) and every control below *settles* onto
 * the re-read value rather than onto the value that was picked. Per ADR-0048
 * an out-of-set choice crosses the wire as a plain `String` and comes back as
 * a typed `SettingsInvalidChoice` refusal — that refusal is a feature to
 * surface, not an error to prevent, so each controller reverts its displayed
 * value to the stored one and reports the reason.
 *
 * # …without letting the control lag the keyboard
 *
 * The obvious way to guarantee the rule above is to derive the control's live
 * state from the round trip. That is the exact defect a reviewer measured on
 * the theme picker: three ArrowDown presses landing two positions short,
 * because each press read the same not-yet-updated "current" value. So each
 * controller keeps a **private, synchronous** field it alone advances on a
 * keystroke, and the settle only *corrects* it afterwards.
 *
 * The two rules meet at {@link WriteLedger}, which separates *knowing* what
 * the store holds from *deciding* what to display: every successful write
 * updates the first, and only a write with nothing newer still outstanding
 * moves the second. A slow round trip can never drag the display back over a
 * keystroke the user has already made, and a refusal never settles on a value
 * an in-flight write is about to invalidate.
 */
import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import type { Command, QueryResult, SettingsSnapshot } from "../generated/api";

/**
 * The optional-field bag `Command::UpdateSettings` carries.
 *
 * Extracted from the generated union rather than re-declared, so a control
 * can only name a field that actually exists on the wire, and so ADR-0048's
 * "one update command, every field optional" shape is checked by the compiler
 * instead of assumed. Each control sends only its own field.
 */
export type SettingsPatch = Extract<Command, { UpdateSettings: unknown }>["UpdateSettings"];

/** Read the whole settings snapshot fresh from core — the shared read
 *  `appearance.ts`'s `loadTheme` and `keymap.ts`'s `loadKeymapPreset` each do
 *  for their one field. */
export async function loadSettingsSnapshot(): Promise<SettingsSnapshot> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    // Same bridge-mismatch guard as `loadTheme` / `loadHotlist`.
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  return result.Settings;
}

/**
 * Write one or more settings fields and read the store back.
 *
 * The re-query is the point, not a courtesy: what this returns is what the
 * store holds, which is not necessarily what was asked for. Callers must
 * display *this* value.
 */
export async function updateSettings(patch: SettingsPatch): Promise<SettingsSnapshot> {
  const write = save(patch);
  writesInFlight.add(write);
  try {
    await write;
  } finally {
    writesInFlight.delete(write);
  }
  return loadSettingsSnapshot();
}

async function save(patch: SettingsPatch): Promise<void> {
  await dispatch({ UpdateSettings: patch });
}

const writesInFlight = new Set<Promise<void>>();

/**
 * Resolves once every write that is under way has ended, saved or refused.
 * Settings can be closed right after a switch was flipped; whoever reads the
 * store then would still find the old value.
 */
export async function settingsWritesSettled(): Promise<void> {
  await Promise.allSettled(writesInFlight);
}

/**
 * Bookkeeping for the writes a control has in flight, shared by all three
 * controllers below.
 *
 * A control issues writes faster than they settle (hold ArrowDown, or type on
 * after Enter), and each round trip is a full Tauri IPC + `settings.toml`
 * write + `Query::Settings` re-query — a window wide enough that ordinary use
 * interleaves, not a race. Three outcomes are all wrong:
 *
 * 1. Applying every settle in completion order lets a slow older write
 *    overwrite a newer keystroke — the defect that cost this slice two
 *    review rounds.
 * 2. Applying none of them lets a refused value stay on screen.
 * 3. Applying only the *newest* write's settle — the first fix here — breaks
 *    when an older success and a newer refusal cross: the refusal reverts to
 *    a "stored" value the older write is about to change, and that older
 *    write's own settle is then discarded for being stale, leaving the
 *    display on a value that is neither stored nor picked.
 *
 * 4. Letting *any* successful write update what the controller knows — the
 *    second fix here — is wrong for a different reason: `stored` is that
 *    generation's own `Query::Settings` re-query, and an older write's
 *    re-query can race a newer write's dispatch (Tauri runs concurrent
 *    command invocations on separate tasks, and a settings write does
 *    blocking file I/O). An older round trip returning *last* therefore
 *    carries an answer that is stale, not merely late.
 *
 * The rule that holds in all four cases splits "what does the store hold"
 * from "what should be on screen", and gives each its own ordering guard:
 *
 * - A **successful** write updates what the controller *knows* the store
 *   holds only if it is newer knowledge than what is already known
 *   ({@link mayLearn}) — its result is a snapshot taken at a moment, and a
 *   later-arriving older snapshot is stale. Knowledge is what a refusal
 *   reverts to, so it must be the newest available.
 * - Any result may move the **display** once no newer write is still
 *   outstanding ({@link mayApply}) — so a newer keystroke is never clobbered,
 *   and the last write back always leaves the screen showing what is known.
 *   It settles onto the *learned* value, not its own possibly-stale one.
 * - A **refusal** may move the display only when nothing else is outstanding
 *   ({@link isQuiet}); otherwise it just reports its reason and lets the
 *   write that is still running settle the display with the truth.
 */
class WriteLedger {
  #issued = 0;
  #outstanding = new Set<number>();
  /** Highest generation whose result was taken as the truth about the store. */
  #learned = 0;

  /** Claim a generation for a write about to be issued. */
  begin(): number {
    this.#issued += 1;
    this.#outstanding.add(this.#issued);
    return this.#issued;
  }

  /** Record that `generation`'s round trip has come back. */
  end(generation: number): void {
    this.#outstanding.delete(generation);
  }

  /** Whether `generation`'s successful result is newer knowledge about the
   *  store than what has already been learned. */
  mayLearn(generation: number): boolean {
    return generation > this.#learned;
  }

  /** Note that `generation`'s result is now what the store is known to hold. */
  markLearned(generation: number): void {
    this.#learned = generation;
  }

  /**
   * Whether `generation`'s completion may move the display: no newer write is
   * still running.
   *
   * There is deliberately no second "and nothing newer already settled it"
   * watermark. Once knowledge is watermarked by {@link mayLearn}, settling is
   * idempotent — every settle writes the same learned value — so such a
   * watermark could never be observed to change an outcome, and it would
   * strand the display on a refused value in one real interleaving: a refusal
   * that deferred (because an older write was still running) has nothing left
   * to correct it if that older write is then barred from settling.
   */
  mayApply(generation: number): boolean {
    for (const other of this.#outstanding) {
      if (other > generation) return false;
    }
    return true;
  }

  /** Whether every write this control issued has come back. */
  isQuiet(): boolean {
    return this.#outstanding.size === 0;
  }
}

/**
 * Keyboard-to-intent mapping for an `appearance-segmented` radiogroup
 * (task 02-7): ArrowRight/ArrowDown move the highlight forward, ArrowLeft/
 * ArrowUp move it back, Enter/Space confirm the highlighted option, and
 * every other key is not this control's to handle. Pure so it is unit
 * tested once and shared by every segmented control in Tools/General,
 * rather than each `onKeyDown` re-deriving the same `if` chain
 * `AppearanceSection.tsx`'s `listKeyDownFor` already hand-rolls.
 */
export function segmentedKeyAction(key: string): 1 | -1 | "confirm" | null {
  if (key === "ArrowRight" || key === "ArrowDown") return 1;
  if (key === "ArrowLeft" || key === "ArrowUp") return -1;
  if (key === "Enter" || key === " ") return "confirm";
  return null;
}

/** Keep an index inside `[0, count)` (or `0` when empty) — the same clamp
 *  shape as `clampSettingsIndex`/`clampKeymapIndex`/`clampPaletteIndex`. */
export function clampChoiceIndex(index: number, count: number): number {
  if (count <= 0) return 0;
  if (index < 0) return 0;
  if (index >= count) return count - 1;
  return index;
}

/** Shared keyboard handling for a segmented control whose highlight selects a value. */
export function segmentedKeyDownFor<T extends string>(
  controller: SettingChoiceController<T>,
  optionCount: number,
) {
  return (event: KeyboardEvent) => {
    const action = segmentedKeyAction(event.key);
    if (action === null) return;
    event.preventDefault();
    if (action === "confirm") {
      event.stopPropagation();
      void controller.confirmHighlighted();
      return;
    }
    void controller.select(clampChoiceIndex(controller.highlightIndex() + action, optionCount));
  };
}

/** One row of a settings choice list. */
export interface SettingChoiceOption<T extends string> {
  id: T;
  label: string;
}

/** Callbacks a {@link SettingChoiceController} reports through — wired to
 *  solid signals by the `.tsx`, to plain recorders by tests. */
export interface SettingChoiceCallbacks<T extends string> {
  /** The local, synchronous roving highlight moved. This is what the list's
   *  `aria-activedescendant`/`--active` row binds to — never `onApplied`. */
  onHighlightChange: (index: number) => void;
  /** A write settled: the value the store actually holds now. */
  onApplied: (value: T) => void;
  /** `null` clears a previously-shown refusal. */
  onError: (message: string | null) => void;
}

/**
 * Keyboard/click state machine behind a settings choice list.
 *
 * Generalises `appearance.ts`'s `ThemeListController` (which now delegates to
 * it) so the Appearance theme list, the Keymap preset list and every choice
 * in Tools/General share one tested implementation of both rules in this
 * file's header comment, rather than four near-copies that can drift.
 */
export class SettingChoiceController<T extends string> {
  #highlightIndex = 0;
  /** Index of the value the store is known to hold — what a refusal reverts
   *  the highlight to. Synchronous, so the revert never has to re-query.
   *  Updated by **every** successful write, including one whose result was
   *  too old to move the display: knowing what the store holds and deciding
   *  what to show are separate questions (see {@link WriteLedger}). */
  #storedIndex = 0;
  /** The same knowledge as `#storedIndex`, as a value — what `onSettled`
   *  receives, so a reload triggered by a stale-but-settling round trip is
   *  told the learned value rather than that round trip's own. */
  #storedValue: T | null = null;
  readonly #writes = new WriteLedger();

  constructor(
    private readonly options: readonly SettingChoiceOption<T>[],
    /** Persist `value` and answer what the store holds afterwards — always a
     *  dispatch → re-query round trip (see {@link updateSettings}). */
    private readonly write: (value: T) => Promise<T>,
    private readonly callbacks: SettingChoiceCallbacks<T>,
    /** Ran after a write that actually landed, with the stored value — used
     *  by the keymap editor to reload a listing the new preset redefines. */
    private readonly onSettled?: (value: T) => void | Promise<void>,
  ) {}

  /** Index of `value` in this controller's own option list, or `0`. */
  indexOf(value: T | null): number {
    const found = this.options.findIndex((option) => option.id === value);
    return found === -1 ? 0 : found;
  }

  /** Seed both the highlight and the known-stored value from the persisted
   *  setting — called once, after the initial `Query::Settings` resolves. */
  initialize(value: T): void {
    this.#storedIndex = this.indexOf(value);
    this.#storedValue = value;
    this.#highlightIndex = this.#storedIndex;
    this.callbacks.onHighlightChange(this.#highlightIndex);
  }

  /** The live highlight — current the instant `move`/`select` returns. */
  highlightIndex(): number {
    return this.#highlightIndex;
  }

  /** The option the highlight sits on. */
  highlighted(): SettingChoiceOption<T> | undefined {
    return this.options[this.#highlightIndex];
  }

  /** ArrowDown (`delta = 1`) / ArrowUp (`delta = -1`). */
  move(delta: number): void {
    void this.select(this.#highlightIndex + delta);
  }

  /** Pick the option at `index`: highlight it now, persist it, then settle
   *  the highlight onto whatever the store ended up holding. */
  async select(index: number): Promise<void> {
    this.#highlightIndex = clampChoiceIndex(index, this.options.length);
    this.callbacks.onHighlightChange(this.#highlightIndex);
    const option = this.options[this.#highlightIndex];
    if (!option) return;

    const generation = this.#writes.begin();
    this.callbacks.onError(null);
    try {
      const stored = await this.write(option.id);
      this.#writes.end(generation);
      if (this.#writes.mayLearn(generation)) {
        // Newer knowledge than anything learned so far: this is what the
        // store holds, and what a later refusal reverts to.
        this.#writes.markLearned(generation);
        this.#storedIndex = this.indexOf(stored);
        this.#storedValue = stored;
        this.callbacks.onApplied(stored);
      }
      if (!this.#writes.mayApply(generation)) return;
      // Settles onto the *learned* value, never this generation's own — an
      // older round trip returning last carries a stale read.
      this.#settleHighlight(this.#storedIndex);
      if (this.#storedValue !== null) await this.onSettled?.(this.#storedValue);
    } catch (err) {
      this.#writes.end(generation);
      this.callbacks.onError(err instanceof Error ? err.message : String(err));
      // A refused value must not remain displayed as selected — but a write
      // still in flight is about to say what the store really holds, and it
      // knows better than this refusal's snapshot of `#storedIndex` does.
      if (!this.#writes.isQuiet()) return;
      this.#settleHighlight(this.#storedIndex);
    }
  }

  /** Enter: re-affirm the current highlight — same "reaffirm rather than
   *  ignore" idiom as the section nav. */
  confirmHighlighted(): Promise<void> {
    return this.select(this.#highlightIndex);
  }

  #settleHighlight(index: number): void {
    this.#highlightIndex = index;
    this.callbacks.onHighlightChange(index);
  }
}

/** Callbacks a {@link SettingToggleController} reports through. */
export interface SettingToggleCallbacks {
  /** The checkbox's live state — flipped synchronously on the keystroke. */
  onValueChange: (value: boolean) => void;
  onError: (message: string | null) => void;
}

/**
 * A boolean setting behind a native checkbox.
 *
 * A checkbox whose `checked` is derived from the async round trip has the
 * same lag defect as the theme list in miniature — Space would appear to do
 * nothing until the write returned. So `#value` flips synchronously and the
 * settle only corrects it.
 */
export class SettingToggleController {
  #value = false;
  /** What the store is known to hold — see `SettingChoiceController`'s
   *  `#storedIndex` for why this tracks every successful write, not just the
   *  ones allowed to move the checkbox. */
  #stored = false;
  readonly #writes = new WriteLedger();

  constructor(
    private readonly write: (value: boolean) => Promise<boolean>,
    private readonly callbacks: SettingToggleCallbacks,
  ) {}

  initialize(value: boolean): void {
    this.#stored = value;
    this.#value = value;
    this.callbacks.onValueChange(value);
  }

  /** The live checked state — current the instant `set`/`toggle` is called. */
  value(): boolean {
    return this.#value;
  }

  /** Space/click on the checkbox. */
  toggle(): Promise<void> {
    return this.set(!this.#value);
  }

  async set(value: boolean): Promise<void> {
    this.#value = value;
    this.callbacks.onValueChange(value);

    const generation = this.#writes.begin();
    this.callbacks.onError(null);
    try {
      const stored = await this.write(value);
      this.#writes.end(generation);
      if (this.#writes.mayLearn(generation)) {
        this.#writes.markLearned(generation);
        this.#stored = stored;
      }
      if (!this.#writes.mayApply(generation)) return;
      // The learned value, never this generation's own — see the choice
      // controller's `select` for why an older result can be stale.
      this.#value = this.#stored;
      this.callbacks.onValueChange(this.#stored);
    } catch (err) {
      this.#writes.end(generation);
      this.callbacks.onError(err instanceof Error ? err.message : String(err));
      if (!this.#writes.isQuiet()) return;
      this.#value = this.#stored;
      this.callbacks.onValueChange(this.#stored);
    }
  }
}

/** Callbacks a {@link SettingTextController} reports through. */
export interface SettingTextCallbacks {
  /** What the input shows — updated on every keystroke, synchronously. */
  onDraftChange: (value: string) => void;
  /** What the store holds, once a submit settles. */
  onStoredChange: (value: string) => void;
  onError: (message: string | null) => void;
  /** Leave a rejected draft visible for correction; the stored value stays unchanged. */
  keepDraftOnError?: boolean;
}

/**
 * A freeform string setting (today: `tools.editor`).
 *
 * Unlike a choice or a toggle, typing is not a write — the draft is local and
 * synchronous, and only `submit()` (Enter, or the Save button) writes. The
 * settle then replaces the draft with the stored value, so a coercion or a
 * refusal cannot leave the input showing something the store does not hold.
 *
 * # …unless the user kept typing
 *
 * A submit's round trip is long enough to type several characters into, and
 * "hit Enter, then immediately start correcting it" is the *normal* way a
 * refused editor command gets fixed. Overwriting the draft unconditionally
 * threw those characters away — the refusal path worst of all, since it wiped
 * the correction back to the old stored value. So the draft carries its own
 * ownership token ({@link #draftEpoch}), bumped by every keystroke: a settle
 * rewrites the input only when the user has not typed since submitting.
 *
 * `onStoredChange` and `onError` are *not* conditional on it — the "Stored:"
 * line and the refusal's reason are what satisfy the spec rule ("the UI shows
 * the value the store actually holds"); only the draft overwrite is a
 * question of who owns the input right now.
 */
export class SettingTextController {
  #draft = "";
  #stored = "";
  /** Bumped by every keystroke. A submit remembers the value this had when
   *  it was issued; if it has moved by the time the round trip returns, the
   *  user owns the input and the settle leaves it alone. */
  #draftEpoch = 0;
  readonly #writes = new WriteLedger();

  constructor(
    private readonly write: (value: string) => Promise<string>,
    private readonly callbacks: SettingTextCallbacks,
  ) {}

  initialize(value: string): void {
    this.#stored = value;
    this.#draft = value;
    this.callbacks.onDraftChange(value);
    this.callbacks.onStoredChange(value);
  }

  /** What the input currently shows. */
  draft(): string {
    return this.#draft;
  }

  /** What the store held at the last settle. */
  stored(): string {
    return this.#stored;
  }

  /** One keystroke in the field — local only, nothing is written. Claims
   *  ownership of the input, so an in-flight submit's settle will not
   *  overwrite what is being typed now. */
  setDraft(value: string): void {
    this.#draftEpoch += 1;
    this.#draft = value;
    this.callbacks.onDraftChange(value);
  }

  /** Enter / Save: persist the draft, then show what the store holds. */
  async submit(): Promise<void> {
    const generation = this.#writes.begin();
    const draftEpoch = this.#draftEpoch;
    this.callbacks.onError(null);
    const submitted = this.#draft;
    try {
      const stored = await this.write(submitted);
      this.#writes.end(generation);
      if (this.#writes.mayLearn(generation)) {
        // What the store holds is the fact the "Stored:" line reports,
        // independent of who owns the input — but only when this result is
        // newer knowledge than what is already known.
        this.#writes.markLearned(generation);
        this.#stored = stored;
        this.callbacks.onStoredChange(stored);
      }
      if (!this.#writes.mayApply(generation)) return;
      this.#writeDraft(this.#stored, draftEpoch);
    } catch (err) {
      this.#writes.end(generation);
      this.callbacks.onError(err instanceof Error ? err.message : String(err));
      if (this.callbacks.keepDraftOnError || !this.#writes.isQuiet()) return;
      this.#writeDraft(this.#stored, draftEpoch);
    }
  }

  /** Put `value` in the input, unless the user has typed since `draftEpoch`
   *  was taken — in which case the input is theirs and stays as they left it. */
  #writeDraft(value: string, draftEpoch: number): void {
    if (this.#draftEpoch !== draftEpoch) return;
    this.#draft = value;
    this.callbacks.onDraftChange(value);
  }
}
