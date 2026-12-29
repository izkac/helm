/**
 * Guard the "rows never move" half of `desktop-theming`'s motion budget.
 *
 * `.row` is rendered up to 100k times per directory and re-translated on
 * every scroll frame (see `base.css`'s `.panel__rows` comment); a
 * `transition`/`animation` reachable from `.row`, or landing on or inside
 * one of its virtualized-window containers, is a frame the scroll budget
 * cannot spare. A grep for the literal string `.row` catches a rule
 * written directly against it, but several other shapes reach the same
 * rows without ever spelling a bare `.row` a naive grep would find:
 *
 *   1. `.row` reached through a BEM modifier/element suffix
 *      (`.row--selected`, `.row__name`) or a compound selector
 *      (`.row--dir .row__name`, `.pane .row--dir`) — a bare-word grep for
 *      `.row` still matches these (it's a substring), but a boundary-aware
 *      regex has to stop at `-`/`_` correctly, since both are valid BEM
 *      separator characters, not selector terminators.
 *   2. A universal selector reachable from the row-hosting subtree —
 *      either fully bare (`* { … }`, applies everywhere) or scoped to one
 *      of `.row`'s ancestors (`.panel *`, `.app *`) — matches every row
 *      without naming any of them.
 *   3. An **inherited** property (`color`, `cursor`, `visibility`, …)
 *      animated on an *ancestor* of `.row` (`.pane`, `.panel`, `.app`, …),
 *      including via `animation`/keyframes rather than only `transition` —
 *      the property is not re-declared on `.row` itself, but its
 *      *computed value* recalculates on every element that inherits it, on
 *      every animation frame, because that is what "inherited" means.
 *      `.row` never opts out of inheriting `color`.
 *   4. Motion declared on one of the virtualized window's own container
 *      elements (`.panel__scroller`, `.panel__spacer`, `.panel__rows`) —
 *      either directly on the container, or on a descendant reached via an
 *      explicit combinator in the same selector (`.panel__rows > div`).
 *      The spec bars motion on `.row` "or anything inside the virtualized
 *      window", and these three elements *are* that window, so any motion
 *      on or under them is out of scope regardless of whether the
 *      animated property happens to be an inherited one.
 *
 * This script parses every `src/styles/*.css` file into (selector,
 * declarations) pairs — including inside `@media` blocks — and separately
 * resolves every `@keyframes` block, **across all scanned files
 * together**, to the set of CSS properties it animates (shape 3 needs
 * this: `animation: tint 1s …` names a keyframes, not a property, so
 * telling whether it touches an inherited property means looking inside
 * the keyframes body — and that body is not necessarily in the same file
 * as the rule that references it: `tokens.css` owns the motion tokens and
 * the motion-rule comment already, so it is the natural home for a future
 * theme-motion keyframes consumed from `base.css`). If the same keyframes
 * name is defined in more than one file, this **unions** the two property
 * sets rather than letting the second definition shadow the first the way
 * a browser's cascade would: the risk on this side is a missed
 * inherited-property violation, not a spurious one, so merging can only
 * add coverage, never suppress a real hit. A rule is flagged if it
 * declares real motion (`transition`, `transition-property`, `animation`,
 * or `animation-name`; the *timing* longhands `transition-duration` /
 * `animation-duration` / `animation-iteration-count` / `*-delay` are
 * deliberately excluded, because the reduced-motion reset in `base.css`
 * sets exactly those on `*, *::before, *::after` to shorten motion that is
 * declared elsewhere — that rule shortens, it does not create, motion) and
 * any of shapes 1, 2, 3, or 4 hold for its selector.
 *
 * ## What this would miss
 *
 * This is a regex-shaped selector/declaration scan, not a real CSS/
 * selector-list parser. It would not catch: motion introduced via inline
 * `style` attributes or JS (`element.animate`, `el.style.transition = …`)
 * — those never appear in a stylesheet; a `:has()`/`:is()` selector that
 * resolves to a row indirectly; a custom property (`--row-motion: …`)
 * consumed by a `.row` rule elsewhere (the property name itself would not
 * match `.row`, the ancestor list, or the protected-container list); an
 * `animation`/`animation-name` whose `@keyframes` is not defined in *any*
 * scanned file — a typo, or a name meant to come from a file this script
 * doesn't read — resolves to no known properties, so the inherited-
 * property check (shape 3) cannot fire for it specifically, though the
 * rule still counts as motion for shapes 1/2/4; or a *new* ancestor/
 * container class introduced between `.row` and the document root that is
 * not added to `ANCESTOR_SELECTORS` / `PROTECTED_CONTAINERS` below — those
 * lists are read from the current DOM shape in `base.css` and `main.tsx`,
 * not derived automatically. It intentionally does not flag timing-only
 * overrides (see above), so a rule that *only* changes how long an
 * already-declared animation elsewhere runs will not trip it.
 *
 * The `transition`/`animation` **shorthand** is order-flexible in real CSS
 * (`transition: 1s color ease-out` and `transition: color 1s ease-out` are
 * both legal, and the property/keyframes name can land in any position
 * among the duration/timing-function/iteration-count/etc. tokens).
 * `pickNameToken` below resolves this by elimination — every token that
 * looks like a duration, an easing keyword/function, `infinite`, a
 * direction, a fill-mode, or a play-state is ruled out, and whatever is
 * left is the name — but if elimination leaves zero or more than one
 * candidate token (a shape not currently used anywhere in this project's
 * stylesheets), the name cannot be determined. In that case the rule still
 * counts as declaring motion (so it still trips the `.row` / universal /
 * protected-container checks, which do not need a resolved name), it is
 * reported under the generic label `"transition"`/`"animation"` rather
 * than a token that could be a duration, and it is treated as **not**
 * touching any inherited property for shape 3's purposes specifically —
 * that one check goes blind on an ambiguous shorthand, everything else
 * still fires.
 *
 * Run: node scripts/check-row-motion.mjs
 */
import { readFileSync, readdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const STYLES_DIR = resolve(here, "../src/styles");
const STYLE_FILES = readdirSync(STYLES_DIR)
  .filter((f) => f.endsWith(".css"))
  .sort()
  .map((f) => resolve(STYLES_DIR, f));

/** Ancestors of `.row` in the rendered tree (`main.tsx` / `FilePanel`): the
 *  chain from the document root down to the row-hosting subtree, used for
 *  both the inherited-property check and the scoped-universal-selector
 *  check. Kept as a literal list — see "what this would miss" above. */
const ANCESTOR_SELECTORS = new Set([
  "html",
  "body",
  "#root",
  ".app",
  ".panes",
  ".pane",
  ".panel",
  ".panel__scroller",
  ".panel__spacer",
  ".panel__rows",
]);

/** The virtualized window itself, not merely an ancestor of it: motion
 *  declared on one of these, or on a descendant reached through an
 *  explicit combinator in the same selector, is out of scope regardless of
 *  which property. */
const PROTECTED_CONTAINERS = new Set([".panel__scroller", ".panel__spacer", ".panel__rows"]);

/** The CSS-inherited property set (CSS2.1 §6.1 + the subset Quickthorn actually
 *  uses); an ancestor animating one of these ripples into every
 *  non-overriding descendant, `.row` included. */
const INHERITED_PROPS = new Set([
  "color",
  "cursor",
  "direction",
  "font",
  "font-family",
  "font-size",
  "font-style",
  "font-weight",
  "letter-spacing",
  "line-height",
  "list-style",
  "list-style-type",
  "list-style-position",
  "list-style-image",
  "quotes",
  "text-align",
  "text-indent",
  "text-transform",
  "visibility",
  "white-space",
  "word-spacing",
  "all",
]);

/** Properties that only ever *shorten* motion declared elsewhere; setting
 *  them alone does not introduce an animation. */
const TIMING_ONLY_PROPS = new Set([
  "transition-duration",
  "animation-duration",
  "animation-iteration-count",
  "animation-delay",
  "transition-delay",
]);

const MOTION_PROPS = new Set(["transition", "transition-property", "animation", "animation-name"]);

// ---- shorthand token classification (transition/animation name lands in
// an arbitrary position among these) ----------------------------------
const TIME_RE = /^[+-]?(\d*\.\d+|\d+)m?s$/i;
const NUMBER_RE = /^[+-]?(\d*\.\d+|\d+)$/;
const EASING_KEYWORDS = new Set([
  "linear",
  "ease",
  "ease-in",
  "ease-out",
  "ease-in-out",
  "step-start",
  "step-end",
]);
const EASING_FN_RE = /^(cubic-bezier|steps|linear|var)\(/i;
const OTHER_KEYWORDS = new Set([
  "infinite", // animation-iteration-count
  "normal",
  "reverse",
  "alternate",
  "alternate-reverse", // animation-direction
  "none",
  "forwards",
  "backwards",
  "both", // animation-fill-mode
  "running",
  "paused", // animation-play-state
]);

function isKnownNonNameToken(token) {
  const t = token.toLowerCase();
  return (
    TIME_RE.test(t) ||
    NUMBER_RE.test(t) ||
    EASING_KEYWORDS.has(t) ||
    EASING_FN_RE.test(t) ||
    OTHER_KEYWORDS.has(t)
  );
}

/** The one token in a `transition`/`animation` shorthand group that is not
 *  a recognizable timing/keyword token — i.e. the property or keyframes
 *  name, wherever it sits among the other tokens. `null` when elimination
 *  does not land on exactly one candidate (see the docstring's shorthand
 *  section for what that means downstream). */
function pickNameToken(tokens) {
  const candidates = tokens.filter((t) => t.length > 0 && !isKnownNonNameToken(t));
  return candidates.length === 1 ? candidates[0].toLowerCase() : null;
}

/** Find the body of the `{ … }` immediately starting at `openBrace` (index
 *  of the `{`), tracking nesting depth. Returns `{ body, endIndex }` where
 *  `endIndex` is the index just past the matching `}`. */
function readBraceBody(css, openBrace) {
  let depth = 1;
  let j = openBrace + 1;
  for (; j < css.length && depth > 0; j++) {
    if (css[j] === "{") depth++;
    else if (css[j] === "}") depth--;
  }
  return { body: css.slice(openBrace + 1, j - 1), endIndex: j };
}

/**
 * Walk `css` top-to-bottom collecting `{ selector, body }` rules, including
 * one level into `@media` blocks (matching this project's usage) and
 * skipping `@keyframes` blocks entirely (their "selectors" are keyframe
 * percentages, not elements, so they cannot themselves be `.row`;
 * `extractKeyframeProps` handles those separately).
 */
function extractRules(css) {
  const rules = [];
  let i = 0;
  while (i < css.length) {
    const open = css.indexOf("{", i);
    if (open === -1) break;
    const header = css.slice(i, open).trim();
    const { body, endIndex } = readBraceBody(css, open);

    if (header.startsWith("@keyframes")) {
      // Keyframe bodies are not element rules; skip entirely.
    } else if (header.startsWith("@media")) {
      rules.push(...extractRules(body));
    } else if (header.startsWith("@")) {
      // Other at-rules (none currently in this project's stylesheets) —
      // recurse in case they nest rules, harmless if they don't.
      rules.push(...extractRules(body));
    } else if (header.length > 0) {
      rules.push({ selector: header, body });
    }

    i = endIndex;
  }
  return rules;
}

/** Every property name declared anywhere inside a declaration block —
 *  tolerant of a missing trailing `;` on the last declaration in the block
 *  (a real CSS parser accepts that; requiring `;` for every declaration
 *  would silently skip the last one, which is the most common place to
 *  drop it), **and** of the block containing nested `{ … }` stops (a
 *  `@keyframes` body is `from { … } to { … }`, not one flat declaration
 *  list) — `[^;{}]+` stops the value at whichever of `;`, `{`, or `}`
 *  comes first, so a stop boundary can terminate a declaration exactly
 *  like a semicolon does, instead of a greedy `[^;]+` swallowing past it
 *  into the next stop and losing every declaration after the first. */
function declaredProperties(body) {
  const declRe = /([a-z-]+)\s*:\s*[^;{}]+(?:[;}]|$)/gi;
  const props = [];
  let m;
  while ((m = declRe.exec(body))) {
    props.push(m[1].toLowerCase());
  }
  return props;
}

/**
 * Map every `@keyframes <name> { … }` across **all** of `cssByFile`'s
 * values to the set of CSS properties it animates, by scanning the entire
 * keyframes body for `prop: value` pairs regardless of which percentage
 * stop they're under — sufficient here because the only question asked of
 * this map is "does this keyframes touch an inherited property at any
 * stage", not "when". Built once, globally, in `main` — not per file —
 * because an `animation` in one stylesheet may reference a `@keyframes`
 * defined in another (see the top-of-file docstring for why, and for the
 * union-on-collision choice).
 */
function extractKeyframeProps(cssByFile) {
  const map = new Map();
  const headerRe = /@keyframes\s+([a-z0-9_-]+)\s*\{/gi;
  for (const css of cssByFile.values()) {
    headerRe.lastIndex = 0;
    let m;
    while ((m = headerRe.exec(css))) {
      const name = m[1].toLowerCase();
      const openBrace = m.index + m[0].length - 1;
      const { body, endIndex } = readBraceBody(css, openBrace);
      const props = declaredProperties(body);
      const existing = map.get(name);
      if (existing) {
        for (const p of props) existing.add(p);
      } else {
        map.set(name, new Set(props));
      }
      headerRe.lastIndex = endIndex;
    }
  }
  return map;
}

/**
 * Declared motion for one rule body, split into:
 *  - `motionNames`: one label per motion declaration — the resolved
 *    property/keyframes name where `pickNameToken` found exactly one
 *    candidate, or the generic `transition`/`animation` label when it
 *    could not (see the docstring's shorthand section) — used to report
 *    *that* a rule has motion, and what to call it.
 *  - `animatedProps`: the concrete CSS properties actually animated, with
 *    `animation`/`animation-name` resolved through `keyframeProps` — used
 *    to test *which* properties move, e.g. against `INHERITED_PROPS`. An
 *    unresolved shorthand name contributes nothing here (nothing to look
 *    up), which is exactly the documented blind spot.
 * Pure-timing longhands (see `TIMING_ONLY_PROPS`) are excluded from both.
 */
function motionDeclarations(body, keyframeProps) {
  const declRe = /([a-z-]+)\s*:\s*([^;{}]+?)\s*(?:[;}]|$)/gi;
  const motionNames = [];
  const animatedProps = new Set();
  let m;
  while ((m = declRe.exec(body))) {
    const prop = m[1].toLowerCase();
    const value = m[2].trim();
    if (TIMING_ONLY_PROPS.has(prop)) continue;
    if (!MOTION_PROPS.has(prop)) continue;
    if (value === "none") continue;

    if (prop === "transition") {
      // One or more `property duration curve` groups, comma-separated,
      // each order-flexible — see `pickNameToken`.
      for (const group of value.split(",")) {
        const tokens = group.trim().split(/\s+/).filter(Boolean);
        if (tokens.length === 0) continue;
        const name = pickNameToken(tokens);
        if (name) {
          motionNames.push(name);
          animatedProps.add(name);
        } else {
          motionNames.push("transition");
        }
      }
    } else if (prop === "transition-property") {
      for (const p of value.split(",")) {
        const name = p.trim().toLowerCase();
        if (!name) continue;
        motionNames.push(name);
        animatedProps.add(name);
      }
    } else if (prop === "animation") {
      // One or more `name duration timing-function iteration-count …`
      // groups, comma-separated (multiple animations on one element),
      // each order-flexible — see `pickNameToken`.
      for (const group of value.split(",")) {
        const tokens = group.trim().split(/\s+/).filter(Boolean);
        if (tokens.length === 0) continue;
        const name = pickNameToken(tokens);
        if (name) {
          motionNames.push(name);
          for (const p of keyframeProps.get(name) ?? []) animatedProps.add(p);
        } else {
          motionNames.push("animation");
        }
      }
    } else if (prop === "animation-name") {
      for (const n of value.split(",")) {
        const name = n.trim().toLowerCase();
        if (!name) continue;
        motionNames.push(name);
        for (const p of keyframeProps.get(name) ?? []) animatedProps.add(p);
      }
    }
  }
  return { motionNames, animatedProps };
}

/** `.row` reached as a whole class token: `.row` itself, or `.row`
 *  immediately followed by a BEM modifier/element suffix (`--selected`,
 *  `__name`), a pseudo-class/element, a combinator, a comma, or the end of
 *  the selector. `(?![a-z0-9])` (not `[^a-z0-9_-]`) is what makes
 *  `.row--selected` / `.row__name` match: both `-` and `_` are valid BEM
 *  separators immediately after `row`, so they cannot be excluded
 *  characters, only the *absence* of another alphanumeric can end the
 *  token — which also correctly rejects `.rowdy` (row directly followed by
 *  another letter is a different, longer class name). */
function touchesRow(selector) {
  return /\.row(?![a-z0-9])/i.test(selector);
}

/** A universal selector that reaches every row: either fully bare (no
 *  ancestor prefix at all, so it matches every element in the document —
 *  `*`, `*::before`), or scoped behind one of `.row`'s ancestors
 *  (`.panel *`, `.app *`, `.panel__rows > *`). */
function universalReachesRow(selector) {
  if (/^\*(::?[a-z-]+(\([^)]*\))?)?$/i.test(selector)) return true;
  for (const token of ANCESTOR_SELECTORS) {
    const idx = selector.indexOf(token);
    if (idx === -1) continue;
    const rest = selector.slice(idx + token.length);
    if (/(^|[\s>+~])\*/.test(rest)) return true;
  }
  return false;
}

/** A selector that reaches *inside* one of the virtualized window's own
 *  containers via an explicit combinator in the same selector
 *  (`.panel__rows > div`, `.panel__scroller .foo`) — as opposed to being
 *  the container itself (that's `PROTECTED_CONTAINERS.has(subjectOf(…))`
 *  in `checkFile`) or reaching it through a bare universal selector
 *  (that's `universalReachesRow`, which already covers `.panel__rows *`).
 *  Requires a real combinator after the token (optionally through
 *  attribute/pseudo-class suffixes still on the same compound) followed by
 *  at least one more character, so `.panel__rowsFoo` (a different, longer
 *  class) and `.panel__rows:hover` (still *the container itself*, not a
 *  descendant) do not match. */
function descendantOfProtectedContainer(selector) {
  for (const token of PROTECTED_CONTAINERS) {
    const idx = selector.indexOf(token);
    if (idx === -1) continue;
    const rest = selector.slice(idx + token.length);
    if (/^(?:\[[^\]]*\]|:[a-z-]+(\([^)]*\))?)*[\s>+~]+\S/i.test(rest)) return true;
  }
  return false;
}

/** The rightmost compound selector — the actual "subject" this rule
 *  styles — stripped of attribute selectors, pseudo-classes, and
 *  pseudo-elements down to its bare tag/id/class tokens, so
 *  `.pane[data-active="true"]` compares equal to `.pane` and
 *  `body::before` compares equal to `body`. Selector lists are split into
 *  parts by the caller before this runs, so "selector" here is always a
 *  single comma-free selector. */
function subjectOf(selector) {
  const compounds = selector.trim().split(/[\s>+~]+/);
  const last = compounds[compounds.length - 1] ?? "";
  return last
    .replace(/\[[^\]]*\]/g, "")
    .replace(/::?[a-z-]+(\([^)]*\))?/gi, "")
    .trim();
}

function checkFile(path, css, keyframeProps) {
  const rules = extractRules(css);
  const violations = [];

  for (const { selector, body } of rules) {
    const { motionNames, animatedProps } = motionDeclarations(body, keyframeProps);
    if (motionNames.length === 0) continue;
    const label = motionNames.join("/");

    for (const part of selector.split(",")) {
      const sel = part.trim();
      if (!sel) continue;

      if (touchesRow(sel)) {
        violations.push(`"${sel}" declares ${label} and names .row directly`);
        continue;
      }
      if (universalReachesRow(sel)) {
        violations.push(`"${sel}" declares ${label} and reaches every row via a universal selector`);
        continue;
      }
      const subject = subjectOf(sel);
      if (PROTECTED_CONTAINERS.has(subject)) {
        violations.push(`"${sel}" declares ${label} directly on virtualized-window container "${subject}"`);
        continue;
      }
      if (descendantOfProtectedContainer(sel)) {
        violations.push(`"${sel}" declares ${label} inside a virtualized-window container`);
        continue;
      }
      if (ANCESTOR_SELECTORS.has(subject)) {
        const inheritedHit = [...animatedProps].find((p) => INHERITED_PROPS.has(p));
        if (inheritedHit) {
          violations.push(
            `"${sel}" animates inherited property "${inheritedHit}" on .row ancestor "${subject}"`,
          );
        }
      }
    }
  }

  return { rulesScanned: rules.length, violations };
}

function main() {
  // Strip comments once per file, up front: a `/* ... */` ahead of a real
  // declaration has no terminating `;`/`}` of its own within the comment
  // text, so leaving comments in would let the greedy declaration regexes
  // swallow the comment *and* the declaration that follows it into one
  // bogus, ignored match — hiding exactly the motion this script exists to
  // catch. Read once, reused both for the global keyframes pass and for
  // each file's own rule scan.
  const cssByFile = new Map(
    STYLE_FILES.map((file) => [file, readFileSync(file, "utf8").replace(/\/\*[\s\S]*?\*\//g, "")]),
  );

  const keyframeProps = extractKeyframeProps(cssByFile);

  let totalRules = 0;
  const allViolations = [];

  for (const file of STYLE_FILES) {
    const { rulesScanned, violations } = checkFile(file, cssByFile.get(file), keyframeProps);
    totalRules += rulesScanned;
    for (const v of violations) allViolations.push(`  ${file}: ${v}`);
  }

  if (allViolations.length > 0) {
    console.error(
      `${allViolations.length} row-motion violation(s) found (${totalRules} rules scanned):\n${allViolations.join("\n")}`,
    );
    process.exitCode = 1;
    return;
  }

  console.log(`row-motion check: PASS  (${totalRules} rules scanned, 0 reach .row)`);
}

main();
