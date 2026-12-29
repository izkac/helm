/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 4.3 — the fed pane's own search strip
 * (FIND.md "The results-pane exit"; desktop-find "Fed pane is badged",
 * "Desktop results have a direct pane-local exit"): the query summary with
 * **Edit search** and **Close results** at the trailing edge, the search
 * location on its own line, and a Close control that stays accessible
 * ("Close find results") when a narrow split reduces it to an X.
 *
 * Rendered for real in jsdom. What FilePanel puts in the summary slot, and
 * where these buttons lead, is proven by `findResultsChrome.source.test.ts`,
 * `FilePanel.findResultsExit.source.test.ts` and the exit/orchestrator
 * runtime tests.
 */
import { createSignal } from "solid-js";
import { render } from "solid-js/web";

import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";

import { stripCssComments } from "../jsxSourceTree";
import { FindResultsStrip, matchCount } from "./FindResultsStrip";

/**
 * Classes the stylesheet hides with `display: none` at a wide pane (top-level
 * rules) or a narrow one (top-level plus `@container file-pane (max-width…)`
 * rules). jsdom has no container queries, so the two widths are read from
 * the real CSS rather than guessed.
 */
function hiddenClasses(narrow: boolean): Set<string> {
  const css = stripCssComments(baseCss);
  const blocks = [...css.matchAll(/@container file-pane \(max-width:[^)]*\)\s*\{([\s\S]*?)\n\}/g)].map((m) => m[1] ?? "");
  const topLevel = css.replace(/@(container|media|supports)[^{]*\{[\s\S]*?\n\}/g, "");
  const hidden = new Set<string>();
  for (const source of narrow ? [topLevel, ...blocks] : [topLevel]) {
    for (const rule of source.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
      if (!/display:\s*none/.test(rule[2] ?? "")) continue;
      for (const selector of (rule[1] ?? "").split(",")) {
        const single = selector.trim().match(/^\.([\w-]+)$/);
        if (single) hidden.add(single[1]!);
      }
    }
  }
  return hidden;
}

/** The text a sighted user sees in `element` at that width. */
function visibleText(element: Element, hidden: Set<string>): string {
  let out = "";
  for (const child of element.childNodes) {
    if (child.nodeType === 3) out += child.textContent ?? "";
    else if (child instanceof Element) {
      if (child.getAttribute("aria-hidden") === "true") continue;
      if ([...child.classList].some((cls) => hidden.has(cls))) continue;
      out += visibleText(child, hidden);
    }
  }
  return out.replace(/\s+/g, " ").trim();
}

/** Accessible name (aria-label, else rendered content, else title), per accname. */
function accessibleName(element: HTMLElement, hidden: Set<string>): string {
  return element.getAttribute("aria-label") ?? (visibleText(element, hidden) || element.title);
}

/** A source file beside this test, by plain path (jsdom's URL is not one node:fs accepts). */
function source(relative: string): string {
  const url = new URL(relative, import.meta.url);
  return readFileSync(decodeURIComponent(url.pathname).replace(/^\/([A-Za-z]:)/, "$1"), "utf8");
}
const baseCss = source("../styles/base.css");

const disposers: Array<() => void> = [];
afterEach(() => {
  while (disposers.length > 0) disposers.pop()!();
  document.body.innerHTML = "";
});

const LOCATION = "/home/irena/temp";
const SUMMARY = "Find results · logo · 5 matches";

function mount() {
  const onClose = vi.fn();
  const onEditSearch = vi.fn();
  const [closing, setClosing] = createSignal(false);
  const host = document.createElement("div");
  document.body.append(host);
  disposers.push(
    render(
      () =>
        FindResultsStrip({
          side: "right",
          location: LOCATION,
          get closing() {
            return closing();
          },
          onClose,
          onEditSearch,
          get children() {
            const summary = document.createElement("span");
            summary.dataset.testid = "summary";
            summary.textContent = SUMMARY;
            return summary;
          },
        }),
      host,
    ),
  );
  return { onClose, onEditSearch, setClosing };
}

function byTestId(id: string): HTMLElement {
  const found = document.querySelector<HTMLElement>(`[data-testid="${id}"]`);
  expect(found, `missing [data-testid="${id}"]`).not.toBeNull();
  return found!;
}

describe("fed pane search strip", () => {
  it("puts the query summary and its actions on one line, the location on its own line", () => {
    mount();
    const strip = byTestId("pane-right-find-strip");
    const summary = byTestId("summary");
    const close = byTestId("pane-right-find-close");
    expect(strip.contains(summary)).toBe(true);
    // Summary and actions share the strip's line …
    expect(summary.parentElement).toBe(close.closest(".panel__find-strip-actions")?.parentElement);
    // … and the searched location is a separate readable line, not squeezed
    // into the summary beside the breadcrumbs.
    const location = byTestId("pane-right-find-location");
    expect(strip.contains(location)).toBe(true);
    expect(location.contains(summary)).toBe(false);
    expect(location.textContent).toContain(LOCATION);
    expect(location.title).toBe(LOCATION);
  });

  it("counts matches in the singular and plural", () => {
    expect(matchCount(5)).toBe("5 matches");
    expect(matchCount(1)).toBe("1 match");
    expect(matchCount(0)).toBe("0 matches");
  });

  it("names the wide Close results button by its visible words (label in name)", () => {
    const { onClose } = mount();
    const close = byTestId("pane-right-find-close") as HTMLButtonElement;
    expect(close.tagName).toBe("BUTTON");
    expect(close.type).toBe("button");
    const wide = hiddenClasses(false);
    expect(visibleText(close, wide)).toBe("Close results");
    expect(accessibleName(close, wide)).toBe("Close results");
    close.click();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("reduces to an X named and titled 'Close find results' at a narrow split", () => {
    mount();
    const close = byTestId("pane-right-find-close") as HTMLButtonElement;
    const narrow = hiddenClasses(true);
    // Icon only: no visible words, the X glyph remains …
    expect(visibleText(close, narrow)).toBe("");
    expect(close.querySelector("svg")).not.toBeNull();
    // … and its name and tooltip are both "Close find results".
    expect(close.title).toBe("Close find results");
    expect(accessibleName(close, narrow)).toBe("Close find results");
  });

  it("is not the tab's close button", () => {
    mount();
    const close = byTestId("pane-right-find-close");
    expect(close.classList.contains("tabstrip__close")).toBe(false);
    expect(close.getAttribute("aria-label") ?? "").not.toMatch(/tab/i);
    expect(close.textContent).not.toMatch(/tab/i);
  });

  it("offers Edit search, which reopens the Find dialog", () => {
    const { onEditSearch, onClose } = mount();
    const edit = byTestId("pane-right-find-edit") as HTMLButtonElement;
    expect(edit.type).toBe("button");
    expect(edit.textContent).toContain("Edit search");
    edit.click();
    expect(onEditSearch).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("shows a close in flight as busy and not clickable again", () => {
    const { setClosing } = mount();
    const close = byTestId("pane-right-find-close") as HTMLButtonElement;
    expect(close.disabled).toBe(false);
    setClosing(true);
    expect(close.disabled).toBe(true);
    expect(close.getAttribute("aria-busy")).toBe("true");
  });
});
