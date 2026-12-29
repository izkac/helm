/**
 * workspace-find-redesign task 3.5 — "at the standard desktop size the seven
 * everyday fields fit without scrolling" (FIND.md "Criteria that earn their
 * place"), measured from the declared stylesheet the way the other
 * `*.source.test.ts` geometry checks are: no DOM harness can lay out CSS, so
 * the vertical budget is summed from the declarations and tokens that set
 * it, and the criteria column is read from the component itself so an
 * eighth field (or a taller control) is counted, not assumed away.
 *
 * Budget at a W×H client: dialog height (its `min(…, calc(100vh - …))`),
 * minus the header, main tabs and footer bar block sizes, minus the
 * criteria column's block padding, must hold every field — label line +
 * label/control gap + control height — plus the gaps between fields, and
 * (task 3.2) the clamped Advanced summary that follows them. The
 * native window check at 1280×800 and 1024×768 confirms it for real.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import {
  classNames,
  descendants,
  literalAttr,
  renderSourceTree,
  topLevelDeclarations,
  type JsxNode,
} from "../jsxSourceTree";

const CSS = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8").replace(
  /\/\*[\s\S]*?\*\//g,
  "",
);
const TOKENS = readFileSync(new URL("../styles/tokens.css", import.meta.url), "utf8");
const ROOT_FONT_PX = 16;

/** A token's `:root` value (first declaration — the default theme/density). */
function token(name: string): string {
  const value = TOKENS.match(new RegExp(`--${name}:\\s*([^;]+);`))?.[1]?.trim();
  expect(value, `token --${name}`).toBeDefined();
  return value!;
}

/** Resolve a length (`12px`, `0.75rem`, `var(--x)`, a unitless line-height × font). */
function px(value: string, viewport: { width: number; height: number }): number {
  const text = value.trim();
  const variable = text.match(/^var\(--([\w-]+)\)$/);
  if (variable) return px(token(variable[1]!), viewport);
  const min = text.match(/^min\((.*)\)$/);
  if (min) return Math.min(...splitArgs(min[1]!).map((arg) => px(arg, viewport)));
  const calc = text.match(/^calc\((.*)\)$/);
  if (calc) {
    const [left, op, right] = calc[1]!.split(/\s+([+-])\s+/);
    const a = px(left!, viewport);
    const b = px(right!, viewport);
    return op === "+" ? a + b : a - b;
  }
  const unit = text.match(/^(-?[0-9.]+)(px|rem|vh|vw)?$/);
  expect(unit, `a length: ${text}`).not.toBeNull();
  const amount = Number(unit![1]);
  switch (unit![2]) {
    case "rem":
      return amount * ROOT_FONT_PX;
    case "vh":
      return (amount * viewport.height) / 100;
    case "vw":
      return (amount * viewport.width) / 100;
    default:
      return amount;
  }
}

function splitArgs(args: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let start = 0;
  for (let index = 0; index < args.length; index += 1) {
    if (args[index] === "(") depth += 1;
    if (args[index] === ")") depth -= 1;
    if (args[index] === "," && depth === 0) {
      out.push(args.slice(start, index));
      start = index + 1;
    }
  }
  out.push(args.slice(start));
  return out.map((arg) => arg.trim());
}

function decl(cls: string, prop: string): string {
  const value = topLevelDeclarations(CSS, cls)[prop];
  expect(value, `.${cls} declares ${prop}`).toBeDefined();
  return value!;
}

/** Block padding (top + bottom) from a `padding` shorthand. */
function blockPadding(cls: string, viewport: { width: number; height: number }): number {
  const parts = decl(cls, "padding").split(/\s+/);
  const top = parts[0]!;
  const bottom = parts[2] ?? top;
  return px(top, viewport) + px(bottom, viewport);
}

const DIALOG = renderSourceTree(new URL("./FindOverlay.tsx", import.meta.url), "FindOverlay");
const ALL = descendants(DIALOG);

function byTestId(id: string): JsxNode {
  const found = ALL.filter((node) => literalAttr(node, "data-testid") === id);
  expect(found).toHaveLength(1);
  return found[0]!;
}

/** The criteria column's fields: its `find-overlay__field` children. */
function criteriaFields(): JsxNode[] {
  const form = byTestId("find-form");
  return descendants(form.children).filter((node) => classNames(node).includes("find-overlay__field"));
}

/** Height of one field's control row: the tallest control class it uses. */
function controlHeight(field: JsxNode, viewport: { width: number; height: number }): number {
  const heights = descendants([field])
    .flatMap((node) => classNames(node))
    .filter((cls) => cls === "find-overlay__control" || cls === "find-overlay__select")
    .map((cls) => px(decl(cls, "height"), viewport));
  expect(heights.length, "every everyday field has a sized control").toBeGreaterThan(0);
  return Math.max(...heights);
}

function budget(viewport: { width: number; height: number }) {
  const dialog = px(decl("find-overlay", "height"), viewport);
  const chrome =
    px(decl("find-overlay__header", "height"), viewport) +
    px(decl("find-overlay__tabs", "height"), viewport) +
    px(decl("find-overlay__footer-bar", "height"), viewport);
  const available = dialog - chrome - blockPadding("find-overlay__criteria", viewport);
  const labelFont = px(decl("find-overlay__label", "font-size"), viewport);
  const labelLine = labelFont * Number(token("line-tight"));
  expect(decl("find-overlay__label", "line-height")).toBe("var(--line-tight)");
  const labelGap = px(decl("find-overlay__field", "gap"), viewport);
  const fieldGap = px(decl("find-overlay__criteria", "gap"), viewport);
  const fields = criteriaFields();
  // One availability line and one coverage line for the default folder.
  byTestId("find-index-availability");
  expect(decl("find-overlay__index-availability", "line-height")).toBe("var(--line-tight)");
  const availability = labelGap + 2 * px(decl("find-overlay__hint", "font-size"), viewport) * Number(token("line-tight"));
  const needed =
    fields.reduce((sum, field) => sum + labelLine + labelGap + controlHeight(field, viewport), 0) +
    fieldGap * (fields.length - 1) +
    fieldGap +
    availability +
    summaryHeight(viewport);
  return { dialog, available, needed, fields: fields.length };
}

/**
 * The Advanced summary under the fields (3.2): at most its clamped number of
 * lines of its own font, plus its block padding — counted at full size even
 * though it only shows while Advanced options are active.
 */
function summaryHeight(viewport: { width: number; height: number }): number {
  const cls = "find-overlay__advanced-summary";
  const lines = Number(decl(cls, "-webkit-line-clamp"));
  expect(lines, "the summary is clamped to a few lines").toBeLessThanOrEqual(2);
  expect(decl(cls, "line-height")).toBe("var(--line-tight)");
  const font = px(decl(cls, "font-size"), viewport);
  return lines * font * Number(token("line-tight")) + blockPadding(cls, viewport);
}

describe("the seven everyday fields fit without scrolling", () => {
  it("at the standard 1280×800 desktop size", () => {
    const at = budget({ width: 1280, height: 800 });
    expect(at.fields).toBe(7);
    expect(at.dialog).toBeLessThanOrEqual(800);
    expect(at.needed, `needs ${at.needed}px of ${at.available}px`).toBeLessThanOrEqual(at.available);
  });

  it("at 1024×768 as well", () => {
    const at = budget({ width: 1024, height: 768 });
    expect(at.fields).toBe(7);
    expect(at.dialog).toBeLessThanOrEqual(768);
    expect(at.needed, `needs ${at.needed}px of ${at.available}px`).toBeLessThanOrEqual(at.available);
  });

  it("keeps the criteria column to those fields, the Advanced summary (and the hidden submit)", () => {
    const form = byTestId("find-form");
    const visible = form.children.filter((child) => !classNames(child).includes("find-overlay__submit"));
    const summaries = visible.filter((child) => classNames(child).includes("find-overlay__advanced-summary"));
    expect(summaries, "one Advanced summary, after the fields").toHaveLength(1);
    expect(visible.at(-1)).toBe(summaries[0]);
    expect(
      visible
        .filter((child) => child !== summaries[0])
        .every((child) => classNames(child).includes("find-overlay__field")),
    ).toBe(true);
    expect(topLevelDeclarations(CSS, "find-overlay__submit")["display"]).toBe("none");
  });
});
