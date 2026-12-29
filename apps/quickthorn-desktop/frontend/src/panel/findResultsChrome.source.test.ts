import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import {
  accessibleName,
  ancestors,
  descendants,
  expressionReaches,
  literalAttr,
  renderSourceTree,
  stripCssComments,
  type JsxNode,
} from "../jsxSourceTree";

/**
 * workspace-find-redesign task 4.3 — where the fed pane's strip controls
 * lead. `FindResultsStrip.dom.test.ts` renders the strip; this file follows
 * its buttons out through FilePanel to the shell (`main.tsx`):
 *
 * - **Edit search** reopens the workspace's one Find dialog on its Search
 *   page (the controller keeps the draft/results — unit A), never starts a
 *   search and never touches the pane.
 * - The strip appears only while the tab shows find results.
 * - A narrow split keeps the Close control as a named X of at least the
 *   compact control size (FIND.md: "minimum target size").
 */

const PANEL = renderSourceTree(new URL("./FilePanel.tsx", import.meta.url), "FilePanel");
const ALL = descendants(PANEL);
const MAIN = new URL("../main.tsx", import.meta.url);
/** FilePanel's props come from `<FilePanel>` in the Pane; the Pane's from `<Pane>` in App. */
const CALLERS = [
  { file: MAIN, tag: "FilePanel" },
  { file: MAIN, tag: "Pane" },
];
const FED_MODE = /listing_kind\s*===\s*["']find_results["']/;

function button(name: RegExp): JsxNode {
  const found = ALL.filter((node) => node.tag === "button" && name.test(accessibleName(node)));
  expect(found, `exactly one FilePanel button named ${name}`).toHaveLength(1);
  return found[0]!;
}

function shownOnlyWhileFed(node: JsxNode): boolean {
  return ancestors(node).some((ancestor) => {
    const when = ancestor.attrs.get("when");
    return when != null && expressionReaches(ancestor, when.expression, FED_MODE, { callers: CALLERS });
  });
}

describe("fed pane strip wiring", () => {
  it("renders the strip's Edit search and Close results only while the tab shows find results", () => {
    expect(shownOnlyWhileFed(button(/^edit search$/i))).toBe(true);
    expect(shownOnlyWhileFed(button(/^close results$/i))).toBe(true);
  });

  it("summarises the submitted query from core's chrome in the strip, not in the breadcrumb row", () => {
    const strips = ALL.filter((node) => node.tag === "FindResultsStrip");
    expect(strips).toHaveLength(1);
    const strip = strips[0]!;
    expect(shownOnlyWhileFed(strip)).toBe(true);
    expect(strip.attrs.get("location")?.expression).toMatch(/info\(\)\.root/);
    const badge = descendants([strip]).find((node) => node.attrs.get("data-testid")?.expression.includes("find-badge"));
    expect(badge, "the Find results badge sits in the strip").toBeDefined();
    const panelSource = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    const slot = panelSource.slice(panelSource.indexOf("<FindResultsStrip"), panelSource.indexOf("</FindResultsStrip>"));
    expect(slot).toContain("Find results");
    expect(slot).toMatch(/\{info\(\)\.pattern\}/);
    expect(slot).toMatch(/\{matchCount\(info\(\)\.total\)\}/);
    // The breadcrumb row no longer carries it.
    const breadcrumbRow = ALL.find((node) => literalAttr(node, "class") === "panel__chrome");
    expect(breadcrumbRow).toBeDefined();
    expect(descendants([breadcrumbRow!]).some((node) => node.attrs.get("data-testid")?.expression.includes("find-badge"))).toBe(false);
  });

  it("Edit search reopens the Find dialog on its Search page", () => {
    const edit = button(/^edit search$/i);
    const click = edit.attrs.get("onClick")?.expression ?? "";
    expect(
      expressionReaches(edit, click, /rememberDialog\(\s*\{\s*page:\s*["']search["']/, { callers: CALLERS }),
      "Edit search must put the dialog back on its Search page",
    ).toBe(true);
    expect(
      expressionReaches(edit, click, /setFindOpen\(\s*true\s*\)/, { callers: CALLERS }),
      "Edit search must show the workspace's Find dialog",
    ).toBe(true);
    expect(
      expressionReaches(edit, click, /find\.start|find\.cancel|find\.close_results|closeFindResults\(/, {
        callers: CALLERS,
      }),
      "Edit search only reopens the dialog: no search starts and the pane keeps its results",
    ).toBe(false);
  });

  it("keeps the narrow Close control a named X of at least the compact control size", () => {
    const close = button(/^close results$/i);
    expect(literalAttr(close, "title")).toBe("Close find results");
    const css = stripCssComments(readFileSync(new URL("../styles/base.css", import.meta.url), "utf8"));
    const rule = css.match(/\.panel__find-close\s*\{([^}]*)\}/)?.[1] ?? "";
    expect(rule).toMatch(/min-width:\s*var\(--control-height-compact\)/);
    expect(rule).toMatch(/min-height:\s*var\(--control-height-compact\)/);
    // At a narrow split only the words go: the button, its X and its name stay.
    const narrow = [...css.matchAll(/@container file-pane \(max-width:[^)]*\)\s*\{([\s\S]*?)\n\}/g)]
      .map((match) => match[1] ?? "")
      .join("\n");
    expect(narrow).toMatch(/\.panel__find-close-label[^{]*\{[^}]*display:\s*none/);
    expect(narrow).not.toMatch(/\.panel__find-close\s*\{[^}]*display:\s*none/);
  });
});
