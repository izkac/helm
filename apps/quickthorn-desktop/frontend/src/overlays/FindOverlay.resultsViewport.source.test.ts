import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import {
  accessibleName,
  classNames,
  declaredStyle,
  descendants,
  laysOutSideBySide,
  literalAttr,
  pathDown,
  renderSourceTree,
  scrollsOnItsOwn,
  splitColumns,
  stripCssComments,
  pageOf,
  type JsxNode,
} from "../jsxSourceTree";

/**
 * workspace-find-redesign task 1.2 — `desktop-find` requirement "Find
 * criteria cannot collapse the results viewport", reproduced from the user's
 * screenshots (FIND.md "What the screenshots and code show"): the ready
 * dialog, the results dialog, the dialog with Advanced expanded (results
 * squeezed almost out of view), and — in `FilePanel.findResultsExit` — the
 * fed pane with no exit.
 *
 * Written RED against the pre-redesign dialog, where every criterion sits in
 * one vertical form above a small results list and Advanced is an expanding
 * section of that same form, so opening it takes height from the results.
 *
 * No DOM harness exists (`vite.config.ts` pins `environment: "node"`), so
 * this reads the component the way the other `*.source.test.ts` files do,
 * through `renderSourceTree`: local components are expanded, so the
 * assertions hold whether the dialog stays one component or is split into
 * pages. What is asserted is the dialog's structure and its declared layout,
 * addressed by accessible roles and the test ids the native specs already
 * use (`find-name-input`, `find-results`, `find-size-min`, …) — never by
 * incidental markup:
 *
 * - main Search / Advanced / Saved searches tabs exist as one ARIA tablist;
 * - the everyday fields share Search beside the persistent results region,
 *   as two separate layout columns laid side by side, each scrolling on its
 *   own — so no amount of criteria can take height from the results;
 * - Advanced criteria live in a different tab panel from the results.
 *
 * "Tab panel" here means the main page — the OUTERMOST `role="tabpanel"`
 * (`pageOf`). The spec's narrow Criteria / Results navigation may nest its
 * own panels inside Search; those do not count as pages.
 *
 * The layout checks read top-level CSS rules only (not `@media` /
 * `@container` blocks), i.e. they assume the wide layout is the default and
 * narrow layouts are the override. A mobile-first stylesheet would need a
 * wide-breakpoint reader here instead.
 */

const DIALOG = renderSourceTree(new URL("./FindOverlay.tsx", import.meta.url), "FindOverlay");
const ALL = descendants(DIALOG);

const CSS = stripCssComments(
  [
    readFileSync(new URL("../styles/base.css", import.meta.url), "utf8"),
    readFileSync(new URL("../styles/tokens.css", import.meta.url), "utf8"),
  ].join("\n"),
);

function byTestId(id: string): JsxNode[] {
  return ALL.filter((node) => literalAttr(node, "data-testid") === id);
}

function only(id: string): JsxNode {
  const found = byTestId(id);
  expect(found, `exactly one element with data-testid="${id}"`).toHaveLength(1);
  return found[0]!;
}

describe("Find dialog main tabs (screenshot cases: ready, results, Advanced)", () => {
  it("offers Search, Advanced and Saved searches as tabs of one tablist", () => {
    const lists = ALL.filter((node) => literalAttr(node, "role") === "tablist");
    const withMainTabs = lists.filter((list) => {
      const names = descendants([list])
        .filter((node) => literalAttr(node, "role") === "tab")
        .map((tab) => accessibleName(tab));
      return (
        names.some((name) => /^Search\b/.test(name)) &&
        names.some((name) => /^Advanced\b/.test(name)) &&
        names.some((name) => /^Saved searches\b/.test(name))
      );
    });
    expect(
      withMainTabs,
      "the dialog must expose Search / Advanced / Saved searches as main tabs",
    ).toHaveLength(1);
  });
});

describe("Search page keeps everyday criteria beside the results (screenshot cases: ready, results)", () => {
  it("keeps name, content and location on Search beside the shared results", () => {
    const results = only("find-results");
    expect(pageOf(results)).toBeUndefined();
    const panel = pageOf(only("find-scope"));
    expect(panel).toBeDefined();
    for (const id of ["find-name-input", "find-content-input", "find-root-input"]) {
      expect(pageOf(only(id)), `${id} must share the Search page`).toBe(panel);
    }
  });

  it("lays criteria and results out as separate columns side by side", () => {
    const columns = splitColumns(only("find-name-input"), only("find-results"));
    expect(columns, "criteria and results must not contain one another").not.toBeNull();
    const { common } = columns!;
    const declared = declaredStyle(CSS, common);
    expect(
      laysOutSideBySide(declared),
      `the element holding both criteria and results (classes: ${classNames(common).join(" ") || "none"}) ` +
        "must place them side by side (a grid with two or more column tracks, or a row flex), " +
        `not stack them — declared: ${JSON.stringify(declared)}`,
    ).toBe(true);
  });

  it("scrolls the criteria column and the results region independently", () => {
    const name = only("find-name-input");
    const results = only("find-results");
    const columns = splitColumns(name, results);
    expect(columns).not.toBeNull();
    const { toA: criteriaColumn, toB: resultsColumn } = columns!;
    expect(
      scrollsOnItsOwn(CSS, pathDown(resultsColumn, results)),
      "the results region must scroll on its own (overflow auto/scroll)",
    ).toBe(true);
    expect(
      // The input itself does not count: a scrolling text field bounds nothing.
      scrollsOnItsOwn(CSS, pathDown(criteriaColumn, name).slice(0, -1)),
      "the criteria column must be bounded and scroll on its own, so extra criteria " +
        "can never push the results out of view",
    ).toBe(true);
  });
});

describe("Advanced criteria cannot collapse the results (screenshot case: Advanced expanded)", () => {
  it("renders size and modified criteria in a different tab panel from the results region", () => {
    const resultsPanel = pageOf(only("find-results"));
    expect(resultsPanel, "results must stay available across tab switches").toBeUndefined();
    for (const id of ["find-size-min", "find-size-max", "find-modified"]) {
      const panel = pageOf(only(id));
      expect(panel, `${id} must live on a tab panel (the Advanced page)`).toBeDefined();
      expect(panel, `${id} must not share a page with the results region`).not.toBe(resultsPanel);
    }
  });
});
