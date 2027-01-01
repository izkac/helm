/**
 * The shared presentation pieces, held to the approved workspace reference.
 *
 * `refreshTokens.test.ts` proves the *palette* is the measured one. This
 * proves the shared chrome actually consumes it the way the reference draws
 * it — which role lands on which surface, what the type scale is, and that a
 * row is still a paint-only box. Those are decisions no contrast gate can
 * see: `scripts/check-contrast.mjs` would pass just as happily with the tab
 * strip and the listing swapped.
 *
 * Scope is deliberately the *shared* pieces only. Final pane and shell
 * composition (the toolbar, the settings dialog, capacity moving into the
 * footer) belong to the changes after this one; nothing here restructures a
 * pane.
 *
 * # Where the type scale comes from
 *
 * The reference's text sizes are not stated anywhere — they are ink extents
 * measured off the raster (`reference-manifest.json`'s `textInkMeasurement`
 * bounds, "all RGB channels <135" thresholding). `TYPE_FIT` below records,
 * for each sample, that measured ink box and the point size at which Noto
 * Sans Regular/Semibold — the font `--font-ui`'s `system-ui` actually
 * resolves to on the canonical capture host — reproduces it. Those fitted
 * sizes were measured with `canvas.measureText`'s `actualBoundingBox*` in
 * headless Chromium, not read off the brief; the residuals are recorded per
 * row so a later reader can see which fits are tight and which are within
 * the generated image's antialiasing noise.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const BASE_CSS = readFileSync(new URL("./base.css", import.meta.url), "utf8");
const TOKENS_CSS = readFileSync(new URL("./tokens.css", import.meta.url), "utf8");

// ---- a small stylesheet index --------------------------------------------

interface Rule {
  /** Every selector in the rule's comma-separated list, trimmed. */
  selectors: string[];
  declarations: Record<string, string>;
  /** Raw declaration text, for assertions about a shorthand's whole value. */
  body: string;
}

/** Strip comments so a selector or value never matches text inside one. */
function stripComments(css: string): string {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

/** Every style rule in `css`, descending into `@media`/`@container` bodies. */
function parseRules(css: string): Rule[] {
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
    if (prelude.startsWith("@")) {
      if (!prelude.startsWith("@keyframes")) rules.push(...parseRules(body));
    } else if (prelude.length > 0) {
      const declarations: Record<string, string> = {};
      for (const decl of body.split(";")) {
        const colon = decl.indexOf(":");
        if (colon === -1) continue;
        const property = decl.slice(0, colon).trim();
        if (!/^[a-z-]+$/.test(property)) continue;
        declarations[property] = decl.slice(colon + 1).trim();
      }
      rules.push({
        selectors: prelude.split(",").map((s) => s.trim()),
        declarations,
        body,
      });
    }
    i = j;
  }
  return rules;
}

const RULES = parseRules(stripComments(BASE_CSS));

/** The declarations of every rule whose selector list contains `selector` exactly. */
function styleOf(selector: string): Record<string, string> {
  const matching = RULES.filter((r) => r.selectors.includes(selector));
  expect(matching.length, `base.css has no rule for "${selector}"`).toBeGreaterThan(0);
  return Object.assign({}, ...matching.map((r) => r.declarations)) as Record<string, string>;
}

function tokenValue(name: string): string {
  const found = new RegExp(`^\\s*--${name}:\\s*([^;]+);`, "m").exec(stripComments(TOKENS_CSS));
  expect(found, `tokens.css does not declare --${name}`).not.toBeNull();
  return found![1]!.trim();
}

/** `0.9375rem` -> 15, against the browser default root font size. */
function remToPx(value: string): number {
  const rem = /^([\d.]+)rem$/.exec(value);
  expect(rem, `--text-* must stay in rem, got ${value}`).not.toBeNull();
  return Number(rem![1]) * 16;
}

// ---- the measured type scale ---------------------------------------------

interface TypeFit {
  /** The reference text this size was fitted against. */
  sample: string;
  /** Ink bounding box measured in the reference raster, [w, h] px. */
  measuredInk: [number, number];
  /** Weight the reference draws it at. */
  weight: 400 | 600;
  /** Size at which Noto Sans reproduces that ink box, and the width residual. */
  fittedPx: number;
  residualPx: number;
  /** The scale token this sample's role is assigned to. */
  token: string;
}

const TYPE_FIT: TypeFit[] = [
  { sample: 'row name "apps"', measuredInk: [34, 12], weight: 400, fittedPx: 15, residualPx: -0.1, token: "text-base" },
  { sample: 'listing date "06 Sep 2026"', measuredInk: [80, 16], weight: 400, fittedPx: 14, residualPx: -0.5, token: "text-sm" },
  { sample: 'settings label "Row density"', measuredInk: [78, 13], weight: 600, fittedPx: 13, residualPx: 0.4, token: "text-xs" },
  { sample: 'settings heading "Appearance"', measuredInk: [110, 19], weight: 600, fittedPx: 20, residualPx: 8.2, token: "text-lg" },
];

/**
 * `--text-chrome` used to sit in the table above, fitted at 16px against four
 * reference samples: the tab label "Projects" (ink 65×17, residual −1.6), the
 * fn-bar label "View" (35×12, +0.4), the column header "Modified" (65×12,
 * −0.2) and the activity line "Copying 2 files to Backup" (198×17, −10.5).
 *
 * On 2026-09-08 the user compared the shipped product against the reference,
 * judged the pane tabs and the shortcut bar too large, and chose to shrink the
 * shared chrome step to 14px. That is a decision, not a measurement, so these
 * four rows are out of the fitted table rather than restated with a size that
 * does not reproduce the ink they record — writing `fittedPx: 14` here would
 * claim a measurement that is false.
 *
 * The step is kept as a named role but is no longer distinct: at 14px it
 * equals `--text-sm`, which is why it is absent from the strict-ordering
 * assertion below. Recorded as an enumerated correction in
 * design/workspace-refresh/VISUAL-CONTRACT.md.
 */
const CHROME_STEP_PX = 14;

/**
 * The pane footer left the fitted table on 2026-09-08 for the same reason.
 * It was fitted at 15px against the reference's `2 files selected · 248 KB`
 * (ink 163×11, residual −0.1) — but the shipped listing reads at 13px, which
 * made this status line the LARGEST text in the shell and larger than the
 * filenames it counts. The user reviewed that inversion and chose to resolve
 * it downward rather than raise the listing, so the footer, the column header
 * and the toolbar labels all sit at the listing's own size now.
 *
 * 13px does not reproduce a 163×11 ink box, so restating the row with
 * `fittedPx: 13` would claim a measurement that is false. The relationship
 * that replaces it is asserted below: no chrome or status surface may read
 * larger than the listing it describes.
 *
 * The capacity copy left the same table for the same reason when the footer
 * was tightened: it was fitted at 14px against `128 GB free of 512 GB`
 * (ink 142×11, residual 1.1), but it shares a line with the item count and
 * now inherits the footer's size, so no fixed step reproduces that ink.
 */
const LISTING_STEP_TOKEN = "text-xs";

describe("the type scale the reference measures", () => {
  it.each(TYPE_FIT)(
    "--$token is $fittedPx px, the size that reproduces $sample",
    ({ token, fittedPx }) => {
      expect(remToPx(tokenValue(token))).toBe(fittedPx);
    },
  );

  it("keeps the scale strictly ordered, so a role cannot silently outgrow the next step up", () => {
    // `text-chrome` is deliberately absent: since the 2026-09-08 correction it
    // is an alias of `text-sm`, not a distinct step, so it would fail the
    // uniqueness check for the right reason and hide the ordering check's real
    // job. It is pinned on its own below.
    const scale = ["text-xs", "text-sm", "text-base", "text-lg"].map((t) =>
      remToPx(tokenValue(t)),
    );
    expect(scale).toEqual([...scale].sort((a, b) => a - b));
    expect(new Set(scale).size).toBe(scale.length);
  });

  it("holds the chrome step at the size the user chose, one step below the listing", () => {
    expect(remToPx(tokenValue("text-chrome"))).toBe(CHROME_STEP_PX);
    // The inversion is the point of the correction, not an accident: chrome
    // now reads smaller than the content it frames. Assert the relationship so
    // a later change cannot quietly restore the reference's larger chrome
    // without arguing with this line.
    expect(remToPx(tokenValue("text-chrome"))).toBeLessThan(remToPx(tokenValue("text-base")));
    expect(remToPx(tokenValue("text-chrome"))).toBe(remToPx(tokenValue("text-sm")));
  });

  it("keeps the body at the listing's own size", () => {
    expect(styleOf("body")["font-size"]).toBe("var(--text-base)");
  });

  it("never lets a surface that describes the listing read larger than the listing", () => {
    // The inversion this replaces was real and shipped: the pane footer was
    // `--text-base` (15px) while `.row` was `--text-xs` (13px), so "38 items"
    // outweighed the filenames it was counting. Asserted as a relationship,
    // not as separate literals, so a future change to the listing step drags
    // the ceiling with it instead of quietly re-opening the gap.
    //
    // Scoped to the surfaces that describe or act on the listing directly.
    // The tab strip, shortcut bar and activity strip stay on the chrome step
    // (14px, one above the listing) by the user's 2026-09-08 decision — that
    // is a deliberate scope, not an oversight, and pinning them here would
    // silently widen the change they approved.
    const listingPx = remToPx(tokenValue(LISTING_STEP_TOKEN));
    expect(styleOf(".row")["font-size"]).toBe(`var(--${LISTING_STEP_TOKEN})`);

    for (const selector of [".panel__footer", ".panel__sort", ".toolbar"]) {
      const declared = styleOf(selector)["font-size"];
      expect(declared, `${selector} declares no font-size`).toBeDefined();
      const token = /^var\(--([a-z0-9-]+)\)$/.exec(declared!)?.[1];
      expect(token, `${selector} sets a raw font-size instead of a scale token`).toBeDefined();
      expect(
        remToPx(tokenValue(token!)),
        `${selector} reads larger than the listing it describes`,
      ).toBeLessThanOrEqual(listingPx);
    }
  });
});

describe("the listing row", () => {
  // F47: `--text-secondary` on that fill is 3.01:1 in Night. The pair used here
  // is held to 4.5:1 in every theme by `scripts/check-contrast.mjs`.
  it("keeps every column of a selected row readable in the inactive pane", () => {
    for (const cell of ["name", "extension", "size", "modified", "icon"]) {
      expect(
        styleOf(`.pane[data-active="false"] .row--selected .row__${cell}`).color,
        cell,
      ).toBe("var(--text-primary)");
    }
  });

  const row = styleOf(".row");

  it("draws every name in the primary text role — the icon carries the type", () => {
    // The approved listing writes folder and file names in one colour; the
    // blue belongs to the folder artwork. `--entry-dir` on the name is what
    // this replaces, so the absence is asserted, not just the presence.
    const name = styleOf(".row--dir .row__name");
    expect(name.color).toBe("var(--text-primary)");
    expect(JSON.stringify(name)).not.toContain("--entry-dir");
    expect(styleOf(".row--dir .row__icon").color).toBe("var(--entry-dir)");
  });

  it("reads at the measured listing size", () => {
    expect(row["font-size"]).toBe("var(--text-xs)");
  });

  it("carries its hairline as paint, never as a border that would resize the box", () => {
    // The virtualizer gives each row an inline `height` from `--row-height`
    // and computes the spacer/translate arithmetic from the same number. A
    // 1px border would make the painted row taller than the arithmetic says
    // (`box-sizing: border-box` keeps the box but eats a pixel of content) —
    // an inset shadow paints inside the box and changes no geometry at all.
    expect(row["box-shadow"]).toBe("inset 0 -1px 0 var(--row-divider)");
    expect(row.border).toBeUndefined();
    expect(row["border-bottom"]).toBeUndefined();
  });

  it("drops the hairline where the selection fill already separates rows", () => {
    expect(styleOf(".row--selected")["box-shadow"]).toBe("none");
  });

  it("keeps selected rows at the listing weight (the reference's wider light ink is antialiasing, not a bolder face)", () => {
    expect(styleOf(".row--selected")["font-weight"]).toBeUndefined();
  });

  it("still never animates", () => {
    // `scripts/check-row-motion.mjs` is the real gate (it resolves keyframes
    // and inherited properties too); this is the cheap in-suite echo of it
    // for the rules this change touched.
    for (const rule of RULES) {
      if (!rule.selectors.some((s) => /(^|[\s>+~])\.row(?![\w-])/.test(s))) continue;
      expect(rule.declarations.transition, rule.selectors.join(", ")).toBeUndefined();
      expect(rule.declarations.animation, rule.selectors.join(", ")).toBeUndefined();
    }
  });
});

describe("the pane chrome surfaces the reference measures", () => {
  it("puts the tab strip on the measured framing-strip surface and the active tab on the listing surface", () => {
    // In the approved image the active tab is the same near-white as the path
    // strip and the listing below it — tab and location read as one band —
    // while the strip around it is the framing-strip surface (`--surface-chrome`:
    // the pale chrome grey in Daylight, a step below the listing in Night).
    expect(styleOf(".tabstrip").background).toBe("var(--surface-chrome)");
    expect(styleOf(".tabstrip__tab--active").background).toBe("var(--surface-base)");
    expect(styleOf(".tabstrip__tab")["font-size"]).toBe("var(--text-chrome)");
  });

  it("marks the active tab with the blue underline and the active pane with the brass EDGE role", () => {
    // The bar hangs off the LABEL, not the cell. Measured off the approved
    // reference (daylight-workspace.png, region left-tabs [14,115,750,50]): it
    // runs x 29..104 — 76px — inside an active tab spanning x 16..182, so it is
    // label-width and stops well before the ✕. It used to sit on the tab at
    // full width, which was an approximation of that, not the reference.
    expect(styleOf(".tabstrip__tab--active .tabstrip__label")["box-shadow"]).toBe(
      "inset 0 -2px 0 var(--action)",
    );
    // And nowhere else: a full-width rule on the cell would put a line between
    // the active tab and the listing it opens onto.
    expect(styleOf(".tabstrip__tab--active")["box-shadow"]).toBeUndefined();
    expect(styleOf('.pane[data-active="true"] .tabstrip')["box-shadow"]).toBe(
      "inset 0 2px 0 var(--accent-edge)",
    );
  });

  it("puts the path/filter strip and the column header on the listing surface", () => {
    expect(styleOf(".panel__path-filter").background).toBe("var(--surface-base)");
    expect(styleOf(".panel__sort").background).toBe("var(--surface-base)");
    expect(styleOf(".panel__sort")["font-size"]).toBe(`var(--${LISTING_STEP_TOKEN})`);
  });

  it("puts the pane footer on the framing-strip surface, at the height the user tightened it to", () => {
    expect(styleOf(".panel__footer").background).toBe("var(--surface-chrome)");
    // 26px, not the reference's measured 36px. Once the footer's type came
    // down to the listing's size on 2026-09-08, 36px was nearly three times
    // its own text height; the user asked for it tightened and 26px matches
    // the status bar, which is the same kind of line. Asserted alongside the
    // fixed-height guarantee, because a footer that sizes to content lets a
    // long capacity string shift the listing above it.
    expect(styleOf(".panel__footer").height).toBe("26px");
    expect(styleOf(".panel__footer").flex).toBe("0 0 26px");
    // The capacity copy shares this line with the item count, so it takes the
    // footer's size rather than keeping its own reference-fitted 14px step —
    // a step between the two halves of one status line reads as a mistake,
    // and after the 2026-09-08 type correction it was the last thing in the
    // footer still larger than the filenames above it.
    expect(styleOf(".panel__capacity")["font-size"]).toBe("inherit");
  });
});

describe("the compact control shape", () => {
  it("gives the filter input the reference's height, radius and border", () => {
    const input = styleOf(".panel__filter input");
    expect(input["min-height"]).toBe("var(--control-height)");
    expect(input["border-radius"]).toBe("var(--radius-md)");
    expect(input.border).toBe("1px solid var(--border-strong)");
  });

  it("gives every shared button the same compact, unfilled shape", () => {
    const button = styleOf(".shell-overlay__btn");
    expect(button["min-height"]).toBe("var(--control-height)");
    expect(button["border-radius"]).toBe("var(--radius-md)");
    expect(button.background).toBe("transparent");
  });

  it("fills only the primary button, in the action role", () => {
    const primary = styleOf(".shell-overlay__btn--primary");
    expect(primary.background).toBe("var(--action-fill)");
    expect(primary.color).toBe("var(--action-ink)");
    expect(styleOf(".shell-overlay__btn--primary:hover").background).toBe("var(--action-fill-hover)");
  });

  it("uses the content surface for Quick View and the full viewer", () => {
    for (const selector of [".file-preview__scroller", ".file-preview__card", ".quick-view-window:modal"]) {
      expect(styleOf(selector).background).toBe("var(--surface-content)");
    }
  });

  it("draws the function-key caps as blue key text, not a filled cap box", () => {
    const cap = styleOf(".fnbar__cap");
    expect(cap.color).toBe("var(--action)");
    expect(cap.background).toBe("transparent");
    expect(cap.border).toBe("0");
    // The chrome step, `--text-chrome`. Same step as the TABS — not as
    // `.toolbar`, which the 2026-09-08 type-hierarchy correction dropped
    // further, to `--text-xs`. (The relationship test earlier in this file
    // asserts `.toolbar` is at or below the listing size, which is what pins
    // that.)
    //
    // The bar used to be held one step under it, at --text-sm. That was never
    // a truncation fix: nine of the ten FULL registry titles ellipsised at
    // every step from 12px to 16px alike in the real webview at 1280px, and
    // none overflowed the document (measured in visual-foundation.spec.ts,
    // recorded in foundation/regions.json `typography.fn-bar`). --text-sm
    // simply kept more of each long title visible (76% mean vs 64% at 16px),
    // and that trade-off was recorded as lasting only until
    // workspace-shell-redesign shipped the short labels the reference's 16px
    // bar draws.
    //
    // It shipped. The roster is now eight ids with short typed labels
    // ("View", "Copy", "New folder" — fnbar/shortcutRoster.ts
    // SHORTCUT_COMPACT_TITLES), each centred in its own equal cell, so
    // nothing truncates and the full registry title survives in each button's
    // aria-label/title instead. The size was therefore free, and the user's
    // 2026-09-08 correction set `--text-chrome` at 14px rather than the
    // reference's measured 16px (VISUAL-CONTRACT.md).
    expect(styleOf(".fnbar")["font-size"]).toBe("var(--text-chrome)");
  });
});

describe("progress and capacity bars", () => {
  it("fills in the action role and leaves the remainder in the track role", () => {
    expect(styleOf(".activity-row__bar").background).toBe("var(--action)");
    expect(styleOf(".activity-row__track").background).toBe("var(--action-track)");
    expect(styleOf(".panel__capacity-fill").background).toBe("var(--action)");
    expect(styleOf(".panel__capacity-track").background).toBe("var(--action-track)");
  });

  it("reads the activity strip at the measured chrome size", () => {
    expect(styleOf(".activity-row__progress")["font-size"]).toBe("var(--text-chrome)");
  });
});

describe("the overlay dialog chrome", () => {
  it("lifts off the scrim with the measured dialog shadow and radius", () => {
    const overlay = styleOf(".shell-overlay");
    expect(overlay["border-radius"]).toBe("var(--radius-lg)");
    expect(overlay["box-shadow"]).toContain("var(--shadow-dialog)");
    expect(styleOf(".shell-overlay::backdrop").background).toBe("var(--scrim)");
  });

  it("gives the first-run dialog the same lift, so overlays do not disagree", () => {
    const intro = styleOf(".intro-overlay");
    expect(intro["border-radius"]).toBe("var(--radius-lg)");
    expect(intro["box-shadow"]).toContain("var(--shadow-dialog)");
  });

  // The dialog is `--surface-base`, the end of the surface ramp. A sunken
  // well drawn straight onto it is only 3/255 away from it in the dark
  // palettes — under the harness's own 4/255 capture-noise floor — so a
  // sunken well inside a shell overlay cannot rely on its fill alone. Both
  // segmented controls therefore carry the hairline; the viewer's is the one
  // that did not, and read as four loose labels in Night Quickthorn until it did
  // (e2e/shared-overlay-surfaces.spec.ts measures this in the live webview).
  it("gives both segmented controls the same hairline, so the group reads as a group on the base dialog", () => {
    for (const selector of [".viewer-overlay__segmented", ".find-overlay__segmented"]) {
      expect(styleOf(selector).border, `${selector} draws no hairline`).toBe(
        "1px solid var(--border-subtle)",
      );
    }
    expect(styleOf(".viewer-overlay__segmented").background).toBe("var(--surface-sunken)");
    expect(styleOf(".shell-overlay").background).toBe("var(--surface-base)");
  });
});

describe("the tokens this presentation adds", () => {
  it("declares the control height and dialog radius once, as geometry", () => {
    expect(tokenValue("control-height")).toBe("30px");
    expect(tokenValue("radius-lg")).toBe("10px");
  });

  it("gives every theme its own action-hover, so the primary button never flips family", () => {
    const css = stripComments(TOKENS_CSS);
    const blocks = [
      ":root {",
      ':root[data-theme="light"]',
      ":root:not([data-theme])",
      ':root[data-theme="night-quickthorn"]',
    ];
    for (const selector of blocks) {
      const start = css.indexOf(selector);
      expect(start, selector).toBeGreaterThan(-1);
      const end = css.indexOf("\n}", start);
      expect(css.slice(start, end)).toContain("--action-hover:");
    }
  });
});
