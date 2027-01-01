/**
 * The Modern palettes and the contrast gate that guards them. The approved
 * surfaces, cursors and folders anchor the appearance of each workspace.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { checkContrast, loadPalettes, modernName } from "../../scripts/check-contrast.mjs";
import { contrastRatio, parseCssColor } from "../../e2e/helpers/visualDiff";

const CSS = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");
const THEMES = ["light", "dark", "night-quickthorn"] as const;

const modernSelector = (theme: string) => `:root[data-theme="${theme}"][data-background="modern"]`;

/** `tokens.css` with one Modern declaration replaced (empty `value` removes it). */
function withModernRole(theme: string, role: string, value: string): string {
  const start = CSS.indexOf(modernSelector(theme));
  expect(start, `no Modern block for ${theme}`).toBeGreaterThan(-1);
  const end = CSS.indexOf("}", start);
  const block = CSS.slice(start, end);
  const declaration = new RegExp(`\\n\\s*--${role}:[^;]*;`);
  expect(block).toMatch(declaration);
  return CSS.slice(0, start) + block.replace(declaration, value && `\n  --${role}: ${value};`) + CSS.slice(end);
}

const lightness = (value: string) => Number(/^oklch\(\s*([\d.]+)/.exec(value)![1]);

describe("the contrast gate over the six palettes", () => {
  it("covers Standard and Modern of every theme and passes", () => {
    const { themes, failures } = checkContrast(CSS);
    expect([...themes].sort()).toEqual([...THEMES, ...THEMES.map(modernName)].sort());
    expect(failures).toEqual([]);
  });

  it.each(THEMES)("names the %s Modern palette and the role it lacks", (theme) => {
    for (const role of ["entry-symlink", "row-hover-teal", "network-status-idle"]) {
      const { failures } = checkContrast(withModernRole(theme, role, ""));
      expect(failures).toContain(`  [${modernName(theme)}] missing role --${role}`);
    }
  });

  it("fails when a whole Modern block is gone", () => {
    const { failures } = checkContrast(CSS.replace(modernSelector("dark"), ":root[data-gone]"));
    expect(failures.join("\n")).toContain(`[${modernName("dark")}] tokens.css has no block`);
  });

  it("gates the inactive cursor outline in all six palettes", () => {
    const gated = checkContrast(CSS).results.filter((r) => r.label.startsWith("inactive cursor"));
    expect(gated).toHaveLength(6);
    // The old Dark value, the structural border, is under the floor.
    const borrowed = CSS.replace(/--cursor-outline-inactive: [^;]*;/, "--cursor-outline-inactive: var(--border-strong);");
    expect(checkContrast(borrowed).failures.join("\n")).toContain("[dark] inactive cursor outline");
  });

  it.each(THEMES)("holds the %s Modern edge and cursor outline to 3:1 on sunken too", (theme) => {
    const sunken = loadPalettes(CSS).themes[modernName(theme)]!["surface-sunken"]!;
    for (const role of ["accent-edge", "cursor-outline"]) {
      const { failures } = checkContrast(withModernRole(theme, role, sunken));
      expect(failures.join("\n")).toContain(`(--${role} on --surface-sunken)`);
    }
  });
});

describe("the Modern palettes", () => {
  const palettes = loadPalettes(CSS).themes;

  it("is darker than Standard in Daylight and lighter in the dark themes", () => {
    for (const theme of THEMES) {
      for (const surface of ["surface-base", "surface-raised", "surface-sunken"]) {
        const standard = lightness(palettes[theme]![surface]!);
        const modern = lightness(palettes[modernName(theme)]![surface]!);
        if (theme === "light") expect(modern, `${theme} ${surface}`).toBeLessThan(standard);
        else expect(modern, `${theme} ${surface}`).toBeGreaterThan(standard);
      }
    }
  });

  it("uses paper, graphite and slate surfaces with independent focus and folder colors", () => {
    const expected = [
      ["light", "#fbfbfa", "#3462c5", "#497bd5"],
      ["dark", "#292928", "#ffc26d", "#e8bc78"],
      ["night-quickthorn", "#273542", "#cee6ee", "#96ccdf"],
    ] as const;
    for (const [theme, surface, cursor, folder] of expected) {
      const modern = palettes[modernName(theme)]!;
      for (const [role, hex] of Object.entries({ "surface-base": surface, "cursor-outline": cursor, "entry-dir": folder })) {
        const color = parseCssColor(modern[role]!);
        expect(color).toEqual([...Buffer.from(hex.slice(1), "hex")]);
      }
      expect(palettes[theme]!["action-fill"]).toBe(palettes[theme]!["action"]);
      expect(modern["action-fill"]).not.toBe(modern["action"]);
    }
  });

  it("keeps dark text on Harbor’s filled cursor readable", () => {
    const harbor = palettes[modernName("night-quickthorn")]!;
    expect(contrastRatio(parseCssColor(harbor["accent-ink"]!), parseCssColor(harbor["cursor-outline"]!))).toBeGreaterThanOrEqual(4.5);
  });

  it.each(THEMES)("keeps %s Modern reading at listing lightness and a small hover step for fills", (theme) => {
    const standard = palettes[theme]!;
    const modern = palettes[modernName(theme)]!;
    expect(standard["surface-content"]).toBe(standard["surface-sunken"]);
    expect(standard["action-fill-hover"]).toBe(standard["action-hover"]);
    expect(lightness(modern["surface-content"]!)).toBe(lightness(modern["surface-base"]!));
    if (theme === "light") expect(modern["surface-content"]).toBe(modern["surface-base"]);
    const step = Math.abs(lightness(modern["action-fill-hover"]!) - lightness(modern["action-fill"]!));
    expect(step).toBeGreaterThan(0);
    expect(step).toBeLessThanOrEqual(0.05);
  });

  it("keeps notices independent of custom accents and Harbor's teal focus", () => {
    for (const [name, palette] of Object.entries(palettes)) {
      if (name === modernName("night-quickthorn")) {
        expect(parseCssColor(palette["notice"]!)).toEqual([239, 206, 134]);
      } else {
        expect(palette["notice"]).toBe(palette["accent"]);
      }
    }
    for (const declaration of CSS.match(/--notice:[^;]*;/g) ?? []) {
      expect(declaration).toContain("oklch(");
    }
  });

  it("also selects the theme tile and swatch previews, after every Standard block", () => {
    const lastStandard = Math.max(
      CSS.lastIndexOf(':root[data-theme="night-quickthorn"],'),
      CSS.indexOf(":root:not([data-theme])"),
    );
    for (const theme of THEMES) {
      expect(CSS.indexOf(modernSelector(theme))).toBeGreaterThan(lastStandard);
      for (const scope of [".appearance-theme-tile__scene", ".toolbar-popover__swatch-pane"]) {
        expect(CSS).toContain(`:root[data-background="modern"] ${scope}[data-theme="${theme}"]`);
      }
    }
  });

  it("gives Standard Dark the dimmest inactive outline that reaches 3:1", () => {
    const dark = palettes["dark"]!;
    const value = dark["cursor-outline-inactive"]!;
    const base = parseCssColor(dark["surface-base"]!);
    expect(contrastRatio(parseCssColor(value), base)).toBeGreaterThanOrEqual(3);
    const dimmer = value.replace(/oklch\(([\d.]+)/, (_, l) => `oklch(${(Number(l) - 0.01).toFixed(3)}`);
    expect(contrastRatio(parseCssColor(dimmer), base)).toBeLessThan(3);
  });
});
