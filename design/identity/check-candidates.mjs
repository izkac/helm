/**
 * Contrast validation for the V2-d identity candidates.
 *
 * Same math, same thresholds, same pairs as the shipped CI gate
 * (`apps/quickthorn-desktop/frontend/scripts/check-contrast.mjs`): OKLCH ->
 * linear sRGB (Björn Ottosson's matrices) -> WCAG relative luminance,
 * body text >= 4.5:1, large text / non-text indicators >= 3:1. A candidate
 * that fails here would fail the real gate the moment it shipped, so
 * `build.mjs` refuses to emit a failing candidate's pages.
 *
 * One deliberate difference: `--cursor-outline-inactive` is GATED for every
 * candidate. The shipped dark/light themes carry a pre-existing ~2.5:1
 * exemption there; a brand-new identity has no legacy to inherit, so each
 * candidate must re-pick that role above the 3:1 indicator floor (the same
 * standard Night Quickthorn was held to when it shipped).
 *
 * Standalone run (prints every ratio): node design/identity/check-candidates.mjs
 */

/** Every colour role a candidate variant must define (matches tokens.css). */
export const REQUIRED_ROLES = [
  "surface-base",
  "surface-raised",
  "surface-sunken",
  "surface-hover",
  "border-subtle",
  "border-strong",
  "text-primary",
  "text-secondary",
  "text-inverse",
  "entry-dir",
  "entry-file",
  "entry-symlink",
  "entry-hidden",
  "cursor-outline",
  "cursor-outline-inactive",
  "selection-bg",
  "selection-bg-inactive",
  "selection-text",
  "row-hover",
  "accent",
  "accent-hover",
  "accent-ink",
  "focus-ring",
  "danger",
  "scrollbar-thumb",
  "scrollbar-thumb-hover",
  "scrim",
];

/** Resolve `var(--x)` references one level, like the shipped checker. */
export function resolveVars(roles) {
  const resolved = { ...roles };
  for (const [k, v] of Object.entries(resolved)) {
    const m = /^var\(--([a-z0-9-]+)\)$/i.exec(v);
    if (m) {
      if (!(m[1] in resolved) || /^var\(/i.test(resolved[m[1]])) {
        throw new Error(`unresolved var(--${m[1]}) referenced by --${k}`);
      }
      resolved[k] = resolved[m[1]];
    }
  }
  return resolved;
}

// ---- OKLCH -> WCAG relative luminance (identical to the shipped gate) ----

function parseOklch(value) {
  const m = /oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)/.exec(value);
  if (!m) {
    throw new Error(`not an oklch() color: ${value}`);
  }
  return { l: Number(m[1]), c: Number(m[2]), h: Number(m[3]) };
}

function oklchToLinearSrgb({ l, c, h }) {
  const hr = (h * Math.PI) / 180;
  const a = c * Math.cos(hr);
  const b = c * Math.sin(hr);

  const l_ = l + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = l - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = l - 0.0894841775 * a - 1.2914855480 * b;

  const ll = l_ ** 3;
  const mm = m_ ** 3;
  const ss = s_ ** 3;

  return {
    r: 4.0767416621 * ll - 3.3077115913 * mm + 0.2309699292 * ss,
    g: -1.2684380046 * ll + 2.6097574011 * mm - 0.3413193965 * ss,
    b: -0.0041960863 * ll - 0.7034186147 * mm + 1.7076147010 * ss,
  };
}

function relativeLuminance(linear) {
  const clamp = (x) => Math.min(1, Math.max(0, x));
  return 0.2126 * clamp(linear.r) + 0.7152 * clamp(linear.g) + 0.0722 * clamp(linear.b);
}

export function contrastRatio(oklchA, oklchB) {
  const la = relativeLuminance(oklchToLinearSrgb(parseOklch(oklchA)));
  const lb = relativeLuminance(oklchToLinearSrgb(parseOklch(oklchB)));
  const lighter = Math.max(la, lb);
  const darker = Math.min(la, lb);
  return (lighter + 0.05) / (darker + 0.05);
}

// ---- the pairs the shell renders (copied from the shipped gate) ---------

const BODY_TEXT_FLOOR = 4.5;
const LARGE_OR_INDICATOR_FLOOR = 3.0;

export const PAIRS = [
  ["text-primary", "surface-base", BODY_TEXT_FLOOR, "primary text on base surface"],
  ["text-primary", "surface-raised", BODY_TEXT_FLOOR, "primary text on raised surface"],
  ["text-primary", "surface-sunken", BODY_TEXT_FLOOR, "primary text on sunken surface"],
  ["text-secondary", "surface-base", BODY_TEXT_FLOOR, "secondary text on base surface"],
  ["text-secondary", "surface-raised", BODY_TEXT_FLOOR, "secondary text on raised surface"],
  ["text-secondary", "surface-sunken", BODY_TEXT_FLOOR, "secondary text on sunken surface"],
  ["entry-dir", "surface-base", BODY_TEXT_FLOOR, "directory name on base surface"],
  ["entry-symlink", "surface-base", BODY_TEXT_FLOOR, "symlink name on base surface"],
  ["danger", "surface-base", BODY_TEXT_FLOOR, "danger text on base surface"],
  ["danger", "surface-raised", BODY_TEXT_FLOOR, "danger text on raised surface"],
  ["danger", "surface-sunken", BODY_TEXT_FLOOR, "danger text on sunken surface"],
  ["selection-text", "selection-bg", BODY_TEXT_FLOOR, "selection text on selection fill"],
  ["text-primary", "selection-bg-inactive", BODY_TEXT_FLOOR, "primary text on inactive selection fill"],
  ["accent-ink", "accent", BODY_TEXT_FLOOR, "accent-ink text on accent fill"],
  ["accent", "surface-raised", LARGE_OR_INDICATOR_FLOOR, "accent as text/underline on raised surface"],
  ["accent", "surface-base", LARGE_OR_INDICATOR_FLOOR, "accent as text/underline on base surface"],
  ["cursor-outline", "surface-base", LARGE_OR_INDICATOR_FLOOR, "cursor outline on base surface"],
  // Gated for candidates (see file comment) — pre-existing exemption does not carry over.
  ["cursor-outline-inactive", "surface-base", LARGE_OR_INDICATOR_FLOOR, "inactive cursor outline on base surface"],
];

/**
 * Validate one candidate variant. Returns `{ failures, results }`;
 * `failures` is empty when the variant would pass the shipped gate.
 */
export function validateVariant(candidate, variant, rawTokens) {
  const missing = REQUIRED_ROLES.filter((role) => !(role in rawTokens));
  if (missing.length > 0) {
    return {
      failures: missing.map((role) => `  [${candidate}/${variant}] missing role --${role}`),
      results: [],
    };
  }
  const roles = resolveVars(rawTokens);
  const failures = [];
  const results = [];
  for (const [fgRole, bgRole, floor, label] of PAIRS) {
    const ratio = contrastRatio(roles[fgRole], roles[bgRole]);
    const pass = ratio >= floor;
    results.push({ label, ratio, floor, pass });
    if (!pass) {
      failures.push(
        `  [${candidate}/${variant}] ${label}: ${ratio.toFixed(2)}:1 < required ${floor}:1 (--${fgRole} on --${bgRole})`,
      );
    }
  }
  return { failures, results };
}

/** Validate every variant of every candidate; throws with all failures listed. */
export function validateCandidates(candidates) {
  const failures = [];
  for (const c of candidates) {
    for (const [variant, tokens] of Object.entries(c.variants)) {
      failures.push(...validateVariant(c.slug, variant, tokens).failures);
    }
  }
  if (failures.length > 0) {
    throw new Error(`candidate contrast check failed:\n${failures.join("\n")}`);
  }
}

// ---- standalone: print the full table for the candidates in build.mjs ----

const invokedDirectly =
  process.argv[1] && import.meta.url === new URL(`file://${process.argv[1]}`).href;

if (invokedDirectly) {
  const { CANDIDATES } = await import("./candidates.mjs");
  let failed = 0;
  for (const c of CANDIDATES) {
    for (const [variant, tokens] of Object.entries(c.variants)) {
      console.log(`\n${c.slug} / ${variant}:`);
      const { failures, results } = validateVariant(c.slug, variant, tokens);
      for (const r of results) {
        console.log(`  ${r.pass ? "PASS" : "FAIL"}  ${r.ratio.toFixed(2)}:1  (>= ${r.floor}:1)  ${r.label}`);
      }
      failed += failures.length;
    }
  }
  if (failed > 0) {
    console.error(`\n${failed} contrast check(s) failed.`);
    process.exitCode = 1;
  } else {
    console.log("\nAll candidate contrast checks passed.");
  }
}
