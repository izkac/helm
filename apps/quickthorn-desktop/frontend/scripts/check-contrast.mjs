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
 * Each theme has two palettes: Standard and Modern (`data-background="modern"`).
 * A Modern block must declare every color role its Standard theme has, and is
 * held to the same pairs.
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

/** The three themes: stored id, and the selector of the Standard block. */
const THEMES = [
  ["dark", ":root {"],
  ["light", ':root[data-theme="light"]'],
  ["night-quickthorn", ':root[data-theme="night-quickthorn"]'],
];

/**
 * Color roles a Modern block leaves alone: the scrim is the same in every
 * theme, and `--pane-row-hover` belongs to the row hover color setting,
 * which a more specific Modern selector would override.
 */
const MODERN_EXEMPT_ROLES = new Set(["scrim", "pane-row-hover"]);

/** Name of a theme's Modern palette in results and failure messages. */
export const modernName = (theme) => `${theme} modern`;

/** The roles of `roles` whose value is a color (directly or through `var()`). */
function colorRoles(roles) {
  return Object.entries(resolveVars(roles))
    .filter(([, value]) => value.startsWith("oklch("))
    .map(([role]) => role);
}

/**
 * All palettes of `tokens.css`, Standard and Modern, with `var()` resolved.
 * `missing` lists what a Modern palette fails to declare itself.
 */
export function loadPalettes(css) {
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
  const themes = {};
  const missing = [];
  for (const [theme, selector] of THEMES) {
    const standard = { ...base, ...parseDeclarations(extractBlock(css, selector).body) };
    themes[theme] = resolveVars(standard);

    const modernSelector = `:root[data-theme="${theme}"][data-background="modern"]`;
    if (!css.includes(modernSelector)) {
      missing.push(`  [${modernName(theme)}] tokens.css has no block for ${modernSelector}`);
      continue;
    }
    const modern = parseDeclarations(extractBlock(css, modernSelector).body);
    for (const role of colorRoles(standard)) {
      if (!modern[role] && !MODERN_EXEMPT_ROLES.has(role)) {
        missing.push(`  [${modernName(theme)}] missing role --${role}`);
      }
    }
    themes[modernName(theme)] = resolveVars({ ...standard, ...modern });
  }

  return { themes, light, systemLight, missing };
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
  // Modern Dark also uses this role for text, checked below.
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
  // Accent as text, held to the body-text floor on all three surfaces.
  ["accent", "surface-raised", BODY_TEXT_FLOOR, "accent as text on raised surface"],
  ["accent", "surface-base", BODY_TEXT_FLOOR, "accent as text on base surface"],
  ["accent", "surface-sunken", BODY_TEXT_FLOOR, "accent as text on sunken surface"],
  // The brass edge is what `--accent` no longer is: a non-text state
  // indicator (base.css: the active pane's `.panel__chrome` top edge and
  // `.tabstrip__tab--active`), drawn over both surfaces those strips use.
  ["accent-edge", "surface-base", LARGE_OR_INDICATOR_FLOOR, "active-pane edge on base surface"],
  ["accent-edge", "surface-raised", LARGE_OR_INDICATOR_FLOOR, "active-pane edge on raised surface"],
  // Action as text: the function-key caps (base.css .fnbar__cap) sit on
  // the raised shortcut bar, and the same role labels quiet actions elsewhere.
  ["action", "surface-base", BODY_TEXT_FLOOR, "action text on base surface"],
  ["action", "surface-raised", BODY_TEXT_FLOOR, "action text on raised surface"],
  ["action", "surface-sunken", BODY_TEXT_FLOOR, "action text on sunken surface"],
  // Check both the original action color and the control fill.
  ["action-ink", "action", BODY_TEXT_FLOOR, "action-ink text on action"],
  ["action-ink", "action-fill", BODY_TEXT_FLOOR, "action-ink text on action fill"],
  ["action-ink", "action-hover", BODY_TEXT_FLOOR, "action-ink on action hover"],
  ["action-ink", "action-fill-hover", BODY_TEXT_FLOOR, "primary button label on hover"],
  // Notices (slow folder, pending status, rename error) written as text.
  ["notice", "surface-base", BODY_TEXT_FLOOR, "notice text on base surface"],
  ["notice", "surface-raised", BODY_TEXT_FLOOR, "notice text on raised surface"],
  ["notice", "surface-sunken", BODY_TEXT_FLOOR, "notice text on sunken surface"],
  // Cursor outline: a non-text state indicator (base.css .row--cursor).
  ["cursor-outline", "surface-base", LARGE_OR_INDICATOR_FLOOR, "cursor outline on base surface"],
  ["cursor-outline", "surface-raised", LARGE_OR_INDICATOR_FLOOR, "cursor outline on raised surface"],
];

/** The inactive pane's cursor outline, gated in every palette. */
const INACTIVE_CURSOR_PAIR = [
  "cursor-outline-inactive",
  "surface-base",
  LARGE_OR_INDICATOR_FLOOR,
  "inactive cursor outline on base surface",
];

/**
 * Gated for Modern only: the Standard Daylight values are known to fall short
 * on the sunken surface and keep their approved colors.
 */
const DARK_MODERN_PAIRS = ["surface-base", "surface-content", "row-hover", ...ROW_TINT_SURFACES].map((surface) => [
  "entry-dir", surface, BODY_TEXT_FLOOR, `folder name or heading on ${surface}`,
]);

const MODERN_PAIRS = [
  ...["text-primary", "text-secondary", "action"].map((role) => [
    role, "surface-content", BODY_TEXT_FLOOR, `reader ${role} on content`,
  ]),
  ["selection-text", "selection-bg", LARGE_OR_INDICATOR_FLOOR, "selected type icon"],
  ["text-primary", "selection-bg-inactive", LARGE_OR_INDICATOR_FLOOR, "inactive selected type icon"],
  ...["keyword", "comment", "string", "number", "key", "type", "operator"].flatMap((kind) =>
    ["surface-content", "surface-raised"].map((surface) => [
      `syntax-${kind}`, surface, BODY_TEXT_FLOOR, `reader ${kind} on ${surface}`,
    ]),
  ),
  ...["text-primary", "text-secondary"].map((role) => [
    role, "surface-hover", BODY_TEXT_FLOOR, `table ${role} on hover`,
  ]),
  ["action", "selection-bg-inactive", BODY_TEXT_FLOOR, "selected segment label"],
  ...["surface-base", "surface-raised", "surface-sunken"].map((surface) => [
    "action-fill", surface, LARGE_OR_INDICATOR_FLOOR, `pressed control on ${surface}`,
  ]),
  ["accent-edge", "surface-sunken", LARGE_OR_INDICATOR_FLOOR, "active-pane edge on sunken surface"],
  ["cursor-outline", "surface-sunken", LARGE_OR_INDICATOR_FLOOR, "cursor outline on sunken surface"],
  ...["connected", "idle", "attention"].flatMap((status) =>
    ["surface-base", "surface-raised", "surface-sunken"].map((surface) => [
      `network-status-${status}`,
      surface,
      LARGE_OR_INDICATOR_FLOOR,
      `network ${status} dot on ${surface}`,
    ]),
  ),
];

// ---- component pairs read from base.css ----------------------------------

/** The stylesheets the component pairs read, in load order. */
const COMPONENT_CSS_PATHS = ["base.css", "favorites.css"].map((name) => resolve(here, "../src/styles", name));
const readComponentCss = () => COMPONENT_CSS_PATHS.map((path) => readFileSync(path, "utf8")).join("\n");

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
  // Pressed controls moved from the accent to the action role.
  ...[".viewer-overlay__segment--active", ".find-overlay__segment--active", ".panel__find-badge-label"].map(
    (selector) => ({ label: `action fill: ${selector.slice(1)} label`, text: [selector], surface: [selector] }),
  ),
  ...[
    ['.viewer-overlay__icon-btn[aria-pressed="true"]', ".shell-overlay"],
    [".intro-overlay__command--fkey .intro-overlay__command-bindings", ".intro-overlay"],
    [".job-panel__badge", ".job-panel"],
    [".locations-menu__row-action", ".locations-menu"],
  ].map(([selector, surface]) => ({
    label: `action text: ${selector.slice(1)}`,
    text: [selector],
    surface: [surface],
  })),
  // …and the same labels on the fill they get when hovered or focused.
  ...[".panel__find-close-dismiss", ".panel__cancel", ".panel__retry", ".panel__back", ".panel__recovery-stop"].flatMap(
    (control) =>
      [":hover", ":focus-visible"].map((state) => ({
        label: `action text: ${control.slice(1)}${state}`,
        text: [`${control}${state}`],
        surface: [`${control}${state}`],
      })),
  ),
  ...[".favorites-picker__link", ".favorites-picker__token"].flatMap((selector) =>
    [".favorites-picker__line:hover", ".favorites-picker__row:hover"].map((row) => ({
      label: `action text: ${selector.slice(1)} on ${row.slice(1)}`,
      text: [selector],
      surface: [row],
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
  throw new Error(`no component stylesheet has a top-level ${property}: var(--…) for any of ${selectors.join(" | ")}`);
}

function resolveComponentPairs(baseCss) {
  const rules = topLevelRules(baseCss);
  return COMPONENT_PAIRS.map(({ label, text, surface }) => [
    roleFor(rules, text, "color"),
    roleFor(rules, surface, "background"),
    BODY_TEXT_FLOOR,
    label,
  ]);
}

// ---- run -----------------------------------------------------------------

/** Check every palette of the given `tokens.css` text. */
export function checkContrast(tokensCss, baseCss = readComponentCss()) {
  const { themes, light, systemLight, missing } = loadPalettes(tokensCss);
  const failures = [...missing];
  const results = [];

  const lightDrift = lightBlockDivergence(light, systemLight);
  if (lightDrift.length > 0) {
    failures.push(
      `  the explicit and system-mode light blocks have drifted apart (${lightDrift.length} propert${
        lightDrift.length === 1 ? "y" : "ies"
      }):\n${lightDrift.join("\n")}`,
    );
  }

  const componentPairs = resolveComponentPairs(baseCss);

  for (const [themeName, roles] of Object.entries(themes)) {
    const modern = themeName.endsWith(" modern");
    const pairs = [...PAIRS, ...componentPairs, INACTIVE_CURSOR_PAIR, ...(modern ? MODERN_PAIRS : [])];
    if (themeName === modernName("dark")) pairs.push(...DARK_MODERN_PAIRS);
    for (const [fgRole, bgRole, floor, label] of pairs) {
      const fg = roles[fgRole];
      const bg = roles[bgRole];
      if (!fg || !bg) {
        throw new Error(`theme "${themeName}" is missing role --${!fg ? fgRole : bgRole}`);
      }
      const ratio = contrastRatio(fg, bg);
      const pass = ratio >= floor;
      results.push({ themeName, label, ratio, floor, pass });
      if (!pass) {
        failures.push(
          `  [${themeName}] ${label}: ${ratio.toFixed(2)}:1 < required ${floor}:1 (--${fgRole} on --${bgRole})`,
        );
      }
    }
  }

  return { themes: Object.keys(themes), results, failures, lightDrift, lightDeclarations: Object.keys(light).length };
}

function main() {
  const { themes, results, failures, lightDrift, lightDeclarations } = checkContrast(
    readFileSync(TOKENS_PATH, "utf8"),
  );

  if (lightDrift.length === 0) {
    console.log(`light-block parity: PASS  (${lightDeclarations} declarations identical in both blocks)`);
  }

  for (const themeName of themes) {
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

  console.log(`\nAll ${results.length} contrast checks passed across ${themes.length} palettes.`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
