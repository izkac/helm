/**
 * Persisted appearance → what the shell puts on the document: the
 * `data-theme` and `data-background` attributes on `<html>`, and a style
 * element with a custom accent's colors.
 *
 * Once settings have been read `data-theme` is always explicit: `"system"`
 * resolves to Daylight on a light device and to `ui.system_dark_theme` on a
 * dark one, and follows the device from then on. Before that, or when
 * settings cannot be read, the attribute is absent and `tokens.css`'s
 * `@media (prefers-color-scheme: …)` block decides.
 */
import { createSignal } from "solid-js";
import type {
  AccentPalettes,
  AccentRoles,
  CursorStyleChoice,
  DensityChoice,
  IconSizeChoice,
  RowHoverColorChoice,
  SelectionStyleChoice,
  ThemeChoice,
  UiSettingsSnapshot,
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

/** A theme's own `data-theme` value, or `null` for System. Derived
 *  from `ExplicitTheme` rather than hand-typed, so a theme added to
 *  `ThemeChoice` cannot silently drift out of sync with this union too —
 *  the same derivation `EXPLICIT_THEMES` above already applies. */
export type ThemeAttribute = ExplicitTheme | null;

/**
 * The explicit theme a stored theme string names, or `null` for System (which
 * {@link resolveTheme} turns into one of the explicit themes).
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

/** The theme that renders: an explicit choice as it is, System by the device. */
export function resolveTheme(theme: string, systemDarkTheme: string, deviceIsDark: boolean): ExplicitTheme {
  const explicit = themeAttribute(theme);
  if (explicit !== null) {
    return explicit;
  }
  if (!deviceIsDark) {
    return "light";
  }
  return systemDarkTheme === "night-quickthorn" ? "night-quickthorn" : "dark";
}

const DARK_DEVICE = "(prefers-color-scheme: dark)";

function deviceIsDark(): boolean {
  return globalThis.matchMedia?.(DARK_DEVICE).matches ?? false;
}

/** The settings that decide the colors. */
export type AppearanceSettings = Pick<
  UiSettingsSnapshot,
  "theme" | "system_dark_theme" | "background" | "accent" | "accent_colors"
>;

const [renderedTheme, setRenderedTheme] = createSignal<ExplicitTheme | null>(null);
/** The theme last put on the document, for views that draw its colors. */
export { renderedTheme };

/** The last applied settings; `null` until settings have been read. */
let applied: AppearanceSettings | null = null;
let watchingDevice = false;

function render(settings: AppearanceSettings): void {
  const root = document.documentElement;
  const theme = expectedThemeAttribute(settings);
  root.setAttribute("data-theme", theme);
  setRenderedTheme(theme);
  if (settings.background === "modern") {
    root.setAttribute("data-background", "modern");
  } else {
    root.removeAttribute("data-background");
  }
  applyAccentStyle(settings.accent ?? "brass", settings.accent_colors ?? null);
}

/** One listener for the whole run: System follows the device without asking core. */
function watchDevice(): void {
  const media = globalThis.matchMedia?.(DARK_DEVICE);
  if (watchingDevice || !media?.addEventListener) {
    return;
  }
  watchingDevice = true;
  media.addEventListener("change", () => {
    if (applied !== null && themeAttribute(applied.theme) === null) {
      render(applied);
    }
  });
}

/**
 * Apply theme, background and accent from a settings snapshot. Called at boot
 * (before the first render) and whenever settings are read again.
 */
export function applyAppearance(settings: AppearanceSettings): void {
  applied = settings;
  watchDevice();
  render(settings);
}

/** The `data-theme` value `settings` should put on the document right now. */
export function expectedThemeAttribute(settings: AppearanceSettings): ExplicitTheme {
  return resolveTheme(settings.theme, settings.system_dark_theme ?? "dark", deviceIsDark());
}

/** Does the shell currently render a dark theme? */
export function isDarkThemeActive(): boolean {
  const attr = document.documentElement.getAttribute("data-theme");
  if (attr === "light") return false;
  if (attr === "dark" || attr === "night-quickthorn") return true;
  return deviceIsDark();
}

const ACCENT_STYLE_ID = "quickthorn-accent";
/** The `--focus-ring` alpha each theme uses in `tokens.css`. */
const FOCUS_RING_ALPHA: Record<ExplicitTheme, number> = {
  dark: 0.4,
  light: 0.35,
  "night-quickthorn": 0.4,
};

/**
 * The rule for one theme, on the root, its Appearance tile and its toolbar
 * pane. `:root` is repeated so the rule outranks the Modern blocks in
 * `tokens.css`. A theme with a color that is not `#rrggbb` gets no rule.
 */
function accentRule(theme: ExplicitTheme, roles: AccentRoles): string {
  const colors = [
    ["--accent", roles.accent],
    ["--accent-hover", roles.accent_hover],
    ["--accent-ink", roles.accent_ink],
    ["--accent-edge", roles.accent_edge],
    ["--cursor-outline", roles.cursor_outline],
    ["--cursor-bg", roles.cursor_bg],
    // Harbor uses a filled cursor. The custom accent is paired with its
    // readable ink, whereas the outline is tested only as a thin edge.
    ["--cursor-fill", roles.accent],
  ] as const;
  if (!colors.every(([, value]) => /^#[0-9a-f]{6}$/.test(value))) {
    return "";
  }
  const channels = [1, 3, 5].map((i) => parseInt(roles.accent.slice(i, i + 2), 16)).join(" ");
  const declarations = [
    ...colors.map(([name, value]) => `${name}: ${value};`),
    `--focus-ring: rgb(${channels} / ${FOCUS_RING_ALPHA[theme]});`,
  ];
  const at = `[data-theme="${theme}"]`;
  return [
    `:root:root:root${at}`,
    `:root:root:root .appearance-theme-tile__scene${at}`,
    `:root:root:root .toolbar-popover__swatch-pane${at}`,
  ].join(", ") + ` { ${declarations.join(" ")} }`;
}

/**
 * Write the colors core resolved for a non-Brass accent. Brass writes nothing,
 * so `tokens.css` keeps its exact values.
 */
function applyAccentStyle(accent: string, palettes: AccentPalettes | null): void {
  const css =
    accent === "brass" || palettes === null
      ? ""
      : [
          accentRule("dark", palettes.dark),
          accentRule("light", palettes.light),
          accentRule("night-quickthorn", palettes.night_quickthorn),
        ]
          .filter(Boolean)
          .join("\n");
  let style = document.getElementById?.(ACCENT_STYLE_ID) ?? null;
  if (css === "") {
    style?.remove();
    return;
  }
  if (style === null) {
    // The CSP allows this: `style-src` has 'unsafe-inline' (tauri.conf.json).
    style = document.createElement("style");
    style.id = ACCENT_STYLE_ID;
    document.head.append(style);
  }
  style.textContent = css;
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
 * ({@link applyIconSize}) picking a separate token. Called at boot next to `applyAppearance` and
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

/** What the theme-cycle autorun reads before and after the command. */
export interface ThemeObservation {
  /** `ui.theme` as `Query::Settings` answered. */
  stored: string;
  /** `data-theme` on the document. */
  attr: string | null;
}

/**
 * Did `QUICKTHORN_UI_AUTORUN=theme-cycle` actually change the theme?
 *
 * The stored theme must differ, which a dispatch that did nothing fails, and
 * the document must show what the new setting resolves to (`expected`, from
 * {@link expectedThemeAttribute}), which a missing re-apply fails. The
 * attribute alone is not enough: System on a dark device and Dark look the
 * same. Core's cycle order is deliberately not repeated here.
 */
export function themeCycleAutorunSucceeded(
  before: ThemeObservation,
  after: ThemeObservation,
  expected: string,
): boolean {
  return before.stored !== after.stored && after.attr === expected;
}
