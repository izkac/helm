/**
 * Pure logic for the Appearance section's theme picker (group 4 / F23).
 *
 * `ui.theme_cycle` has shipped registered since an earlier phase with no
 * default binding and no picker — no desktop window input could change the
 * theme at all. This is the picker: it reuses the exact wire path
 * `main.tsx`'s boot-time `loadAndApplyTheme` already established
 * (`Query::Settings` in, `Command::UpdateSettings` out, `applyAppearance` for the
 * live `data-theme` attribute), rather than inventing a second one.
 */
import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import {
  applyAppearance,
  applyCursorStyle,
  applyDensity,
  applyIconSize,
  applyRowHover,
  applyRowHoverColor,
  applySelectionOpacity,
  applySelectionStyle,
  EXPLICIT_CURSOR_STYLES,
  EXPLICIT_DENSITIES,
  EXPLICIT_ICON_SIZES,
  EXPLICIT_ROW_HOVER_COLORS,
  EXPLICIT_SELECTION_STYLES,
  EXPLICIT_THEMES,
  normalizeSelectionOpacity,
  ROW_HOVER_DEFAULT,
  SELECTION_OPACITY_DEFAULT,
} from "../theme";
import { loadSettingsSnapshot, SettingChoiceController, type SettingChoiceOption } from "./setting-controls";
import type {
  BackgroundChoice,
  CursorStyleChoice,
  DensityChoice,
  IconSizeChoice,
  QueryResult,
  RowHoverColorChoice,
  SelectionStyleChoice,
  SystemDarkTheme,
  ThemeChoice,
  UiSettingsSnapshot,
} from "../generated/api";

export interface ThemeOption {
  id: ThemeChoice;
  label: string;
}

/** What each theme is called in each style (`ui.background`). */
const THEME_LABELS: Record<BackgroundChoice, Record<ThemeChoice, string>> = {
  standard: {
    system: "System",
    light: "Daylight",
    dark: "Dark",
    "night-quickthorn": "Night Quickthorn",
  },
  modern: {
    system: "System",
    light: "Porcelain",
    dark: "Carbon",
    "night-quickthorn": "Harbor",
  },
};

/** The name to show for a theme in the style in use. */
export function themeLabel(id: ThemeChoice, background: BackgroundChoice): string {
  return THEME_LABELS[background][id];
}

/**
 * The picker's option list: "System" first, then every theme `theme.ts`
 * recognizes as explicit — derived from `EXPLICIT_THEMES` (that set's
 * insertion order is preserved by `Set` iteration) so this can never name a
 * theme `themeAttribute` would not also recognize. `EXPLICIT_THEMES` is
 * typed `Set<ExplicitTheme>` (a subset of `ThemeChoice`), so `id` here needs
 * no `as ThemeChoice` cast — if core ever adds a theme, `theme.ts`'s own
 * exhaustiveness check fails to compile before this list could go stale.
 *
 * The labels are the Standard names; show {@link themeLabel} instead.
 */
export const THEME_OPTIONS: readonly ThemeOption[] = (["system", ...EXPLICIT_THEMES] as const).map((id) => ({
  id,
  label: themeLabel(id, "standard"),
}));

/** The theme tiles in the order they are shown, which the arrow keys follow. */
export const THEME_TILE_OPTIONS: readonly ThemeOption[] = (
  ["light", "dark", "night-quickthorn", "system"] as const
).map((id) => THEME_OPTIONS.find((option) => option.id === id)!);

/** The left and right half of a theme's picture. System shows the light theme
 *  beside the theme it uses on a dark device. */
export function themeSwatchPanes(id: ThemeChoice, systemDarkTheme: SystemDarkTheme): [ThemeChoice, ThemeChoice] {
  return id === "system" ? ["light", systemDarkTheme] : [id, id];
}

/**
 * Read the persisted theme fresh from core.
 *
 * Called when the Appearance section mounts, so the picker shows the theme
 * actually on disk rather than a stale default (F23 / task 4.2) — a
 * settings change made through the CLI, a hand-edited `settings.toml`, or a
 * previous session must all show up here, not just the value this window's
 * signal happened to start with.
 */
export async function loadTheme(): Promise<ThemeChoice> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    // Same bridge-mismatch guard as `loadHotlist` / `loadLocations`.
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  return result.Settings.ui.theme;
}

let readsStarted = 0;
let readApplied = 0;

/**
 * Read the settings again and color the document from them. Quick writes finish
 * in any order, so only a read started after the last applied one repaints.
 */
export async function applyStoredAppearance(): Promise<UiSettingsSnapshot> {
  const read = ++readsStarted;
  const { ui } = await loadSettingsSnapshot();
  if (read > readApplied) {
    readApplied = read;
    applyAppearance(ui);
  }
  return ui;
}

/**
 * Persist a theme pick and apply it live.
 *
 * Re-queries after the write rather than trusting `theme`, so a value the store
 * refused or coerced can never be displayed, or applied, as the one the user
 * clicked. The write goes through the same `Command::UpdateSettings` boot reads
 * back through `Query::Settings`, which is what makes it survive a restart.
 */
export async function selectTheme(theme: ThemeChoice): Promise<ThemeChoice> {
  return (await saveTheme(theme)).theme;
}

/** {@link selectTheme}, answering with all the stored interface settings. */
export async function saveTheme(theme: ThemeChoice): Promise<UiSettingsSnapshot> {
  await dispatch({ UpdateSettings: { theme } });
  return applyStoredAppearance();
}

/** Shown as "Style"; stored as `ui.background`. */
export const BACKGROUND_OPTIONS: readonly SettingChoiceOption<BackgroundChoice>[] = [
  { id: "standard", label: "Standard" },
  { id: "modern", label: "Modern" },
];

export async function selectBackground(background: BackgroundChoice): Promise<BackgroundChoice> {
  await dispatch({ UpdateSettings: { background } });
  return (await applyStoredAppearance()).background ?? "standard";
}

/** The labels are the Standard names; show {@link themeLabel} instead. */
export const SYSTEM_DARK_OPTIONS: readonly SettingChoiceOption<SystemDarkTheme>[] = [
  { id: "dark", label: themeLabel("dark", "standard") },
  { id: "night-quickthorn", label: themeLabel("night-quickthorn", "standard") },
];

export async function selectSystemDarkTheme(theme: SystemDarkTheme): Promise<SystemDarkTheme> {
  await dispatch({ UpdateSettings: { system_dark_theme: theme } });
  return (await applyStoredAppearance()).system_dark_theme ?? "dark";
}

export async function selectAccent(accent: string): Promise<string> {
  await dispatch({ UpdateSettings: { accent } });
  return (await applyStoredAppearance()).accent ?? "brass";
}

/** Index of `theme` within `THEME_OPTIONS`, or `0` if absent/`null`
 *  (defensive — `theme` is `null` before the first `loadTheme()` resolves,
 *  and cannot otherwise be absent given `THEME_OPTIONS`'s own derivation
 *  from `EXPLICIT_THEMES`).
 *
 *  Used by tests, not by the shipped path: production resolves the highlight
 *  through `SettingChoiceController`, which is handed the option list and the
 *  stored value and does its own lookup. This exists so a test can say "the
 *  row for `night-quickthorn`" without hardcoding a position that a reordered
 *  option list would silently invalidate — see `keymap.ts`'s
 *  `keymapPresetIndex`, its twin. */
export function themeOptionIndex(theme: ThemeChoice | null): number {
  const found = THEME_OPTIONS.findIndex((option) => option.id === theme);
  return found === -1 ? 0 : found;
}

/** Callbacks `ThemeListController` reports through — `AppearanceSection.tsx`
 *  wires these straight to its solid signals' setters; tests wire them to
 *  plain recorder variables. Kept as one small interface, not three loose
 *  parameters, so a call site can't accidentally transpose two of them. */
export interface ThemeListCallbacks {
  /** The local, synchronous roving highlight moved — this is what the list's
   *  `aria-activedescendant`/`--active` row binds to, never `onThemeApplied`
   *  (see `ThemeListController`'s header comment for why). */
  onHighlightChange: (index: number) => void;
  /** `selectTheme`'s round trip settled — reports what the store actually
   *  holds now, per `selectTheme`'s own "never verbatim" rule above. */
  onThemeApplied: (theme: ThemeChoice) => void;
  /** `null` clears a previously-shown error, mirroring the old inline
   *  `setError(null)` at the start of every pick. */
  onError: (message: string | null) => void;
}

/**
 * Keyboard/click state machine behind the Appearance section's theme list —
 * moved out of `AppearanceSection.tsx` (group 4 / F23) so the responsiveness
 * fix below is unit-testable without solid-js or a DOM.
 *
 * The bug this replaces: the previous `AppearanceSection.tsx` computed the
 * "current" index for ArrowDown/ArrowUp/Enter from the *applied* theme
 * signal — which only updates once `selectTheme`'s dispatch → re-query round
 * trip resolves. Two, or three, key presses fired before that round trip
 * settles all read the *same* stale "current" index, so intermediate presses
 * are silently overwritten rather than accumulating — a reviewer measured
 * three ArrowDown presses from `system` landing on `light` (index 2) instead
 * of `night-quickthorn` (index 3), and a second reviewer found Enter fired right
 * after ArrowDown can revert to the *previous* theme for the same reason.
 *
 * The fix: the highlight is a private field the controller alone advances,
 * synchronously, on every `move`/`select` call — never derived from
 * `onThemeApplied`'s (async) value. `confirmHighlighted` (Enter) re-affirms
 * it for the same reason, so it can never read back a value older than the
 * arrow press that just moved it.
 *
 * # The second defect, fixed in task 6.1
 *
 * `select` used to leave the highlight on a theme `selectTheme` *refused*:
 * an error line appeared, but the refused row kept its `--active` class and
 * `aria-selected={true}`, so the picker showed a value the program had not
 * accepted. Every settings control in this shell now settles its displayed
 * value onto what the store actually holds — the shared rule and its
 * write-generation guard live in `./setting-controls.ts`, and this class is
 * now a thin adapter over `SettingChoiceController` so the theme list, the
 * keymap preset list and the Tools/General controls cannot drift apart.
 */
export class ThemeListController {
  readonly #choice: SettingChoiceController<ThemeChoice>;

  constructor(
    callbacks: ThemeListCallbacks,
    write: (theme: ThemeChoice) => Promise<ThemeChoice> = selectTheme,
  ) {
    // Assigned here rather than as a field initializer: with native class
    // fields the initializers run before the constructor body, so a field
    // initializer referencing `callbacks` would read it before it is set.
    this.#choice = new SettingChoiceController<ThemeChoice>(THEME_OPTIONS, write, {
      onHighlightChange: (index) => callbacks.onHighlightChange(index),
      onApplied: (theme) => callbacks.onThemeApplied(theme),
      onError: (message) => callbacks.onError(message),
    });
  }

  /** Seed the local highlight from the persisted theme — called once, after
   *  `loadTheme()` resolves (mirrors `AppearanceSection.tsx`'s `onMount`).
   *  Also records it as the value a refusal reverts to. */
  initialize(theme: ThemeChoice): void {
    this.#choice.initialize(theme);
  }

  /** The local highlight's current index — synchronous, always up to date
   *  the instant `move`/`select` returns, regardless of any in-flight
   *  `selectTheme` round trip. */
  highlightIndex(): number {
    return this.#choice.highlightIndex();
  }

  /** ArrowDown (`delta = 1`) / ArrowUp (`delta = -1`). */
  move(delta: number): void {
    this.#choice.move(delta);
  }

  /** A specific row was clicked, or (via `confirmHighlighted`) Enter
   *  re-affirmed the current highlight. Mirrors the sibling overlays'
   *  "arrow keys apply immediately, same as a click" idiom (see
   *  `AppearanceSection.tsx`'s header comment) — there is no separate
   *  highlight-then-confirm state, just a highlight that is always also the
   *  one being persisted. The returned promise settles once the round trip
   *  has, which is what tests await; call sites fire and forget. */
  select(index: number): Promise<void> {
    return this.#choice.select(index);
  }

  /** Enter: re-affirm whatever is currently highlighted — no index change,
   *  same "reaffirm rather than ignore" idiom as `SettingsOverlay.tsx`'s
   *  section nav. */
  confirmHighlighted(): Promise<void> {
    return this.#choice.confirmHighlighted();
  }
}

// --------------------------------------------------------------- density ---
// The density picker is the theme picker's twin (ADR-0072 row-density
// modes): same wire path (`Query::Settings` in, `Command::UpdateSettings`
// out), same "show what the store actually holds" rule, same
// `SettingChoiceController` state machine — a second, different affordance
// would be a bug, not a design choice.

export interface DensityOption {
  id: DensityChoice;
  label: string;
}

/** Display label per explicit density id — "default" is handled separately
 *  below since it is not in `theme.ts`'s `EXPLICIT_DENSITIES` set. */
const EXPLICIT_DENSITY_LABELS: Record<string, string> = {
  compact: "Compact",
  comfortable: "Comfortable",
};

/**
 * The picker's option list: "Default" first, then every density `theme.ts`
 * recognizes as explicit — same derivation rule as `THEME_OPTIONS`, so a
 * density core adds cannot silently go missing here.
 */
export const DENSITY_OPTIONS: readonly DensityOption[] = [
  { id: "default", label: "Default" },
  ...Array.from(EXPLICIT_DENSITIES, (id) => ({
    id,
    label: EXPLICIT_DENSITY_LABELS[id] ?? id,
  })),
];

/** Read the persisted density fresh from core — same mount-time rule as
 *  `loadTheme` above. */
export async function loadDensity(): Promise<DensityChoice> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  // Optional on the wire (serde-defaulted additive field): absent means the
  // shipped default grid, same as the settings store's own rule.
  return result.Settings.ui.density ?? "default";
}

/**
 * Persist a density pick and apply it live — `applyDensity` flips the
 * root's `data-density` attribute, the tokens re-pick the row grid, and the
 * virtualized panel re-reads `--row-height` from its density observer; no
 * restart, same as a theme pick.
 */
export async function selectDensity(density: DensityChoice): Promise<DensityChoice> {
  await dispatch({ UpdateSettings: { density } });
  const persisted = await loadDensity();
  applyDensity(persisted);
  return persisted;
}

/** Index of `density` within `DENSITY_OPTIONS`, or `0` if absent/`null` —
 *  `themeOptionIndex`'s twin, and like it used by tests, not the shipped
 *  path. */
export function densityOptionIndex(density: DensityChoice | null): number {
  const found = DENSITY_OPTIONS.findIndex((option) => option.id === density);
  return found === -1 ? 0 : found;
}

/** `ThemeListCallbacks`' density twin. */
export interface DensityListCallbacks {
  onHighlightChange: (index: number) => void;
  onDensityApplied: (density: DensityChoice) => void;
  onError: (message: string | null) => void;
}

/** `ThemeListController`'s density twin — a thin adapter over
 *  `SettingChoiceController`, so the two pickers cannot drift apart. */
export class DensityListController {
  readonly #choice: SettingChoiceController<DensityChoice>;

  constructor(
    callbacks: DensityListCallbacks,
    write: (density: DensityChoice) => Promise<DensityChoice> = selectDensity,
  ) {
    this.#choice = new SettingChoiceController<DensityChoice>(DENSITY_OPTIONS, write, {
      onHighlightChange: (index) => callbacks.onHighlightChange(index),
      onApplied: (density) => callbacks.onDensityApplied(density),
      onError: (message) => callbacks.onError(message),
    });
  }

  initialize(density: DensityChoice): void {
    this.#choice.initialize(density);
  }

  highlightIndex(): number {
    return this.#choice.highlightIndex();
  }

  move(delta: number): void {
    this.#choice.move(delta);
  }

  select(index: number): Promise<void> {
    return this.#choice.select(index);
  }

  confirmHighlighted(): Promise<void> {
    return this.#choice.confirmHighlighted();
  }
}

// ------------------------------------------------------------ icon size ---
// The icon-size picker is the density picker's twin — same wire path
// (`Query::Settings` in, `Command::UpdateSettings` out), same "show what the
// store actually holds" rule, same `SettingChoiceController` state machine.
// It is a *separate* control on purpose: icon size and density are
// independent settings, and neither pick may move the other.

export interface IconSizeOption {
  id: IconSizeChoice;
  label: string;
}

/** Display label per explicit icon-size id — "medium" is handled separately
 *  below since it is not in `theme.ts`'s `EXPLICIT_ICON_SIZES` set. */
const EXPLICIT_ICON_SIZE_LABELS: Record<string, string> = {
  small: "Small",
  large: "Large",
};

/**
 * The picker's option list: "Medium" (the shipped size) first, then every
 * size `theme.ts` recognizes as explicit — same derivation rule as
 * `DENSITY_OPTIONS`, so a size core adds cannot silently go missing here.
 */
export const ICON_SIZE_OPTIONS: readonly IconSizeOption[] = [
  { id: "medium", label: "Medium" },
  ...Array.from(EXPLICIT_ICON_SIZES, (id) => ({
    id,
    label: EXPLICIT_ICON_SIZE_LABELS[id] ?? id,
  })),
];

/** Read the persisted icon size fresh from core — same mount-time rule as
 *  `loadDensity` above. */
export async function loadIconSize(): Promise<IconSizeChoice> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  // Optional on the wire (serde-defaulted additive field): absent means the
  // shipped size, same as the settings store's own rule.
  return result.Settings.ui.icon_size ?? "medium";
}

/**
 * Persist an icon-size pick and apply it live.
 *
 * `applyIconSize` flips the root's `data-icon-size` attribute and the tokens
 * re-pick `--row-icon`; the rows re-render at the new size from the listing
 * they already hold. Nothing here re-reads the directory, so the cursor and
 * selection are untouched — which is the whole difference between a
 * presentation token and a listing change.
 */
export async function selectIconSize(iconSize: IconSizeChoice): Promise<IconSizeChoice> {
  await dispatch({ UpdateSettings: { icon_size: iconSize } });
  const persisted = await loadIconSize();
  applyIconSize(persisted);
  return persisted;
}

/** Index of `iconSize` within `ICON_SIZE_OPTIONS`, or `0` if absent/`null` —
 *  `densityOptionIndex`'s twin, and like it used by tests, not the shipped
 *  path. */
export function iconSizeOptionIndex(iconSize: IconSizeChoice | null): number {
  const found = ICON_SIZE_OPTIONS.findIndex((option) => option.id === iconSize);
  return found === -1 ? 0 : found;
}

/** `DensityListCallbacks`' icon-size twin. */
export interface IconSizeListCallbacks {
  onHighlightChange: (index: number) => void;
  onIconSizeApplied: (iconSize: IconSizeChoice) => void;
  onError: (message: string | null) => void;
}

/** `DensityListController`'s icon-size twin — a thin adapter over
 *  `SettingChoiceController`, so the pickers cannot drift apart. */
export class IconSizeListController {
  readonly #choice: SettingChoiceController<IconSizeChoice>;

  constructor(
    callbacks: IconSizeListCallbacks,
    write: (iconSize: IconSizeChoice) => Promise<IconSizeChoice> = selectIconSize,
  ) {
    this.#choice = new SettingChoiceController<IconSizeChoice>(ICON_SIZE_OPTIONS, write, {
      onHighlightChange: (index) => callbacks.onHighlightChange(index),
      onApplied: (iconSize) => callbacks.onIconSizeApplied(iconSize),
      onError: (message) => callbacks.onError(message),
    });
  }

  /** Seed the local highlight from the persisted size, and record it as the
   *  value a refusal reverts to. */
  initialize(iconSize: IconSizeChoice): void {
    this.#choice.initialize(iconSize);
  }

  /** The local highlight's current index — synchronous. */
  highlightIndex(): number {
    return this.#choice.highlightIndex();
  }

  /** ArrowDown (`delta = 1`) / ArrowUp (`delta = -1`). */
  move(delta: number): void {
    this.#choice.move(delta);
  }

  /** A specific row was clicked, or Enter re-affirmed the highlight. */
  select(index: number): Promise<void> {
    return this.#choice.select(index);
  }

  /** Enter: re-affirm whatever is currently highlighted. */
  confirmHighlighted(): Promise<void> {
    return this.#choice.confirmHighlighted();
  }
}

// ---------------------------------------------------------- cursor style ---
// Active row indicator style — exact twin of the density and icon-size pickers
// above: same wire path (`Query::Settings` in, `Command::UpdateSettings` out),
// same "show what the store actually holds" rule, same `SettingChoiceController`.

export interface CursorStyleOption {
  id: CursorStyleChoice;
  label: string;
}

const EXPLICIT_CURSOR_STYLE_LABELS: Record<string, string> = {
  thin: "Thin",
  bar: "Left bar",
  underline: "Underline",
};

/**
 * The picker's option list: "Outline" (the shipped 2px border) first, then
 * every explicit style `theme.ts` recognizes — derived from
 * `EXPLICIT_CURSOR_STYLES` so a style core adds cannot silently go missing.
 */
export const CURSOR_STYLE_OPTIONS: readonly CursorStyleOption[] = [
  { id: "outline", label: "Outline" },
  ...Array.from(EXPLICIT_CURSOR_STYLES, (id) => ({
    id,
    label: EXPLICIT_CURSOR_STYLE_LABELS[id] ?? id,
  })),
];

/** What a cursor style is called. In Modern each theme draws the default its
 *  own way, so "Outline" would be wrong there. */
export function cursorStyleLabel(option: CursorStyleOption, background: BackgroundChoice): string {
  return option.id === "outline" && background === "modern" ? "Theme default" : option.label;
}

/** Read the persisted cursor style fresh from core. */
export async function loadCursorStyle(): Promise<CursorStyleChoice> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  return result.Settings.ui.cursor_style ?? "outline";
}

/**
 * Persist a cursor-style pick and apply it live.
 *
 * `applyCursorStyle` flips the root's `data-cursor-style` attribute and
 * `base.css` restyles `.row--cursor` immediately (including in the Appearance
 * sample listing) without touching row geometry or re-reading the directory.
 */
export async function selectCursorStyle(
  cursorStyle: CursorStyleChoice,
): Promise<CursorStyleChoice> {
  await dispatch({ UpdateSettings: { cursor_style: cursorStyle } });
  const persisted = await loadCursorStyle();
  applyCursorStyle(persisted);
  return persisted;
}

/** Index of `cursorStyle` within `CURSOR_STYLE_OPTIONS`, or `0` if absent/`null`. */
export function cursorStyleOptionIndex(cursorStyle: CursorStyleChoice | null): number {
  const found = CURSOR_STYLE_OPTIONS.findIndex((option) => option.id === cursorStyle);
  return found === -1 ? 0 : found;
}

/** `IconSizeListCallbacks`' cursor-style twin. */
export interface CursorStyleListCallbacks {
  onHighlightChange: (index: number) => void;
  onCursorStyleApplied: (cursorStyle: CursorStyleChoice) => void;
  onError: (message: string | null) => void;
}

/** `IconSizeListController`'s cursor-style twin — a thin adapter over
 *  `SettingChoiceController`, so the pickers cannot drift apart. */
export class CursorStyleListController {
  readonly #choice: SettingChoiceController<CursorStyleChoice>;

  constructor(
    callbacks: CursorStyleListCallbacks,
    write: (cursorStyle: CursorStyleChoice) => Promise<CursorStyleChoice> = selectCursorStyle,
  ) {
    this.#choice = new SettingChoiceController<CursorStyleChoice>(CURSOR_STYLE_OPTIONS, write, {
      onHighlightChange: (index) => callbacks.onHighlightChange(index),
      onApplied: (cursorStyle) => callbacks.onCursorStyleApplied(cursorStyle),
      onError: (message) => callbacks.onError(message),
    });
  }

  initialize(cursorStyle: CursorStyleChoice): void {
    this.#choice.initialize(cursorStyle);
  }

  highlightIndex(): number {
    return this.#choice.highlightIndex();
  }

  move(delta: number): void {
    this.#choice.move(delta);
  }

  select(index: number): Promise<void> {
    return this.#choice.select(index);
  }

  confirmHighlighted(): Promise<void> {
    return this.#choice.confirmHighlighted();
  }
}

// -------------------------------------------------------- selection style ---

export interface SelectionStyleOption {
  id: SelectionStyleChoice;
  label: string;
}

const EXPLICIT_SELECTION_STYLE_LABELS: Record<string, string> = {
  square: "Square",
  bar: "Left bar",
  minimal: "Minimal",
};

export const SELECTION_STYLE_OPTIONS: readonly SelectionStyleOption[] = [
  { id: "fill", label: "Fill" },
  ...Array.from(EXPLICIT_SELECTION_STYLES, (id) => ({
    id,
    label: EXPLICIT_SELECTION_STYLE_LABELS[id] ?? id,
  })),
];

export async function loadSelectionStyle(): Promise<SelectionStyleChoice> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  return result.Settings.ui.selection_style ?? "fill";
}

export async function selectSelectionStyle(
  selectionStyle: SelectionStyleChoice,
): Promise<SelectionStyleChoice> {
  await dispatch({ UpdateSettings: { selection_style: selectionStyle } });
  const persisted = await loadSelectionStyle();
  applySelectionStyle(persisted);
  return persisted;
}

export function selectionStyleOptionIndex(selectionStyle: SelectionStyleChoice | null): number {
  const found = SELECTION_STYLE_OPTIONS.findIndex((option) => option.id === selectionStyle);
  return found === -1 ? 0 : found;
}

export interface SelectionStyleListCallbacks {
  onHighlightChange: (index: number) => void;
  onSelectionStyleApplied: (selectionStyle: SelectionStyleChoice) => void;
  onError: (message: string | null) => void;
}

export class SelectionStyleListController {
  readonly #choice: SettingChoiceController<SelectionStyleChoice>;

  constructor(
    callbacks: SelectionStyleListCallbacks,
    write: (selectionStyle: SelectionStyleChoice) => Promise<SelectionStyleChoice> = selectSelectionStyle,
  ) {
    this.#choice = new SettingChoiceController<SelectionStyleChoice>(
      SELECTION_STYLE_OPTIONS,
      write,
      {
        onHighlightChange: (index) => callbacks.onHighlightChange(index),
        onApplied: (selectionStyle) => callbacks.onSelectionStyleApplied(selectionStyle),
        onError: (message) => callbacks.onError(message),
      },
    );
  }

  initialize(selectionStyle: SelectionStyleChoice): void {
    this.#choice.initialize(selectionStyle);
  }

  highlightIndex(): number {
    return this.#choice.highlightIndex();
  }

  move(delta: number): void {
    this.#choice.move(delta);
  }

  select(index: number): Promise<void> {
    return this.#choice.select(index);
  }

  confirmHighlighted(): Promise<void> {
    return this.#choice.confirmHighlighted();
  }
}

// ------------------------------------------------------ selection opacity ---

export async function loadSelectionOpacity(): Promise<number> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  return normalizeSelectionOpacity(result.Settings.ui.selection_opacity ?? SELECTION_OPACITY_DEFAULT);
}

export async function selectSelectionOpacity(opacity: number): Promise<number> {
  const normalized = normalizeSelectionOpacity(opacity);
  await dispatch({ UpdateSettings: { selection_opacity: normalized } });
  const persisted = await loadSelectionOpacity();
  applySelectionOpacity(persisted);
  return persisted;
}

// -------------------------------------------------------------- row hover ---

export interface RowHoverColorOption {
  id: RowHoverColorChoice;
  label: string;
}

const EXPLICIT_ROW_HOVER_COLOR_LABELS: Record<string, string> = {
  teal: "Teal",
  green: "Green",
  purple: "Purple",
  rose: "Rose",
};

export const ROW_HOVER_COLOR_OPTIONS: readonly RowHoverColorOption[] = [
  { id: "subtle", label: "Subtle" },
  ...Array.from(EXPLICIT_ROW_HOVER_COLORS, (id) => ({
    id,
    label: EXPLICIT_ROW_HOVER_COLOR_LABELS[id] ?? id,
  })),
];

export async function loadRowHover(): Promise<boolean> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  return result.Settings.ui.row_hover ?? ROW_HOVER_DEFAULT;
}

export async function selectRowHover(enabled: boolean): Promise<boolean> {
  await dispatch({ UpdateSettings: { row_hover: enabled } });
  const persisted = await loadRowHover();
  applyRowHover(persisted);
  return persisted;
}

export async function loadRowHoverColor(): Promise<RowHoverColorChoice> {
  const result: QueryResult = await query("Settings");
  if (!("Settings" in result)) {
    throw new Error(`expected a Settings result, got ${Object.keys(result)[0]}`);
  }
  return result.Settings.ui.row_hover_color ?? "subtle";
}

export async function selectRowHoverColor(
  color: RowHoverColorChoice,
): Promise<RowHoverColorChoice> {
  await dispatch({ UpdateSettings: { row_hover_color: color } });
  const persisted = await loadRowHoverColor();
  applyRowHoverColor(persisted);
  return persisted;
}

export function rowHoverColorOptionIndex(color: RowHoverColorChoice | null): number {
  const found = ROW_HOVER_COLOR_OPTIONS.findIndex((option) => option.id === color);
  return found === -1 ? 0 : found;
}

export interface RowHoverColorListCallbacks {
  onHighlightChange: (index: number) => void;
  onRowHoverColorApplied: (color: RowHoverColorChoice) => void;
  onError: (message: string | null) => void;
}

export class RowHoverColorListController {
  readonly #choice: SettingChoiceController<RowHoverColorChoice>;

  constructor(
    callbacks: RowHoverColorListCallbacks,
    write: (color: RowHoverColorChoice) => Promise<RowHoverColorChoice> = selectRowHoverColor,
  ) {
    this.#choice = new SettingChoiceController<RowHoverColorChoice>(
      ROW_HOVER_COLOR_OPTIONS,
      write,
      {
        onHighlightChange: (index) => callbacks.onHighlightChange(index),
        onApplied: (color) => callbacks.onRowHoverColorApplied(color),
        onError: (message) => callbacks.onError(message),
      },
    );
  }

  initialize(color: RowHoverColorChoice): void {
    this.#choice.initialize(color);
  }

  highlightIndex(): number {
    return this.#choice.highlightIndex();
  }

  move(delta: number): void {
    this.#choice.move(delta);
  }

  select(index: number): Promise<void> {
    return this.#choice.select(index);
  }

  confirmHighlighted(): Promise<void> {
    return this.#choice.confirmHighlighted();
  }
}
