#!/usr/bin/env node
/**
 * Icon-clamp geometry gate — does a row icon actually stay inside its row?
 *
 * `ui.icon_size` and `ui.density` are independent, so a user can ask for
 * `large` icons in `compact` rows. The capability says such an icon "renders
 * at the larger size clamped within the row" — drawn smaller, with row
 * height, column alignment and neighbouring rows untouched.
 *
 * At the September 7 2026 pane-redesign grid (VISUAL-CONTRACT.md) no
 * *shipped* pair asks for that any more: the largest nominal icon is
 * 20px and the shortest row is 22px. That does not retire the clamp — it
 * retires the pair that used to exercise it, which would leave this gate
 * passing vacuously. So the nine real pairs are still measured (they prove
 * row height and icon size stay independent, which is the other half of the
 * claim), and one SYNTHETIC pair is measured too: `--row-icon` forced above
 * `--row-height`, which must still draw at row height. If the clamp ever goes
 * inert again, that synthetic case is what says so.
 *
 * Why this is a browser measurement and not a stylesheet assertion: the first
 * attempt at this clamp was `max-height: 100%` on the themed `<img>`, and a
 * test that grepped `base.css` for that text passed while the rule did
 * nothing at all. A percentage maximum resolves against the containing
 * block's height, `.row__name-cell` is a grid item under `align-items:
 * center` and so has an *indefinite* height, and a percentage maximum against
 * an indefinite height computes to `none`. The icon overflowed by 2px and the
 * row's `contain: layout paint` cropped it — so the rendered result was a
 * clipped icon, and no amount of reading the stylesheet said so. Only layout
 * knows. This script asks layout.
 *
 * It loads the real `tokens.css` and `base.css` — never a copy — into
 * headless Chromium with a faithful row, walks every density x icon-size
 * pair, and checks the rendered boxes against expectations *derived from the
 * tokens the browser itself resolved*, never from pixel constants written
 * here. If someone changes `--row-icon`, `--row-height` or the clamp
 * expression, this still asks the right question.
 *
 * Both icon arms are measured. The bundled `<svg>` is the one every row
 * starts with and the one a themed icon falls back to, so a clamp that fixed
 * only the themed `<img>` would leave the common case broken.
 *
 * Usage: `npm run check:icon-clamp` (or `node scripts/check-icon-clamp.mjs`).
 * Exits non-zero, naming every failing pair, when any icon is not clamped.
 */
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const styles = (name) =>
  readFileSync(fileURLToPath(new URL(`../src/styles/${name}`, import.meta.url)), "utf8");

/** Density ids as `tokens.css` spells them; `default` sets no attribute. */
const DENSITIES = ["default", "compact", "comfortable"];
/** Icon-size ids as `tokens.css` spells them; `medium` sets no attribute. */
const ICON_SIZES = ["medium", "small", "large"];

/**
 * The row markup `FilePanel.tsx` renders, reduced to what bears on icon
 * geometry: the grid row with the inline `height` the virtualizer gives it,
 * the flex name cell, and both icon arms side by side so one page measures
 * both. The trailing cells are present because `--panel-columns` defines the
 * track list and a row with one child would not lay its tracks out normally.
 */
const PAGE = `<!doctype html>
<html>
  <head>
    <style>${styles("tokens.css")}</style>
    <style>${styles("base.css")}</style>
  </head>
  <body>
    <div class="pane" data-active="true">
      <div class="row" id="row" style="height: var(--row-height)">
        <span class="row__name-cell">
          <svg class="row__icon" id="bundled" viewBox="0 0 256 256" fill="currentColor"><path d="M0 0h256v256H0z"/></svg>
          <img class="row__icon" id="themed" alt=""
               src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='512' height='512'%3E%3Crect width='512' height='512'/%3E%3C/svg%3E">
          <span class="row__name">example.rs</span>
        </span>
        <span class="row__cell">rs</span>
        <span class="row__cell">1 KB</span>
        <span class="row__cell">2026-01-01</span>
      </div>
    </div>
  </body>
</html>`;

/**
 * Measure one density x icon-size pair.
 *
 * Returns the tokens the browser resolved and the boxes it laid out, so the
 * caller can state the expectation in terms of the former. Runs in the page,
 * so `getBoundingClientRect` is real layout rather than a computed style
 * string that may never have been used.
 */
async function measure(page, density, iconSize, forcedRowIcon = null) {
  return page.evaluate(
    ([density, iconSize, forcedRowIcon]) => {
      const root = document.documentElement;
      if (density === "default") root.removeAttribute("data-density");
      else root.setAttribute("data-density", density);
      if (iconSize === "medium") root.removeAttribute("data-icon-size");
      else root.setAttribute("data-icon-size", iconSize);
      // The synthetic over-large case: an inline custom property beats every
      // attribute block, so this is the same cascade a real `--row-icon`
      // would travel, not a bypass of it.
      if (forcedRowIcon === null) root.style.removeProperty("--row-icon");
      else root.style.setProperty("--row-icon", forcedRowIcon);
      // Force layout after the attribute flip.
      document.body.getBoundingClientRect();

      const px = (name) => parseFloat(getComputedStyle(root).getPropertyValue(name));
      const box = (id) => {
        const { width, height, top, bottom } = document.getElementById(id).getBoundingClientRect();
        return { width, height, top, bottom };
      };
      return {
        rowIconToken: px("--row-icon"),
        rowHeightToken: px("--row-height"),
        row: box("row"),
        bundled: box("bundled"),
        themed: box("themed"),
      };
    },
    [density, iconSize, forcedRowIcon],
  );
}

const failures = [];
const note = (message) => failures.push(message);

const browser = await chromium.launch();
try {
  const page = await browser.newPage();
  await page.setContent(PAGE);

  for (const density of DENSITIES) {
    for (const iconSize of ICON_SIZES) {
      const pair = `density=${density} icon-size=${iconSize}`;
      const m = await measure(page, density, iconSize);

      // The expectation, derived: an icon may be as large as it asks for, but
      // never larger than the row it sits in.
      const expected = Math.min(m.rowIconToken, m.rowHeightToken);

      // Discriminating by construction: unless the two tokens can differ in
      // this pair, the pair proves nothing about clamping. At least one pair
      // must be a real clamp, checked after the loop.
      for (const arm of ["bundled", "themed"]) {
        const icon = m[arm];
        if (Math.abs(icon.height - expected) > 0.5) {
          note(`${pair}: ${arm} icon is ${icon.height}px, expected ${expected}px ` +
            `(--row-icon ${m.rowIconToken}px, --row-height ${m.rowHeightToken}px)`);
        }
        if (Math.abs(icon.width - expected) > 0.5) {
          note(`${pair}: ${arm} icon is ${icon.width}px wide, expected ${expected}px`);
        }
        // Fitted, not merely clipped: the box must lie inside the row's own
        // box. `contain: layout paint` would hide an overflow from the eye
        // but not from these numbers.
        if (icon.top < m.row.top - 0.5 || icon.bottom > m.row.bottom + 0.5) {
          note(`${pair}: ${arm} icon overflows the row by ` +
            `${Math.max(m.row.top - icon.top, icon.bottom - m.row.bottom).toFixed(2)}px`);
        }
      }

      // Icon size must not move row geometry — the other half of the claim.
      if (Math.abs(m.row.height - m.rowHeightToken) > 0.5) {
        note(`${pair}: row is ${m.row.height}px tall, but --row-height is ${m.rowHeightToken}px`);
      }
    }
  }

  // The clamp itself, on a case that actually needs clamping. No shipped
  // density x icon-size pair does at the approved grid, so this asks for an
  // icon a comfortable step taller than the tallest row and checks it is
  // *drawn* at row height — the question `min()` exists to answer.
  const synthetic = await measure(page, "compact", "large", "64px");
  if (synthetic.rowIconToken <= synthetic.rowHeightToken) {
    note(`synthetic over-large icon did not take: --row-icon resolved to ` +
      `${synthetic.rowIconToken}px against a ${synthetic.rowHeightToken}px row, so the clamp ` +
      "was never asked anything");
  } else {
    for (const arm of ["bundled", "themed"]) {
      const icon = synthetic[arm];
      if (Math.abs(icon.height - synthetic.rowHeightToken) > 0.5) {
        note(`synthetic ${synthetic.rowIconToken}px icon in a ${synthetic.rowHeightToken}px row: ` +
          `${arm} drew ${icon.height}px, expected the row height — the clamp is inert`);
      }
      if (icon.top < synthetic.row.top - 0.5 || icon.bottom > synthetic.row.bottom + 0.5) {
        note(`synthetic over-large ${arm} icon overflows the row`);
      }
    }
  }

  if (failures.length > 0) {
    console.error("icon-clamp check: FAIL");
    for (const failure of failures) console.error(`  - ${failure}`);
    process.exit(1);
  }
  console.log(
    `icon-clamp check: PASS  (${DENSITIES.length * ICON_SIZES.length} density x icon-size pairs, ` +
      `both icon arms, none needing a clamp at the approved grid; plus one synthetic ` +
      `${synthetic.rowIconToken}px icon in a ${synthetic.rowHeightToken}px row, clamped)`,
  );
} finally {
  await browser.close();
}
