/**
 * The accent means one thing: where the keyboard is, and what a search matched
 * (design decision 5 of appearance-customization). Pressed controls and
 * progress use `--action*`, notices use `--notice`. A new use of an accent
 * role has to be added to the reviewed list below on purpose.
 */
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const src = resolve(dirname(fileURLToPath(import.meta.url)), "..");

const ACCENT_USE = /var\(\s*--(?:accent|accent-hover|accent-ink|accent-edge|match-active-bg|match-active-text)(?![\w-])/;

/** Reviewed accent selectors, per stylesheet (path below `src`). */
const ALLOWED: Record<string, string[]> = {
  "styles/base.css": [
    // Keyboard focus.
    ":focus-visible",
    ".pane-separator:focus-visible",
    ".file-preview__input:focus-visible",
    ".file-preview__button:focus-visible",
    ".file-preview__check input:focus-visible",
    ".file-preview__scroller:focus-visible",
    ".viewer-overlay__icon-btn:focus-visible",
    ".palette-overlay__close:focus-visible",
    ".palette-overlay__clear:focus-visible",
    ".settings-overlay .shell-overlay__list:focus-visible",
    ".appearance-theme-tiles:focus-visible",
    ".appearance-segmented:focus-visible",
    ".appearance-swatches:focus-visible",
    ".appearance-opacity__slider:focus-visible",
    ".vcs-card:focus-visible",
    ".vcs-card__setting:focus-visible",
    ".keymap-preset-tiles:focus-visible",
    ".keymap-commands__list:focus-visible",
    ".keymap-chip__btn:focus-visible",
    ".locations-menu [data-location-focus]:focus-visible",
    ".catalogue__row:focus-visible",
    ".mount-choice__option label:focus-within",
    ".git-changes__close-icon-btn:focus-visible",
    ".section-heading:focus-visible",
    // Active pane and tab.
    '.pane[data-active="true"] .tabstrip',
    ".pane:has(.quick-view-host > .quick-view--focused) .tabstrip",
    ".tabstrip__active-mark",
    ".tabstrip__active-dot",
    // Current row.
    ".palette-overlay__row.shell-overlay__row--active",
    ".palette-overlay__row.shell-overlay__row--active:hover",
    ".git-changes__row.shell-overlay__row--active",
    ".git-changes__row.shell-overlay__row--active:hover",
    ".git-changes__list:focus-visible .git-changes__row.shell-overlay__row--active",
    // Search matches.
    ".file-preview__match--active",
    ".palette-overlay__match",
    ".help-overlay__match",
    ".find-overlay__preview-text mark",
    ".find-overlay__hit-match",
    // Waiting for a key, resizing, and drop targets.
    ".keymap-commands--armed",
    ".job-panel__resize-handle:hover",
    ".job-panel__resize-handle:focus-visible",
    '.pane[data-drag-target="true"]',
    ".pane__drop-feedback",
    ".panel__drop-target",
    ".row--drop-target",
  ],
  "styles/modern.css": [
    ':root[data-background="modern"] .appearance-theme-tile__scene[data-theme="night-quickthorn"] .appearance-theme-tile__row--cursor',
    ':root[data-background="modern"][data-theme="light"]:not(:has(.quick-view--focused)) .pane[data-active="true"] .tabstrip__tab--active',
    ':root[data-background="modern"][data-theme="dark"]:not(:has(.quick-view--focused)) .pane[data-active="true"] .tabstrip__tab--active',
    ':root[data-background="modern"][data-theme="dark"]:not([data-cursor-style], :has(.quick-view--focused)) [data-active="true"] .row--cursor:where(:not(.row--selected, .row--git-ignored, [data-file-color])) .row__name',
    ':root[data-background="modern"][data-theme="night-quickthorn"]:not(:has(.quick-view--focused)) .pane[data-active="true"] .tabstrip__tab--active',
    ':root[data-background="modern"][data-theme="night-quickthorn"]:not([data-cursor-style], :has(.quick-view--focused)) [data-active="true"] .row--cursor:not(.row--selected)',
  ],
  "styles/commandDock.css": [".command-dock [tabindex]:focus-visible"],
  "styles/iconSettings.css": [".icon-settings :is(button,input,summary,select):focus-visible"],
  "overlays/comparison.css": [
    ".sync-overlay .sync-tabs button:focus-visible",
    ".sync-file:focus-visible",
    ".sync-choice:focus-within",
  ],
  "overlays/managed-settings.css": [
    ".managed-section__title:focus-visible",
    ".managed-settings :is(summary, input, button, [tabindex]):focus-visible",
  ],
};

function filesUnder(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    return entry.isDirectory() ? filesUnder(path) : [path];
  });
}

/** Split a selector list on the commas that are not inside `()` or `[]`. */
function splitSelectors(list: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i <= list.length; i++) {
    const ch = list[i];
    if (ch === "(" || ch === "[") depth++;
    else if (ch === ")" || ch === "]") depth--;
    else if (i === list.length || (ch === "," && depth === 0)) {
      out.push(list.slice(start, i).replace(/\s+/g, " ").trim());
      start = i + 1;
    }
  }
  return out;
}

/** A rule's body without the rules nested in it, which are read on their own. */
function ownDeclarations(body: string): string {
  let own = body;
  for (let before = ""; before !== own; ) {
    before = own;
    own = own.replace(/[^{};]*\{[^{}]*\}/g, "");
  }
  return own;
}

/** Every selector (at any nesting) whose own declarations use an accent role. */
function accentSelectors(css: string): string[] {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "");
  const out: string[] = [];
  const open: { prelude: string; bodyStart: number }[] = [];
  let preludeStart = 0;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === "{") {
      open.push({ prelude: text.slice(preludeStart, i).trim(), bodyStart: i + 1 });
      preludeStart = i + 1;
    } else if (ch === "}") {
      const rule = open.pop();
      const body = rule ? ownDeclarations(text.slice(rule.bodyStart, i)) : "";
      if (rule && ACCENT_USE.test(body)) out.push(...splitSelectors(rule.prelude));
      preludeStart = i + 1;
    } else if (ch === ";") {
      preludeStart = i + 1;
    }
  }
  return out;
}

const files = filesUnder(src).map((path) => ({ path, name: relative(src, path).replaceAll("\\", "/") }));

describe("the accent marks only keyboard position and search matches", () => {
  const used = files
    .filter(({ name }) => name.endsWith(".css") && name !== "styles/tokens.css")
    .flatMap(({ path, name }) => accentSelectors(readFileSync(path, "utf8")).map((s) => `${name}: ${s}`));
  const allowed = Object.entries(ALLOWED).flatMap(([name, list]) => list.map((s) => `${name}: ${s}`));

  it("uses accent roles in no selector outside the reviewed list", () => {
    expect([...new Set(used)].filter((entry) => !allowed.includes(entry))).toEqual([]);
  });

  it("lists no selector that no longer uses the accent", () => {
    expect(allowed.filter((entry) => !used.includes(entry))).toEqual([]);
  });

  it("keeps action fills independent of the user accent in every palette", () => {
    const tokens = readFileSync(join(src, "styles/tokens.css"), "utf8");
    const fills = tokens.match(/--action-fill:[^;]+;/g) ?? [];
    expect(fills.length).toBeGreaterThan(0);
    for (const fill of fills) expect(fill).toMatch(/^--action-fill: (?:oklch\(|var\(--action\))/);
  });

  it("reads a rule that has rules nested in it", () => {
    const css = "@media print { .a { color: var(--accent); & svg { fill: red; } } .b { color: red; } }";
    expect(accentSelectors(css)).toEqual([".a"]);
  });

  it("uses no accent role from TypeScript", () => {
    const offenders = files
      .filter(({ name }) => /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name))
      .filter(({ path }) => ACCENT_USE.test(readFileSync(path, "utf8")))
      .map(({ name }) => name);
    expect(offenders).toEqual([]);
  });
});
