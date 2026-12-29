/**
 * Persisted theme → the `data-theme` attribute the shell sets on `<html>`.
 *
 * `"system"` (and anything the settings schema does not recognize) maps to
 * `null` — no attribute — which is what lets `tokens.css`'s
 * `@media (prefers-color-scheme: …)` block keep driving the theme from the
 * OS. An explicit `"dark" | "light" | "night-quickthorn"` passes through and
 * `tokens.css` gives the `[data-theme="…"]` selectors higher specificity
 * than the media query, so an explicit theme wins regardless of what the OS
 * reports.
 *
 * Kept as a pure mapping (no DOM access) so it is unit-testable without a
 * browser environment — see `../vite.config.ts`'s `test.environment: "node"`
 * comment. `applyTheme` below is the thin DOM-touching wrapper; it is not
 * itself unit-tested for the same reason.
 */
import { createSignal } from "solid-js";
import type {
  CursorStyleChoice,
  DensityChoice,
  IconSizeChoice,
  RowHoverColorChoice,
  SelectionStyleChoice,
  ThemeChoice,
} from "./generated/api";

/** Every theme id besides `"system"` — the wire union minus the one value
 *  that means "no explicit theme", derived so this can never drift from
 *  `ThemeChoice` by hand. */
export type ExplicitTheme = Exclude<ThemeChoice, "system">;

/**
 * Source of truth for which non-`"system"` themes exist, keyed so a theme
 * core adds to `ThemeChoice` (the generated wire union) is a **compile
 * error here** rather than a picker that silently omits it: `Record` demands
 * exactly one key per `ExplicitTheme` variant, so a 4th theme with no entry
 * below fails to typecheck.
 */
const EXPLICIT_THEME_MEMBERSHIP: Record<ExplicitTheme, true> = {
  dark: true,
  light: true,
  "night-quickthorn": true,
};

/** Exported so the Appearance section's picker (`overlays/appearance.ts`)
 *  derives its option list from this set rather than retyping it — and, now
 *  that it is typed as `Set<ExplicitTheme>` rather than `Set<string>`, does
 *  so without an `as ThemeChoice` cast. Iteration order matches
 *  `EXPLICIT_THEME_MEMBERSHIP`'s key order above (string keys preserve
 *  insertion order). */
export const EXPLICIT_THEMES: Set<ExplicitTheme> = new Set(
  Object.keys(EXPLICIT_THEME_MEMBERSHIP) as ExplicitTheme[],
);

/** The attribute value to set, or `null` to remove it (system mode). Derived
 *  from `ExplicitTheme` rather than hand-typed, so a theme added to
 *  `ThemeChoice` cannot silently drift out of sync with this union too —
 *  the same derivation `EXPLICIT_THEMES` above already applies. */
export type ThemeAttribute = ExplicitTheme | null;

/**
 * Map a theme string as it arrives from `Query::Settings` /
 * `Command::UpdateSettings` to the `data-theme` attribute value.
 */
export function themeAttribute(theme: string): ThemeAttribute {
  if (theme === "system") {
    return null;
  }
  // Widen to `ReadonlySet<string>` for the lookup only — `theme` here is an
  // arbitrary string (from the wire or a hand-edited settings.toml), not
  // already known to be an `ExplicitTheme`; that's exactly the case this
  // membership check exists to test.
  if ((EXPLICIT_THEMES as ReadonlySet<string>).has(theme)) {
    return theme as ThemeAttribute;
  }
  // A theme string outside the schema's set should never reach the shell —
  // core validates `ui.theme` on write (`settings.rs`) — but a bridge or
  // future-schema mismatch must degrade to system rather than throw and
  // block the app from mounting.
  console.warn(`quickthorn: unrecognized theme "${theme}", falling back to system`);
  return null;
}

/**
 * Set (or clear) `data-theme` on the root element for the given persisted
 * theme. Called once at boot (before first render) and again whenever a
 * settings command changes `ui.theme` while the shell is running.
 */
export function applyTheme(theme: string): void {
  const attr = themeAttribute(theme);
  if (attr === null) {
    document.documentElement.removeAttribute("data-theme");
  } else {
    document.documentElement.setAttribute("data-theme", attr);
  }
}

/** Every density id besides `"default"` — the wire union minus the value
 *  that means "no explicit density", derived so this can never drift from
 *  `DensityChoice` by hand (same pattern as `ExplicitTheme` above). */
export type ExplicitDensity = Exclude<DensityChoice, "default">;

/**
 * Source of truth for which non-`"default"` densities exist — a density core
 * adds to `DensityChoice` is a compile error here rather than a picker that
 * silently omits it, exactly like `EXPLICIT_THEME_MEMBERSHIP`.
 */
const EXPLICIT_DENSITY_MEMBERSHIP: Record<ExplicitDensity, true> = {
  compact: true,
  comfortable: true,
};

/** Exported for the Appearance section's density picker, like
 *  `EXPLICIT_THEMES` above. */
export const EXPLICIT_DENSITIES: Set<ExplicitDensity> = new Set(
  Object.keys(EXPLICIT_DENSITY_MEMBERSHIP) as ExplicitDensity[],
);

/** The `data-density` attribute value to set, or `null` to remove it
 *  (default density — the shipped 27px grid needs no attribute). */
export type DensityAttribute = ExplicitDensity | null;

/**
 * Map a density string as it arrives from `Query::Settings` /
 * `Command::UpdateSettings` to the `data-density` attribute value.
 */
export function densityAttribute(density: string): DensityAttribute {
  if (density === "default") {
    return null;
  }
  if ((EXPLICIT_DENSITIES as ReadonlySet<string>).has(density)) {
    return density as DensityAttribute;
  }
  // Same degradation rule as `themeAttribute`: an out-of-schema value must
  // fall back to the default grid rather than throw before mount.
  console.warn(`quickthorn: unrecognized density "${density}", falling back to default`);
  return null;
}

/**
 * Set (or clear) `data-density` on the root element. `tokens.css` re-picks
 * `--row-height` per density; the virtualized panel re-reads the token when
 * this attribute changes. Icon size is a separate attribute
 * ({@link applyIconSize}) picking a separate token. Called at boot next to `applyTheme` and
 * whenever a settings command changes `ui.density` while running.
 */
export function applyDensity(density: string): void {
  const attr = densityAttribute(density);
  if (attr === null) {
    document.documentElement.removeAttribute("data-density");
  } else {
    document.documentElement.setAttribute("data-density", attr);
  }
}

/** Every icon-size id besides `"medium"` — the wire union minus the value
 *  that means "the shipped size", derived so this can never drift from
 *  `IconSizeChoice` by hand (same pattern as `ExplicitDensity` above). */
export type ExplicitIconSize = Exclude<IconSizeChoice, "medium">;

/**
 * Source of truth for which non-`"medium"` icon sizes exist — a size core
 * adds to `IconSizeChoice` is a compile error here rather than a picker that
 * silently omits it.
 */
const EXPLICIT_ICON_SIZE_MEMBERSHIP: Record<ExplicitIconSize, true> = {
  small: true,
  large: true,
};

/** Exported for the Appearance section's icon-size picker. */
export const EXPLICIT_ICON_SIZES: Set<ExplicitIconSize> = new Set(
  Object.keys(EXPLICIT_ICON_SIZE_MEMBERSHIP) as ExplicitIconSize[],
);

/**
 * What each icon-size choice means in CSS pixels — the same numbers
 * `tokens.css` gives `--row-icon`, stated once here so anything that needs
 * the size as a *number* (the themed-icon request size, tests) reads it from
 * one place. `src/styles/iconSizeTokens.test.ts` holds the stylesheet to
 * these values, so the two cannot drift.
 *
 * `medium` is the mockup's ~16px listing glyph on the 27px default row.
 * Compact 22px rows still fit all three shipped sizes; the clamp stays
 * because a synthetic over-large icon must not grow the row.
 */
export const ICON_SIZE_PX: Record<IconSizeChoice, number> = {
  small: 14,
  medium: 16,
  large: 20,
};

const [rowIconPx, setRowIconPx] = createSignal(ICON_SIZE_PX.medium);
const [pixelRatio, setPixelRatio] = createSignal(globalThis.devicePixelRatio || 1);
// Changing the display scale, or moving to a monitor with another one,
// always fires a resize in the webview.
globalThis.addEventListener?.("resize", () => setPixelRatio(globalThis.devicePixelRatio || 1));

/** Physical pixels a listing icon covers. Asking the system for exactly this
 *  gets its small, detailed drawing instead of a large one shrunk to fit. */
export function rowIconDevicePx(): number {
  return Math.ceil(rowIconPx() * pixelRatio());
}

/** The `data-icon-size` attribute value to set, or `null` to remove it
 *  (the shipped medium size needs no attribute). */
export type IconSizeAttribute = ExplicitIconSize | null;

/**
 * Map an icon size as it arrives from `Query::Settings` /
 * `Command::UpdateSettings` to the `data-icon-size` attribute value.
 */
export function iconSizeAttribute(iconSize: string): IconSizeAttribute {
  if (iconSize === "medium") {
    return null;
  }
  if ((EXPLICIT_ICON_SIZES as ReadonlySet<string>).has(iconSize)) {
    return iconSize as IconSizeAttribute;
  }
  // Same degradation rule as `densityAttribute`: an out-of-schema value must
  // fall back to the shipped size rather than throw before mount.
  console.warn(`quickthorn: unrecognized icon size "${iconSize}", falling back to medium`);
  return null;
}

/**
 * Set (or clear) `data-icon-size` on the root element. `tokens.css` re-picks
 * `--row-icon` — and only `--row-icon` — per size, which is what keeps this
 * independent of `data-density`: neither attribute touches the other's token,
 * so row height never moves when the icon size changes. Called at boot next
 * to `applyDensity` and whenever a settings command changes `ui.icon_size`.
 */
export function applyIconSize(iconSize: string): void {
  const attr = iconSizeAttribute(iconSize);
  setRowIconPx(ICON_SIZE_PX[attr ?? "medium"]);
  if (attr === null) {
    document.documentElement.removeAttribute("data-icon-size");
  } else {
    document.documentElement.setAttribute("data-icon-size", attr);
  }
}

/** Every cursor-style id besides `"outline"` — the wire union minus the shipped
 *  2px-outline default, derived so this can never drift from `CursorStyleChoice`. */
export type ExplicitCursorStyle = Exclude<CursorStyleChoice, "outline">;

const EXPLICIT_CURSOR_STYLE_MEMBERSHIP: Record<ExplicitCursorStyle, true> = {
  thin: true,
  bar: true,
  underline: true,
};

/** Exported for the Appearance section's active-row indicator picker. */
export const EXPLICIT_CURSOR_STYLES: Set<ExplicitCursorStyle> = new Set(
  Object.keys(EXPLICIT_CURSOR_STYLE_MEMBERSHIP) as ExplicitCursorStyle[],
);

/** The `data-cursor-style` attribute value to set, or `null` to remove it
 *  (the shipped `"outline"` style needs no attribute). */
export type CursorStyleAttribute = ExplicitCursorStyle | null;

/**
 * Map a cursor-style string as it arrives from `Query::Settings` /
 * `Command::UpdateSettings` to the `data-cursor-style` attribute value.
 */
export function cursorStyleAttribute(cursorStyle: string): CursorStyleAttribute {
  if (cursorStyle === "outline") {
    return null;
  }
  if ((EXPLICIT_CURSOR_STYLES as ReadonlySet<string>).has(cursorStyle)) {
    return cursorStyle as CursorStyleAttribute;
  }
  console.warn(`quickthorn: unrecognized cursor style "${cursorStyle}", falling back to outline`);
  return null;
}

/**
 * Set (or clear) `data-cursor-style` on the root element. `base.css` styles
 * `.row--cursor` per mode while keeping row geometry and selection contrast
 * intact. Called at boot next to `applyIconSize` and whenever `ui.cursor_style`
 * changes while running.
 */
export function applyCursorStyle(cursorStyle: string): void {
  const attr = cursorStyleAttribute(cursorStyle);
  if (attr === null) {
    document.documentElement.removeAttribute("data-cursor-style");
  } else {
    document.documentElement.setAttribute("data-cursor-style", attr);
  }
}

/** Every selection-style id besides `"fill"` — the wire union minus the shipped
 *  rounded-block fill default. */
export type ExplicitSelectionStyle = Exclude<SelectionStyleChoice, "fill">;

const EXPLICIT_SELECTION_STYLE_MEMBERSHIP: Record<ExplicitSelectionStyle, true> = {
  square: true,
  bar: true,
  minimal: true,
};

/** Exported for the Appearance section's selected-rows style picker. */
export const EXPLICIT_SELECTION_STYLES: Set<ExplicitSelectionStyle> = new Set(
  Object.keys(EXPLICIT_SELECTION_STYLE_MEMBERSHIP) as ExplicitSelectionStyle[],
);

export type SelectionStyleAttribute = ExplicitSelectionStyle | null;

export function selectionStyleAttribute(selectionStyle: string): SelectionStyleAttribute {
  if (selectionStyle === "fill") {
    return null;
  }
  if ((EXPLICIT_SELECTION_STYLES as ReadonlySet<string>).has(selectionStyle)) {
    return selectionStyle as SelectionStyleAttribute;
  }
  console.warn(`quickthorn: unrecognized selection style "${selectionStyle}", falling back to fill`);
  return null;
}

export function applySelectionStyle(selectionStyle: string): void {
  const attr = selectionStyleAttribute(selectionStyle);
  if (attr === null) {
    document.documentElement.removeAttribute("data-selection-style");
  } else {
    document.documentElement.setAttribute("data-selection-style", attr);
  }
}

export const SELECTION_OPACITY_MIN = 15;
export const SELECTION_OPACITY_MAX = 100;
export const SELECTION_OPACITY_DEFAULT = 100;
/** Below 65% opacity, switch selected-row text from `--selection-text` (light)
 *  to `--text-primary` so low-opacity selections stay readable in Daylight. */
export const SELECTION_SOFT_OPACITY_THRESHOLD = 65;

export function normalizeSelectionOpacity(opacity: number | null | undefined): number {
  if (typeof opacity !== "number" || !Number.isFinite(opacity)) {
    return SELECTION_OPACITY_DEFAULT;
  }
  return Math.min(
    SELECTION_OPACITY_MAX,
    Math.max(SELECTION_OPACITY_MIN, Math.round(opacity)),
  );
}

export interface SelectionOpacityPresentation {
  cssValue: string | null;
  tinted: boolean;
  softText: boolean;
}

export function selectionOpacityPresentation(
  opacity: number | null | undefined,
): SelectionOpacityPresentation {
  const value = normalizeSelectionOpacity(opacity);
  if (value >= SELECTION_OPACITY_MAX) {
    return { cssValue: null, tinted: false, softText: false };
  }
  return {
    cssValue: `${value}%`,
    tinted: true,
    softText: value < SELECTION_SOFT_OPACITY_THRESHOLD,
  };
}

export function applySelectionOpacity(opacity: number | null | undefined): void {
  const state = selectionOpacityPresentation(opacity);
  const root = document.documentElement;
  if (state.cssValue === null) {
    root.style?.removeProperty("--selection-opacity");
    root.removeAttribute("data-selection-tinted");
    root.removeAttribute("data-selection-soft");
    return;
  }
  root.style?.setProperty("--selection-opacity", state.cssValue);
  root.setAttribute("data-selection-tinted", "true");
  if (state.softText) {
    root.setAttribute("data-selection-soft", "true");
  } else {
    root.removeAttribute("data-selection-soft");
  }
}

export const ROW_HOVER_DEFAULT = true;

export type RowHoverAttribute = "off" | null;

/** Map `[ui] row_hover` to the root `data-row-hover` attribute (`"off"` when
 *  disabled, absent when enabled). */
export function rowHoverAttribute(enabled: boolean | null | undefined): RowHoverAttribute {
  return enabled === false ? "off" : null;
}

export function applyRowHover(enabled: boolean | null | undefined): void {
  const attr = rowHoverAttribute(enabled);
  if (attr === null) {
    document.documentElement.removeAttribute("data-row-hover");
  } else {
    document.documentElement.setAttribute("data-row-hover", attr);
  }
}

/** Every row-hover color id besides `"subtle"` (the shipped default). */
export type ExplicitRowHoverColor = Exclude<RowHoverColorChoice, "subtle">;

const EXPLICIT_ROW_HOVER_COLOR_MEMBERSHIP: Record<ExplicitRowHoverColor, true> = {
  teal: true,
  green: true,
  purple: true,
  rose: true,
};

/** Exported for the Appearance section's row-hover color picker. */
export const EXPLICIT_ROW_HOVER_COLORS: Set<ExplicitRowHoverColor> = new Set(
  Object.keys(EXPLICIT_ROW_HOVER_COLOR_MEMBERSHIP) as ExplicitRowHoverColor[],
);

export type RowHoverColorAttribute = ExplicitRowHoverColor | null;

export function rowHoverColorAttribute(color: string): RowHoverColorAttribute {
  if (color === "subtle") {
    return null;
  }
  if ((EXPLICIT_ROW_HOVER_COLORS as ReadonlySet<string>).has(color)) {
    return color as RowHoverColorAttribute;
  }
  console.warn(`quickthorn: unrecognized row hover color "${color}", falling back to subtle`);
  return null;
}

export function applyRowHoverColor(color: string): void {
  const attr = rowHoverColorAttribute(color);
  if (attr === null) {
    document.documentElement.removeAttribute("data-row-hover-color");
  } else {
    document.documentElement.setAttribute("data-row-hover-color", attr);
  }
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=theme-cycle` actually flip the resolved theme?
 *
 * F23 / route 2 (Part B): the autorun reads `data-theme` before dispatching
 * `execute("ui.theme_cycle")`, re-applies the persisted theme (a real
 * `Query::Settings` round trip, same call a bound key's handler makes), reads
 * `data-theme` again, and hands both raw strings here. `!==` is deliberately
 * the whole rule — this function does not know or assert core's cycle order
 * (system → dark → light → night-quickthorn → system, `settings.rs`); duplicating
 * that here would drift the moment the cycle changes. What it must catch is
 * the no-op case: a dispatch that silently failed, or a re-apply that never
 * ran, both leave `before === after`, which reads as failure here exactly as
 * it would against a stubbed handler.
 */
export function themeCycleAutorunSucceeded(
  before: string | null,
  after: string | null,
): boolean {
  return before !== after;
}
