/**
 * workspace-find-redesign task 3.1 — the declared layout behind the Find
 * dialog's pages (the DOM behaviour is in `FindOverlay.pages.dom.test.ts`):
 *
 * - the dialog clamps to the client height; header, main tabs and the shared
 *   action footer never shrink, the page area takes the rest and each full
 *   page scrolls on its own, so actions stay reachable at any text size;
 * - the narrow Criteria / Results navigation is hidden by default and shown
 *   only by a container rule on the dialog itself (its available width, not
 *   the window's), which also hides whichever column is not selected;
 * - the shell hands the invoking element the dialog returns to
 *   `returnFindFocus`, falling back to the active pane.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { topLevelDeclarations } from "../jsxSourceTree";

const CSS = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8").replace(
  /\/\*[\s\S]*?\*\//g,
  "",
);

/**
 * Every top-level declaration for the last class of `.a` / `.a.b` (merged
 * across rules in source order, `@`-blocks excluded), as `prop: value;` text.
 */
function rule(selector: string): string {
  const cls = selector.split(".").filter(Boolean).at(-1)!;
  return Object.entries(topLevelDeclarations(CSS, cls))
    .map(([prop, value]) => `${prop}: ${value};`)
    .join("\n");
}

/**
 * The `@container find-dialog (max-width: …)` block at the design's "about
 * 900px of available dialog width" breakpoint (850–950px at standard text,
 * possibly or-ed with a rem width so enlarged text counts — 5.3 finding 13).
 */
function narrowBlock(): string {
  const found = [...CSS.matchAll(/@container find-dialog ([^{]+)\{/g)].find((match) => {
    const widths = [...match[1]!.matchAll(/\(max-width: ([0-9.]+)(px|rem)\)/g)].map((width) =>
      width[2] === "rem" ? Number(width[1]) * 16 : Number(width[1]),
    );
    const standard = Math.max(...widths);
    return standard >= 850 && standard <= 950;
  });
  expect(found, "a ~900px narrow container rule on the Find dialog").toBeDefined();
  const start = found!.index!;
  let depth = 0;
  for (let index = CSS.indexOf("{", start); index < CSS.length; index += 1) {
    if (CSS[index] === "{") depth += 1;
    if (CSS[index] === "}") {
      depth -= 1;
      if (depth === 0) return CSS.slice(start, index + 1);
    }
  }
  throw new Error("unterminated container block");
}

describe("clamped dialog", () => {
  it("fits the client height and scrolls pages, never the header, tabs or actions", () => {
    const dialog = rule(".shell-overlay.find-overlay");
    expect(dialog).toMatch(/height:\s*min\([^;]*100vh[^;]*\)/);
    expect(dialog).toMatch(/max-height:\s*calc\(100vh/);
    for (const cls of [".find-overlay__header", ".find-overlay__tabs", ".find-overlay__footer-bar"]) {
      expect(rule(cls), `${cls} never shrinks`).toMatch(/flex:\s*none/);
    }
    const pages = rule(".find-overlay__pages");
    expect(pages).toMatch(/flex:\s*1/);
    expect(pages).toMatch(/min-height:\s*0/);
    expect(rule(".find-overlay__settings"), "Advanced / Saved pages scroll on their own").toMatch(
      /overflow-y:\s*auto/,
    );
  });
});

describe("narrow Criteria / Results navigation", () => {
  it("is hidden by default and shown only by the dialog's own narrow container rule", () => {
    expect(rule(".find-overlay__views")).toMatch(/display:\s*none/);
    expect(rule(".shell-overlay.find-overlay")).toMatch(
      /container:\s*find-dialog\s*\/\s*inline-size/,
    );
    const narrow = narrowBlock();
    expect(narrow).toMatch(/\.find-overlay__views\s*\{[^}]*display:\s*flex/);
    expect(narrow).toMatch(
      /\[data-view="results"\][^{]*\.find-overlay__criteria\s*\{[^}]*display:\s*none/,
    );
    expect(narrow).toMatch(
      /\[data-view="criteria"\][^{]*\.find-overlay__results\s*\{[^}]*display:\s*none/,
    );
    expect(narrow, "the Edit criteria route appears with the narrow layout").toMatch(
      /\.find-overlay__edit-criteria\s*\{[^}]*display:\s*inline-flex/,
    );
    expect(rule(".find-overlay__edit-criteria")).toMatch(/display:\s*none/);
  });
});

describe("focus return", () => {
  it("is wired by the shell: the dialog's returned element goes through returnFindFocus", () => {
    const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
    expect(main).toMatch(/onClose=\{\(refreshPanes, returnFocus\) =>/);
    expect(main).toMatch(/returnFindFocus\(returnFocus, \(\) => focusPaneRows\(/);
  });
});
