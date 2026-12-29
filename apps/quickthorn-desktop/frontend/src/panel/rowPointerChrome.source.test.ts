import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

function ruleFor(selectorList: string): string {
  const start = styles.indexOf(`${selectorList} {`);
  expect(start, `rule for ${selectorList}`).toBeGreaterThanOrEqual(0);
  const open = styles.indexOf("{", start);
  const close = styles.indexOf("}", open);
  return styles.slice(open + 1, close);
}

describe("ordinary row pointer and text selection", () => {
  it("uses an arrow cursor and WebKit text-selection suppression on listing rows", () => {
    const block = ruleFor(
      ".panel__scroller,\n.row,\n.row__name-cell,\n.row__name,\n.row__extension,\n.row__size,\n.row__modified",
    );
    expect(block).toMatch(/cursor:\s*default/);
    expect(block).toMatch(/user-select:\s*none/);
    expect(block).toMatch(/-webkit-user-select:\s*none/);
  });

  it("keeps text cursor and selection on filter, rename, and viewer surfaces", () => {
    for (const selector of [".panel__filter input", ".name-prompt__input", ".file-preview__scroller"]) {
      const block = ruleFor(selector);
      expect(block, selector).toMatch(/cursor:\s*text/);
      expect(block, selector).toMatch(/user-select:\s*text/);
      expect(block, selector).toMatch(/-webkit-user-select:\s*text/);
    }
  });
});
