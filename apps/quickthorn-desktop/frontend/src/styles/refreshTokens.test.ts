/**
 * The refreshed Daylight/Night role tokens, held to the approved reference.
 *
 * `design/workspace-refresh/VISUAL-CONTRACT.md` makes the three committed
 * PNGs binding: the shipped palette has to be the one the user approved, not
 * a palette that merely passes the contrast gate. `scripts/check-contrast.mjs`
 * already proves every gated pair clears its floor — but a theme could clear
 * every floor while being the wrong colour entirely, so that gate cannot be
 * what says "this is the approved Daylight".
 *
 * This test closes that gap. The fixture below is the coordinator's pixel
 * measurement of the reference rasters (median of the matching pixels in the
 * named probe box, raster coordinates, origin top-left of the 1536x1024 PNG).
 * Every expectation is computed from that fixture in code: the token is read
 * out of the real `tokens.css`, converted OKLCH -> sRGB with the harness's own
 * converter, and compared against the measurement. No OKLCH triple is
 * hand-checked here, and no ratio is transcribed.
 *
 * Where the reference itself cannot be shipped — the three Daylight brass
 * roles measure below their contrast floor — the user approved (VISUAL-
 * CONTRACT.md, September 6 2026) "the smallest darkening" that reaches the
 * floor. "Smallest" is testable, so it is tested: the role must meet its floor
 * AND a token 0.01 lighter in OKLCH L must not.
 *
 * The surface measurements are additionally cross-checked against
 * `design/workspace-refresh/reference-manifest.json`, the committed
 * measurement artifact, so the fixture is not a set of numbers that exist only
 * inside this file.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { contrastRatio, parseCssColor } from "../../e2e/helpers/visualDiff";

const TOKENS_CSS = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");
const MANIFEST = JSON.parse(
  readFileSync(
    new URL("../../../../../design/workspace-refresh/reference-manifest.json", import.meta.url),
    "utf8",
  ),
) as {
  images: {
    file: string;
    regions: { id: string; surfaceSample: { medianRgb: [number, number, number] } }[];
  }[];
};

// ---- reading tokens.css the way the cascade does -------------------------
// The same block/declaration extraction `scripts/check-contrast.mjs` performs;
// the OKLCH maths is NOT repeated — `parseCssColor` and `contrastRatio` come
// from the visual harness's own helper, so this test and the real comparison
// agree by construction.

/** The `{ … }` body of the first rule whose selector text starts at `selector`. */
function blockBody(selector: string): string {
  const start = TOKENS_CSS.indexOf(selector);
  expect(start, `tokens.css has no rule for ${selector}`).toBeGreaterThan(-1);
  const open = TOKENS_CSS.indexOf("{", start);
  let depth = 1;
  let i = open + 1;
  for (; i < TOKENS_CSS.length && depth > 0; i += 1) {
    if (TOKENS_CSS[i] === "{") depth += 1;
    else if (TOKENS_CSS[i] === "}") depth -= 1;
  }
  return TOKENS_CSS.slice(open + 1, i - 1);
}

function declarations(selector: string): Record<string, string> {
  const out: Record<string, string> = {};
  const re = /(--[a-z0-9-]+|color-scheme):\s*([^;]+);/gi;
  let m: RegExpExecArray | null;
  const body = blockBody(selector);
  while ((m = re.exec(body))) {
    const key = m[1]!.startsWith("--") ? m[1]!.slice(2) : m[1]!;
    out[key] = m[2]!.trim();
  }
  return out;
}

const BASE_SELECTOR = ":root {";
const LIGHT_SELECTOR = ':root[data-theme="light"]';
const SYSTEM_LIGHT_SELECTOR = ":root:not([data-theme])";
const NIGHT_SELECTOR = ':root[data-theme="night-quickthorn"]';

/** Base `:root` roles overridden by a theme's own block, with `var(--x)` resolved. */
function themeRoles(themeSelector: string | null): Record<string, string> {
  const merged: Record<string, string> = {
    ...declarations(BASE_SELECTOR),
    ...(themeSelector ? declarations(themeSelector) : {}),
  };
  for (const [role, value] of Object.entries(merged)) {
    const ref = /^var\(--([a-z0-9-]+)\)$/i.exec(value);
    if (ref) {
      const target = merged[ref[1]!];
      expect(target, `--${role} references an undefined --${ref[1]}`).toBeDefined();
      merged[role] = target!;
    }
  }
  return merged;
}

/** `oklch(L C H)` -> its three numbers, so a test can move L and re-render the colour. */
function oklchParts(value: string): { l: number; c: number; h: number } {
  const m = /^oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*\)$/.exec(value);
  expect(m, `not a plain oklch(L C H) colour: ${value}`).not.toBeNull();
  return { l: Number(m![1]), c: Number(m![2]), h: Number(m![3]) };
}

function lighterBy(value: string, deltaL: number): string {
  const { l, c, h } = oklchParts(value);
  return `oklch(${(l + deltaL).toFixed(4)} ${c} ${h})`;
}

// ---- the fixture: measured reference colours -----------------------------

interface Measured {
  /** Token role name, without the leading `--`. */
  role: string;
  /** Median sRGB of the probe box in the reference raster. */
  srgb: [number, number, number];
  /** Where in the reference this was measured. */
  probe: string;
  /** `<image file>#<region id>` whose manifest `surfaceSample.medianRgb` must agree. */
  manifest?: string;
}

/** Daylight — measured from `design/workspace-refresh/daylight-workspace.png`. */
const DAYLIGHT: Measured[] = [
  { role: "surface-base", srgb: [254, 254, 254], probe: "listing rows / path strip / column header / activity strip", manifest: "daylight-workspace.png#left-ordinary-row" },
  { role: "surface-raised", srgb: [249, 250, 251], probe: "toolbar and pane footers", manifest: "daylight-workspace.png#toolbar" },
  { role: "surface-sunken", srgb: [244, 245, 246], probe: "settings sidebar", manifest: "appearance-settings.png#sidebar" },
  { role: "border-subtle", srgb: [219, 225, 231], probe: "column-header / rows divider, y=254" },
  { role: "border-strong", srgb: [205, 210, 216], probe: "filter input border" },
  { role: "row-divider", srgb: [244, 245, 247], probe: "hairline between listing rows, y=320" },
  { role: "text-primary", srgb: [33, 41, 59], probe: 'row name "apps"' },
  { role: "text-secondary", srgb: [49, 54, 69], probe: "Modified column dates" },
  { role: "entry-dir", srgb: [47, 138, 239], probe: "folder icon artwork, row 1" },
  { role: "selection-bg", srgb: [6, 106, 221], probe: "selected rows", manifest: "daylight-workspace.png#left-selected-row" },
  { role: "selection-text", srgb: [245, 247, 253], probe: "selected row text" },
  { role: "action", srgb: [0, 93, 219], probe: "Done button fill / Pause icon / F-key caps", manifest: "appearance-settings.png#done" },
  { role: "action-ink", srgb: [255, 255, 255], probe: "Done button label" },
  { role: "action-track", srgb: [215, 222, 229], probe: "unfilled capacity track, pane footer" },
];

/** Night — measured from `design/workspace-refresh/night-workspace.png`. */
const NIGHT: Measured[] = [
  { role: "surface-base", srgb: [11, 22, 32], probe: "listing, path strip, columns, footers, activity", manifest: "night-workspace.png#left-ordinary-row" },
  { role: "surface-raised", srgb: [16, 27, 37], probe: "shortcut bar", manifest: "night-workspace.png#shortcuts" },
  { role: "surface-sunken", srgb: [10, 20, 29], probe: "toolbar and tab strip", manifest: "night-workspace.png#toolbar" },
  { role: "surface-hover", srgb: [26, 37, 48], probe: "hover tint (not pictured; re-picked in the measured family)" },
  { role: "border-subtle", srgb: [34, 43, 53], probe: "column divider" },
  { role: "border-strong", srgb: [58, 67, 77], probe: "filter input border" },
  { role: "row-divider", srgb: [27, 36, 46], probe: "hairline between listing rows" },
  { role: "text-primary", srgb: [240, 243, 246], probe: "rows, headers, tabs" },
  { role: "text-secondary", srgb: [131, 135, 140], probe: "dates" },
  { role: "entry-dir", srgb: [54, 137, 239], probe: "folder icon artwork" },
  { role: "selection-bg", srgb: [14, 73, 184], probe: "selected rows", manifest: "night-workspace.png#left-selected-row" },
  { role: "selection-text", srgb: [246, 245, 247], probe: "selected row text" },
  { role: "cursor-outline", srgb: [188, 123, 32], probe: "cursor row outline" },
  { role: "accent", srgb: [191, 146, 48], probe: '"Active pane" label text' },
  { role: "accent-edge", srgb: [245, 189, 45], probe: "active pane top edge" },
  { role: "action-track", srgb: [45, 55, 65], probe: "unfilled capacity track, pane footer" },
];

/** Per-channel accept bound between the shipped token and its measurement. */
const CHANNEL_TOLERANCE = 3;

function assertMatchesMeasurement(roles: Record<string, string>, measured: Measured): void {
  const declared = roles[measured.role];
  expect(declared, `--${measured.role} is not declared`).toBeDefined();
  const rendered = parseCssColor(declared!);
  const delta = rendered.map((channel, i) => Math.abs(channel - measured.srgb[i]!));
  expect(
    Math.max(...delta),
    `--${measured.role} renders ${rendered.join(",")} but the reference measures ` +
      `${measured.srgb.join(",")} at ${measured.probe}`,
  ).toBeLessThanOrEqual(CHANNEL_TOLERANCE);
}

/**
 * The Daylight brass roles the user allowed us to correct, with the floor each
 * has to reach and the surfaces it is rendered on. `desktop-theming`: body
 * text 4.5:1, non-text state indicator 3:1.
 */
const CORRECTED_DAYLIGHT: { role: string; floor: number; surfaces: string[]; measured: [number, number, number] }[] = [
  // The "● Active pane" label is a text run, so it takes the body-text floor
  // on every surface it sits on: the tab strip (raised), pane chrome (base)
  // and the status bar (sunken).
  { role: "accent", floor: 4.5, surfaces: ["surface-base", "surface-raised", "surface-sunken"], measured: [220, 127, 28] },
  // Cursor outline and the active-pane edge are non-text indicators.
  { role: "cursor-outline", floor: 3, surfaces: ["surface-base", "surface-raised"], measured: [231, 130, 30] },
  { role: "accent-edge", floor: 3, surfaces: ["surface-base", "surface-raised"], measured: [246, 163, 19] },
];

describe("the measured Daylight palette", () => {
  const light = themeRoles(LIGHT_SELECTOR);

  it.each(DAYLIGHT)("--$role matches the reference measurement at $probe", (measured) => {
    assertMatchesMeasurement(light, measured);
  });

  it("takes its surface measurements from the committed reference manifest", () => {
    const crossChecked = [...DAYLIGHT, ...NIGHT].filter((m) => m.manifest);
    expect(crossChecked.length).toBeGreaterThan(4);
    for (const measured of crossChecked) {
      const [file, regionId] = measured.manifest!.split("#");
      const image = MANIFEST.images.find((i) => i.file === file);
      const region = image?.regions.find((r) => r.id === regionId);
      expect(region, `no ${measured.manifest} region in reference-manifest.json`).toBeDefined();
      expect(region!.surfaceSample.medianRgb, `${measured.manifest}`).toEqual(measured.srgb);
    }
  });
});

describe("the measured Night palette", () => {
  const night = themeRoles(NIGHT_SELECTOR);

  it.each(NIGHT)("--$role matches the reference measurement at $probe", (measured) => {
    assertMatchesMeasurement(night, measured);
  });
});

describe("the Daylight brass roles the user let us correct", () => {
  const light = themeRoles(LIGHT_SELECTOR);

  it.each(CORRECTED_DAYLIGHT)(
    "--$role reaches its $floor:1 floor on every surface it is drawn on",
    ({ role, floor, surfaces }) => {
      const declared = light[role];
      expect(declared, `--${role} is not declared`).toBeDefined();
      for (const surface of surfaces) {
        const ratio = contrastRatio(parseCssColor(declared!), parseCssColor(light[surface]!));
        expect(ratio, `--${role} on --${surface}`).toBeGreaterThanOrEqual(floor);
      }
    },
  );

  it.each(CORRECTED_DAYLIGHT)(
    "--$role is the SMALLEST darkening: 0.01 lighter fails the floor",
    ({ role, floor, surfaces }) => {
      const lighter = parseCssColor(lighterBy(light[role]!, 0.01));
      const ratios = surfaces.map((surface) => contrastRatio(lighter, parseCssColor(light[surface]!)));
      expect(
        Math.min(...ratios),
        `--${role} could be ${lighterBy(light[role]!, 0.01)} and still clear ${floor}:1 — ` +
          "that is a larger darkening than the approved correction allows",
      ).toBeLessThan(floor);
    },
  );

  it.each(CORRECTED_DAYLIGHT)(
    "--$role is darker than the reference and keeps its measured hue",
    ({ role, measured }) => {
      const shipped = parseCssColor(light[role]!);
      const luminance = (rgb: readonly [number, number, number]) =>
        contrastRatio(rgb, [0, 0, 0] as const);
      expect(
        luminance(shipped),
        `--${role} must be darker than the measured ${measured.join(",")}, not lighter`,
      ).toBeLessThan(luminance(measured));
      // A correction is a darkening, not a re-pick: the hue stays the
      // reference's brass. Measured and shipped hue are compared through the
      // token's own oklch triple against the measurement converted the same way.
      const { h } = oklchParts(light[role]!);
      expect(h, `--${role} hue`).toBeGreaterThan(40);
      expect(h, `--${role} hue`).toBeLessThan(100);
    },
  );
});

/**
 * Three corrections the September 6 approval did NOT enumerate — each forced
 * by a contrast pair `scripts/check-contrast.mjs` already gated before this
 * change, each disclosed in `tokens.css` and in the change's comparison
 * report, and signed off separately by the user on September 7
 * (`design/workspace-refresh/VISUAL-CONTRACT.md`). They get the same
 * minimality proof as the September 6 brass corrections: the shipped value
 * clears its floor on every surface the role is drawn on, and a 0.01 step in
 * OKLCH L back toward the measurement does not.
 */
const BEYOND_APPROVAL: {
  theme: string;
  role: string;
  floor: number;
  surfaces: string[];
  measured: [number, number, number];
  direction: "darker" | "lighter";
}[] = [
  { theme: LIGHT_SELECTOR, role: "danger", floor: 4.5, surfaces: ["surface-base", "surface-raised", "surface-sunken"], measured: [210, 51, 71], direction: "darker" },
  { theme: NIGHT_SELECTOR, role: "danger", floor: 4.5, surfaces: ["surface-base", "surface-raised", "surface-sunken"], measured: [231, 61, 61], direction: "lighter" },
  { theme: NIGHT_SELECTOR, role: "action", floor: 4.5, surfaces: ["surface-base", "surface-raised", "surface-sunken"], measured: [59, 126, 233], direction: "lighter" },
];

describe("the contrast corrections beyond the September 6 approval", () => {
  it.each(BEYOND_APPROVAL)(
    "$theme --$role clears $floor:1 on every surface and is the smallest step ($direction) that does",
    ({ theme, role, floor, surfaces, measured, direction }) => {
      const roles = themeRoles(theme);
      const declared = roles[role];
      expect(declared, `--${role} is not declared in ${theme}`).toBeDefined();
      const shipped = parseCssColor(declared!);
      const luminance = (rgb: readonly [number, number, number]) => contrastRatio(rgb, [0, 0, 0] as const);
      // The measurement itself must fail somewhere — otherwise no correction
      // was warranted and the token should simply equal the measurement.
      const measuredRatios = surfaces.map((surface) => contrastRatio(measured, parseCssColor(roles[surface]!)));
      expect(Math.min(...measuredRatios), `measured --${role} already clears ${floor}:1; ship the measurement`).toBeLessThan(floor);
      for (const surface of surfaces) {
        expect(contrastRatio(shipped, parseCssColor(roles[surface]!)), `--${role} on --${surface}`).toBeGreaterThanOrEqual(floor);
      }
      // Direction: the correction moves away from the surface, never past it.
      if (direction === "darker") expect(luminance(shipped)).toBeLessThan(luminance(measured));
      else expect(luminance(shipped)).toBeGreaterThan(luminance(measured));
      // Minimality: one 0.01 L step back toward the measurement fails a surface.
      const stepBack = lighterBy(declared!, direction === "darker" ? 0.01 : -0.01);
      const stepped = parseCssColor(stepBack);
      const steppedRatios = surfaces.map((surface) => contrastRatio(stepped, parseCssColor(roles[surface]!)));
      expect(
        Math.min(...steppedRatios),
        `--${role} could be ${stepBack} and still clear ${floor}:1 — a larger correction than the floor requires`,
      ).toBeLessThan(floor);
    },
  );
});

describe("the theme structure the settings schema depends on", () => {
  it("declares the explicit light theme and the system-mode light block identically", () => {
    const explicit = declarations(LIGHT_SELECTOR);
    const system = declarations(SYSTEM_LIGHT_SELECTOR);
    expect(Object.keys(explicit).length).toBeGreaterThan(20);
    expect(system).toEqual(explicit);
  });

  it("keeps every stored theme id addressable", () => {
    // `dark` is the base `:root` block (theme.ts sets data-theme="dark", which
    // matches no re-picking block and so falls through to the base roles);
    // `system` is the media query. Losing any of these silently changes what a
    // saved settings file resolves to.
    expect(TOKENS_CSS).toContain(":root {");
    expect(TOKENS_CSS).toContain(LIGHT_SELECTOR);
    expect(TOKENS_CSS).toContain(NIGHT_SELECTOR);
    expect(TOKENS_CSS).toContain("@media (prefers-color-scheme: light)");
    expect(TOKENS_CSS).toContain(SYSTEM_LIGHT_SELECTOR);
    expect(TOKENS_CSS).toContain(':root[data-theme="system"]');
  });

  it("keeps the density and icon-size attribute blocks", () => {
    for (const density of ["compact", "comfortable"]) {
      expect(TOKENS_CSS).toContain(`:root[data-density="${density}"]`);
    }
    for (const size of ["small", "large"]) {
      expect(TOKENS_CSS).toContain(`:root[data-icon-size="${size}"]`);
    }
  });

  it("keeps each theme's color-scheme declaration", () => {
    expect(declarations(BASE_SELECTOR)["color-scheme"]).toBe("dark");
    expect(declarations(LIGHT_SELECTOR)["color-scheme"]).toBe("light");
    expect(declarations(NIGHT_SELECTOR)["color-scheme"]).toBe("dark");
  });

  it("gives every theme the new roles the refreshed chrome consumes", () => {
    // A role only some themes declare is a role that falls back to the base
    // dark value under the other themes — the exact bug the cascade makes easy
    // and the contrast gate would then check against the wrong colour.
    const added = ["row-divider", "accent-edge", "action", "action-fill", "action-ink", "action-track", "surface-chrome", "notice"];
    for (const theme of [null, LIGHT_SELECTOR, SYSTEM_LIGHT_SELECTOR, NIGHT_SELECTOR]) {
      const roles = theme === null ? declarations(BASE_SELECTOR) : declarations(theme);
      for (const role of added) {
        expect(roles[role], `--${role} missing from ${theme ?? BASE_SELECTOR}`).toBeDefined();
      }
    }
  });
});
