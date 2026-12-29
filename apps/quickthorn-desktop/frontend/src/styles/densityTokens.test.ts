/**
 * The row grid, at the September 7 2026 pane-redesign densities (22/27/33px).
 *
 * `design/workspace-refresh/VISUAL-CONTRACT.md`, "Pane-redesign density
 * correction — September 7, 2026 (evening)": the live 27/33/39 defaults were
 * too large against the workspace mockup. Compact/default/comfortable become
 * 22/27/33. That supersedes the September 6 27/33/39 live defaults. The three
 * stored density IDs do not change, and icon size stays its own axis.
 *
 * The grid is asserted here rather than only in the browser gate because the
 * numbers are a *contract* — `reference-manifest.json`'s `mapping.densityCssPx`
 * records exactly these three, and the comparison harness maps one reference
 * pixel to one CSS pixel against them. The expectations below are read out of
 * that manifest, not typed in, so the stylesheet and the measurement record
 * cannot drift apart.
 *
 * The clamp itself is NOT asserted here: whether an icon really stays inside
 * its row is a question only layout can answer, and
 * `scripts/check-icon-clamp.mjs` asks a browser (see its header for the
 * inert-`max-height` bug that is why). What this file pins is the token side
 * of the same claim.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { ICON_SIZE_PX } from "../theme";

const TOKENS_CSS = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");
const BASE_CSS = readFileSync(new URL("./base.css", import.meta.url), "utf8");
const MANIFEST = JSON.parse(
  readFileSync(
    new URL("../../../../../design/workspace-refresh/reference-manifest.json", import.meta.url),
    "utf8",
  ),
) as { mapping: { densityCssPx: Record<"compact" | "default" | "comfortable", number> } };

/** The declarations of the first rule whose selector is exactly `selector`. */
function block(selector: string): string {
  const start = TOKENS_CSS.indexOf(`${selector} {`);
  expect(start, `no rule for ${selector}`).toBeGreaterThan(-1);
  return TOKENS_CSS.slice(start, TOKENS_CSS.indexOf("}", start));
}

function pxToken(declarations: string, token: string): number | null {
  const found = new RegExp(`${token}:\\s*(\\d+)px`).exec(declarations);
  return found ? Number(found[1]) : null;
}

/** Density id -> the block that declares its row height (`default` sets no attribute). */
const DENSITY_BLOCK = {
  default: ":root",
  compact: ':root[data-density="compact"]',
  comfortable: ':root[data-density="comfortable"]',
} as const;

describe("the 22/27/33px row grid", () => {
  it.each(Object.keys(DENSITY_BLOCK) as (keyof typeof DENSITY_BLOCK)[])(
    "gives %s density the row height the approved manifest records",
    (density) => {
      expect(pxToken(block(DENSITY_BLOCK[density]), "--row-height")).toBe(
        MANIFEST.mapping.densityCssPx[density],
      );
    },
  );

  it("keeps the manifest's grid ordered and distinct, so a density really re-picks geometry", () => {
    // Discriminating: without this, three identical numbers in the manifest
    // would satisfy every assertion above while the densities did nothing.
    const { compact, default: normal, comfortable } = MANIFEST.mapping.densityCssPx;
    expect(compact).toBeLessThan(normal);
    expect(normal).toBeLessThan(comfortable);
  });

  it("lets each density block re-pick row height and nothing else", () => {
    for (const density of ["compact", "comfortable"] as const) {
      const declarations = block(DENSITY_BLOCK[density]);
      const declared = [...declarations.matchAll(/(--[a-z0-9-]+):/g)].map((m) => m[1]);
      expect(declared).toEqual(["--row-height"]);
    }
  });
});

describe("the one definition of row geometry", () => {
  it("keeps the panel's DOM-less fallback equal to the default token", () => {
    // `desktop-theming`: "row height comes from the shared CSS token rather
    // than a second JS literal". `FilePanel.readRowHeightToken` reads the
    // token and only falls back when there is no stylesheet to read — but a
    // fallback that disagrees with the token is still a second literal, and
    // it is the kind that never shows up in a rendered pane, so nothing else
    // would ever notice it drift. This grid change is exactly the event that
    // makes it drift.
    const panel = readFileSync(new URL("../panel/FilePanel.tsx", import.meta.url), "utf8");
    const fallback = /parsed > 0 \? parsed : (\d+);/.exec(panel);
    expect(fallback, "FilePanel no longer has a row-height fallback to check").not.toBeNull();
    expect(Number(fallback![1])).toBe(MANIFEST.mapping.densityCssPx.default);
  });
});

describe("icon size, still its own axis", () => {
  it("ships the mockup-scale icon axis without renaming the three ids", () => {
    expect(ICON_SIZE_PX).toEqual({ small: 14, medium: 16, large: 20 });
  });

  it("fits every shipped icon size inside compact rows, and still keeps the clamp expression", () => {
    const compactRowHeight = MANIFEST.mapping.densityCssPx.compact;
    expect(ICON_SIZE_PX.small).toBeLessThanOrEqual(compactRowHeight);
    expect(ICON_SIZE_PX.medium).toBeLessThanOrEqual(compactRowHeight);
    expect(ICON_SIZE_PX.large).toBeLessThanOrEqual(compactRowHeight);
  });

  it("still clamps the icon box against the row in the stylesheet", () => {
    // Both operands are lengths from tokens.css, so the expression resolves
    // against nothing but the tokens — see base.css's `.row__icon` comment.
    expect(BASE_CSS).toContain("width: min(var(--row-icon), var(--row-height));");
    expect(BASE_CSS).toContain("height: min(var(--row-icon), var(--row-height));");
  });
});
