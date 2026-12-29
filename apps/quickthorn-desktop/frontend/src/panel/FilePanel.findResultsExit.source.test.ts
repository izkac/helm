import { describe, expect, it } from "vitest";

import {
  accessibleName,
  ancestors,
  descendants,
  expressionReaches,
  literalAttr,
  renderSourceTree,
  type JsxNode,
} from "../jsxSourceTree";

/**
 * workspace-find-redesign task 1.2 — the fourth screenshot case: a pane fed
 * with find results has no obvious exit. `desktop-find` "Desktop results
 * have a direct pane-local exit" requires a labelled **Close results**
 * control in the fed pane's own chrome, separate from tab closure.
 *
 * Written RED: the fed chrome was a badge plus breadcrumbs, and FilePanel
 * documented the breadcrumbs as the way out.
 *
 * Read through `renderSourceTree` (no DOM harness — see
 * `FindOverlay.resultsViewport.source.test.ts`), so the control may live in
 * FilePanel itself or in a component it renders. What reaches core is proven
 * by `paneChromeController.closeFindResults.test.ts`; this file proves the
 * pane exposes the control only for fed results and that THAT BUTTON'S OWN
 * click handler reaches `closeFindResults` — directly, through a function it
 * calls, or through a prop FilePanel receives from `main.tsx`.
 * (`expressionReaches` only follows references out of the handler, so the
 * controller's own `export function closeFindResults(` never counts.)
 */

const PANEL = renderSourceTree(new URL("./FilePanel.tsx", import.meta.url), "FilePanel");
const ALL = descendants(PANEL);

/** Where FilePanel's own props come from. */
const CALLERS = [{ file: new URL("../main.tsx", import.meta.url), tag: "FilePanel" }];

/** Code that reads the tab's find-results mode. */
const FED_MODE = /find_results|listing_kind|FindResults/;

/** A call of the shared close-results action, or the command id itself. */
const CLOSE_ACTION = /\bcloseFindResults\s*\(|["']find\.close_results["']/;

/**
 * Rendered only under a condition on the tab's find-results mode — written
 * inline or through an accessor / memo / prop that reads it.
 */
function inFedChrome(node: JsxNode): boolean {
  return ancestors(node).some((ancestor) =>
    ["when", "each"].some((name) => {
      const attr = ancestor.attrs.get(name);
      return (
        attr != null &&
        expressionReaches(ancestor, attr.expression, FED_MODE, { callers: CALLERS })
      );
    }),
  );
}

const CLOSE_NAME = /^close (find )?results$/i;

function closeResultsControls(): JsxNode[] {
  return ALL.filter(
    (node) => node.tag === "button" && CLOSE_NAME.test(accessibleName(node)) && inFedChrome(node),
  );
}

describe("fed find-results pane exit", () => {
  it("renders a labelled Close results button in the fed pane's chrome", () => {
    expect(
      closeResultsControls().length,
      "a fed pane must render a button named 'Close results' (or 'Close find results'), " +
        "shown only while the tab shows find results",
    ).toBeGreaterThan(0);
  });

  it("is an ordinary button that does not close the tab", () => {
    const controls = closeResultsControls();
    expect(controls.length).toBeGreaterThan(0);
    for (const control of controls) {
      expect(literalAttr(control, "type")).toBe("button");
      const click = control.attrs.get("onClick")?.expression ?? "";
      expect(click, "Close results needs a click handler").not.toBe("");
      expect(
        expressionReaches(control, click, /tab\.close|closeTab|find\.cancel/, { callers: CALLERS }),
        "Close results must not close the tab or discard the search",
      ).toBe(false);
    }
  });

  it("its own click handler reaches the shared close-results action", () => {
    const controls = closeResultsControls();
    expect(controls.length).toBeGreaterThan(0);
    for (const control of controls) {
      const click = control.attrs.get("onClick")?.expression ?? "";
      expect(
        expressionReaches(control, click, CLOSE_ACTION, { callers: CALLERS }),
        "the Close results button's onClick must call paneChromeController.closeFindResults " +
          `(directly, through a local function, or through a FilePanel prop) — got: ${click}`,
      ).toBe(true);
    }
  });
});
