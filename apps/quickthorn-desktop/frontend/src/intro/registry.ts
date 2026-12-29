/**
 * Pure logic for the first-run keymap intro (`first-run-intro` spec).
 *
 * No DOM, no Solid — `vite.config.ts` pins vitest to `environment: "node"`,
 * so everything the intro decides (whether to show, what to send on
 * dismissal, how to group and order the live command list) has to be
 * expressible and testable as plain functions over data. `IntroOverlay.tsx`
 * is the thin, untested-by-vitest wrapper that calls these against the DOM.
 */
import type { Category, Command, CommandInfo, SettingsSnapshot } from "../generated/api";

/**
 * Shown only on a snapshot with `first_run_seen = false` — the predicate
 * `main.tsx` consults once, from the same boot-time `Query::Settings` call
 * that already applies the theme (see `loadAndApplyTheme`'s doc comment).
 */
export function shouldShowIntro(settings: SettingsSnapshot): boolean {
  return !settings.ui.first_run_seen;
}

/**
 * The `Command` dismissal sends — Esc, Enter, and the dismiss button all
 * build this and nothing else. `theme` is never named in the returned
 * object (not even as `undefined`): the spec requires dismissal to leave
 * the theme alone, and the wire type only guarantees that for a field this
 * shell never mentions.
 */
export function buildDismissalCommand(): Command {
  return { UpdateSettings: { first_run_seen: true } };
}

/**
 * Did the task 8.3 autorun's dismissal actually persist, judged from a
 * fresh `Query::Settings` snapshot taken *after* driving dismissal — never
 * from in-process state (a resolved promise, a dialog's `open` attribute
 * going false). Those only prove the dialog closed; a settings-store write
 * can fail closed (an unwritable path, a core refusal) while the dialog
 * still closes normally, and reporting success from that state is exactly
 * the false positive `INTRO_UI_OK` exists to rule out. `null` covers both
 * "the re-query threw" and "the bridge answered a different query" — a
 * caller that could not confirm persistence must never read as success
 * either.
 */
export function introAutorunSucceeded(settings: SettingsSnapshot | null): boolean {
  return settings != null && settings.ui.first_run_seen === true;
}

/**
 * The predicate `main.tsx`'s `onKeyDown` consults before feeding
 * `ChordResolver` — same precedent as the name prompt's
 * `namePromptId() != null` early return. Kept as a named function (rather
 * than inlining the boolean at the call site) so the guard has something
 * concrete to unit-test without a DOM: this repo's chord-isolation
 * defect class is exactly "the early return was missing or came after the
 * resolver was fed", and a test can watch this function's result, not the
 * resolver's side effects.
 */
export function shouldSuppressChordsForIntro(introOpen: boolean): boolean {
  return introOpen;
}

/** `"F1"`..`"F12"`, optionally prefixed by modifiers (`"Alt+F1"`) — the
 *  same function-key chords `quickthorn_core::keymap::chord::Chord` parses
 *  (`crates/quickthorn-core/src/keymap/chord.rs`), matched at the *end* of the
 *  chord string so a plain letter binding like `"Ctrl+F"` never matches. */
const FUNCTION_KEY_RE = /(?:^|\+)F(1[0-2]|[1-9])$/;

/** Is this one chord string a function-key binding? */
export function isFunctionKeyBinding(chord: string): boolean {
  return FUNCTION_KEY_RE.test(chord);
}

/** Is any of this command's current bindings a function key? Empty (an
 *  unbound command) is always `false`. */
export function hasFunctionKeyBinding(bindings: readonly string[]): boolean {
  return bindings.some(isFunctionKeyBinding);
}

/**
 * How a command's bindings read in the intro. An unbound command
 * (`bindings` empty — never a one-element list holding an empty string,
 * per `CommandInfo.bindings`'s doc comment) renders the word "unbound"
 * rather than nothing: a blank space next to a title reads as a layout
 * gap, not as "this command has no shortcut yet".
 */
export function formatBindingsForIntro(bindings: readonly string[]): string {
  return bindings.length > 0 ? bindings.join(", ") : "unbound";
}

/** One category's slice of the intro — heading text is the live
 *  `Category` value itself, never a hand-maintained label, so a category
 *  this file was never updated for still renders under its own name. */
export interface IntroGroup {
  category: Category;
  commands: CommandInfo[];
}

/**
 * Group `Query::Commands`' flat list by category and, within each group,
 * put function-key commands first and unbound commands last — "grouped by
 * category ... with function-key commands prominent" (`first-run-intro`
 * spec). A three-way split (F-keyed, other bound, unbound), not two:
 * sinking unbound commands to the bottom is what keeps the first screen of
 * a keymap intro from being mostly the word "unbound" — a two-way split
 * (F-keyed vs. "everything else", left in server/id order) can still leave
 * a long run of unpressable commands ahead of a pressable one whenever the
 * registry happens to enumerate them that way.
 *
 * Category order is derived from the data's own first-appearance order,
 * never from a hardcoded copy of the `Category` union: the union can grow a
 * new variant the day a new command category ships, and a fixed list here
 * would silently drop it from the intro instead of rendering it. The same
 * reasoning is why there is no per-category label lookup — an unanticipated
 * category still gets its own group, headed by its own name.
 *
 * Bounded by registry size (ADR-0002), so grouping by a full re-filter per
 * category (rather than a single indexed pass) stays cheap and reads
 * straightforwardly against the fixtures above.
 */
export function groupCommandsForIntro(commands: readonly CommandInfo[]): IntroGroup[] {
  const categories: Category[] = [];
  for (const command of commands) {
    if (!categories.includes(command.category)) {
      categories.push(command.category);
    }
  }

  return categories.map((category) => {
    const inCategory = commands.filter((c) => c.category === category);
    const fKeyed = inCategory.filter((c) => hasFunctionKeyBinding(c.bindings));
    const otherBound = inCategory.filter(
      (c) => !hasFunctionKeyBinding(c.bindings) && c.bindings.length > 0,
    );
    const unbound = inCategory.filter((c) => c.bindings.length === 0);
    return { category, commands: [...fKeyed, ...otherBound, ...unbound] };
  });
}
