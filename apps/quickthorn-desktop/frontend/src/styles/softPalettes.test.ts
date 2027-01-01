/**
 * The Soft palettes and the contrast gate that guards them. Nothing here
 * pins a Soft color value: everything is derived from `tokens.css`.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { checkContrast, loadPalettes, softName } from "../../scripts/check-contrast.mjs";
import { contrastRatio, parseCssColor } from "../../e2e/helpers/visualDiff";

const CSS = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");
const THEMES = ["light", "dark", "night-quickthorn"] as const;

const softSelector = (theme: string) => `:root[data-theme="${theme}"][data-background="soft"]`;

/** `tokens.css` with one Soft declaration replaced (empty `value` removes it). */
function withSoftRole(theme: string, role: string, value: string): string {
  const start = CSS.indexOf(softSelector(theme));
  expect(start, `no Soft block for ${theme}`).toBeGreaterThan(-1);
  const end = CSS.indexOf("}", start);
  const block = CSS.slice(start, end);
  const declaration = new RegExp(`\\n\\s*--${role}:[^;]*;`);
  expect(block).toMatch(declaration);
  return CSS.slice(0, start) + block.replace(declaration, value && `\n  --${role}: ${value};`) + CSS.slice(end);
}

const lightness = (value: string) => Number(/^oklch\(\s*([\d.]+)/.exec(value)![1]);

describe("the contrast gate over the six palettes", () => {
  it("covers Standard and Soft of every theme and passes", () => {
    const { themes, failures } = checkContrast(CSS);
    expect([...themes].sort()).toEqual([...THEMES, ...THEMES.map(softName)].sort());
    expect(failures).toEqual([]);
  });

  it.each(THEMES)("names the %s Soft palette and the role it lacks", (theme) => {
    for (const role of ["entry-symlink", "row-hover-teal", "network-status-idle"]) {
      const { failures } = checkContrast(withSoftRole(theme, role, ""));
      expect(failures).toContain(`  [${softName(theme)}] missing role --${role}`);
    }
  });

  it("fails when a whole Soft block is gone", () => {
    const { failures } = checkContrast(CSS.replace(softSelector("dark"), ":root[data-gone]"));
    expect(failures.join("\n")).toContain(`[${softName("dark")}] tokens.css has no block`);
  });

  it("gates the inactive cursor outline in all six palettes", () => {
    const gated = checkContrast(CSS).results.filter((r) => r.label.startsWith("inactive cursor"));
    expect(gated).toHaveLength(6);
    // The old Dark value, the structural border, is under the floor.
    const borrowed = CSS.replace(/--cursor-outline-inactive: [^;]*;/, "--cursor-outline-inactive: var(--border-strong);");
    expect(checkContrast(borrowed).failures.join("\n")).toContain("[dark] inactive cursor outline");
  });

  it.each(THEMES)("holds the %s Soft edge and cursor outline to 3:1 on sunken too", (theme) => {
    const sunken = loadPalettes(CSS).themes[softName(theme)]!["surface-sunken"]!;
    for (const role of ["accent-edge", "cursor-outline"]) {
      const { failures } = checkContrast(withSoftRole(theme, role, sunken));
      expect(failures.join("\n")).toContain(`(--${role} on --surface-sunken)`);
    }
  });
});

describe("the Soft palettes", () => {
  const palettes = loadPalettes(CSS).themes;

  it("is darker than Standard in Daylight and lighter in the dark themes", () => {
    for (const theme of THEMES) {
      for (const surface of ["surface-base", "surface-raised", "surface-sunken"]) {
        const standard = lightness(palettes[theme]![surface]!);
        const soft = lightness(palettes[softName(theme)]![surface]!);
        if (theme === "light") expect(soft, `${theme} ${surface}`).toBeLessThan(standard);
        else expect(soft, `${theme} ${surface}`).toBeGreaterThan(standard);
      }
    }
  });

  it.each(THEMES)("separates the %s Soft frame, listing and raised panel", (theme) => {
    const soft = palettes[softName(theme)]!;
    const listing = lightness(soft["surface-base"]!);
    expect(listing - lightness(soft["surface-chrome"]!)).toBeGreaterThan(0.06);
    expect(lightness(soft["surface-raised"]!) - listing).toBeGreaterThan(0.035);
  });

  /** A color's place in the OKLab color plane: hue and chroma, no lightness. */
  const tint = (value: string) => {
    const [, , c, h] = /^oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)/.exec(value)!;
    const radians = (Number(h) * Math.PI) / 180;
    return [Number(c) * Math.cos(radians), Number(c) * Math.sin(radians)] as const;
  };

  it.each(["dark", "night-quickthorn"])("distinguishes %s Soft before any selection, ignoring brightness", (theme) => {
    const soft = palettes[softName(theme)]!;
    const [a, b] = tint(soft["surface-base"]!);
    for (const other of [palettes[theme]!["surface-base"]!, soft["surface-content"]!]) {
      const [x, y] = tint(other);
      expect(Math.hypot(a - x, b - y)).toBeGreaterThan(0.03);
    }
  });

  it("keeps Standard fills and gives Soft distinct surface, action and folder colors", () => {
    for (const theme of THEMES) {
      const standard = palettes[theme]!;
      const soft = palettes[softName(theme)]!;
      expect(standard["action-fill"]).toBe(standard["action"]);
      for (const role of ["surface-base", "action-fill", "entry-dir"]) {
        const [a1, b1] = tint(standard[role]!);
        const [a2, b2] = tint(soft[role]!);
        // Ignore brightness. The smaller icons and controls need a stronger color change.
        expect(Math.hypot(a2 - a1, b2 - b1), `${theme} ${role}`).toBeGreaterThan(role === "surface-base" ? 0.01 : 0.04);
      }
    }
  });

  it.each(THEMES)("keeps %s Soft reading at listing lightness and a small hover step for fills", (theme) => {
    const standard = palettes[theme]!;
    const soft = palettes[softName(theme)]!;
    expect(standard["surface-content"]).toBe(standard["surface-sunken"]);
    expect(standard["action-fill-hover"]).toBe(standard["action-hover"]);
    expect(lightness(soft["surface-content"]!)).toBe(lightness(soft["surface-base"]!));
    if (theme === "light") expect(soft["surface-content"]).toBe(soft["surface-base"]);
    const step = Math.abs(lightness(soft["action-fill-hover"]!) - lightness(soft["action-fill"]!));
    expect(step).toBeGreaterThan(0);
    expect(step).toBeLessThanOrEqual(0.05);
  });

  it("keeps notices in the theme's brass, declared literally", () => {
    for (const palette of Object.values(palettes)) {
      expect(palette["notice"]).toBe(palette["accent"]);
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
      expect(CSS.indexOf(softSelector(theme))).toBeGreaterThan(lastStandard);
      for (const scope of [".appearance-theme-tile__scene", ".toolbar-popover__swatch-pane"]) {
        expect(CSS).toContain(`:root[data-background="soft"] ${scope}[data-theme="${theme}"]`);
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
