/**
 * Appearance theme tiles split THEME_OPTIONS into the three principal tiles
 * (Daylight, Night Quickthorn, System) and one additional theme behind a
 * disclosure. These tests pin that partition and the Daylight relabel before
 * `themeTiles.ts` exists (workspace-settings-redesign).
 */
import { describe, expect, it } from "vitest";

import { THEME_OPTIONS } from "./appearance";
import {
  ADDITIONAL_THEME_IDS,
  additionalThemeOptions,
  moreThemesOpenFor,
  PRINCIPAL_THEME_IDS,
  principalThemeOptions,
  visibleTileIds,
} from "./themeTiles";

describe("principal and additional theme ids", () => {
  it("partition THEME_OPTIONS ids exactly, with principal order light, night-quickthorn, system", () => {
    const optionIds = THEME_OPTIONS.map((option) => option.id);
    const combined = [...PRINCIPAL_THEME_IDS, ...ADDITIONAL_THEME_IDS];
    expect(new Set(combined)).toEqual(new Set(optionIds));
    expect(combined).toHaveLength(optionIds.length);
    expect(PRINCIPAL_THEME_IDS).toEqual(["light", "night-quickthorn", "system"]);
    expect(principalThemeOptions().map((option) => option.id)).toEqual([...PRINCIPAL_THEME_IDS]);
    expect(additionalThemeOptions().map((option) => option.id)).toEqual([...ADDITIONAL_THEME_IDS]);
  });

  it("takes each tile's label from THEME_OPTIONS, where light is Daylight and night-quickthorn is Night Quickthorn", () => {
    const labelFor = (id: (typeof THEME_OPTIONS)[number]["id"]) =>
      THEME_OPTIONS.find((option) => option.id === id)?.label;
    expect(labelFor("light")).toBe("Daylight");
    expect(labelFor("night-quickthorn")).toBe("Night Quickthorn");
    for (const option of [...principalThemeOptions(), ...additionalThemeOptions()]) {
      expect(option.label).toBe(labelFor(option.id));
    }
  });
});

describe("moreThemesOpenFor", () => {
  it("is true only for an additional stored theme, not for a principal id or null", () => {
    for (const id of ADDITIONAL_THEME_IDS) {
      expect(moreThemesOpenFor(id)).toBe(true);
    }
    for (const id of PRINCIPAL_THEME_IDS) {
      expect(moreThemesOpenFor(id)).toBe(false);
    }
    expect(moreThemesOpenFor(null)).toBe(false);
  });
});

describe("visibleTileIds", () => {
  it("hides additional ids until the disclosure is open, then appends them", () => {
    expect(visibleTileIds(false)).toEqual([...PRINCIPAL_THEME_IDS]);
    for (const id of ADDITIONAL_THEME_IDS) {
      expect(visibleTileIds(false)).not.toContain(id);
    }
    expect(visibleTileIds(true)).toEqual([...PRINCIPAL_THEME_IDS, ...ADDITIONAL_THEME_IDS]);
  });
});
