/**
 * workspace-find-redesign task 3.4 — the results keep usable height, and
 * the title, status and actions stay reachable, at 1280×800, 1024×768, a
 * narrow (< 900px) dialog and enlarged text (root font ×1.5), read from the
 * declared stylesheet the way `FindOverlay.fit.source.test.ts` reads the
 * criteria budget (no DOM harness lays out CSS; the native captures confirm).
 *
 * Budget at a W×H client and root font F: the page area is the dialog's
 * clamped height minus the header, main tabs and footer bar (all in rem, so
 * they grow with text). On the Search page the results region spends it on
 * the narrow Criteria / Results bar (narrow only), its summary line, column
 * heads and local actions (fixed block sizes) and the hit list, which must
 * keep at least its declared minimum — four rows or more — at every case.
 * Every content region scrolls on its own, the results region included as
 * a last resort, and the dialog never outgrows the client width.
 *
 * Task 7.6 adds the result toolbar (filter, sort, counts, paging) to that
 * fixed budget, and budgets the open F3 text context: the preview panel
 * keeps its declared minimum while the hit list keeps at least three rows,
 * at every case but the narrow dialog at enlarged text — there the results
 * region's last-resort scroll carries both.
 *
 * KF6 (7.8 native acceptance, 1280x800 at 200% text): the right-aligned
 * result actions row, wider than the results column, spilled past its START
 * where no scroller can reach, and Preview could not be reached. So a row
 * narrower than its content must overflow somewhere a user can go: the
 * result actions keep the primary action (Jump) in place and put the rest
 * in a group that scrolls sideways on its own; the toolbar wraps onto a
 * second line. Its one-line height is a minimum, and the wide layouts are
 * budgeted with it wrapped.
 */
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import {
  ancestors,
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

interface Client {
  width: number;
  height: number;
  font: number;
}

function token(name: string): string {
  const value = TOKENS.match(new RegExp(`--${name}:\\s*([^;]+);`))?.[1]?.trim();
  expect(value, `token --${name}`).toBeDefined();
  return value!;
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

function px(value: string, at: Client): number {
  const text = value.trim();
  const variable = text.match(/^var\(--([\w-]+)\)$/);
  if (variable) return px(token(variable[1]!), at);
  const min = text.match(/^min\((.*)\)$/);
  if (min) return Math.min(...splitArgs(min[1]!).map((arg) => px(arg, at)));
  const calc = text.match(/^calc\((.*)\)$/);
  if (calc) {
    const [left, op, right] = calc[1]!.split(/\s+([+-])\s+/);
    return op === "+" ? px(left!, at) + px(right!, at) : px(left!, at) - px(right!, at);
  }
  const unit = text.match(/^(-?[0-9.]+)(px|rem|vh|vw)?$/);
  expect(unit, `a length: ${text}`).not.toBeNull();
  const amount = Number(unit![1]);
  switch (unit![2]) {
    case "rem":
      return amount * at.font;
    case "vh":
      return (amount * at.height) / 100;
    case "vw":
      return (amount * at.width) / 100;
    default:
      return amount;
  }
}

function decl(cls: string, prop: string): string {
  const value = topLevelDeclarations(CSS, cls)[prop];
  expect(value, `.${cls} declares ${prop}`).toBeDefined();
  return value!;
}

/**
 * The narrow breakpoint: the `@container find-dialog` rule at the design's
 * "about 900px" (850–950px at the standard 16px text). Its condition may
 * `or` a px width with a rem one — rem follows enlarged text (5.3 finding
 * 13) — so the width it switches at is resolved per client: the widest.
 */
const NARROW_WIDTHS = [...CSS.matchAll(/@container find-dialog ([^{]+)\{/g)]
  .map((match) =>
    [...match[1]!.matchAll(/\(max-width: ([0-9.]+)(px|rem)\)/g)].map((width) => ({
      amount: Number(width[1]),
      unit: width[2]!,
    })),
  )
  .find((widths) => {
    const standard = Math.max(...widths.map(({ amount, unit }) => (unit === "rem" ? amount * 16 : amount)));
    return standard >= 850 && standard <= 950;
  });

function narrowAt(at: Client): number {
  expect(NARROW_WIDTHS, "a ~900px narrow container rule on the Find dialog").toBeDefined();
  return Math.max(...NARROW_WIDTHS!.map(({ amount, unit }) => (unit === "rem" ? amount * at.font : amount)));
}

const CASES: Array<[string, Client]> = [
  ["1280×800", { width: 1280, height: 800, font: 16 }],
  ["1024×768", { width: 1024, height: 768, font: 16 }],
  ["narrow 860×700", { width: 860, height: 700, font: 16 }],
  ["1280×800, text ×1.5", { width: 1280, height: 800, font: 24 }],
  ["1024×768, text ×1.5", { width: 1024, height: 768, font: 24 }],
  ["narrow 860×700, text ×1.5", { width: 860, height: 700, font: 24 }],
];

function layout(at: Client) {
  const dialogWidth = px(decl("find-overlay", "width"), at);
  const dialogHeight = Math.min(
    px(decl("find-overlay", "height"), at),
    px(decl("find-overlay", "max-height"), at),
  );
  const page =
    dialogHeight -
    px(decl("find-overlay__header", "height"), at) -
    px(decl("find-overlay__tabs", "height"), at) -
    px(decl("find-overlay__footer-bar", "height"), at);
  const narrow = dialogWidth <= narrowAt(at);
  const fixed =
    (narrow ? px(decl("find-overlay__views", "height"), at) : 0) +
    px(decl("find-overlay__summary", "height"), at) +
    px(decl("find-overlay__toolbar", "min-height"), at) +
    px(decl("find-overlay__head", "height"), at) +
    px(decl("find-overlay__result-actions", "height"), at);
  const list = px(decl("find-overlay__list", "min-height"), at);
  const previewList = px(decl("find-overlay__list--preview", "min-height"), at);
  const preview = px(decl("find-overlay__preview", "min-height"), at);
  const toolbarLine = px(decl("find-overlay__toolbar", "min-height"), at);
  const criteria = px(decl("find-overlay", "--find-criteria-width"), at);
  return { dialogWidth, dialogHeight, page, narrow, fixed, list, previewList, preview, toolbarLine, criteria };
}

const DIALOG = descendants(renderSourceTree(new URL("./FindOverlay.tsx", import.meta.url), "FindOverlay"));

function node(testId: string): JsxNode {
  const found = DIALOG.filter((entry) => literalAttr(entry, "data-testid") === testId);
  expect(found, `exactly one data-testid="${testId}"`).toHaveLength(1);
  return found[0]!;
}

/** The nearest ancestor of `child` carrying class `cls`, and the path to it. */
function withinClass(child: JsxNode, cls: string): { holder: JsxNode | undefined; depth: number } {
  const chain = ancestors(child);
  const at = chain.findIndex((entry) => classNames(entry).includes(cls));
  return { holder: at < 0 ? undefined : chain[at], depth: at };
}

describe("results keep usable height", () => {
  it("declares a hit list minimum of at least four rows", () => {
    const at: Client = { width: 1280, height: 800, font: 16 };
    const row = px(token("row-height"), at);
    expect(px(decl("find-overlay__list", "min-height"), at)).toBeGreaterThanOrEqual(4 * row);
  });

  for (const [name, at] of CASES) {
    it(`at ${name}`, () => {
      const { page, fixed, list, dialogWidth, narrow } = layout(at);
      expect(dialogWidth, "the dialog fits the client width").toBeLessThanOrEqual(at.width - 2 * 16);
      if (name.startsWith("narrow")) expect(narrow, "the narrow case really is narrow").toBe(true);
      expect(fixed + list, `results need ${fixed + list}px of ${page}px`).toBeLessThanOrEqual(page);
    });
  }
});

describe("with the F3 text context open", () => {
  it("keeps at least three hit rows and a bounded preview that scrolls on its own", () => {
    const at: Client = { width: 1280, height: 800, font: 16 };
    const row = px(token("row-height"), at);
    expect(px(decl("find-overlay__list--preview", "min-height"), at)).toBeGreaterThanOrEqual(3 * row);
    expect(decl("find-overlay__preview", "overflow-y")).toBe("auto");
    expect(decl("find-overlay__preview", "flex"), "the preview gives way before the list").toMatch(/^0 1 /);
  });

  for (const [name, at] of CASES) {
    if (name === "narrow 860×700, text ×1.5") continue;
    it(`at ${name}`, () => {
      const { page, fixed, previewList, preview } = layout(at);
      expect(
        fixed + previewList + preview,
        `results and preview need ${fixed + previewList + preview}px of ${page}px`,
      ).toBeLessThanOrEqual(page);
    });
  }
});

describe("a row narrower than its content stays reachable (KF6: 1280×800, text ×2)", () => {
  const kf6: Client = { width: 1280, height: 800, font: 32 };

  it("is a real case: at 1280×800 and text ×2 the results column is under 500px wide", () => {
    const { dialogWidth, criteria } = layout(kf6);
    expect(dialogWidth - criteria, "results column at KF6").toBeLessThan(500);
  });

  it("never end-aligns the result actions so that overflow spills past their start", () => {
    const justify = topLevelDeclarations(CSS, "find-overlay__result-actions")["justify-content"] ?? "normal";
    expect(justify, "flex-end/end overflow goes to the unreachable start side").not.toMatch(/^(flex-end|end|right)$/);
  });

  it("keeps Jump in place and scrolls the other result actions sideways on their own", () => {
    const jump = withinClass(node("find-jump"), "find-overlay__result-actions");
    expect(jump.depth, "Jump is a direct child of the actions row").toBe(0);
    expect(decl("find-overlay__jump", "flex"), "Jump never shrinks").toBe("none");
    for (const id of ["find-preview-toggle", "find-copy-path", "find-feed"]) {
      const group = withinClass(node(id), "find-overlay__result-more");
      expect(group.depth, `${id} sits in the scrolling group`).toBe(0);
      const row = withinClass(group.holder!, "find-overlay__result-actions");
      expect(row.depth, "the group is a direct child of the actions row").toBe(0);
    }
    expect(decl("find-overlay__result-more", "overflow-x")).toBe("auto");
    expect(decl("find-overlay__result-more", "min-width")).toBe("0");
    expect(decl("find-overlay__result-more", "flex"), "the group gives way, Jump does not").toMatch(/^0 1 /);
  });

  it("wraps the toolbar onto another line instead of spilling past the column", () => {
    const toolbar = topLevelDeclarations(CSS, "find-overlay__toolbar");
    expect(toolbar["flex-wrap"]).toBe("wrap");
    expect(toolbar["height"], "a fixed height would clip the second line").toBeUndefined();
  });

  for (const [name, at] of CASES) {
    if (name.startsWith("narrow")) continue;
    it(`keeps the list its minimum with the toolbar wrapped at ${name}`, () => {
      const { page, fixed, list, toolbarLine } = layout(at);
      expect(fixed + toolbarLine + list, `${fixed + toolbarLine + list}px of ${page}px`).toBeLessThanOrEqual(page);
    });
  }
});

describe("enlarged text", () => {
  it("widens the criteria column with the text (rem), so its fields keep their room", () => {
    const wide = topLevelDeclarations(CSS, "find-overlay")["--find-criteria-width"];
    expect(wide, "the criteria column width is declared on the dialog").toMatch(/rem$/);
    const narrowerAt1000 = [...CSS.matchAll(/--find-criteria-width:\s*([^;]+);/g)].map((match) => match[1]!.trim());
    expect(narrowerAt1000.length).toBeGreaterThanOrEqual(2);
    for (const value of narrowerAt1000) expect(value, "every criteria width scales with text").toMatch(/rem$/);
    // At the standard size the column keeps the design's 336px.
    expect(px(wide!, { width: 1280, height: 800, font: 16 })).toBe(336);
  });
});

describe("title, status and actions stay reachable", () => {
  it("never shrinks the chrome and scrolls every content region", () => {
    for (const cls of [
      "find-overlay__header",
      "find-overlay__tabs",
      "find-overlay__footer-bar",
      "find-overlay__summary",
      "find-overlay__toolbar",
      "find-overlay__head",
      "find-overlay__result-actions",
    ]) {
      expect(decl(cls, "flex"), `${cls} never shrinks`).toBe("none");
    }
    for (const cls of ["find-overlay__criteria", "find-overlay__settings", "find-overlay__list", "find-overlay__results"]) {
      expect(decl(cls, "overflow-y"), `${cls} scrolls on its own`).toBe("auto");
    }
    // Local actions never wrap into a second, unbudgeted line (the toolbar's
    // second line is budgeted above).
    expect(decl("find-overlay__result-actions", "flex-wrap")).toBe("nowrap");
    // The dialog clips; nothing inside it can widen the document.
    expect(topLevelDeclarations(CSS, "shell-overlay")["overflow"]).toBe("hidden");
    expect(decl("find-overlay", "max-height")).toMatch(/calc\(100vh/);
  });
});

describe("5.3 finding 13: 1280×800 at text ×2", () => {
  const doubled: Client = { width: 1280, height: 800, font: 32 };

  it("switches to the narrow Criteria / Results layout, as the dialog is narrow in text terms", () => {
    expect(layout(doubled).narrow, "1080px at 32px text is under 40 text units wide").toBe(true);
    // …and only there: the standard sizes and ×1.5 keep both columns, a
    // narrow window is narrow at any text size.
    expect(layout({ width: 1280, height: 800, font: 16 }).narrow).toBe(false);
    expect(layout({ width: 1024, height: 768, font: 16 }).narrow).toBe(false);
    expect(layout({ width: 1280, height: 800, font: 24 }).narrow).toBe(false);
    expect(layout({ width: 860, height: 700, font: 16 }).narrow).toBe(true);
  });

  it("gives the results the dialog's whole width, so the toolbar keeps one line", () => {
    const { dialogWidth, criteria, narrow } = layout(doubled);
    const results = narrow ? dialogWidth : dialogWidth - criteria;
    expect(results, "the two-column results were under 500px here (KF6)").toBeGreaterThan(2 * (dialogWidth - criteria));
  });

  it("caps the dialog's height in text units too, so enlarged text may use the client's height", () => {
    // 700px at standard text; at ×2 the cap is no longer what stops it.
    expect(layout({ width: 1280, height: 800, font: 16 }).dialogHeight).toBe(700);
    expect(layout(doubled).dialogHeight).toBe(800 - 2 * doubled.font);
  });

  it("sizes the scope select with the text, so its value is never cut", () => {
    const height = px(decl("find-overlay__select", "height"), doubled);
    const text = px(decl("find-overlay__select", "font-size"), doubled);
    // One line of its text (normal line height ≈ 1.2) plus its two borders.
    expect(height).toBeGreaterThanOrEqual(Math.ceil(text * 1.2) + 2);
    // At the standard size it stays the shared control height.
    expect(px(decl("find-overlay__select", "height"), { width: 1280, height: 800, font: 16 })).toBe(
      px(token("control-height"), { width: 1280, height: 800, font: 16 }),
    );
  });
});
