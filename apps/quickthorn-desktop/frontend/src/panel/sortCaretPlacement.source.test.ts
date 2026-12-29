/**
 * UX-23: the active column's sort caret follows its label (`Name ↑`). With
 * `justify-content: space-between` it sat at the Name column's far edge,
 * against the Ext label, and read as Ext's.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8").replace(
  /\/\*[\s\S]*?\*\//g,
  "",
);
const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("sort caret placement (UX-23)", () => {
  it("packs the label and caret at the start of the header button", () => {
    const rule = /(?:^|\})\s*\.panel__sort-button\s*\{([^}]*)\}/.exec(css)?.[1] ?? "";
    expect(rule).toMatch(/justify-content:\s*flex-start/);
    expect(rule).not.toMatch(/space-between/);
  });

  it("renders the caret immediately after the label", () => {
    expect(panel).toMatch(
      /<span>\{header\.visibleLabel\}<\/span>\s*<span class="panel__sort-direction"/,
    );
  });
});
