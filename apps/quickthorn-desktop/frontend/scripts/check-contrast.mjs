/**
 * Verify WCAG contrast for every theme in `tokens.css`.
 *
 * `desktop-theming`'s spec requires body text >= 4.5:1 against its surface
 * and large text / non-text indicators >= 3:1, for every theme — including
 * Night Quickthorn, whose palette is new in this change. Rather than trust hand-
 * copied numbers, this script parses the actual `:root` / `:root[data-theme=…]`
 * blocks out of `tokens.css`, resolves `var()` references the same way the
 * cascade does (a role a theme doesn't re-pick falls through to the base
 * `:root` definition), converts OKLCH -> linear sRGB -> WCAG relative
 * luminance, and asserts the floor for every (text role, surface) pair the
 * shell actually renders (see `src/styles/base.css` for the pairings this
 * list is drawn from).
 *
 * Run: node scripts/check-contrast.mjs
 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const TOKENS_PATH = resolve(here, "../src/styles/tokens.css");

// ---- tokens.css -> { theme: { role: "oklch(...)" } } -------------------

/** Extract the `{ ... }` body of the first `selector { ... }` at or after `from`. */
function extractBlock(css, selector, from = 0) {
  const start = css.indexOf(selector, from);
  if (start === -1) {
    throw new Error(`selector not found: ${selector}`);
  }
  const open = css.indexOf("{", start);
  let depth = 1;
  let i = open + 1;
  for (; i < css.length && depth > 0; i++) {
    if (css[i] === "{") depth++;
    else if (css[i] === "}") depth--;
  }
  return { body: css.slice(open + 1, i - 1), end: i };
}

/**
 * Parse `--role: value;` and `color-scheme: value;` declarations (raw
 * values — `var(...)` unresolved) out of a block body. `color-scheme` is
 * not a custom property but is included because the light-block parity
 * check below must catch it drifting too.
 */
function parseDeclarations(body) {
  const out = {};
  const re = /(--[a-z0-9-]+|color-scheme):\s*([^;]+);/gi;
  let m;
  while ((m = re.exec(body))) {
    const key = m[1].startsWith("--") ? m[1].slice(2) : m[1];
    out[key] = m[2].trim();
  }
  return out;
}

/** Resolve `var(--x)` references against an already-merged role map (one pass; tokens.css nests one level deep). */
function resolveVars(roles) {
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

function loadThemes() {
  const css = readFileSync(TOKENS_PATH, "utf8");

  const base = parseDeclarations(extractBlock(css, ":root {").body);
  const light = parseDeclarations(extractBlock(css, ':root[data-theme="light"]').body);
  // The same light theme, declared a second time inside the media query for
  // system mode (CSS cannot OR an attribute selector with a media feature —
  // see the comment on the `:root[data-theme="light"]` block in tokens.css).
  // `lightBlockDivergence` below is what keeps these two from drifting
  // apart unnoticed; nothing in the cascade itself enforces it.
  const systemLight = parseDeclarations(extractBlock(css, ":root:not([data-theme])").body);
  const nightQuickthorn = parseDeclarations(extractBlock(css, ':root[data-theme="night-quickthorn"]').body);

  for (const [theme, roles] of Object.entries({ dark: base, light, systemLight, nightQuickthorn })) {
    for (const role of FILE_COLOR_ROLES) {
      if (!roles[role]) {
        throw new Error(`theme "${theme}" is missing role --${role}`);
      }
    }
  }

  // Every theme's role map is the base :root roles overridden by that
  // theme's own block — exactly how the CSS cascade resolves a custom
  // property this theme doesn't re-pick (e.g. `--entry-file`).
  return {
    themes: {
      dark: resolveVars({ ...base }),
      light: resolveVars({ ...base, ...light }),
      "night-quickthorn": resolveVars({ ...base, ...nightQuickthorn }),
    },
    light,
    systemLight,
  };
}

/**
 * The explicit `:root[data-theme="light"]` block and the system-mode
 * `@media (prefers-color-scheme: light) { :root:not([data-theme]), … }`
 * block are meant to be the same theme declared twice (CSS has no selector
 * that ORs an attribute match with a media feature). Contrast checks below
 * only ever read the explicit block, so a future edit to just one of the two
 * would pass every gate here while silently shipping two different "light"
 * themes — this is the guard that would catch that.
 *
 * Returns one message per divergent (or missing-on-one-side) property; empty
 * when the two blocks declare the same properties with the same raw values.
 */
function lightBlockDivergence(explicitLight, systemLight) {
  const keys = new Set([...Object.keys(explicitLight), ...Object.keys(systemLight)]);
  const diffs = [];
  for (const key of [...keys].sort()) {
    const a = explicitLight[key];
    const b = systemLight[key];
    if (a !== b) {
      diffs.push(
        `  --${key}: ':root[data-theme="light"]' has "${a ?? "<missing>"}", ` +
          `the system-mode media-query block has "${b ?? "<missing>"}"`,
      );
    }
  }
  return diffs;
}

// ---- OKLCH -> WCAG relative luminance -----------------------------------

/** `oklch(L C H)`, `H` in degrees. Ignores an optional `/ alpha` — contrast pairs checked here are all opaque. */
function parseOklch(value) {
  const m = /oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)/.exec(value);
  if (!m) {
    throw new Error(`not an oklch() color: ${value}`);
  }
  return { l: Number(m[1]), c: Number(m[2]), h: Number(m[3]) };
}

/** OKLCH -> linear sRGB, via OKLab (Björn Ottosson's published matrices). */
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

/** WCAG relative luminance from linear-light sRGB components (clamped to the visible gamut). */
function relativeLuminance(linear) {
  const clamp = (x) => Math.min(1, Math.max(0, x));
  const r = clamp(linear.r);
  const g = clamp(linear.g);
  const b = clamp(linear.b);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

function contrastRatio(oklchA, oklchB) {
  const la = relativeLuminance(oklchToLinearSrgb(parseOklch(oklchA)));
  const lb = relativeLuminance(oklchToLinearSrgb(parseOklch(oklchB)));
  const lighter = Math.max(la, lb);
  const darker = Math.min(la, lb);
  return (lighter + 0.05) / (darker + 0.05);
}

// ---- the pairs the shell actually renders (see base.css) ---------------

/**
 * `[foreground role, background role, floor, label]`. Floors: 4.5 for body
 * text, 3.0 for large text or a non-text UI indicator (outline, active-tab
 * underline) — the two floors `desktop-theming`'s spec names.
 */
const BODY_TEXT_FLOOR = 4.5;
const LARGE_OR_INDICATOR_FLOOR = 3.0;
const FILE_COLOR_ROLES = ["red", "orange", "yellow", "green", "teal", "blue", "purple", "pink", "muted"]
  .map((slot) => `file-color-${slot}`);

const ROW_TINT_SURFACES = [
  "cursor-bg",
  "row-hover-subtle",
  "row-hover-teal",
  "row-hover-green",
  "row-hover-purple",
  "row-hover-rose",
];

const PAIRS = [
  ...FILE_COLOR_ROLES.flatMap((role) =>
    ["surface-base", "row-hover", ...ROW_TINT_SURFACES].map((surface) => [
      role,
      surface,
      BODY_TEXT_FLOOR,
      `${role} on ${surface}`,
    ]),
  ),
  ...ROW_TINT_SURFACES.flatMap((surface) => [
    ["text-primary", surface, BODY_TEXT_FLOOR, `primary text on ${surface}`],
    ["text-secondary", surface, BODY_TEXT_FLOOR, `secondary text on ${surface}`],
  ]),
  ["cursor-outline", "cursor-bg", LARGE_OR_INDICATOR_FLOOR, "cursor outline on cursor-bg surface"],
  // Row/panel text against every surface it can sit on (base.css: .panel,
  // .pane__path, .tabstrip, .statusbar, JobPanel/ConflictCard surfaces).
  ["text-primary", "surface-base", BODY_TEXT_FLOOR, "primary text on base surface"],
  ["text-primary", "surface-raised", BODY_TEXT_FLOOR, "primary text on raised surface"],
  ["text-primary", "surface-sunken", BODY_TEXT_FLOOR, "primary text on sunken surface"],
  ["text-secondary", "surface-base", BODY_TEXT_FLOOR, "secondary text on base surface"],
  ["text-secondary", "surface-raised", BODY_TEXT_FLOOR, "secondary text on raised surface"],
  ["text-secondary", "surface-sunken", BODY_TEXT_FLOOR, "secondary text on sunken surface"],
  // Entry roles. `--entry-dir` colours the row's folder ICON now, not its
  // name (workspace-visual-foundation: the approved listing writes every row
  // name in `--text-primary` — see base.css `.row--dir .row__name`), so it is
  // held to the non-text indicator floor rather than the body-text floor.
  // Deliberately not dropped: an icon nobody can pick out of the surface is
  // still a failure, just a 3:1 one.
  ["entry-dir", "surface-base", LARGE_OR_INDICATOR_FLOOR, "directory icon on base surface"],
  ["syntax-keyword", "surface-sunken", BODY_TEXT_FLOOR, "preview syntax keyword on the preview scroller"],
  ["syntax-comment", "surface-sunken", BODY_TEXT_FLOOR, "preview syntax comment on the preview scroller"],
  ["syntax-string", "surface-sunken", BODY_TEXT_FLOOR, "preview syntax string on the preview scroller"],
  ["syntax-number", "surface-sunken", BODY_TEXT_FLOOR, "preview syntax number on the preview scroller"],
  ["entry-symlink", "surface-base", BODY_TEXT_FLOOR, "symlink name on base surface"],
  // Error/status text (base.css: .statusbar__error, ConflictCard, JobPanel).
  ["danger", "surface-base", BODY_TEXT_FLOOR, "danger text on base surface"],
  ["danger", "surface-raised", BODY_TEXT_FLOOR, "danger text on raised surface"],
  ["danger", "surface-sunken", BODY_TEXT_FLOOR, "danger text on sunken surface"],
  // Attention text/icon (base.css: JobPanel's attention row, ActivityRow's
  // awaiting-decision headline) — "needs a decision", gated the same way and
  // at the same floor as `--danger` ("something failed") above, since both
  // render as body text/icons, not a stray underline.
  ["attention", "surface-base", BODY_TEXT_FLOOR, "attention text on base surface"],
  ["attention", "surface-raised", BODY_TEXT_FLOOR, "attention text on raised surface"],
  ["attention", "surface-sunken", BODY_TEXT_FLOOR, "attention text on sunken surface"],
  // Selection (base.css .row--selected / inactive pane variant).
  ["selection-text", "selection-bg", BODY_TEXT_FLOOR, "selection text on selection fill"],
  ["text-primary", "selection-bg-inactive", BODY_TEXT_FLOOR, "primary text on inactive selection fill"],
  // Button text on an accent fill (base.css .name-prompt__btn--primary).
  ["accent-ink", "accent", BODY_TEXT_FLOOR, "accent-ink text on accent fill"],
  // Accent as text. Raised from the indicator floor to the body-text floor by
  // workspace-visual-foundation: the approved chrome writes the "● Active
  // pane" label in this role, which is a text run, not a underline — and the
  // status bar (sunken) writes `.statusbar__pending` in it too, so all three
  // surfaces it can sit on are gated at 4.5.
  ["accent", "surface-raised", BODY_TEXT_FLOOR, "accent as text on raised surface"],
  ["accent", "surface-base", BODY_TEXT_FLOOR, "accent as text on base surface"],
  ["accent", "surface-sunken", BODY_TEXT_FLOOR, "accent as text on sunken surface"],
  // The brass edge is what `--accent` no longer is: a non-text state
  // indicator (base.css: the active pane's `.panel__chrome` top edge and
  // `.tabstrip__tab--active`), drawn over both surfaces those strips use.
  ["accent-edge", "surface-base", LARGE_OR_INDICATOR_FLOOR, "active-pane edge on base surface"],
  ["accent-edge", "surface-raised", LARGE_OR_INDICATOR_FLOOR, "active-pane edge on raised surface"],
  // Action blue as text: the function-key caps (base.css .fnbar__cap) sit on
  // the raised shortcut bar, and the same role labels quiet actions elsewhere.
  ["action", "surface-base", BODY_TEXT_FLOOR, "action text on base surface"],
  ["action", "surface-raised", BODY_TEXT_FLOOR, "action text on raised surface"],
  ["action", "surface-sunken", BODY_TEXT_FLOOR, "action text on sunken surface"],
  // …and as a fill: the primary button's label sits on it
  // (base.css .shell-overlay__btn--primary).
  ["action-ink", "action", BODY_TEXT_FLOOR, "action-ink text on action fill"],
  // Cursor outline: a non-text state indicator (base.css .row--cursor).
  ["cursor-outline", "surface-base", LARGE_OR_INDICATOR_FLOOR, "cursor outline on base surface"],
  ["cursor-outline", "surface-raised", LARGE_OR_INDICATOR_FLOOR, "cursor outline on raised surface"],
];

/**
 * `--cursor-outline-inactive` (base.css `.pane[data-active="false"]
 * .row--cursor`) is `var(--border-strong)` in dark and light — both
 * pre-existing, unmodified by this change — and measures ~2.3-2.5:1 there,
 * under the indicator floor. That gap predates this task and touching
 * `--border-strong` would ripple into every border in those two themes, well
 * outside a desktop-theming change; it is reported, not gated. Night Quickthorn's
 * spec requirement ("Night Quickthorn signature theme": non-text indicators
 * >= 3:1) is new and scoped to Night Quickthorn alone, so Night Quickthorn re-picks this
 * role with its own value instead of inheriting the gap, and IS gated.
 *
 * The Mk II identity re-picked the light theme wholesale ("day watch",
 * ADR-0072), including this role — a freshly re-picked theme inherits no
 * legacy exemption, so light is gated too. Only the untouched base dark
 * theme keeps the pre-existing exemption.
 */
const INACTIVE_CURSOR_PAIR = ["cursor-outline-inactive", "surface-base", "inactive cursor outline on base surface"];
const GATE_INACTIVE_CURSOR_FOR = new Set(["night-quickthorn", "light"]);

// ---- component pairs read from base.css ----------------------------------

const BASE_CSS_PATH = resolve(here, "../src/styles/base.css");

/**
 * Pairs whose roles are whatever `base.css` actually writes for a selector,
 * so a rule edited back to a failing role fails here — the token pairs above
 * only prove a role combination is legible, not that a component uses it.
 * Each `text` / `surface` lists selectors from most to least specific, the
 * way the cascade picks: the role comes from the first one whose top-level
 * rule declares `color` / `background` (last such rule in the file wins).
 * A pair whose selectors declare nothing fails loudly instead of passing.
 *
 * workspace-find-redesign 5.3 findings 1-3: the Find dialog's highlighted
 * result row, the Advanced tab's option count (resting and hovered), and the
 * fed pane strip's Edit search / Close results labels while hovered/focused.
 */
const COMPONENT_PAIRS = [
  ...[
    ".find-overlay__hit--cursor .find-overlay__hit-location",
    ".find-overlay__hit--cursor .find-overlay__excerpt",
    ".find-overlay__hit--cursor .find-overlay__excerpt > span",
    ".find-overlay__hit--cursor .find-overlay__hit-size",
    ".find-overlay__hit--cursor .find-overlay__hit-modified",
  ].map((selector) => ({
    label: `Find: ${selector.split(" ")[1]} text on the highlighted result row`,
    text: [selector, `.${selector.split(" .")[1]}`],
    surface: [".find-overlay__hit--cursor"],
  })),
  {
    label: "Find: Advanced tab option count on the dialog",
    text: [".find-overlay__tab-count"],
    surface: [".shell-overlay"],
  },
  {
    label: "Find: Advanced tab option count on a hovered tab",
    text: [".find-overlay__tab:hover .find-overlay__tab-count", ".find-overlay__tab-count"],
    surface: [".find-overlay__tab:hover"],
  },
  ...[".panel__find-edit", ".panel__find-close"].flatMap((control) =>
    [":hover", ":focus-visible"].map((state) => ({
      label: `fed pane strip: ${control.slice(1)}${state} label`,
      text: [`${control}${state}`, control],
      surface: [`${control}${state}`, control],
    })),
  ),
  // Disabled primary/action buttons must never pair `--text-secondary` against
  // `--action` (1.07:1 in Night Quickthorn) or fade unreadable under sub-1 opacity.
  ...[
    [".shell-overlay__btn--primary:disabled", "disabled primary shell button"],
    [".shell-overlay__btn:disabled", "disabled shell button"],
    [".name-prompt__btn--primary:disabled", "disabled primary prompt button"],
    [".catalogue__tool--primary:disabled", "disabled primary catalogue button"],
    [".help-overlay__category--current:disabled", "disabled current help category"],
    [".find-overlay__quiet-btn:disabled", "disabled quiet Find button"],
  ].map(([selector, label]) => ({
    label: `disabled button: ${label}`,
    text: [selector],
    surface: [selector],
  })),
];

/**
 * Top-level (not inside any at-rule) rules of a stylesheet as
 * `{ selectors: string[], body }`, comments stripped, in source order.
 */
function topLevelRules(css) {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "");
  const rules = [];
  const stack = [];
  let preludeStart = 0;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === "{") {
      stack.push({ prelude: text.slice(preludeStart, i).trim(), bodyStart: i + 1 });
      preludeStart = i + 1;
    } else if (ch === "}") {
      const open = stack.pop();
      if (open && stack.length === 0 && !open.prelude.startsWith("@")) {
        rules.push({
          selectors: open.prelude.split(",").map((s) => s.replace(/\s+/g, " ").trim()),
          body: text.slice(open.bodyStart, i),
        });
      }
      preludeStart = i + 1;
    } else if (ch === ";" && stack.length === 0) {
      preludeStart = i + 1;
    }
  }
  return rules;
}

/**
 * The `var(--role)` the first of `selectors` (most specific first) declares
 * for `color` / `background` in its last top-level rule.
 */
function roleFor(rules, selectors, property) {
  const re =
    property === "color"
      ? /(?:^|[;\s])color:\s*var\(--([a-z0-9-]+)\)/gi
      : /(?:^|[;\s])background(?:-color)?:\s*var\(--([a-z0-9-]+)\)/gi;
  for (const selector of selectors) {
    let role;
    for (const rule of rules) {
      if (!rule.selectors.includes(selector)) continue;
      for (const m of rule.body.matchAll(re)) role = m[1];
    }
    if (role) return role;
  }
  throw new Error(`base.css has no top-level ${property}: var(--…) for any of ${selectors.join(" | ")}`);
}

function resolveComponentPairs() {
  const rules = topLevelRules(readFileSync(BASE_CSS_PATH, "utf8"));
  return COMPONENT_PAIRS.map(({ label, text, surface }) => [
    roleFor(rules, text, "color"),
    roleFor(rules, surface, "background"),
    BODY_TEXT_FLOOR,
    label,
  ]);
}

// ---- run -----------------------------------------------------------------

function main() {
  const { themes, light, systemLight } = loadThemes();
  const failures = [];
  const results = [];

  const lightDrift = lightBlockDivergence(light, systemLight);
  if (lightDrift.length > 0) {
    failures.push(
      `  the explicit and system-mode light blocks have drifted apart (${lightDrift.length} propert${
        lightDrift.length === 1 ? "y" : "ies"
      }):\n${lightDrift.join("\n")}`,
    );
  } else {
    console.log(
      `light-block parity: PASS  (${Object.keys(light).length} declarations identical in both blocks)`,
    );
  }

  const componentPairs = resolveComponentPairs();

  for (const [themeName, roles] of Object.entries(themes)) {
    for (const [fgRole, bgRole, floor, label] of [...PAIRS, ...componentPairs]) {
      const fg = roles[fgRole];
      const bg = roles[bgRole];
      if (!fg || !bg) {
        throw new Error(`theme "${themeName}" is missing role --${!fg ? fgRole : bgRole}`);
      }
      const ratio = contrastRatio(fg, bg);
      const pass = ratio >= floor;
      results.push({ themeName, label, ratio, floor, pass, gated: true });
      if (!pass) {
        failures.push(
          `  [${themeName}] ${label}: ${ratio.toFixed(2)}:1 < required ${floor}:1 (--${fgRole} on --${bgRole})`,
        );
      }
    }

    // Reported for every theme; gated (added to `failures`) only where noted above.
    const [fgRole, bgRole, label] = INACTIVE_CURSOR_PAIR;
    const ratio = contrastRatio(roles[fgRole], roles[bgRole]);
    const gated = GATE_INACTIVE_CURSOR_FOR.has(themeName);
    const pass = ratio >= LARGE_OR_INDICATOR_FLOOR;
    results.push({
      themeName,
      label: gated ? label : `${label} (pre-existing, not gated)`,
      ratio,
      floor: LARGE_OR_INDICATOR_FLOOR,
      pass: gated ? pass : true,
      gated,
    });
    if (gated && !pass) {
      failures.push(
        `  [${themeName}] ${label}: ${ratio.toFixed(2)}:1 < required ${LARGE_OR_INDICATOR_FLOOR}:1 (--${fgRole} on --${bgRole})`,
      );
    }
  }

  for (const themeName of Object.keys(themes)) {
    console.log(`\n${themeName}:`);
    for (const r of results.filter((r) => r.themeName === themeName)) {
      console.log(`  ${r.pass ? "PASS" : "FAIL"}  ${r.ratio.toFixed(2)}:1  (>= ${r.floor}:1)  ${r.label}`);
    }
  }

  if (failures.length > 0) {
    console.error(`\n${failures.length} contrast check(s) failed:\n${failures.join("\n")}`);
    process.exitCode = 1;
    return;
  }

  const gatedCount = results.filter((r) => r.gated).length;
  const ungated = results.filter((r) => !r.gated);
  const ungatedBelowFloor = ungated.filter((r) => r.ratio < r.floor).length;
  const ungatedNote =
    ungated.length > 0
      ? ` (plus ${ungated.length} ungated pre-existing check${ungated.length === 1 ? "" : "s"} reported above, ${ungatedBelowFloor} below floor)`
      : "";
  console.log(
    `\nAll ${gatedCount} gated contrast checks passed across ${Object.keys(themes).length} themes${ungatedNote}.`,
  );
}

main();
