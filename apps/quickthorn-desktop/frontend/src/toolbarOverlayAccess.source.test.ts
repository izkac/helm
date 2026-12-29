import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const shell = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");
const fnBarComponent = readFileSync(new URL("./fnbar/FunctionKeyBar.tsx", import.meta.url), "utf8");

/**
 * Group 1 red tests for "relocated Find/menu access with fn-bar hidden"
 * (workspace-shell-redesign tasks.md 1.2, item 4). The shell has no DOM
 * render harness (see `queue/ActivityRow.source.test.ts` /
 * `inAppDragDropAcceptance.source.test.ts` for the established pattern), so
 * this asserts against `main.tsx` and `FunctionKeyBar.tsx` source text the
 * way those do.
 *
 * Written as group-1 RED tests, before any toolbar existed: at that point
 * there was no `<Toolbar` in `main.tsx` at all (brief §Files), so every
 * assertion below failed for that reason. The toolbar has since shipped and
 * they pass — the present tense here was the state at authoring time, not a
 * claim about the product. Each assertion still discriminates: it
 * would also fail against a toolbar wired *inside* the fn-bar's
 * `!fnBarHidden()` guard, one that bypasses the shared shell command route
 * with a bare `execute(...)` call, one that ships with no Find control, one
 * that hardcodes the relocated menu's labels instead of using
 * `toolbarMenuItems`, or one that leaves the menu trigger sitting in
 * `FunctionKeyBar.tsx`.
 */

/**
 * Read a JSX opening tag's own attribute text, tracking brace/string depth
 * so an expression prop like `onActivate={(id) => ...}` cannot be mistaken
 * for the tag's end, and reporting whether the tag self-closes.
 *
 * This replaces a naive `indexOf("/>", tagStart)` slice, which silently
 * grabs a *child's* self-close as if it were the tag's own end (false fail
 * whenever the element has children before its own close) or runs past the
 * real end when nothing self-closes before the next unrelated element
 * (false pass) — and always "passes" when no `/>` exists anywhere later in
 * the file.
 */
function readOpeningTag(
  source: string,
  tagStart: number,
): { attrs: string; selfClosing: boolean; end: number } {
  let i = tagStart + 1;
  while (i < source.length && /[A-Za-z0-9_]/.test(source[i] ?? "")) i++;
  let depth = 0;
  let inString: string | null = null;
  for (; i < source.length; i++) {
    const ch = source[i];
    if (inString) {
      if (ch === inString && source[i - 1] !== "\\") inString = null;
      continue;
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      inString = ch;
      continue;
    }
    if (ch === "{") {
      depth++;
      continue;
    }
    if (ch === "}") {
      depth--;
      continue;
    }
    if (depth > 0) continue;
    if (ch === "/" && source[i + 1] === ">") {
      return { attrs: source.slice(tagStart, i), selfClosing: true, end: i + 2 };
    }
    if (ch === ">" && source[i - 1] !== "=") {
      return { attrs: source.slice(tagStart, i + 1), selfClosing: false, end: i + 1 };
    }
  }
  throw new Error(`unterminated JSX opening tag starting at offset ${tagStart}`);
}

/** Full element text: the opening tag plus everything through its matching close tag (or itself, if self-closing). */
function readElementBlock(source: string, tagName: string, tagStart: number): string {
  const tag = readOpeningTag(source, tagStart);
  if (tag.selfClosing) return tag.attrs + "/>";
  const closeTag = `</${tagName}>`;
  const closeIndex = source.indexOf(closeTag, tag.end);
  if (closeIndex === -1) throw new Error(`no matching ${closeTag} found`);
  return source.slice(tagStart, closeIndex + closeTag.length);
}

describe("toolbar overlay access survives a hidden fn-bar", () => {
  it("renders a Toolbar outside the fn-bar's hidden guard", () => {
    const toolbarIndex = shell.indexOf("<Toolbar");
    expect(toolbarIndex).toBeGreaterThan(-1);

    const hiddenGuardStart = shell.indexOf("<Show when={!fnBarHidden()}>");
    expect(hiddenGuardStart).toBeGreaterThan(-1);
    const hiddenGuardEnd = shell.indexOf("</Show>", hiddenGuardStart);
    expect(hiddenGuardEnd).toBeGreaterThan(hiddenGuardStart);

    // The toolbar must sit outside [hiddenGuardStart, hiddenGuardEnd] — Find
    // and the relocated Settings/Help/Themes menu must stay reachable
    // whether or not the bottom shortcut bar is shown.
    const insideHiddenGuard = toolbarIndex > hiddenGuardStart && toolbarIndex < hiddenGuardEnd;
    expect(insideHiddenGuard).toBe(false);
  });

  it("routes toolbar activation through the same shared command route the fn-bar and palette use", () => {
    const toolbarIndex = shell.indexOf("<Toolbar");
    expect(toolbarIndex).toBeGreaterThan(-1);
    // FunctionKeyBar's own onActivate proves the established shared path
    // (search `apps/quickthorn-desktop/frontend/src/main.tsx` for
    // "onActivate={(id) => void activateShellCommand(id)}"); the toolbar must
    // reuse it rather than a bare execute() that skips overlay routing.
    // Bounded to the Toolbar element's OWN opening tag (not a slice that can
    // swallow a child's props) — see `readOpeningTag`.
    const openingTag = readOpeningTag(shell, toolbarIndex).attrs;
    expect(openingTag).toMatch(/onActivate=\{\(id\) => void activateShellCommand\(id\)\}/);
  });

  it("the opening-tag reader cannot false-pass on a prop that belongs to a child, not the Toolbar itself", () => {
    // Regression for the bug this file used to have: a naive
    // `indexOf("/>", toolbarIndex)` slice would swallow this child's
    // `onActivate` and report it as the Toolbar's own, even though the
    // Toolbar element here carries no `onActivate` prop at all.
    const fixture = `
      <Toolbar commands={[]} activeSide="left">
        <FunctionKeyBar commands={[]} onActivate={(id) => void activateShellCommand(id)} />
      </Toolbar>
    `;
    const tagStart = fixture.indexOf("<Toolbar");
    const openingTag = readOpeningTag(fixture, tagStart).attrs;
    expect(openingTag).not.toMatch(/activateShellCommand/);
  });

  it("keeps Find reachable from the toolbar", () => {
    const toolbarIndex = shell.indexOf("<Toolbar");
    expect(toolbarIndex).toBeGreaterThan(-1);
    const block = readElementBlock(shell, "Toolbar", toolbarIndex);
    // desktop-shell spec: toolbar groups include "Find files"; this must be
    // an explicit, auditable part of the toolbar's own wiring — not buried
    // inside an opaque internal roster this source-only guard cannot see.
    expect(block).toMatch(/find\.start/);
  });

  it("wires the relocated Settings/Help/Themes menu through toolbarMenuItems, not a hardcoded label", () => {
    expect(shell).toMatch(/from ["']\.\/toolbar\/toolbarMenu["']/);
    expect(shell).toMatch(/\btoolbarMenuItems\b/);

    const toolbarIndex = shell.indexOf("<Toolbar");
    expect(toolbarIndex).toBeGreaterThan(-1);
    const block = readElementBlock(shell, "Toolbar", toolbarIndex);
    // The relocated menu must hang off the toolbar's own element, not be
    // wired up elsewhere and merely imported.
    expect(block).toMatch(/toolbarMenuItems\(/);
  });

  it("points Quick view at the real Ctrl+Q toggle command, not the F3 viewer (fix round 1)", () => {
    // Derive the expected id from `handleExecutedCommand`'s own quick-view
    // toggle branch — the one spot that carries the real Ctrl+Q side
    // effects (focus return, revision reset, refetch) — rather than typing
    // a second copy of the literal here. That keeps this test tied to
    // whatever main.tsx actually treats as "the" quick-view toggle command,
    // so a future rename cannot silently re-drift the toolbar button back
    // onto the wrong command (as it did originally, pointing at `view.open`,
    // the F3 internal viewer, instead of `view.quick_toggle`).
    const toggleBranch = shell.match(
      /if \(id === "([^"]+)" && isQuickViewPreviewFocusTarget/,
    );
    expect(toggleBranch).not.toBeNull();
    const quickViewToggleCommandId = toggleBranch![1];

    const toolbarIndex = shell.indexOf("<Toolbar");
    expect(toolbarIndex).toBeGreaterThan(-1);
    const openingTag = readOpeningTag(shell, toolbarIndex).attrs;
    expect(openingTag).toContain(`quickViewCommandId="${quickViewToggleCommandId}"`);
  });

  it("no longer leaves the menu trigger in FunctionKeyBar", () => {
    // Today's fn-bar owns the trigger (`fnbar__menu-trigger`,
    // `FN_BAR_MENU_TEST_ID`, `aria-haspopup="menu"`) — this must relocate
    // wholesale to the toolbar's Settings control (§1.2 of
    // shell-inventory.md), not stay duplicated in both places.
    expect(fnBarComponent).not.toMatch(/FN_BAR_MENU_TEST_ID|fnbar__menu-trigger|aria-haspopup="menu"/);
  });
});
