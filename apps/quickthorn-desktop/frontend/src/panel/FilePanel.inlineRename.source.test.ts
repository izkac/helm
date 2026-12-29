import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import {
  expectedRenameError,
  inlineRenameTestId,
  isRenameRow,
  type RenameTarget,
} from "./inlineRename";

const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const baseCss = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

function target(overrides: Partial<RenameTarget> = {}): RenameTarget {
  return {
    index: 3,
    generation: 41,
    source_id: 7,
    pane: "left",
    tab: 2,
    name: "report.pdf",
    is_dir: false,
    ...overrides,
  };
}

/**
 * The declarations of every rule whose selector list contains `selector` as a
 * whole compound — `.row__rename` matches `.row__rename` and
 * `.row__rename-input`, but never `.rowdy`, and `.row` does not match
 * `.row__name`.
 */
function declarationsOf(selector: string): string[] {
  const found: string[] = [];
  const rule = /([^{}]+)\{([^{}]*)\}/g;
  let match: RegExpExecArray | null;
  while ((match = rule.exec(baseCss)) !== null) {
    const selectors = (match[1] ?? "")
      .split(",")
      .map((part) => part.trim())
      .filter((part) => !part.startsWith("@"));
    const compounds = selectors.map((part) => part.split(/[\s>+~]+/).pop() ?? "");
    if (
      compounds.some(
        (compound) =>
          compound === selector ||
          compound.startsWith(`${selector}__`) ||
          compound.startsWith(`${selector}--`),
      )
    ) {
      found.push(match[2] ?? "");
    }
  }
  return found;
}

/**
 * The slice of row markup that renders the inline rename editor: from the
 * shared row predicate through the extension cell, which is the last piece of
 * editor markup. The bound moved out from 6000 because the review-fix comments
 * in between grew; the END anchor is what keeps this honest, so it is found
 * rather than counted.
 */
function renameEditorMarkup(): string {
  const at = panel.indexOf("renamingThisRow(");
  expect(at, "FilePanel must decide its editor from the shared row predicate").toBeGreaterThan(-1);
  const input = panel.indexOf("row__rename", at);
  expect(input, "the decision must guard rename markup").toBeGreaterThan(at);
  // End at `.row__size`, which follows the extension cell in the row's grid.
  const end = panel.indexOf("class=\"row__size\"", at);
  expect(end, "the extension cell must follow the editor").toBeGreaterThan(input);
  expect(
    panel.slice(input, end),
    "the extension cell is part of the editor markup slice",
  ).toContain("row__extension");
  return panel.slice(input, end);
}

describe("inline rename editor placement", () => {
  it("opens for the captured row only, whatever else is marked", () => {
    const captured = target();
    expect(isRenameRow(captured, captured)).toBe(true);
    // `isRenameRow` compares identity, not marks: a caller never passes a
    // selection, so an unrelated marked row is structurally unable to win.
    expect(isRenameRow(captured, target({ index: 0 }))).toBe(false);
    expect(isRenameRow(captured, target({ generation: 42 }))).toBe(false);
    expect(isRenameRow(captured, target({ source_id: 8 }))).toBe(false);
    expect(isRenameRow(captured, target({ pane: "right" }))).toBe(false);
    expect(isRenameRow(captured, target({ tab: 3 }))).toBe(false);
    // The lookup is pane-scoped: a row in the other pane must not match even
    // when every other identity field agrees.
    expect(isRenameRow(captured, target({ pane: "right", index: 3 }))).toBe(false);
  });

  it("has a stable test id per pane for the input and its error", () => {
    expect(inlineRenameTestId("left").input).toBe("pane-left-inline-rename");
    expect(inlineRenameTestId("left").error).toBe("pane-left-inline-rename-error");
    expect(inlineRenameTestId("right").input).toBe("pane-right-inline-rename");
    expect(inlineRenameTestId("right").error).toBe("pane-right-inline-rename-error");
  });

  it("renders a real input in the filename cell while the row is edited", () => {
    // The fallback lives in the same row markup as the editor; the slice
    // starts at the editor itself, so the fallback is asserted against the
    // panel source with the editor's own position as the ordering anchor.
    const markup = renameEditorMarkup();
    expect(markup).toContain("<input");
    expect(markup).toContain("inlineRenameTestId(props.side).input");
    expect(markup).toContain("row__rename");
    // The name text is reachable only as the predicate's fallback, so a row
    // that is not the captured one cannot render the editor.
    const fallback = panel.search(/fallback=\{\s*<Show when=\{fedHitRoots\(\) == null\}>\s*<span class="row__name"/);
    expect(fallback, "the plain name must be the Show fallback").toBeGreaterThan(-1);
    // The rename input is the first `<input` after that fallback.
    expect(panel.indexOf("<input", fallback)).toBeGreaterThan(fallback);
  });

  it("labels the input with the rename intent and the current name", () => {
    const markup = renameEditorMarkup();
    expect(markup).toMatch(/aria-label=\{?[^}]*Rename/);
    expect(markup).toContain("entry().row.name");
    // `aria-describedby` is on the input in the row; the element it names is
    // the viewport-level banner asserted below and by the native spec.
    expect(panel).toContain("aria-describedby");
  });

  /**
   * Review round 1, finding 2. The extension column used to render a second
   * `<input type="text">` with no `onInput`, no `onKeyDown` and a value read
   * from the row: a focusable control that accepted keystrokes and silently
   * discarded them. The whole basename — extension included — is edited in the
   * one input to the left, so the honest surface is non-interactive text.
   */
  it("renders the extension as non-interactive text, never a second editor", () => {
    const markup = renameEditorMarkup();
    const extension = markup.indexOf('class="row__extension"');
    expect(extension, "the extension cell must be in the editor markup").toBeGreaterThan(-1);
    const openTag = markup.slice(markup.lastIndexOf("<", extension), extension + 400);
    // A `<span>`: no input, no button, no contenteditable, and out of the tab
    // order. Deleting it or swapping it back to an `<input>` fails here.
    expect(openTag).toMatch(/^<span\b/);
    expect(openTag).not.toMatch(/<(input|button|textarea)\b/);
    expect(openTag).not.toContain("contenteditable");
    expect(openTag).toContain('tabindex="-1"');
    expect(openTag).toContain('aria-hidden="true"');
    // The editor markup carries exactly one basename input. (The row's own
    // selection checkbox is deliberately outside this slice.)
    const editors = markup.match(/<input[^>]*row__rename-input/g) ?? [];
    expect(editors.length, "exactly one basename editor").toBe(1);
    // And that one input edits the full basename, so the extension really is
    // editable there (the spec's "leaving the entire extension editable").
    expect(markup).toContain("value={props.renaming?.text ?? entry().row.name}");
    // Review round 2, finding 1: the static cell must follow the DRAFT while
    // this row is edited, so it cannot state an extension the pending name no
    // longer has. `pendingExtension` is exercised against real draft strings in
    // `fileNameParts.test.ts`; here the panel is pinned to that derivation.
    expect(markup).toContain("pendingExtension(");
  });

  it("exposes an inline error region with a stable test id and a real element id", () => {
    expect(panel).toContain("inlineRenameTestId(props.side).error");
    expect(panel).toMatch(/role="alert"/);
    // Review round 1, finding 7: `aria-describedby` pointed at the testid, so
    // the association resolved to nothing. The error element must carry that
    // value as an `id`.
    expect(panel).toMatch(/id=\{inlineRenameTestId\(props\.side\)\.error\}/);
    // The rename INPUT is the one whose description names the error; the row
    // itself also carries `aria-describedby` for its pending-cut badge.
    const renameInput = panel.indexOf('class="row__rename row__rename-input"');
    expect(renameInput, "the rename input must exist").toBeGreaterThan(-1);
    const describes = panel.slice(renameInput, renameInput + 900);
    expect(describes, "the editor must describe itself").toContain("aria-describedby");
    expect(
      describes,
      "the description must name the error element",
    ).toContain("inlineRenameTestId(props.side).error");
  });

  /**
   * Review round 1, finding 1: the error used to be a child of the row, one
   * row-height below it, where `.row`'s `contain: layout paint` clipped it out
   * of existence. It must live OUTSIDE the row subtree — the e2e spec measures
   * the real geometry, and this pins the structural half of that fix.
   */
  it("keeps the inline error out of the row's paint containment", () => {
    const rowsStart = panel.indexOf("<Index each={positioned()}>");
    expect(rowsStart).toBeGreaterThan(-1);
    const rowsEnd = panel.indexOf("class=\"row__size\"", rowsStart);
    expect(rowsEnd, "the row markup must close before the error banner").toBeGreaterThan(rowsStart);
    const rowMarkup = panel.slice(rowsStart, rowsEnd);
    expect(rowMarkup, "the clipped row subtree must not carry the error").not.toContain(
      "row__rename-error",
    );
    const banner = panel.indexOf("row__rename-error");
    expect(banner, "the error banner must exist at the viewport level").toBeGreaterThan(rowsEnd);
    // It sits between the scroller and the loading overlay, both siblings of
    // the always-mounted scroller inside `.panel__listing-viewport`.
    const viewport = panel.indexOf('class="panel__listing-viewport"');
    expect(banner).toBeGreaterThan(viewport);
  });

  it("does not touch the row's fixed inline height", () => {
    const markup = renameEditorMarkup();
    expect(markup).not.toMatch(/height:\s*\$\{rowHeight\(\)/);
    // The row's one geometry declaration stays exactly where it was.
    expect(panel).toContain("style={{ height: `${rowHeight()}px` }}");
  });
});

describe("inline rename row geometry", () => {
  it("constrains the editor to its cell instead of growing the row", () => {
    const declarations = declarationsOf(".row__rename");
    expect(declarations.length, "base.css must style the inline editor").toBeGreaterThan(0);
    const joined = declarations.join("\n");
    // Horizontal scroll for long drafts, and no vertical growth.
    expect(joined).toContain("min-width: 0");
    expect(joined).not.toMatch(/(^|[;{\s])height\s*:/);
    expect(joined).not.toMatch(/(^|[;{\s])min-height\s*:/);
    expect(joined).not.toMatch(/(^|[;{\s])padding\s*:/);
    expect(joined).not.toMatch(/(^|[;{\s])border-width\s*:/);
  });

  it("keeps the row's own geometry declarations untouched", () => {
    const row = declarationsOf(".row");
    expect(row.join("\n")).toContain("grid-template-columns: var(--panel-columns)");
    expect(row.join("\n")).toContain("padding: 0 var(--row-padding-x)");
    expect(row.join("\n")).not.toMatch(/min-height/);
  });
});

describe("inline rename error copy", () => {
  it("names the refusal without pretending the draft is gone", () => {
    expect(expectedRenameError("InvalidPath")).toMatch(/name/i);
    expect(expectedRenameError("ContextScopeStale")).toMatch(/refresh|changed|no longer/i);
    // `CursorGenerationMismatch` is a struct variant on the wire, not a bare
    // string, and it is the refusal a superseded listing actually produces.
    expect(expectedRenameError({ CursorGenerationMismatch: { expected: 1, actual: 2 } })).toMatch(
      /refresh|changed|no longer/i,
    );
    expect(expectedRenameError(null)).toBeNull();
  });
});
