import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const cssSource = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

function fileRowHoverSelectors(source: string): string[] {
  const withoutComments = source.replace(/\/\*[\s\S]*?\*\//g, "");
  const selectors: string[] = [];

  for (const match of withoutComments.matchAll(/([^{}]+)\{/g)) {
    for (const selector of match[1]!.split(",")) {
      const trimmed = selector.trim();
      const targetsFileRow = /(?:^|[\s>+~])\.row(?=[.#:[\s>+~]|$)/.test(trimmed);
      if (targetsFileRow && trimmed.includes(":hover")) selectors.push(trimmed);
    }
  }

  return selectors;
}

describe("file row hover styles", () => {
  it("paints hover only on unselected rows so the keyboard target stays put", () => {
    expect(fileRowHoverSelectors(cssSource)).toEqual([
      ':root:not([data-row-hover="off"]) .row:hover:not(.row--selected):not(.row--cursor)',
    ]);
  });
});
