/**
 * Appearance theme tiles: the three principal choices pictured on the
 * settings dialog, plus the additional themes behind a disclosure so Dark
 * stays reachable without a fourth equal-weight tile.
 *
 * `THEME_OPTIONS` keeps its derivation and order; this module only names
 * the visible-tile partition and the disclosure rule.
 */
import type { ThemeChoice } from "../generated/api";
import { THEME_OPTIONS, type ThemeOption } from "./appearance";

/** Visible tile order in the Appearance section: the three principal tiles
 *  as pictured, then the additional themes behind the disclosure. */
export const PRINCIPAL_THEME_IDS: readonly ThemeChoice[] = ["light", "night-quickthorn", "system"];
export const ADDITIONAL_THEME_IDS: readonly ThemeChoice[] = ["dark"];

function optionsFor(ids: readonly ThemeChoice[]): ThemeOption[] {
  return ids.map((id) => THEME_OPTIONS.find((option) => option.id === id) ?? { id, label: id });
}

/** Principal tiles in PRINCIPAL order, labels from THEME_OPTIONS. */
export function principalThemeOptions(): ThemeOption[] {
  return optionsFor(PRINCIPAL_THEME_IDS);
}

/** Additional tiles in ADDITIONAL order, labels from THEME_OPTIONS. */
export function additionalThemeOptions(): ThemeOption[] {
  return optionsFor(ADDITIONAL_THEME_IDS);
}

/** True iff the stored theme is an additional one — the disclosure opens by
 *  itself so the stored choice is never concealed. */
export function moreThemesOpenFor(stored: ThemeChoice | null): boolean {
  return stored !== null && (ADDITIONAL_THEME_IDS as readonly string[]).includes(stored);
}

/** Visible tile ids given the disclosure state — what arrow keys move across. */
export function visibleTileIds(moreOpen: boolean): ThemeChoice[] {
  return moreOpen ? [...PRINCIPAL_THEME_IDS, ...ADDITIONAL_THEME_IDS] : [...PRINCIPAL_THEME_IDS];
}
