/**
 * Row geometry expectations for the real-webview specs, read from the
 * stylesheet rather than typed in.
 *
 * Two specs assert what a row and its icon measure in the running shell. Both
 * used to spell the numbers as literals (`18`), and both went stale the moment
 * the density grid moved (`design/workspace-refresh/VISUAL-CONTRACT.md`).
 *
 * These derive the same numbers from `src/styles/tokens.css` and
 * `src/theme.ts`, the two places that actually define them, so the assertions
 * follow the tokens automatically and still fail if the *rendered* geometry
 * disagrees with what the tokens say — which is the thing worth checking.
 */
import { readFileSync } from "node:fs";

import { ICON_SIZE_PX } from "../../src/theme.ts";

const TOKENS_CSS = readFileSync(new URL("../../src/styles/tokens.css", import.meta.url), "utf8");

/** `--row-height` in px from the block that declares it for `density`. */
export function rowHeightPx(density: "default" | "compact" | "comfortable"): number {
  const selector = density === "default" ? ":root {" : `:root[data-density="${density}"] {`;
  const start = TOKENS_CSS.indexOf(selector);
  if (start === -1) throw new Error(`tokens.css has no ${selector} block`);
  const body = TOKENS_CSS.slice(start, TOKENS_CSS.indexOf("}", start));
  const found = /--row-height:\s*(\d+)px/.exec(body);
  if (!found) throw new Error(`${selector} declares no --row-height`);
  return Number(found[1]);
}

/**
 * What a row icon should actually measure: its nominal size, clamped by the
 * row it sits in — `base.css`'s `min(var(--row-icon), var(--row-height))`,
 * evaluated here so a spec can state the expectation without repeating either
 * operand. At the approved grid the clamp no longer bites for any shipped
 * pair; the expression stays because the guarantee does.
 */
export function clampedIconPx(
  size: keyof typeof ICON_SIZE_PX,
  density: "default" | "compact" | "comfortable",
): number {
  return Math.min(ICON_SIZE_PX[size], rowHeightPx(density));
}
