/**
 * V2-d identity exploration — mockup generator.
 *
 * Successor to `design/signature-theme/build.mjs` (which compared palettes
 * only). This one renders FULL identity candidates onto a replica of the
 * current V2-b desktop shell: tab strip, panel chrome (provider icon,
 * breadcrumbs, drive menu), quick-filter bar, sortable column headers,
 * three-column rows, fn-bar, queue strip, status bar.
 *
 * Per candidate it emits:
 *   <slug>.html          — the shell, with dark/light and icon-set switchers
 *   <slug>-density.html  — compact / default / comfortable row grids
 *   <slug>-motion.html   — the candidate's motion language, replayable
 * Plus:
 *   icons.html           — Lucide vs Phosphor vs Tabler vs hand-drawn vs
 *                          hybrid, at the real sizes, in every palette
 *   index.html           — the picker
 *
 * Every candidate variant is contrast-validated (same math and thresholds
 * as the shipped CI gate) BEFORE any page is written; a failing candidate
 * aborts the build. Motion uses only the shipped 80/160/200ms tokens and
 * never touches `.row` — the same rules the product is gated on.
 *
 * Run: node design/identity/build.mjs
 */
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { validateCandidates } from "./check-candidates.mjs";
import { CANDIDATES } from "./candidates.mjs";

const here = dirname(fileURLToPath(import.meta.url));

// ---------------------------------------------------------------------------
// Candidates. Each variant re-picks EVERY colour role tokens.css names
// (checked by check-candidates.mjs); var() references resolve within the
// variant exactly like the CSS custom-property cascade.
// ---------------------------------------------------------------------------



// ---------------------------------------------------------------------------
// Icons: loaded from icons/<set>/<role>.svg, normalized for inline use.
// ---------------------------------------------------------------------------

const ICON_SETS = ["hand-drawn", "lucide", "phosphor", "tabler"];
const ICON_ROLES = [
  "dir", "file", "symlink",
  "prov-unknown", "prov-system", "prov-local", "prov-network",
  "prov-sftp", "prov-archive", "prov-virtual",
  "warning", "close", "empty",
];
const SET_LICENSES = {
  "hand-drawn": "project-owned (shipped Quickthorn glyphs)",
  lucide: "ISC — lucide-static@0.542.0",
  phosphor: "MIT — @phosphor-icons/core@2.1.1 (regular)",
  tabler: "MIT — @tabler/icons@3.34.0 (outline)",
};

function loadIcon(set, role) {
  let src = readFileSync(join(here, "icons", set, `${role}.svg`), "utf8");
  src = src.replace(/<!--[\s\S]*?-->/g, "").replace(/<\?xml[\s\S]*?\?>/g, "").trim();
  const rootMatch = /<svg\b([\s\S]*?)>/.exec(src);
  if (!rootMatch) throw new Error(`no <svg> root in icons/${set}/${role}.svg`);
  const inner = src.slice(rootMatch.index + rootMatch[0].length, src.lastIndexOf("</svg>")).trim();
  const attrs = {};
  const attrRe = /([a-zA-Z_:][-a-zA-Z0-9_:.]*)="([^"]*)"/g;
  let m;
  while ((m = attrRe.exec(rootMatch[1]))) attrs[m[1]] = m[2];
  for (const drop of ["xmlns", "width", "height", "class"]) delete attrs[drop];
  const attrStr = Object.entries(attrs).map(([k, v]) => `${k}="${v}"`).join(" ");
  return { attrStr, inner };
}

const ICONS = {};
for (const set of ICON_SETS) {
  ICONS[set] = {};
  for (const role of ICON_ROLES) ICONS[set][role] = loadIcon(set, role);
}

function iconSvg(set, role, cls) {
  const { attrStr, inner } = ICONS[set][role];
  return `<svg class="${cls}" ${attrStr} aria-hidden="true">${inner}</svg>`;
}

/** One icon slot carrying all four sets; CSS shows the active one. */
function iconSlot(role, cls) {
  return ICON_SETS.map((set) =>
    iconSvg(set, role, `${cls} icon-for icon-for--${set}`),
  ).join("");
}

// ---------------------------------------------------------------------------
// Fake listing data (the Quickthorn repo root, same fixture as signature-theme).
// ---------------------------------------------------------------------------

const ENTRIES = [
  { name: ".claude", kind: "dir", hidden: true, modified: "2026-08-02 09:12" },
  { name: ".forge", kind: "dir", hidden: true, modified: "2026-08-13 15:22" },
  { name: ".git", kind: "dir", hidden: true, modified: "2026-08-13 16:01" },
  { name: ".github", kind: "dir", hidden: true, modified: "2026-07-30 18:40" },
  { name: "apps", kind: "dir", selected: true, modified: "2026-08-13 14:57" },
  { name: "crates", kind: "dir", selected: true, modified: "2026-08-12 11:03" },
  { name: "design", kind: "dir", selected: true, cursor: true, modified: "2026-08-13 16:05" },
  { name: "docs", kind: "dir", modified: "2026-08-11 10:26" },
  { name: "fixtures", kind: "dir", modified: "2026-07-22 08:14" },
  { name: "latest", kind: "symlink", modified: "2026-08-09 21:47" },
  { name: "openspec", kind: "dir", modified: "2026-08-13 16:04" },
  { name: "scripts", kind: "dir", modified: "2026-08-05 13:31" },
  { name: "spikes", kind: "dir", modified: "2026-06-28 17:09" },
  { name: "target", kind: "dir", modified: "2026-08-13 15:59" },
  { name: ".gitattributes", kind: "file", size: "243 B", hidden: true, modified: "2026-05-14 12:00" },
  { name: ".gitignore", kind: "file", size: "1.5 KB", hidden: true, modified: "2026-07-19 09:55" },
  { name: "AGENTS.md", kind: "file", size: "16 KB", modified: "2026-08-08 10:12" },
  { name: "Cargo.lock", kind: "file", size: "175 KB", modified: "2026-08-13 14:57" },
  { name: "Cargo.toml", kind: "file", size: "1.1 KB", modified: "2026-08-06 16:20" },
  { name: "CLAUDE.md", kind: "file", size: "590 B", modified: "2026-08-01 08:30" },
  { name: "clippy.toml", kind: "file", size: "191 B", modified: "2026-06-02 11:11" },
  { name: "rust-toolchain.toml", kind: "file", size: "33 B", modified: "2026-05-14 12:00" },
];

const FNBAR = [
  ["F3", "View"], ["F4", "Edit"], ["F5", "Copy"], ["F6", "Move"],
  ["F7", "New Folder"], ["F8", "Delete"], ["F9", "Terminal"],
  ["Alt+F7", "Find Files"], ["Ctrl+P", "Command Palette"],
];

const PROVIDERS = [
  ["prov-system", "System"], ["prov-local", "Local"], ["prov-network", "Network"],
  ["prov-sftp", "nas-backup (SFTP)"], ["prov-archive", "release.tar.zst"],
  ["prov-virtual", "Find results"], ["prov-unknown", "Unknown"],
];

// ---------------------------------------------------------------------------
// Shared markup builders
// ---------------------------------------------------------------------------

function row(entry) {
  const classes = ["row", `row--${entry.kind}`,
    entry.selected ? "row--selected" : "",
    entry.cursor ? "row--cursor" : "",
    entry.hidden ? "row--hidden" : "",
  ].filter(Boolean).join(" ");
  const size = entry.kind === "file" ? entry.size : "—";
  return `<div class="${classes}"><span class="row__name-cell">${iconSlot(entry.kind === "symlink" ? "symlink" : entry.kind, "row__icon")}<span class="row__name">${entry.name}</span></span><span class="row__size">${size}</span><span class="row__modified">${entry.modified}</span></div>`;
}

function fnbarMarkup() {
  const buttons = FNBAR.map(
    ([cap, label]) =>
      `<button type="button" class="fnbar__button"><span class="fnbar__cap" aria-hidden="true">${cap}</span><span class="fnbar__label">${label}</span></button>`,
  ).join("");
  return `<footer class="fnbar">${buttons}<span class="fnbar__spacer" aria-hidden="true"></span><button type="button" class="fnbar__button"><span class="fnbar__cap" aria-hidden="true">≡</span><span class="fnbar__label">Menu</span></button></footer>`;
}

function tabstrip(active) {
  const tab = (label, isActive) =>
    `<span class="tabstrip__tab${isActive ? " tabstrip__tab--active" : ""}"><span class="tabstrip__label">${label}</span><button type="button" class="tabstrip__close" aria-label="Close tab">${iconSlot("close", "tabstrip__close-icon")}</button></span>`;
  return `<nav class="tabstrip" aria-label="pane tabs">${tab("quickthorn", active)}${tab("openspec", false)}</nav>`;
}

function breadcrumbs() {
  const sep = `<span class="panel__breadcrumb-separator" aria-hidden="true">/</span>`;
  return `<span class="panel__breadcrumbs"><button type="button">home</button>${sep}<button type="button">irena</button>${sep}<button type="button">Projects</button>${sep}<button type="button" aria-current="location">quickthorn</button></span>`;
}

function paneMarkup(side, active, entries) {
  return `<section class="pane" data-active="${active}" data-side="${side}">
  ${tabstrip(active === "true")}
  <div class="panel">
    <div class="panel__chrome">
      <span class="panel__provider">${iconSlot("prov-local", "panel__provider-icon")}</span>
      ${breadcrumbs()}
      <span class="panel__chrome-spacer"></span>
      <button type="button" class="panel__drive-menu" aria-label="Locations">${iconSlot("prov-network", "panel__drive-menu-icon")}</button>
    </div>
    <div class="panel__filter"><label>Filter</label><input type="text" value="" placeholder="name contains…" /><span class="panel__filter-count">${entries.length} / ${entries.length}</span></div>
    <div class="panel__sort">
      <button type="button" class="panel__sort-button" aria-pressed="true">Name <span class="panel__sort-direction">↑</span></button>
      <button type="button" class="panel__sort-button" aria-pressed="false">Size <span class="panel__sort-direction"></span></button>
      <button type="button" class="panel__sort-button" aria-pressed="false">Modified <span class="panel__sort-direction"></span></button>
    </div>
    <div class="panel__scroller"><div class="panel__rows">
${entries.map(row).join("\n")}
    </div></div>
  </div>
</section>`;
}

function tokensCss(tokens, indent = "  ") {
  return Object.entries(tokens).map(([k, v]) => `${indent}--${k}: ${v};`).join("\n");
}

/** Static (non-colour) tokens — copied from the shipped tokens.css values. */
const STATIC_TOKENS = `
  --space-1: 0.25rem; --space-2: 0.5rem; --space-3: 0.75rem; --space-4: 1rem; --space-6: 1.5rem;
  --font-ui: system-ui, -apple-system, "Segoe UI", Roboto, Ubuntu, sans-serif;
  --font-mono: ui-monospace, "Cascadia Code", "Source Code Pro", Menlo, monospace;
  --text-xs: 0.75rem; --text-sm: 0.8125rem; --text-base: 0.875rem;
  --row-height: 22px; --row-padding-x: var(--space-2); --row-icon: 14px;
  --radius-sm: 4px; --radius-md: 6px;
  --motion-fast: 80ms; --motion-med: 160ms; --motion-slow: 200ms;
  --panel-columns: minmax(0, 1fr) minmax(5rem, auto) minmax(8.5rem, auto);`;

/** The shell CSS: a faithful reduction of base.css for the chrome the mockups show. */
function shellCss(candidate) {
  return `
    :root {
${tokensCss(candidate.variants.dark, "      ")}
${STATIC_TOKENS}
      --ease-out: ${candidate.motion.ease};
      color-scheme: dark;
    }
    :root[data-variant="light"] {
${tokensCss(candidate.variants.light, "      ")}
      color-scheme: light;
    }
    *, *::before, *::after { box-sizing: border-box; }
    html, body { height: 100%; margin: 0; }
    body {
      background: var(--surface-base); color: var(--text-primary);
      font-family: var(--font-ui); font-size: var(--text-base); line-height: 1.2;
      user-select: none; overflow: hidden;
    }
    button { font: inherit; }

    /* icon-set switching: one slot carries all four sets, CSS shows one */
    .icon-for { display: none; }
    ${ICON_SETS.map((s) => `:root[data-iconset="${s}"] .icon-for--${s} { display: inline-block; }`).join("\n    ")}

    /* ---- mockup switchboard (not product chrome) ---- */
    .switchboard {
      position: fixed; top: 8px; left: 50%; transform: translateX(-50%); z-index: 20;
      display: flex; align-items: center; gap: var(--space-2);
      padding: var(--space-1) var(--space-2); border-radius: 999px;
      border: 1px solid var(--border-strong); background: var(--surface-raised);
      font-size: var(--text-xs); box-shadow: 0 2px 12px var(--scrim);
    }
    .switchboard__tag { font-weight: 600; color: var(--accent); padding: 0 var(--space-2); }
    .switchboard button {
      padding: 2px var(--space-2); border: 1px solid transparent; border-radius: 999px;
      background: transparent; color: var(--text-secondary); cursor: pointer;
    }
    .switchboard button[aria-pressed="true"] { color: var(--accent-ink); background: var(--accent); }
    .switchboard button:not([aria-pressed="true"]):hover { color: var(--text-primary); background: var(--row-hover); }
    .switchboard__sep { width: 1px; align-self: stretch; background: var(--border-subtle); }

    /* ---- app shell ---- */
    .app { display: grid; grid-template-rows: 1fr auto auto auto; height: 100%; }
    .panes { display: grid; grid-template-columns: 1fr 1fr; gap: 1px; background: var(--border-subtle); min-height: 0; }
    .pane { display: flex; flex-direction: column; background: var(--surface-base); min-height: 0; min-width: 0; }

    .tabstrip { display: flex; gap: 2px; padding: var(--space-1) var(--space-2) 0; background: var(--surface-sunken); }
    .tabstrip__tab {
      display: inline-flex; align-items: center; gap: var(--space-1);
      padding: var(--space-1) var(--space-2) var(--space-1) var(--space-3);
      border-radius: var(--radius-md) var(--radius-md) 0 0;
      color: var(--text-secondary); font-size: var(--text-sm); white-space: nowrap;
    }
    .tabstrip__tab--active { background: var(--surface-raised); color: var(--text-primary); box-shadow: inset 0 2px 0 var(--accent); }
    .tabstrip__close {
      display: inline-flex; padding: 1px; border: 0; border-radius: var(--radius-sm);
      background: transparent; color: var(--text-secondary); cursor: pointer;
    }
    .tabstrip__close:hover { color: var(--text-primary); background: var(--row-hover); }
    .tabstrip__close-icon { width: 10px; height: 10px; }

    .panel { display: flex; flex-direction: column; flex: 1; min-height: 0; }
    .panel__chrome {
      display: flex; align-items: center; gap: var(--space-2); min-width: 0;
      padding: var(--space-1) var(--space-2); border-bottom: 1px solid var(--border-subtle);
      background: var(--surface-raised);
      transition: border-color var(--motion-med) var(--ease-out);
    }
    .pane[data-active="true"] .panel__chrome { border-bottom-color: var(--accent); }
    .panel__provider { display: inline-flex; color: var(--text-secondary); }
    .panel__provider-icon, .panel__drive-menu-icon { width: var(--row-icon); height: var(--row-icon); }
    .panel__chrome-spacer { flex: 1; }
    .panel__drive-menu {
      display: inline-flex; padding: var(--space-1); border: 0; border-radius: var(--radius-sm);
      color: var(--text-secondary); background: transparent; cursor: pointer;
    }
    .panel__drive-menu:hover { color: var(--text-primary); background: var(--row-hover); }
    .panel__breadcrumbs { display: inline-flex; align-items: center; gap: var(--space-1); min-width: 0; overflow: hidden; font-size: var(--text-sm); }
    .panel__breadcrumb-separator { color: var(--text-secondary); }
    .panel__breadcrumbs button { border: 0; padding: 1px var(--space-1); border-radius: var(--radius-sm); color: var(--text-secondary); background: transparent; cursor: pointer; }
    .panel__breadcrumbs button:hover { color: var(--text-primary); background: var(--row-hover); }
    .panel__breadcrumbs button[aria-current="location"] { color: var(--text-primary); font-weight: 600; }

    .panel__filter {
      display: flex; align-items: center; gap: var(--space-2);
      padding: var(--space-1) var(--space-2); border-bottom: 1px solid var(--border-subtle);
      background: var(--surface-raised);
    }
    .panel__filter label { color: var(--text-secondary); font-size: var(--text-xs); }
    .panel__filter input {
      flex: 1; min-width: 0; padding: 2px var(--space-2);
      border: 1px solid var(--border-strong); border-radius: var(--radius-sm);
      background: var(--surface-base); color: var(--text-primary); font: inherit; font-size: var(--text-sm);
    }
    .panel__filter-count { color: var(--text-secondary); font-size: var(--text-xs); font-variant-numeric: tabular-nums; }

    .panel__sort { display: grid; grid-template-columns: var(--panel-columns); gap: var(--space-2); padding: 0 var(--row-padding-x); border-bottom: 1px solid var(--border-subtle); background: var(--surface-raised); }
    .panel__sort-button {
      display: flex; align-items: center; justify-content: space-between; gap: var(--space-2);
      min-width: 0; padding: var(--space-1) 0; border: 0;
      color: var(--text-secondary); background: transparent; text-align: left; font-size: var(--text-xs); cursor: pointer;
    }
    .panel__sort-button[aria-pressed="true"] { color: var(--text-primary); }
    .panel__sort-button:hover { color: var(--text-primary); }
    .panel__sort-direction { min-width: 1em; text-align: center; color: var(--accent); }

    .panel__scroller { flex: 1; min-height: 0; overflow-y: auto; scrollbar-width: thin; scrollbar-color: var(--scrollbar-thumb) transparent; }

    /* rows: NO transitions, NO animations — same rule the product is gated on */
    .row {
      display: grid; grid-template-columns: var(--panel-columns); align-items: center; gap: var(--space-2);
      height: var(--row-height); padding: 0 var(--row-padding-x);
      border-radius: var(--radius-sm); font-size: var(--text-sm); white-space: nowrap;
    }
    .row:not(.row--selected):hover { background: var(--row-hover); }
    .row__name-cell { display: flex; align-items: center; gap: var(--space-2); min-width: 0; }
    .row__icon { width: var(--row-icon); height: var(--row-icon); flex: 0 0 auto; color: var(--text-secondary); }
    .row__name { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
    .row__size, .row__modified { color: var(--text-secondary); font-variant-numeric: tabular-nums; }
    .row__size { text-align: right; }
    .row--dir .row__name { color: var(--entry-dir); font-weight: 500; }
    .row--dir .row__icon { color: var(--entry-dir); }
    .row--file .row__name { color: var(--entry-file); }
    .row--symlink .row__name, .row--symlink .row__icon { color: var(--entry-symlink); }
    .row--hidden { opacity: 0.6; }
    .row--selected { background: var(--selection-bg); }
    .row--selected .row__name, .row--selected .row__size, .row--selected .row__modified, .row--selected .row__icon { color: var(--selection-text); }
    .pane[data-active="false"] .row--selected { background: var(--selection-bg-inactive); }
    .pane[data-active="false"] .row--selected .row__name { color: var(--text-primary); }
    .pane[data-active="false"] .row--selected .row__size, .pane[data-active="false"] .row--selected .row__modified,
    .pane[data-active="false"] .row--selected .row__icon { color: var(--text-secondary); }
    .row--cursor { outline: 2px solid var(--cursor-outline); outline-offset: -2px; }
    .pane[data-active="false"] .row--cursor { outline-color: var(--cursor-outline-inactive); }

    .progress-strip {
      display: flex; align-items: center; gap: var(--space-3);
      padding: var(--space-2) var(--space-3); border-top: 1px solid var(--border-subtle);
      background: var(--surface-raised); color: var(--text-secondary); font-size: var(--text-xs);
    }
    .progress-strip__track { flex: 1; height: 4px; border-radius: 999px; background: var(--surface-sunken); overflow: hidden; }
    .progress-strip__bar { display: block; width: 38%; height: 100%; border-radius: 999px; background: var(--accent); }

    .fnbar {
      display: flex; align-items: stretch; gap: var(--space-1);
      padding: var(--space-1) var(--space-2); background: var(--surface-raised);
      border-top: 1px solid var(--border-subtle); font-size: var(--text-xs);
    }
    .fnbar__button {
      display: flex; align-items: center; gap: var(--space-2); min-width: 0;
      padding: var(--space-1) var(--space-2); border: 0; border-radius: var(--radius-sm);
      color: var(--text-secondary); background: transparent; cursor: pointer; white-space: nowrap;
      transition: background-color var(--motion-fast) var(--ease-out), color var(--motion-fast) var(--ease-out);
    }
    .fnbar__button:hover, .fnbar__button:focus-visible { color: var(--text-primary); background: var(--row-hover); }
    .fnbar__cap {
      min-width: 2.5em; padding: 0 var(--space-1);
      border: 1px solid var(--border-subtle); border-radius: var(--radius-sm);
      color: var(--text-primary); background: var(--surface-sunken); text-align: center;
    }
    .fnbar__label { overflow: hidden; text-overflow: ellipsis; }
    .fnbar__spacer { flex: 1; }

    .statusbar {
      display: flex; align-items: center; gap: var(--space-4);
      padding: var(--space-1) var(--space-3); background: var(--surface-sunken);
      border-top: 1px solid var(--border-subtle); font-size: var(--text-xs); color: var(--text-secondary);
    }
    .statusbar > span:first-child { font-weight: 600; letter-spacing: 0.02em; color: var(--text-primary); }

    @media (prefers-reduced-motion: reduce) {
      *, *::before, *::after { transition-duration: 0.01ms !important; animation-duration: 0.01ms !important; animation-iteration-count: 1 !important; }
    }`;
}

function switchboard(candidate, { iconsets = true } = {}) {
  const variantButtons = `
      <button type="button" data-set-variant="dark" aria-pressed="true">Dark</button>
      <button type="button" data-set-variant="light" aria-pressed="false">Light</button>`;
  const iconButtons = iconsets
    ? `<span class="switchboard__sep" aria-hidden="true"></span>
      <button type="button" data-set-iconset="hand-drawn" aria-pressed="true">Hand-drawn</button>
      <button type="button" data-set-iconset="lucide" aria-pressed="false">Lucide</button>
      <button type="button" data-set-iconset="phosphor" aria-pressed="false">Phosphor</button>
      <button type="button" data-set-iconset="tabler" aria-pressed="false">Tabler</button>`
    : "";
  return `<div class="switchboard" role="toolbar" aria-label="Mockup controls">
      <span class="switchboard__tag">${candidate.label}</span>
      <span class="switchboard__sep" aria-hidden="true"></span>${variantButtons}
      ${iconButtons}
    </div>`;
}

const SWITCHBOARD_JS = `
    const root = document.documentElement;
    function wire(attr, dataKey) {
      const buttons = document.querySelectorAll("[data-" + attr + "]");
      buttons.forEach((btn) => btn.addEventListener("click", () => {
        root.dataset[dataKey] = btn.getAttribute("data-" + attr);
        buttons.forEach((b) => b.setAttribute("aria-pressed", String(b === btn)));
      }));
    }
    wire("set-variant", "variant");
    wire("set-iconset", "iconset");`;

// ---------------------------------------------------------------------------
// Page: main shell
// ---------------------------------------------------------------------------

function shellPage(candidate) {
  const rightEntries = ENTRIES.map((e) => ({ ...e, selected: e.name === "docs", cursor: false }));
  return `<!doctype html>
<html lang="en" data-iconset="hand-drawn">
  <head>
    <meta charset="utf-8" />
    <title>Quickthorn — ${candidate.label}</title>
    <style>${shellCss(candidate)}
    </style>
  </head>
  <body>
    ${switchboard(candidate)}
    <div class="app">
      <div class="panes">
${paneMarkup("left", "true", ENTRIES)}
${paneMarkup("right", "false", rightEntries)}
      </div>
      <div class="progress-strip"><span class="progress-strip__track"><span class="progress-strip__bar"></span></span><span>Copying apps → /backup … 38% · 12 MB/s</span></div>
      ${fnbarMarkup()}
      <footer class="statusbar"><span>Quickthorn</span><span>3 selected · ${ENTRIES.length} entries</span><span>${candidate.tagline}</span></footer>
    </div>
    <script>${SWITCHBOARD_JS}
    </script>
  </body>
</html>
`;
}

// ---------------------------------------------------------------------------
// Page: density triptych
// ---------------------------------------------------------------------------

const DENSITIES = [
  { slug: "compact", label: "Compact", row: "18px", icon: "12px", font: "var(--text-xs)", note: "18px rows, 12px icons — a 44k-file NAS dump on one screen" },
  { slug: "default", label: "Default", row: "22px", icon: "14px", font: "var(--text-sm)", note: "22px rows, 14px icons — what ships today" },
  { slug: "comfortable", label: "Comfortable", row: "26px", icon: "16px", font: "var(--text-base)", note: "26px rows, 16px icons — touchpads, presentations, tired eyes" },
];

function densityPage(candidate) {
  const columns = DENSITIES.map((d) => `
      <section class="density density--${d.slug}">
        <header class="density__head"><strong>${d.label}</strong><span>${d.note}</span></header>
        <div class="panel__sort">
          <button type="button" class="panel__sort-button" aria-pressed="true">Name <span class="panel__sort-direction">↑</span></button>
          <button type="button" class="panel__sort-button" aria-pressed="false">Size</button>
          <button type="button" class="panel__sort-button" aria-pressed="false">Modified</button>
        </div>
        <div class="panel__scroller"><div class="panel__rows">
${ENTRIES.slice(0, 18).map(row).join("\n")}
        </div></div>
      </section>`).join("\n");
  return `<!doctype html>
<html lang="en" data-iconset="hand-drawn">
  <head>
    <meta charset="utf-8" />
    <title>Quickthorn — ${candidate.label} — density</title>
    <style>${shellCss(candidate)}
    .density-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: var(--space-4); height: 100%; padding: 56px var(--space-4) var(--space-4); }
    .density { display: flex; flex-direction: column; min-height: 0; border: 1px solid var(--border-subtle); border-radius: var(--radius-md); background: var(--surface-base); overflow: hidden; }
    .density__head { display: flex; flex-direction: column; gap: 2px; padding: var(--space-2) var(--space-3); border-bottom: 1px solid var(--border-subtle); background: var(--surface-raised); font-size: var(--text-xs); color: var(--text-secondary); }
    .density__head strong { color: var(--text-primary); font-size: var(--text-sm); }
    .density--compact { --row-height: 18px; --row-icon: 12px; }
    .density--compact .row { font-size: var(--text-xs); }
    .density--default { --row-height: 22px; --row-icon: 14px; }
    .density--comfortable { --row-height: 26px; --row-icon: 16px; --row-padding-x: var(--space-3); }
    .density--comfortable .row { font-size: var(--text-base); }
    </style>
  </head>
  <body>
    ${switchboard(candidate)}
    <div class="density-grid">
${columns}
    </div>
    <script>${SWITCHBOARD_JS}
    </script>
  </body>
</html>
`;
}

// ---------------------------------------------------------------------------
// Page: motion demo
// ---------------------------------------------------------------------------

function motionPage(candidate) {
  const m = candidate.motion;
  const extraSection =
    m.extra === "underline"
      ? `
      <section class="demo">
        <h2>Active-tab underline</h2>
        <p>Click a tab: the accent underline slides at <code>--motion-med</code>. The one indulgence.</p>
        <div class="tabstrip demo-tabs" style="position: relative;">
          <span class="tabstrip__tab tabstrip__tab--active demo-tab" data-tab="0"><span class="tabstrip__label">quickthorn</span></span>
          <span class="tabstrip__tab demo-tab" data-tab="1"><span class="tabstrip__label">openspec</span></span>
          <span class="tabstrip__tab demo-tab" data-tab="2"><span class="tabstrip__label">design</span></span>
          <span class="demo-underline" aria-hidden="true"></span>
        </div>
      </section>`
      : m.extra === "glow"
        ? `
      <section class="demo">
        <h2>Focus glow</h2>
        <p>Tab through the buttons: keyboard focus glows in with <code>--focus-ring</code> at <code>--motion-med</code> instead of snapping.</p>
        <div class="fnbar demo-glow-bar">
          <button type="button" class="fnbar__button glow"><span class="fnbar__cap">F5</span><span class="fnbar__label">Copy</span></button>
          <button type="button" class="fnbar__button glow"><span class="fnbar__cap">F6</span><span class="fnbar__label">Move</span></button>
          <button type="button" class="fnbar__button glow"><span class="fnbar__cap">F8</span><span class="fnbar__label">Delete</span></button>
        </div>
      </section>`
        : "";
  return `<!doctype html>
<html lang="en" data-iconset="hand-drawn">
  <head>
    <meta charset="utf-8" />
    <title>Quickthorn — ${candidate.label} — motion</title>
    <style>${shellCss(candidate)}
    body { overflow: auto; }
    .motion-doc { max-width: 720px; margin: 0 auto; padding: 64px var(--space-4) var(--space-6); display: flex; flex-direction: column; gap: var(--space-6); }
    .demo { border: 1px solid var(--border-subtle); border-radius: var(--radius-md); background: var(--surface-raised); padding: var(--space-4); }
    .demo h2 { margin: 0 0 var(--space-2); font-size: var(--text-base); }
    .demo p { margin: 0 0 var(--space-3); color: var(--text-secondary); font-size: var(--text-sm); }
    .demo code { font-family: var(--font-mono); color: var(--accent); }
    .demo-btn {
      padding: var(--space-1) var(--space-3); border: 1px solid var(--border-strong); border-radius: var(--radius-sm);
      background: var(--surface-sunken); color: var(--text-primary); cursor: pointer;
      transition: background-color var(--motion-fast) var(--ease-out);
    }
    .demo-btn:hover { background: var(--row-hover); }

    /* chrome-entrance: the shipped keyframes, this candidate's easing */
    @keyframes chrome-entrance {
      from { opacity: 0; transform: translateY(${m.entranceY}); }
      to { opacity: 1; transform: translateY(0); }
    }
    .entrance-card {
      margin-top: var(--space-3); padding: var(--space-4); text-align: center;
      border: 1px solid var(--border-subtle); border-radius: var(--radius-md); background: var(--surface-base);
      color: var(--text-secondary); font-size: var(--text-sm);
    }
    .entrance-card.play { animation: chrome-entrance var(--motion-slow) var(--ease-out); }
    .entrance-card .empty-icon { width: 28px; height: 28px; color: var(--text-secondary); }

    /* overlay open/close at --motion-med */
    .demo-overlay {
      margin-top: var(--space-3); width: max-content; padding: var(--space-1);
      border: 1px solid var(--border-strong); border-radius: var(--radius-md);
      background: var(--surface-raised); box-shadow: 0 4px 16px var(--scrim); font-size: var(--text-sm);
      opacity: 0; transform: translateY(${m.entranceY}); pointer-events: none;
      transition: opacity var(--motion-med) var(--ease-out), transform var(--motion-med) var(--ease-out);
    }
    .demo-overlay.open { opacity: 1; transform: translateY(0); pointer-events: auto; }
    .demo-overlay button { display: flex; justify-content: space-between; gap: var(--space-4); width: 100%; padding: var(--space-1) var(--space-2); border: 0; border-radius: var(--radius-sm); background: transparent; color: var(--text-primary); cursor: pointer; }
    .demo-overlay button:hover { background: var(--row-hover); }
    .demo-overlay .cap { color: var(--text-secondary); font-family: var(--font-mono); font-size: var(--text-xs); }

    .demo-tabs { border-radius: var(--radius-sm); }
    .demo-tab { cursor: pointer; box-shadow: none !important; }
    .demo-underline { position: absolute; bottom: 0; height: 2px; width: 60px; background: var(--accent); transition: left var(--motion-med) var(--ease-out), width var(--motion-med) var(--ease-out); }

    .glow:focus-visible { outline: none; box-shadow: 0 0 0 3px var(--focus-ring); transition: box-shadow var(--motion-med) var(--ease-out); }

    .spec-table { border-collapse: collapse; font-size: var(--text-sm); }
    .spec-table td, .spec-table th { padding: var(--space-1) var(--space-3); border: 1px solid var(--border-subtle); text-align: left; }
    .spec-table th { background: var(--surface-sunken); }
    </style>
  </head>
  <body>
    ${switchboard(candidate, { iconsets: false })}
    <div class="motion-doc">
      <section class="demo">
        <h2>${m.name}</h2>
        <p>${m.blurb}</p>
        <table class="spec-table">
          <tr><th>Hover / focus feedback</th><td><code>--motion-fast</code> (80ms)</td></tr>
          <tr><th>Overlays, underline, borders</th><td><code>--motion-med</code> (160ms)</td></tr>
          <tr><th>Chrome entrances</th><td><code>--motion-slow</code> (200ms)</td></tr>
          <tr><th>Easing</th><td><code>${m.ease}</code></td></tr>
          <tr><th>Rows</th><td>never animated — same CI-gated rule as the product</td></tr>
          <tr><th>Reduced motion</th><td>everything collapses to instant under <code>prefers-reduced-motion</code></td></tr>
        </table>
      </section>

      <section class="demo">
        <h2>Chrome entrance</h2>
        <p>Empty states, the queue strip, and overlays enter with a ${m.entranceY} rise and fade over <code>--motion-slow</code>.</p>
        <button type="button" class="demo-btn" id="replay-entrance">Replay entrance</button>
        <div class="entrance-card" id="entrance-card">
          ${iconSvg("hand-drawn", "empty", "empty-icon")}<br />
          This directory is empty<br />Copy something here with F5
        </div>
      </section>

      <section class="demo">
        <h2>Overlay open / close</h2>
        <p>The context menu enters over <code>--motion-med</code> — visible feedback, never a wait.</p>
        <button type="button" class="demo-btn" id="toggle-overlay">Toggle context menu</button>
        <div class="demo-overlay" id="demo-overlay" role="menu">
          <button type="button">View <span class="cap">F3</span></button>
          <button type="button">Rename <span class="cap">Shift+F6</span></button>
          <button type="button">Copy <span class="cap">F5</span></button>
          <button type="button">Delete <span class="cap">F8</span></button>
        </div>
      </section>

      <section class="demo">
        <h2>Hover / focus feedback</h2>
        <p>Fn-bar buttons and breadcrumbs respond at <code>--motion-fast</code> — fast enough to feel wired to the pointer.</p>
        <div class="fnbar" style="border: 1px solid var(--border-subtle); border-radius: var(--radius-sm);">
          <button type="button" class="fnbar__button"><span class="fnbar__cap">F3</span><span class="fnbar__label">View</span></button>
          <button type="button" class="fnbar__button"><span class="fnbar__cap">F5</span><span class="fnbar__label">Copy</span></button>
          <button type="button" class="fnbar__button"><span class="fnbar__cap">Alt+F7</span><span class="fnbar__label">Find Files</span></button>
        </div>
      </section>
${extraSection}
    </div>
    <script>${SWITCHBOARD_JS}
      const card = document.getElementById("entrance-card");
      document.getElementById("replay-entrance").addEventListener("click", () => {
        card.classList.remove("play");
        void card.offsetWidth;
        card.classList.add("play");
      });
      const overlay = document.getElementById("demo-overlay");
      document.getElementById("toggle-overlay").addEventListener("click", () => overlay.classList.toggle("open"));
      const underline = document.querySelector(".demo-underline");
      if (underline) {
        document.querySelectorAll(".demo-tab").forEach((tab) => tab.addEventListener("click", () => {
          document.querySelectorAll(".demo-tab").forEach((t) => t.classList.remove("tabstrip__tab--active"));
          tab.classList.add("tabstrip__tab--active");
          underline.style.left = tab.offsetLeft + "px";
          underline.style.width = tab.offsetWidth + "px";
        }));
        const first = document.querySelector(".demo-tab");
        underline.style.left = first.offsetLeft + "px";
        underline.style.width = first.offsetWidth + "px";
      }
    </script>
  </body>
</html>
`;
}

// ---------------------------------------------------------------------------
// Page: icon comparison (one global decision, viewable in every palette)
// ---------------------------------------------------------------------------

const ROLE_LABELS = {
  dir: "directory", file: "file", symlink: "symlink",
  "prov-unknown": "unknown", "prov-system": "system", "prov-local": "local",
  "prov-network": "network", "prov-sftp": "SFTP", "prov-archive": "archive",
  "prov-virtual": "virtual", warning: "warning", close: "close", empty: "empty state",
};

function iconSection(setLabel, license, note, iconOf) {
  const glyphCells = ICON_ROLES.map((role) => `
        <div class="glyph">
          <span class="glyph__samples"><span class="glyph__at14">${iconOf(role, "g14")}</span><span class="glyph__at16">${iconOf(role, "g16")}</span></span>
          <span class="glyph__name">${ROLE_LABELS[role]}</span>
        </div>`).join("");
  const demoRows = ENTRIES.slice(4, 12).map((e) => {
    const role = e.kind === "symlink" ? "symlink" : e.kind;
    const classes = ["row", `row--${e.kind}`, e.selected ? "row--selected" : "", e.cursor ? "row--cursor" : ""].filter(Boolean).join(" ");
    return `<div class="${classes}"><span class="row__name-cell">${iconOf(role, "row__icon")}<span class="row__name">${e.name}</span></span><span class="row__size">${e.kind === "file" ? e.size : "—"}</span><span class="row__modified">${e.modified}</span></div>`;
  }).join("\n");
  const chips = PROVIDERS.map(([role, label]) => `<span class="chip">${iconOf(role, "chip__icon")}<span>${label}</span></span>`).join("");
  return `
      <section class="iconset">
        <header class="iconset__head">
          <h2>${setLabel}</h2>
          <span class="iconset__license">${license}</span>
          ${note ? `<span class="iconset__note">${note}</span>` : ""}
        </header>
        <div class="iconset__body">
          <div class="glyph-grid">${glyphCells}
          </div>
          <div class="iconset__shell">
            <div class="pane" data-active="true">
              <div class="panel"><div class="panel__rows">
${demoRows}
              </div></div>
            </div>
            <div class="chips">${chips}</div>
            <div class="fnbar" style="border-top: 1px solid var(--border-subtle);">
              <button type="button" class="fnbar__button"><span class="fnbar__cap">F3</span><span class="fnbar__label">View</span></button>
              <button type="button" class="fnbar__button"><span class="fnbar__cap">F5</span><span class="fnbar__label">Copy</span></button>
              <button type="button" class="fnbar__button"><span class="fnbar__cap">F8</span><span class="fnbar__label">Delete</span></button>
              <span class="fnbar__spacer"></span>
              <button type="button" class="fnbar__button"><span class="fnbar__cap">≡</span><span class="fnbar__label">Menu</span></button>
            </div>
          </div>
        </div>
      </section>`;
}

function iconsPage() {
  const paletteBlocks = CANDIDATES.flatMap((c) =>
    Object.entries(c.variants).map(
      ([variant, tokens]) => `
    :root[data-palette="${c.slug}-${variant}"] {
${tokensCss(tokens, "      ")}
      color-scheme: ${variant};
    }`,
    ),
  ).join("\n");
  const paletteButtons = CANDIDATES.flatMap((c) =>
    Object.keys(c.variants).map(
      (variant) =>
        `<button type="button" data-set-palette="${c.slug}-${variant}" aria-pressed="${c.slug === CANDIDATES[0].slug && variant === "dark"}">${c.label.slice(0, 1)} ${variant}</button>`,
    ),
  ).join("\n      ");

  const sections = [
    iconSection("Hand-drawn (ships today)", SET_LICENSES["hand-drawn"],
      "16-grid, 1.0–1.3 stroke. Coherent but only ~15 glyphs exist; every new surface needs drawing time.",
      (role, cls) => iconSvg("hand-drawn", role, cls)),
    iconSection("Lucide", SET_LICENSES.lucide,
      "24-grid, 2px stroke, 1600+ glyphs. The de-facto 2026 default — instantly familiar, risks looking like every other app.",
      (role, cls) => iconSvg("lucide", role, cls)),
    iconSection("Phosphor (regular)", SET_LICENSES.phosphor,
      "Filled shapes drawn on a 256-grid, 9000+ glyphs across 6 weights. Fills stay legible smallest; heavier visual mass per row.",
      (role, cls) => iconSvg("phosphor", role, cls)),
    iconSection("Tabler (outline)", SET_LICENSES.tabler,
      "24-grid, 2px stroke, 5900+ glyphs. Rounder and softer than Lucide at the same weight.",
      (role, cls) => iconSvg("tabler", role, cls)),
    iconSection("Hybrid: open set + hand-drawn providers", "mixed — see above",
      "Entries and UI glyphs from an open set (Lucide shown), the seven provider glyphs stay hand-drawn as Quickthorn's signature. Works with any set above.",
      (role, cls) => iconSvg(role.startsWith("prov-") ? "hand-drawn" : "lucide", role, cls)),
  ].join("\n");

  const c0 = CANDIDATES[0];
  return `<!doctype html>
<html lang="en" data-palette="${c0.slug}-dark">
  <head>
    <meta charset="utf-8" />
    <title>Quickthorn — icon-set comparison</title>
    <style>
    :root {
${tokensCss(c0.variants.dark, "      ")}
${STATIC_TOKENS}
      --ease-out: cubic-bezier(0.16, 1, 0.3, 1);
      color-scheme: dark;
    }
${paletteBlocks}
    *, *::before, *::after { box-sizing: border-box; }
    html, body { margin: 0; }
    body { background: var(--surface-base); color: var(--text-primary); font-family: var(--font-ui); font-size: var(--text-base); line-height: 1.3; }
    button { font: inherit; }
    .masthead { position: sticky; top: 0; z-index: 10; display: flex; align-items: center; gap: var(--space-3); padding: var(--space-2) var(--space-4); background: var(--surface-raised); border-bottom: 1px solid var(--border-subtle); }
    .masthead h1 { margin: 0; font-size: var(--text-base); }
    .masthead__note { color: var(--text-secondary); font-size: var(--text-xs); }
    .masthead button { padding: 2px var(--space-2); border: 1px solid transparent; border-radius: 999px; background: transparent; color: var(--text-secondary); cursor: pointer; font-size: var(--text-xs); }
    .masthead button[aria-pressed="true"] { color: var(--accent-ink); background: var(--accent); }
    .masthead button:not([aria-pressed="true"]):hover { color: var(--text-primary); background: var(--row-hover); }

    .iconsets { display: flex; flex-direction: column; gap: var(--space-6); max-width: 1100px; margin: 0 auto; padding: var(--space-4); }
    .iconset { border: 1px solid var(--border-subtle); border-radius: var(--radius-md); overflow: hidden; }
    .iconset__head { display: flex; align-items: baseline; gap: var(--space-3); flex-wrap: wrap; padding: var(--space-2) var(--space-3); background: var(--surface-raised); border-bottom: 1px solid var(--border-subtle); }
    .iconset__head h2 { margin: 0; font-size: var(--text-base); }
    .iconset__license { color: var(--accent); font-size: var(--text-xs); font-family: var(--font-mono); }
    .iconset__note { color: var(--text-secondary); font-size: var(--text-xs); }
    .iconset__body { display: grid; grid-template-columns: minmax(0, 5fr) minmax(0, 4fr); }
    .glyph-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(118px, 1fr)); gap: var(--space-1); align-content: start; padding: var(--space-3); }
    .glyph { display: flex; align-items: center; gap: var(--space-2); padding: var(--space-1); border-radius: var(--radius-sm); }
    .glyph__samples { display: inline-flex; align-items: center; gap: var(--space-1); color: var(--text-secondary); }
    .glyph__at14 svg { width: 14px; height: 14px; display: block; }
    .glyph__at16 svg { width: 16px; height: 16px; display: block; }
    .glyph__name { color: var(--text-secondary); font-size: var(--text-xs); }
    .iconset__shell { border-left: 1px solid var(--border-subtle); background: var(--surface-base); display: flex; flex-direction: column; }
    .panel__rows { padding: var(--space-1) 0; }
    .row { display: grid; grid-template-columns: var(--panel-columns); align-items: center; gap: var(--space-2); height: var(--row-height); padding: 0 var(--row-padding-x); font-size: var(--text-sm); white-space: nowrap; }
    .row__name-cell { display: flex; align-items: center; gap: var(--space-2); min-width: 0; }
    .row__icon { width: var(--row-icon); height: var(--row-icon); flex: 0 0 auto; color: var(--text-secondary); }
    .row__name { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
    .row__size, .row__modified { color: var(--text-secondary); font-variant-numeric: tabular-nums; font-size: var(--text-xs); }
    .row__size { text-align: right; }
    .row--dir .row__name, .row--dir .row__icon { color: var(--entry-dir); }
    .row--dir .row__name { font-weight: 500; }
    .row--symlink .row__name, .row--symlink .row__icon { color: var(--entry-symlink); }
    .row--selected { background: var(--selection-bg); }
    .row--selected .row__name, .row--selected .row__icon, .row--selected .row__size, .row--selected .row__modified { color: var(--selection-text); }
    .row--cursor { outline: 2px solid var(--cursor-outline); outline-offset: -2px; }
    .chips { display: flex; flex-wrap: wrap; gap: var(--space-1); padding: var(--space-2); border-top: 1px solid var(--border-subtle); }
    .chip { display: inline-flex; align-items: center; gap: var(--space-1); padding: 2px var(--space-2); border: 1px solid var(--border-subtle); border-radius: 999px; color: var(--text-secondary); font-size: var(--text-xs); }
    .chip__icon { width: 16px; height: 16px; }
    .fnbar { display: flex; gap: var(--space-1); padding: var(--space-1) var(--space-2); background: var(--surface-raised); font-size: var(--text-xs); }
    .fnbar__button { display: flex; align-items: center; gap: var(--space-2); padding: var(--space-1) var(--space-2); border: 0; border-radius: var(--radius-sm); color: var(--text-secondary); background: transparent; cursor: pointer; white-space: nowrap; }
    .fnbar__button:hover { color: var(--text-primary); background: var(--row-hover); }
    .fnbar__cap { min-width: 2.5em; padding: 0 var(--space-1); border: 1px solid var(--border-subtle); border-radius: var(--radius-sm); color: var(--text-primary); background: var(--surface-sunken); text-align: center; }
    .fnbar__spacer { flex: 1; }
    </style>
  </head>
  <body>
    <header class="masthead">
      <h1>Icon-set comparison</h1>
      <span class="masthead__note">14px in rows, 16px in chrome — the real sizes. One global decision, orthogonal to the palette:</span>
      ${paletteButtons}
    </header>
    <div class="iconsets">
${sections}
    </div>
    <script>
      const root = document.documentElement;
      const buttons = document.querySelectorAll("[data-set-palette]");
      buttons.forEach((btn) => btn.addEventListener("click", () => {
        root.dataset.palette = btn.getAttribute("data-set-palette");
        buttons.forEach((b) => b.setAttribute("aria-pressed", String(b === btn)));
      }));
    </script>
  </body>
</html>
`;
}

// ---------------------------------------------------------------------------
// Page: picker index
// ---------------------------------------------------------------------------

function indexPage() {
  const cards = CANDIDATES.map((c) => `
      <section class="card">
        <a class="card__frame" href="${c.slug}.html" title="Open ${c.label} full-window">
          <iframe src="${c.slug}.html" tabindex="-1" loading="lazy"></iframe>
        </a>
        <header class="card__head">
          <h2>${c.label}</h2>
          <p>${c.tagline}</p>
          <p class="card__motion">Motion: <strong>${c.motion.name}</strong> — ${c.motion.ease}</p>
          <nav class="card__links">
            <a href="${c.slug}.html">Shell</a>
            <a href="${c.slug}-density.html">Density</a>
            <a href="${c.slug}-motion.html">Motion</a>
          </nav>
        </header>
      </section>`).join("\n");
  return `<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <title>Quickthorn — V2-d identity candidates</title>
    <style>
    :root { color-scheme: dark; }
    * { box-sizing: border-box; }
    body { margin: 0; padding: 24px; background: oklch(0.17 0.008 255); color: oklch(0.93 0.005 255); font-family: system-ui, sans-serif; }
    h1 { margin: 0 0 4px; font-size: 1.2rem; }
    .lead { margin: 0 0 20px; color: oklch(0.7 0.012 255); font-size: 0.85rem; max-width: 72ch; }
    .lead a { color: oklch(0.8 0.13 80); }
    .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(360px, 1fr)); gap: 20px; }
    .card { border: 1px solid oklch(0.31 0.01 255); border-radius: 8px; overflow: hidden; background: oklch(0.21 0.008 255); }
    .card__frame { display: block; height: 300px; overflow: hidden; position: relative; }
    .card__frame iframe { width: 200%; height: 200%; transform: scale(0.5); transform-origin: 0 0; border: 0; pointer-events: none; }
    .card__head { padding: 12px 16px 16px; }
    .card__head h2 { margin: 0 0 4px; font-size: 1rem; }
    .card__head p { margin: 0 0 6px; color: oklch(0.7 0.012 255); font-size: 0.8rem; }
    .card__motion strong { color: oklch(0.93 0.005 255); }
    .card__links { display: flex; gap: 12px; margin-top: 8px; }
    .card__links a { color: oklch(0.8 0.13 80); font-size: 0.85rem; }
    .footnote { margin-top: 24px; padding: 12px 16px; border: 1px solid oklch(0.31 0.01 255); border-radius: 8px; color: oklch(0.7 0.012 255); font-size: 0.8rem; max-width: 90ch; }
    </style>
  </head>
  <body>
    <h1>V2-d identity candidates</h1>
    <p class="lead">
      Three full identities — palette (dark + light), density modes, motion language — on a replica of the
      current V2-b shell. Every variant passed the shipped contrast gate's math before this page was built.
      The icon set is a separate, global decision: <a href="icons.html">open the icon-set comparison</a>.
    </p>
    <div class="grid">
${cards}
    </div>
    <p class="footnote">
      Timebox (design D3/R7): exactly these three candidates, at most one revision round after first viewing.
      The pick lands in <code>DECISION.md</code> — identity, icon set, rationale, and the R9 hardware plan —
      and becomes the input contract for <code>v2-d-implement-identity</code>.
      Regenerate with <code>node design/identity/build.mjs</code>.
    </p>
  </body>
</html>
`;
}

// ---------------------------------------------------------------------------
// Build
// ---------------------------------------------------------------------------

const invokedDirectly =
  process.argv[1] && import.meta.url === new URL(`file://${process.argv[1]}`).href;

if (invokedDirectly) {
  // Gate first: a candidate that cannot pass the shipped contrast CI gate
  // must not reach the pick.
  validateCandidates(CANDIDATES);
  console.log("contrast: all candidate variants pass the shipped gate's thresholds");

  for (const candidate of CANDIDATES) {
    writeFileSync(join(here, `${candidate.slug}.html`), shellPage(candidate));
    writeFileSync(join(here, `${candidate.slug}-density.html`), densityPage(candidate));
    writeFileSync(join(here, `${candidate.slug}-motion.html`), motionPage(candidate));
    console.log(`wrote ${candidate.slug}.html, -density.html, -motion.html`);
  }
  writeFileSync(join(here, "icons.html"), iconsPage());
  console.log("wrote icons.html");
  writeFileSync(join(here, "index.html"), indexPage());
  console.log("wrote index.html");
}
