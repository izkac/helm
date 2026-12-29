import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

/**
 * workspace-shell-redesign tasks.md 2.5 — "window-width adaptation ... without
 * clipping panes", for the toolbar row specifically.
 *
 * The shell has no DOM render harness (vite.config.ts pins `environment:
 * "node"` on purpose), so this asserts against `Toolbar.tsx` and `base.css`
 * source text the way `toolbarOverlayAccess.source.test.ts` and
 * `queue/ActivityRow.source.test.ts` do.
 *
 * # Why this file computes a width instead of naming one
 *
 * The toolbar is a single non-wrapping flex row sitting in `.app`'s first
 * `auto` grid track. It has a hard minimum content width — three icon-only nav
 * buttons, a divider, four icon+label+chevron group buttons and the Settings
 * icon+label+chevron, plus the row's own gaps and padding — and nothing in the
 * row is allowed to shrink. Below that width it overflows, and
 * `e2e/responsive-layout.spec.ts` fails every visible `.app` child whose
 * `scrollWidth` exceeds its `clientWidth`.
 *
 * So the breakpoint is not a taste call, it is that minimum. This file rebuilds
 * the minimum from the *live* box model — the spacing/icon tokens parsed out of
 * `tokens.css`, the paddings and gaps parsed out of `base.css`, and the button
 * count parsed out of `Toolbar.tsx` — and requires each breakpoint to sit at or
 * above the width the stage above it stops fitting at. Widen a token, add a
 * seventh button, or drop a breakpoint, and the arithmetic moves and this
 * fails; it cannot go stale the way a hardcoded `48rem` would.
 *
 * The one input that cannot be read out of the repo is how wide the five drawn
 * words are, because `--font-ui` resolves to whatever the host calls
 * `system-ui`. `LABEL_ADVANCE_PX` records the widest of the two system stacks
 * measured on the development host, read straight from the font's `hmtx`
 * advance-width table at a 16px toolbar step, and scaled at run time to
 * whatever `.toolbar` declares today:
 *
 *              Noto Sans   DejaVu Sans (recorded)
 *   Locations      71.86        76.29
 *   Favorites        —          73.74
 *   Quick view     80.75        87.17
 *   Find files     66.77        71.73
 *   Settings       60.88        65.63
 *
 * Favorites replaced New folder on 2026-09-29 and was measured with fontTools
 * against matplotlib's bundled DejaVuSans.ttf; that host had no Noto Sans,
 * and DejaVu is the wider stack for every word above, so its figure is the
 * one the model uses.
 *
 * A label the model has never been measured for is a hard failure, not a
 * silent zero — see "every drawn word is accounted for" below.
 */

const component = readFileSync(new URL("./Toolbar.tsx", import.meta.url), "utf8");
const baseCss = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const tokensCss = readFileSync(new URL("../styles/tokens.css", import.meta.url), "utf8");

// ---- a small stylesheet reader -------------------------------------------

function stripComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

interface Rule {
  selectors: string[];
  declarations: Record<string, string>;
}

/**
 * Top-level style rules of `css`, skipping any at-rule body. Deliberately does
 * *not* descend into `@media`: the point of several assertions below is to tell
 * "hidden always" apart from "hidden only under this breakpoint".
 */
function topLevelRules(css: string): Rule[] {
  const rules: Rule[] = [];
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
    if (!prelude.startsWith("@") && prelude.length > 0) {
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

interface MediaBlock {
  /** The `max-width` bound, in px at the 16px root step. */
  maxWidthPx: number;
  rules: Rule[];
}

/** Every `@media (max-width: Nrem)` block in `css`, narrowest last. */
function maxWidthMediaBlocks(css: string): MediaBlock[] {
  const blocks: MediaBlock[] = [];
  const opener = /@media\s*\(max-width:\s*([\d.]+)rem\)\s*\{/g;
  let match: RegExpExecArray | null;
  while ((match = opener.exec(css)) !== null) {
    let depth = 1;
    let i = opener.lastIndex;
    for (; i < css.length && depth > 0; i += 1) {
      if (css[i] === "{") depth += 1;
      else if (css[i] === "}") depth -= 1;
    }
    blocks.push({
      maxWidthPx: Number(match[1]) * 16,
      rules: topLevelRules(css.slice(opener.lastIndex, i - 1)),
    });
    opener.lastIndex = i;
  }
  return blocks.sort((a, b) => b.maxWidthPx - a.maxWidthPx);
}

const CSS = stripComments(baseCss);
const TOP_LEVEL = topLevelRules(CSS);
const MEDIA = maxWidthMediaBlocks(CSS);

function declarationsOf(rules: Rule[], selector: string): Record<string, string> {
  const matching = rules.filter((rule) => rule.selectors.includes(selector));
  return Object.assign({}, ...matching.map((rule) => rule.declarations)) as Record<
    string,
    string
  >;
}

/** Does any rule in `rules` set `display: none` on exactly `selector`? */
function hides(rules: Rule[], selector: string): boolean {
  return declarationsOf(rules, selector).display === "none";
}

// ---- token resolution ----------------------------------------------------

/** `var(--space-2)` / `0.5rem` / `14px` / `1px` -> px at the 16px root step. */
function px(value: string, rootScale = 1): number {
  const trimmed = value.trim();
  const varRef = /^var\(--([a-z0-9-]+)\)$/.exec(trimmed);
  if (varRef) {
    const found = new RegExp(`^\\s*--${varRef[1]}:\\s*([^;]+);`, "m").exec(
      stripComments(tokensCss),
    );
    expect(found, `tokens.css does not declare --${varRef[1]}`).not.toBeNull();
    return px(found![1]!, rootScale);
  }
  const half = /^calc\((var\(--[a-z0-9-]+\)) \/ 2\)$/.exec(trimmed);
  if (half) return px(half[1]!, rootScale) / 2;
  const rem = /^([\d.]+)rem$/.exec(trimmed);
  if (rem) return Number(rem[1]) * 16 * rootScale;
  const pixels = /^([\d.]+)px$/.exec(trimmed);
  expect(pixels, `cannot resolve "${value}" to px`).not.toBeNull();
  return Number(pixels![1]);
}

/** The horizontal half of a `padding` shorthand (`a` or `a b`). */
function horizontalPadding(shorthand: string): number {
  const parts = shorthand.trim().split(/\s+/);
  expect(parts.length, `unexpected padding shorthand "${shorthand}"`).toBeLessThanOrEqual(2);
  return px(parts[parts.length - 1]!);
}

function paddingTerms(shorthand: string): string[] {
  let depth = 0, token = ""; const terms: string[] = [];
  for (const char of shorthand) {
    if (char === "(") depth++;
    if (char === ")") depth--;
    if (/\s/.test(char) && depth === 0) { if (token) terms.push(token); token = ""; }
    else token += char;
  }
  if (token) terms.push(token);
  return terms;
}

// ---- the toolbar's own box model, read live -------------------------------

const toolbar = declarationsOf(TOP_LEVEL, ".toolbar");
const navButton = declarationsOf(TOP_LEVEL, ".toolbar__nav-button");
const groupButton = declarationsOf(TOP_LEVEL, ".toolbar__group-button");
const icon = declarationsOf(TOP_LEVEL, ".toolbar__icon");
const divider = declarationsOf(TOP_LEVEL, ".toolbar__divider");
const splitBody = declarationsOf(TOP_LEVEL, ".toolbar__favorites-body");
const splitChevron = declarationsOf(TOP_LEVEL, ".toolbar__favorites-chevron");

/** The step the advance widths below were measured at. */
const MEASURED_AT_PX = 16;

/**
 * Measured advance widths at a 16px toolbar, widest of the system stacks
 * measured on the development host — see the file header.
 *
 * Read through {@link labelAdvancePx}, never directly: advance width is linear
 * in font size, and the toolbar's step has moved twice — 16px to 14px with the
 * user's 2026-09-08 chrome correction, then off `--text-chrome` entirely to
 * `--text-xs` when the same review found the toolbar labels outweighing the
 * listing. Scaling by whatever `.toolbar` actually declares keeps the model
 * honest through both, instead of charging the toolbar for words it no longer
 * draws that wide.
 */
const LABEL_ADVANCE_PX: Record<string, number> = {
  Files: 36.27,
  Locations: 76.29,
  Favorites: 73.74,
  "Quick view": 87.17,
  "Find files": 71.73,
  Tools: 42.13,
  Settings: 65.63,
};

/**
 * The size `.toolbar` itself declares, resolved through `tokens.css` — read
 * from the rule rather than named here, so moving the toolbar to another step
 * moves the width model with it instead of silently invalidating the table.
 */
function toolbarFontPx(): number {
  const declared = toolbar["font-size"];
  expect(declared, ".toolbar declares no font-size for the width model to scale by").toBeDefined();
  return px(declared!);
}

/** A label's advance at the toolbar's live step, or undefined if unmeasured. */
function labelAdvancePx(label: string): number | undefined {
  const measured = LABEL_ADVANCE_PX[label];
  if (measured === undefined) return undefined;
  return (measured * toolbarFontPx()) / MEASURED_AT_PX;
}

/** The JSX body, so the counts below cannot pick up the prop type declarations. */
const jsx = component.slice(component.indexOf("export function Toolbar"));

function occurrences(needle: string): number {
  return jsx.split(needle).length - 1;
}

/**
 * The same count over the WHOLE component.
 *
 * `jsx` starts at `export function Toolbar`, which excludes the `GroupButton`
 * helper above it — and that helper is where four of the five chevrons are
 * actually rendered. Counting glyph markup inside `jsx` therefore sees one of
 * five, which is how the chevron assertion below stayed green while four
 * chevrons lost the class the narrow stage depends on (group-02 review,
 * finding 2). Markup needles are safe to count file-wide: a `<Glyph …>` tag or
 * a `class="…"` attribute cannot appear in an interface declaration, which is
 * the only thing `jsx` was slicing away.
 */
function occurrencesInFile(needle: string): number {
  return component.split(needle).length - 1;
}

/** The words the toolbar actually draws: one per `<GroupButton>`, plus every literal label span. */
function drawnLabels(): string[] {
  const fromGroupButtons = jsx
    .split("<GroupButton")
    .slice(1)
    .map((chunk) => /(?:^|\s)label="([^"]+)"/.exec(chunk)?.[1])
    .filter((label): label is string => Boolean(label));
  const fromLiteralSpans = [
    ...jsx.matchAll(/<span class="toolbar__label">([A-Za-z][^<{]*)<\/span>/g),
  ].map((match) => match[1]!);
  return [...fromGroupButtons, ...fromLiteralSpans];
}

interface Stage {
  /** Are the words drawn at this stage? */
  labels: boolean;
  /** Is the chevron drawn at this stage? */
  caret: boolean;
}

/**
 * The narrowest width `.toolbar` can occupy without its content overflowing,
 * for a given degradation stage. Everything but the word widths is read from
 * the live stylesheet and the live component.
 */
function minimumContentWidthPx(stage: Stage): number {
  const compact = !stage.caret && caretStage ? declarationsOf(caretStage.rules, ".toolbar") : {};
  const rowGap = px(compact.gap ?? toolbar.gap!);
  const rowPadding = 2 * horizontalPadding(toolbar.padding!);
  // The shared `.toolbar__nav-button, .toolbar__group-button` rule is indexed
  // under each of its selectors, so this picks up its `gap` too.
  const buttonGap = px(groupButton.gap!);
  const iconWidth = px(icon.width!);
  const dividerWidth = px(divider.width!);

  const navCount = occurrences("<NavButton");
  const groupCount = occurrences("<GroupButton");
  const dividerCount = occurrences('class="toolbar__divider"');
  const spacerCount = occurrences('class="toolbar__spacer"');
  const menuCount = occurrences('class="toolbar__menu"');
  const splitCount = occurrences('class="toolbar__favorites"');
  const labels = drawnLabels();

  // Glyph-only nav buttons.
  const nav = navCount * (2 * horizontalPadding(navButton.padding!) + iconWidth);

  // Every labelled button: icon, optional word, optional chevron. A
  // `display: none` child is removed from flex layout, so its gap goes too.
  const labelled = labels.filter(label => label !== "Favorites").reduce((total, label) => {
    const width = labelAdvancePx(label);
    expect(width, `no measured advance width recorded for the toolbar label "${label}"`).toBeDefined();
    const children = 1 + (stage.labels ? 1 : 0) + (stage.caret ? 1 : 0);
    return (
      total +
      2 * horizontalPadding(groupButton.padding!) +
      iconWidth * (stage.caret ? 2 : 1) +
      (stage.labels ? width! : 0) +
      buttonGap * (children - 1)
    );
  }, 0);

  const splitPadding = [splitBody, splitChevron].reduce((sum, rule) => {
    const values = paddingTerms(rule.padding!);
    return sum + px(values[1]!) + px(values[3]!);
  }, 0);
  const split = splitCount * (splitPadding + iconWidth * 2
    + (stage.labels ? labelAdvancePx("Favorites")! + buttonGap : 0));

  // `.toolbar__spacer` is `flex: 1 1 auto` over no content: zero at minimum.
  // The Settings button is not a direct child — its `.toolbar__menu` wrapper is.
  const flexChildren = navCount + dividerCount + groupCount + splitCount + spacerCount + menuCount;
  return rowPadding + rowGap * (flexChildren - 1) + nav + dividerCount * dividerWidth + labelled + split;
}

// ---- the two degradation stages, as the stylesheet declares them ----------

const labelStage = MEDIA.find((block) => hides(block.rules, ".toolbar__label"));
const caretStage = MEDIA.find((block) => hides(block.rules, ".toolbar__caret"));

describe("the toolbar yields width before it clips", () => {
  it("drops the words under a breakpoint rather than carrying a fixed minimum width", () => {
    // Every other row already adapts (`.fnbar__label` ellipsises, the activity
    // strip drops its control words at 30rem). Before 2.5 the toolbar had no
    // `.toolbar__label` rule at all, so it could only overflow.
    expect(labelStage, "base.css has no max-width media block hiding .toolbar__label").toBeDefined();
    // ...and only under a breakpoint: the wide layout still draws the words.
    expect(hides(TOP_LEVEL, ".toolbar__label")).toBe(false);
  });

  it("puts that breakpoint at or above the width the words stop fitting at", () => {
    expect(labelStage).toBeDefined();
    const needed = minimumContentWidthPx({ labels: true, caret: true });
    expect(
      labelStage!.maxWidthPx,
      `labels must give way by ${needed.toFixed(1)}px, where they stop fitting`,
    ).toBeGreaterThanOrEqual(needed);
  });

  it("drops the chevrons under a second, narrower breakpoint", () => {
    expect(caretStage, "base.css has no max-width media block hiding .toolbar__caret").toBeDefined();
    expect(hides(TOP_LEVEL, ".toolbar__caret")).toBe(false);
    expect(caretStage!.maxWidthPx).toBeLessThan(labelStage!.maxWidthPx);
    // The glyph-only row is font-independent, so this floor is exact.
    const needed = minimumContentWidthPx({ labels: false, caret: true });
    expect(
      caretStage!.maxWidthPx,
      `the chevrons must give way by ${needed.toFixed(1)}px`,
    ).toBeGreaterThanOrEqual(needed);
  });

  it("marks the chevrons so the narrow stage can address them without touching the command glyphs", () => {
    // The chevron is the *second* glyph in each labelled button; the first is
    // the command's own icon and must survive every stage, so the narrow rule
    // has to address the chevrons by a class of their own rather than by
    // `.toolbar__icon` or a positional selector. Every chevron, not just one:
    // a Settings control that kept its chevron while the others lost theirs
    // would be the one that overflows.
    //
    // Counted file-wide, not over `jsx`: four of the five chevrons live in the
    // `GroupButton` helper, which sits ABOVE `export function Toolbar` and so
    // falls outside that slice. Counting them there compared 1 against 1 and
    // stayed green with four chevrons unclassed (group-02 review, finding 2).
    const chevrons = occurrencesInFile('<Glyph name="caretDown"');
    expect(chevrons).toBeGreaterThan(1);
    expect(occurrencesInFile('class="toolbar__caret"') + occurrencesInFile('class="toolbar__favorites-caret"')).toBe(chevrons);
    expect(hides(caretStage!.rules, ".toolbar__favorites-caret")).toBe(false);
    expect(minimumContentWidthPx({ labels: false, caret: false })).toBeLessThanOrEqual(321);
    expect(caretStage!.maxWidthPx).toBe(480);
  });

  it("preserves the single Favorites button's rest width with two independently padded halves", () => {
    const old = 2 * horizontalPadding(groupButton.padding!) + 2 * px(icon.width!) + 2 * px(groupButton.gap!);
    const padding = [splitBody, splitChevron].flatMap(rule => {
      const parts = paddingTerms(rule.padding!); return [px(parts[1]!), px(parts[3]!)];
    }).reduce((sum, value) => sum + value, 0);
    expect(padding + 2 * px(icon.width!) + px(groupButton.gap!)).toBe(old);
    expect(px(splitChevron["min-width"]!)).toBeGreaterThanOrEqual(24);
    expect(splitChevron["min-height"]).toBeUndefined();
    expect(px(declarationsOf(TOP_LEVEL, ".toolbar__favorites-chevron::before")["min-height"]!)).toBeGreaterThanOrEqual(24);
    for (const scale of [1, 1.25, 1.5]) {
      const scaledPadding = [splitBody, splitChevron].flatMap(rule => {
        const parts = paddingTerms(rule.padding!);
        return [px(parts[1]!, scale), px(parts[3]!, scale)];
      }).reduce((sum, value) => sum + value, 0);
      expect(scaledPadding + px(groupButton.gap!, scale)).toBe(2 * px("var(--space-2)", scale) + 2 * px(groupButton.gap!, scale));
    }
  });

  it("every drawn word is accounted for in the width model", () => {
    const labels = drawnLabels();
    expect(labels.length).toBeGreaterThan(0);
    for (const label of labels) {
      expect(
        LABEL_ADVANCE_PX[label],
        `toolbar label "${label}" has no measured advance width — re-measure and update LABEL_ADVANCE_PX before adding it`,
      ).toBeDefined();
    }
  });

  it("never wraps, because a taller toolbar eats pane height", () => {
    // `.app` is `grid-template-rows: auto 1fr auto auto auto` and the toolbar
    // owns the leading `auto`, so a second toolbar line comes straight out of
    // the panes' `1fr`.
    expect(declarationsOf(TOP_LEVEL, ".app")["grid-template-rows"]).toBe(
      "auto 1fr auto auto auto",
    );
    const wrap = toolbar["flex-wrap"];
    expect(wrap === undefined || wrap === "nowrap").toBe(true);
    for (const block of MEDIA) {
      const inBlock = declarationsOf(block.rules, ".toolbar")["flex-wrap"];
      expect(inBlock === undefined || inBlock === "nowrap").toBe(true);
    }
  });

  it("the width model rejects a breakpoint that is too narrow for what it draws", () => {
    // Guards the arithmetic above rather than the stylesheet: if
    // `minimumContentWidthPx` ever returned something a breakpoint trivially
    // clears, the two assertions using it would pass for free.
    const withLabels = minimumContentWidthPx({ labels: true, caret: true });
    const withoutLabels = minimumContentWidthPx({ labels: false, caret: true });
    const glyphsOnly = minimumContentWidthPx({ labels: false, caret: false });
    expect(withLabels).toBeGreaterThan(withoutLabels);
    expect(withoutLabels).toBeGreaterThan(glyphsOnly);
    expect(glyphsOnly).toBeGreaterThan(0);
    // Each stage must actually fit inside the breakpoint *below* which it is
    // used, which is what makes the two assertions above non-trivial.
    expect(withoutLabels).toBeLessThanOrEqual(labelStage!.maxWidthPx);
    expect(glyphsOnly).toBeLessThanOrEqual(caretStage!.maxWidthPx);
  });
});

describe("hiding the words costs nothing to assistive tech", () => {
  /** Every `<button>` opening tag in the component, brace- and string-aware. */
  function buttonTags(source: string): string[] {
    const tags: string[] = [];
    let from = 0;
    for (;;) {
      const start = source.indexOf("<button", from);
      if (start === -1) return tags;
      let depth = 0;
      let inString: string | null = null;
      let i = start + "<button".length;
      for (; i < source.length; i += 1) {
        const ch = source[i]!;
        if (inString) {
          if (ch === inString && source[i - 1] !== "\\") inString = null;
          continue;
        }
        if (ch === '"' || ch === "'" || ch === "`") {
          inString = ch;
          continue;
        }
        if (ch === "{") depth += 1;
        else if (ch === "}") depth -= 1;
        else if (depth === 0 && ch === ">") break;
      }
      tags.push(source.slice(start, i + 1));
      from = i + 1;
    }
  }

  const labelledButtons = buttonTags(component).filter((tag) =>
    /class="toolbar__group-button(?:\s|")/.test(tag),
  );

  it("finds every labelled toolbar button", () => {
    // One GroupButton template, Favorites split halves, Files, Tools and Settings.
    expect(labelledButtons.length).toBe(6);
  });

  it("names each labelled button independently of the word it draws", () => {
    // `display: none` removes the label span from the accessibility tree, not
    // just from the paint. Without its own name a narrow Settings button is an
    // unnamed button — and with the shortcut bar hidden (`ui.fn_bar_hidden`)
    // it is the only route to Settings, Help and Themes.
    for (const tag of labelledButtons) {
      expect(tag, `toolbar button without an aria-label:\n${tag}`).toMatch(/aria-label=/);
      expect(tag, `toolbar button without a title:\n${tag}`).toMatch(/title=/);
    }
  });

  it("keeps the Settings route drawn at every width", () => {
    // The narrow stages may take words and chevrons; they may not take the
    // control itself, its glyph, or its menu semantics.
    for (const block of MEDIA) {
      for (const selector of [
        ".toolbar",
        ".toolbar__menu",
        ".toolbar__group-button",
        ".toolbar__nav-button",
        ".toolbar__icon",
      ]) {
        expect(
          hides(block.rules, selector),
          `${selector} must not be hidden at max-width ${block.maxWidthPx}px`,
        ).toBe(false);
      }
    }
    expect(jsx).toContain('aria-haspopup="dialog"');
    expect(jsx).toContain("aria-expanded={menuOpen()}");
  });
});
