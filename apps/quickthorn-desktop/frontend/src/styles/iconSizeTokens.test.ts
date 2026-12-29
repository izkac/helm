import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { ICON_SIZE_PX } from "../theme";

const tokens = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");
const base = readFileSync(new URL("./base.css", import.meta.url), "utf8");

/** The declarations of the first rule whose selector is exactly `selector`. */
function block(css: string, selector: string): string {
  const start = css.indexOf(`${selector} {`);
  expect(start, `no rule for ${selector}`).toBeGreaterThan(-1);
  return css.slice(start, css.indexOf("}", start));
}

const px = (declarations: string, token: string): number | null => {
  const found = new RegExp(`${token}:\\s*(\\d+)px`).exec(declarations);
  return found ? Number(found[1]) : null;
};

describe("icon size is a token of its own, not a consequence of density", () => {
  it("lets each density pick row height only, leaving the icon token alone", () => {
    for (const density of ["compact", "comfortable"]) {
      const declarations = block(tokens, `:root[data-density="${density}"]`);
      expect(px(declarations, "--row-height"), `${density} must still set row height`).not.toBeNull();
      expect(declarations).not.toContain("--row-icon");
    }
  });

  it("lets each icon size pick the icon token only, leaving row height alone", () => {
    for (const size of ["small", "large"] as const) {
      const declarations = block(tokens, `:root[data-icon-size="${size}"]`);
      expect(px(declarations, "--row-icon")).toBe(ICON_SIZE_PX[size]);
      expect(declarations).not.toContain("--row-height");
    }
  });

  it("ships the default icon size in the base block, where no attribute is set", () => {
    // `medium` is the value that needs no `data-icon-size` attribute, exactly
    // as `default` needs no `data-density` — so the base block must carry it.
    expect(px(block(tokens, ":root"), "--row-icon")).toBe(ICON_SIZE_PX.medium);
  });

  it("fits every shipped icon size inside compact rows, and keeps the clamp expression", () => {
    const compactRowHeight = px(block(tokens, ':root[data-density="compact"]'), "--row-height");
    expect(compactRowHeight).not.toBeNull();
    expect(ICON_SIZE_PX.small).toBeLessThanOrEqual(compactRowHeight!);
    expect(ICON_SIZE_PX.medium).toBeLessThanOrEqual(compactRowHeight!);
    expect(ICON_SIZE_PX.large).toBeLessThanOrEqual(compactRowHeight!);
    expect(base).toContain("width: min(var(--row-icon), var(--row-height));");
    expect(base).toContain("height: min(var(--row-icon), var(--row-height));");
  });

  it("keeps the column tracks independent of the icon token", () => {
    // `.row` and `.panel__sort` share `--panel-columns`; if icon size fed a
    // column track, changing it would misalign the header from the rows.
    for (const declaration of base.match(/--panel-columns:[^;]+;/g) ?? []) {
      expect(declaration).not.toContain("--row-icon");
    }
    expect((base.match(/--panel-columns:[^;]+;/g) ?? []).length).toBeGreaterThan(0);
  });
});
