import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

/**
 * workspace-shell-redesign tasks.md 2.5 — the "focus order" half.
 *
 * The shell's tab order is entirely implicit: every focusable thing in `.app`
 * carries `tabindex` 0 or -1, so the browser walks them in DOM order, and the
 * `.app` grid paints its five tracks in DOM order too. That means "tab moves
 * top to bottom through the chrome" is true today only as a side effect of two
 * facts nothing pins:
 *
 *   1. the rows appear in `main.tsx` in the order they are drawn, and
 *   2. no element anywhere in the shell uses a *positive* `tabindex`.
 *
 * Either can be broken silently — reorder the JSX and the tab order flips
 * without a single test noticing; add one `tabIndex={1}` and it jumps to the
 * front of the whole document, ahead of the panes. The toolbar arriving above
 * the panes in this change makes both live risks, because it is the only route
 * to Find, Settings, Help and Themes once `ui.fn_bar_hidden` removes the
 * shortcut bar.
 *
 * Source-text assertions, like `toolbarOverlayAccess.source.test.ts` and
 * `queue/ActivityRow.source.test.ts` — vite.config.ts pins the unit
 * environment to `node`, so there is no DOM to walk. Each scanner below is
 * additionally run against a fixture that *should* fail it, so a scanner that
 * silently stops finding anything cannot masquerade as a pass.
 */

const here = fileURLToPath(new URL(".", import.meta.url));
const shell = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");
const baseCss = readFileSync(new URL("./styles/base.css", import.meta.url), "utf8");

/**
 * Walk `markers` through `source` in order, each search starting where the
 * previous match ended. Returns the index of each marker, or -1 for the first
 * one that is missing or out of order (and -1 for everything after it).
 */
function markerOrder(source: string, markers: readonly string[]): number[] {
  const found: number[] = [];
  let from = 0;
  let broken = false;
  for (const marker of markers) {
    if (broken) {
      found.push(-1);
      continue;
    }
    const at = source.indexOf(marker, from);
    if (at === -1) {
      broken = true;
      found.push(-1);
      continue;
    }
    found.push(at);
    from = at + marker.length;
  }
  return found;
}

/**
 * The six chrome rows of `.app`, in the order a keyboard user must meet them.
 * `<JobPanel>` and `<FunctionKeyBar>` are conditional (panel open, fn-bar
 * preference), which is exactly why their *position* matters: whichever subset
 * is mounted, tab order has to stay top-to-bottom.
 */
const APP_ROWS = [
  '<div class="app">',
  "<Toolbar",
  'class="panes"',
  "<JobPanel",
  "<ActivityRow",
  "<CommandDock",
  // UX-20: the status line belongs to the activity area, directly under it.
  '<footer class="statusbar">',
  "<FunctionKeyBar",
] as const;

// ---- the positive-tabindex scan ------------------------------------------

/** Every `.tsx` under `src/`, recursively. */
function shellComponentFiles(): string[] {
  return readdirSync(here, { recursive: true, encoding: "utf8" })
    .filter((entry) => entry.endsWith(".tsx"))
    .map((entry) => `${here}${entry}`);
}

/**
 * Every integer literal appearing in a `tabindex` / `tabIndex` attribute value,
 * quoted or braced. A braced value is read brace-aware, so a ternary like
 * `{cond ? 0 : -1}` yields `[0, -1]` rather than stopping at the first `}`.
 *
 * Only literals are visible to a source scan; a `tabIndex={someVariable}` would
 * slip through. That is deliberate — none exist, and the shell should not grow
 * one, so an indirect tabindex is a review-time smell rather than something
 * this test pretends to catch.
 */
function tabIndexLiterals(source: string): number[] {
  const literals: number[] = [];
  const attribute = /tab[Ii]ndex\s*=\s*/g;
  while (attribute.exec(source) !== null) {
    let i = attribute.lastIndex;
    let value: string;
    if (source[i] === '"' || source[i] === "'") {
      const quote = source[i]!;
      const end = source.indexOf(quote, i + 1);
      value = source.slice(i + 1, end);
      attribute.lastIndex = end + 1;
    } else if (source[i] === "{") {
      let depth = 1;
      let j = i + 1;
      for (; j < source.length && depth > 0; j += 1) {
        if (source[j] === "{") depth += 1;
        else if (source[j] === "}") depth -= 1;
      }
      value = source.slice(i + 1, j - 1);
      attribute.lastIndex = j;
    } else {
      continue;
    }
    for (const number of value.match(/-?\d+/g) ?? []) literals.push(Number(number));
  }
  return literals;
}

// ---- a small stylesheet reader -------------------------------------------

interface CssRule {
  selectors: string[];
  declarations: Record<string, string>;
}

/** Every style rule in `css`, descending into `@media`/`@container` bodies. */
function cssRules(css: string): CssRule[] {
  const rules: CssRule[] = [];
  let i = 0;
  while (i < css.length) {
    const open = css.indexOf("{", i);
    if (open === -1) break;
    const prelude = css.slice(i, open).trim();
    let depth = 1;
    let j = open + 1;
    for (; j < css.length && depth > 0; j += 1) {
      if (css[j] === "{") depth += 1;
      else if (css[j] === "}") depth -= 1;
    }
    const body = css.slice(open + 1, j - 1);
    if (prelude.startsWith("@")) {
      if (!prelude.startsWith("@keyframes")) rules.push(...cssRules(body));
    } else if (prelude.length > 0) {
      const declarations: Record<string, string> = {};
      for (const decl of body.split(";")) {
        const colon = decl.indexOf(":");
        if (colon === -1) continue;
        const property = decl.slice(0, colon).trim();
        if (!/^[a-z-]+$/.test(property)) continue;
        declarations[property] = decl.slice(colon + 1).trim();
      }
      rules.push({ selectors: prelude.split(",").map((s) => s.trim()), declarations });
    }
    i = j;
  }
  return rules;
}

const CSS_RULES = cssRules(baseCss.replace(/\/\*[\s\S]*?\*\//g, ""));

/** Every declaration any rule makes for exactly `selector`, media blocks included. */
function declarationsOf(selector: string): Record<string, string> {
  return Object.assign(
    {},
    ...CSS_RULES.filter((rule) => rule.selectors.includes(selector)).map(
      (rule) => rule.declarations,
    ),
  ) as Record<string, string>;
}

/**
 * The brace-balanced JSX expression that follows `marker`, without its outer
 * braces — so an assertion about a handler's body cannot be defeated (or
 * accidentally passed) by re-indenting the file.
 */
function bracedValueAfter(source: string, marker: string): string | null {
  const at = source.indexOf(marker);
  if (at === -1) return null;
  const open = at + marker.length;
  if (source[open] !== "{") return null;
  let depth = 1;
  let i = open + 1;
  for (; i < source.length && depth > 0; i += 1) {
    if (source[i] === "{") depth += 1;
    else if (source[i] === "}") depth -= 1;
  }
  return depth === 0 ? source.slice(open + 1, i - 1) : null;
}

describe("shell focus order follows the rows the shell draws", () => {
  it("places the Favorites picker body before its menu chevron", () => {
    const toolbar = readFileSync(new URL("./toolbar/Toolbar.tsx", import.meta.url), "utf8");
    expect(markerOrder(toolbar, ['data-testid={TOOLBAR_HOTLIST_TEST_ID}', 'data-testid="toolbar-hotlist-quick-menu"']).every(index => index >= 0)).toBe(true);
  });
  it("keeps the seven .app rows in painted order in the DOM", () => {
    const order = markerOrder(shell, APP_ROWS);
    for (const [index, marker] of APP_ROWS.entries()) {
      expect(order[index], `${marker} is missing from main.tsx or out of order`).toBeGreaterThan(
        -1,
      );
    }
  });

  it("the order scanner reports a shell whose rows are shuffled", () => {
    // Proves the assertion above can fail. Same scanner, a fixture with the
    // toolbar moved below the fn-bar — the exact regression that would flip
    // tab order without changing a single rendered pixel of the wide layout.
    const shuffled = `
      <div class="app">
        <div class="panes" />
        <JobPanel />
        <ActivityRow />
        <FunctionKeyBar />
        <Toolbar />
        <footer class="statusbar"></footer>
      </div>
    `;
    expect(markerOrder(shuffled, APP_ROWS)).toContain(-1);
    // ...and it accepts the same rows in the right order, so it is not just
    // failing everything.
    const correct = `
      <div class="app">
        <Toolbar />
        <div class="panes" />
        <JobPanel />
        <ActivityRow />
        <CommandDock />
        <footer class="statusbar"></footer>
        <FunctionKeyBar />
      </div>
    `;
    expect(markerOrder(correct, APP_ROWS)).not.toContain(-1);
  });

  it("paints those rows in DOM order, so tab order and reading order agree", () => {
    // A single-column grid with one auto track per chrome row and `1fr` for
    // the panes: no `order`, no `grid-row` placement, nothing that could paint
    // a later child earlier.
    const app = declarationsOf(".app");
    expect(app["grid-template-rows"], "base.css has no .app grid").toBe(
      "auto 1fr auto auto auto",
    );
    expect(declarationsOf(".app:has(> .command-dock)")["grid-template-rows"]).toBe(
      "auto 1fr auto auto auto auto",
    );
    expect(app["grid-template-columns"]).toBe("minmax(0, 1fr)");
    for (const selector of [
      ".toolbar",
      ".panes",
      ".job-panel",
      ".activity-row",
      ".fnbar",
      ".statusbar",
    ]) {
      const row = declarationsOf(selector);
      expect(Object.keys(row).length, `base.css has no ${selector} rule`).toBeGreaterThan(0);
      // `order` would repaint a row out of its DOM position; `grid-row` would
      // move it to another track. Either divorces tab order from what is seen.
      // Checked across *every* rule for the selector, media blocks included —
      // one narrow-width `order` is all it takes.
      for (const property of ["order", "grid-row", "grid-row-start", "grid-area"]) {
        expect(row[property], `${selector} must not reposition itself in the grid`).toBeUndefined();
      }
    }
  });

  it("uses no positive tabindex anywhere in the shell", () => {
    const files = shellComponentFiles();
    expect(files.length, "found no .tsx files to scan").toBeGreaterThan(0);
    const offenders: string[] = [];
    for (const file of files) {
      for (const value of tabIndexLiterals(readFileSync(file, "utf8"))) {
        if (value > 0) offenders.push(`${file}: tabindex ${value}`);
      }
    }
    // A positive tabindex pulls its element to the front of the document's tab
    // sequence, ahead of the toolbar and the panes, wherever it is written.
    expect(offenders).toEqual([]);
  });

  it("the tabindex scanner reads real values and flags a positive one", () => {
    // Proves the assertion above can fail, and that it is reading the shapes
    // `src/**/*.tsx` actually uses rather than matching nothing.
    expect(tabIndexLiterals('<div tabindex="0" />')).toEqual([0]);
    expect(tabIndexLiterals("<div tabIndex={-1} />")).toEqual([-1]);
    expect(tabIndexLiterals("<div tabIndex={cond ? 0 : -1} />")).toEqual([0, -1]);
    expect(tabIndexLiterals("<div tabindex={props.focusable ? 0 : undefined} />")).toEqual([0]);
    expect(tabIndexLiterals('<div tabIndex={3} /><div tabindex="7" />')).toEqual([3, 7]);
    expect(tabIndexLiterals("<div />")).toEqual([]);
  });
});

describe("the toolbar's Settings menu is reachable and escapable from the keyboard", () => {
  const toolbar = readFileSync(new URL("./toolbar/Toolbar.tsx", import.meta.url), "utf8");

  it("uses real buttons, so the menu sits in the natural tab order", () => {
    // No `tabindex` juggling and no roving index: the trigger and popover
    // actions are plain `<button type="button">`, reached by tab in DOM order.
    expect(tabIndexLiterals(toolbar)).toEqual([]);
    expect(toolbar).toMatch(/aria-haspopup="dialog"/);
    expect(toolbar).toMatch(/aria-expanded=\{menuOpen\(\)\}/);
    expect(toolbar).toContain("SettingsPopover");
  });

  it("closes the open menu on Escape without letting it reach the shell", () => {
    // `stopPropagation` matters: without it the same Escape also closes
    // whatever the shell has open behind the toolbar.
    const handler = bracedValueAfter(toolbar, "onKeyDown=");
    expect(handler, "Toolbar.tsx has no onKeyDown handler").not.toBeNull();
    expect(handler!).toMatch(/event\.key === "Escape" && menuOpen\(\)/);
    expect(handler!).toMatch(/event\.stopPropagation\(\)/);
    // Escape must CLOSE it, and — since the focused menu item is unmounted by
    // that close — must put focus back on the trigger rather than dropping it
    // to `<body>`. `closeMenu(true)` is the one call that does both; asserting
    // the bare `setMenuOpen(false)` this used to check would pass on a handler
    // that closes the menu and strands the keyboard user.
    expect(handler!).toMatch(/closeMenu\(true\)/);
    expect(toolbar).toMatch(/function closeMenu\(restoreFocus: boolean\)/);
    expect(toolbar).toMatch(/if \(restoreFocus\) triggerRef\?\.focus\(\)/);
  });
});
