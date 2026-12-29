/**
 * Generates the signature-theme mockups: one full-window HTML file per
 * candidate theme, all from the same shell template (tab strip, path bar,
 * rows, statusbar, queue strip) so only the palette changes.
 *
 * Run: node design/signature-theme/build.mjs
 */
import { writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));

/** Each variant re-picks every role, exactly like tokens.css themes do. */
const THEMES = {
  "current-dark": {
    label: "Current dark (baseline, not a candidate)",
    tokens: {
      "surface-base": "oklch(0.21 0.008 255)",
      "surface-raised": "oklch(0.245 0.009 255)",
      "surface-sunken": "oklch(0.175 0.007 255)",
      "surface-hover": "oklch(0.28 0.01 255)",
      "border-subtle": "oklch(0.31 0.01 255)",
      "border-strong": "oklch(0.44 0.012 255)",
      "text-primary": "oklch(0.93 0.005 255)",
      "text-secondary": "oklch(0.7 0.012 255)",
      "entry-dir": "oklch(0.79 0.095 242)",
      "entry-symlink": "oklch(0.8 0.085 190)",
      "cursor-outline": "oklch(0.86 0.12 85)",
      "cursor-outline-inactive": "oklch(0.44 0.012 255)",
      "selection-bg": "oklch(0.45 0.09 264)",
      "selection-bg-inactive": "oklch(0.335 0.03 264)",
      "selection-text": "oklch(0.97 0.005 255)",
      accent: "oklch(0.8 0.13 80)",
      danger: "oklch(0.72 0.16 25)",
    },
  },
  "night-quickthorn": {
    label: "A — Night Quickthorn",
    tokens: {
      "surface-base": "oklch(0.225 0.042 258)",
      "surface-raised": "oklch(0.265 0.048 258)",
      "surface-sunken": "oklch(0.185 0.036 258)",
      "surface-hover": "oklch(0.305 0.052 258)",
      "border-subtle": "oklch(0.34 0.05 258)",
      "border-strong": "oklch(0.47 0.055 258)",
      "text-primary": "oklch(0.935 0.012 258)",
      "text-secondary": "oklch(0.72 0.03 258)",
      "entry-dir": "oklch(0.81 0.1 232)",
      "entry-symlink": "oklch(0.82 0.09 190)",
      "cursor-outline": "oklch(0.87 0.12 88)",
      "cursor-outline-inactive": "oklch(0.47 0.055 258)",
      "selection-bg": "oklch(0.5 0.11 262)",
      "selection-bg-inactive": "oklch(0.36 0.05 260)",
      "selection-text": "oklch(0.97 0.008 258)",
      accent: "oklch(0.81 0.125 85)",
      danger: "oklch(0.72 0.16 25)",
    },
  },
  "chart-room": {
    label: "B — Chart Room",
    tokens: {
      "surface-base": "oklch(0.955 0.012 95)",
      "surface-raised": "oklch(0.975 0.01 95)",
      "surface-sunken": "oklch(0.925 0.014 95)",
      "surface-hover": "oklch(0.915 0.016 95)",
      "border-subtle": "oklch(0.86 0.015 95)",
      "border-strong": "oklch(0.68 0.02 90)",
      "text-primary": "oklch(0.30 0.035 262)",
      "text-secondary": "oklch(0.47 0.03 262)",
      "entry-dir": "oklch(0.47 0.12 262)",
      "entry-symlink": "oklch(0.5 0.08 195)",
      "cursor-outline": "oklch(0.58 0.13 62)",
      "cursor-outline-inactive": "oklch(0.68 0.02 90)",
      "selection-bg": "oklch(0.44 0.09 262)",
      "selection-bg-inactive": "oklch(0.86 0.025 262)",
      "selection-text": "oklch(0.97 0.008 95)",
      accent: "oklch(0.5 0.115 65)",
      danger: "oklch(0.5 0.17 25)",
    },
  },
  signal: {
    label: "C — Signal",
    tokens: {
      "surface-base": "oklch(0.165 0.008 205)",
      "surface-raised": "oklch(0.205 0.012 205)",
      "surface-sunken": "oklch(0.135 0.006 205)",
      "surface-hover": "oklch(0.245 0.016 205)",
      "border-subtle": "oklch(0.28 0.015 205)",
      "border-strong": "oklch(0.42 0.02 205)",
      "text-primary": "oklch(0.93 0.008 205)",
      "text-secondary": "oklch(0.68 0.02 205)",
      "entry-dir": "oklch(0.82 0.115 185)",
      "entry-symlink": "oklch(0.8 0.1 90)",
      "cursor-outline": "oklch(0.85 0.12 185)",
      "cursor-outline-inactive": "oklch(0.42 0.02 205)",
      "selection-bg": "oklch(0.46 0.085 192)",
      "selection-bg-inactive": "oklch(0.32 0.03 200)",
      "selection-text": "oklch(0.97 0.01 190)",
      accent: "oklch(0.82 0.115 185)",
      danger: "oklch(0.72 0.16 25)",
    },
  },
};

const ICONS = {
  dir: `<svg class="row__icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 5.2v6.2a1.1 1.1 0 0 0 1.1 1.1h9.8a1.1 1.1 0 0 0 1.1-1.1V6a1.1 1.1 0 0 0-1.1-1.1H8L6.6 3.5H3.1A1.1 1.1 0 0 0 2 4.6Z"/></svg>`,
  file: `<svg class="row__icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4.2 1.8h4.4l3.2 3.2v8.2a1 1 0 0 1-1 1H5.2a1 1 0 0 1-1-1V2.8a1 1 0 0 1 1-1Z"/><path d="M8.6 1.8V5h3.2"/></svg>`,
  link: `<svg class="row__icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9.5 3.5 12.5 6.5 9.5 9.5"/><path d="M12.5 6.5H8a4 4 0 0 0-4 4v2"/></svg>`,
};

const ENTRIES = [
  { name: ".claude", kind: "dir", hidden: true },
  { name: ".codex", kind: "dir", hidden: true },
  { name: ".cursor", kind: "dir", hidden: true },
  { name: ".forge", kind: "dir", hidden: true },
  { name: ".git", kind: "dir", hidden: true },
  { name: ".github", kind: "dir", hidden: true },
  { name: ".opencode", kind: "dir", hidden: true },
  { name: "apps", kind: "dir", selected: true },
  { name: "crates", kind: "dir", selected: true },
  { name: "docs", kind: "dir", selected: true, cursor: true },
  { name: "fixtures", kind: "dir" },
  { name: "latest", kind: "link" },
  { name: "openspec", kind: "dir" },
  { name: "scripts", kind: "dir" },
  { name: "spikes", kind: "dir" },
  { name: "target", kind: "dir" },
  { name: "-", kind: "file", size: "0 B" },
  { name: ".gitattributes", kind: "file", size: "243 B", hidden: true },
  { name: ".gitignore", kind: "file", size: "1.5 KB", hidden: true },
  { name: "AGENTS.md", kind: "file", size: "16 KB" },
  { name: "Cargo.lock", kind: "file", size: "175 KB" },
  { name: "Cargo.toml", kind: "file", size: "1.1 KB" },
  { name: "CLAUDE.md", kind: "file", size: "590 B" },
  { name: "clippy.toml", kind: "file", size: "191 B" },
  { name: "Executed", kind: "file", size: "0 B" },
  { name: "rust-toolchain.toml", kind: "file", size: "33 B" },
];

function row(entry, inactive) {
  const classes = [
    "row",
    `row--${entry.kind}`,
    entry.selected ? "row--selected" : "",
    entry.cursor ? "row--cursor" : "",
    entry.hidden ? "row--hidden" : "",
  ]
    .filter(Boolean)
    .join(" ");
  const size = entry.kind === "dir" || entry.kind === "link" ? "—" : entry.size;
  return `                <div class="${classes}">${ICONS[entry.kind]}<span class="row__name">${entry.name}</span><span class="row__size">${size}</span></div>`;
}

function pane(side, active, entries) {
  return `      <section class="pane" data-active="${active}" data-side="${side}">
        <nav class="tabstrip" aria-label="${side} pane tabs">
          <span class="tabstrip__tab tabstrip__tab--active">quickthorn</span>
          <span class="tabstrip__tab">openspec</span>
        </nav>
        <header class="pane__path">/home/irena/Projects/quickthorn</header>
        <div class="panel">
          <div class="panel__rows">
${entries.map((e) => row(e, !active)).join("\n")}
          </div>
        </div>
      </section>`;
}

function template(theme) {
  const vars = Object.entries(theme.tokens)
    .map(([k, v]) => `    --${k}: ${v};`)
    .join("\n");
  return `<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <title>Quickthorn — ${theme.label}</title>
    <style>
    :root {
${vars}
      --space-1: 0.25rem; --space-2: 0.5rem; --space-3: 0.75rem; --space-4: 1rem;
      --font-ui: system-ui, -apple-system, "Segoe UI", Roboto, Ubuntu, sans-serif;
      --font-mono: ui-monospace, "Cascadia Code", "Source Code Pro", Menlo, monospace;
      --text-xs: 0.75rem; --text-sm: 0.8125rem;
      --row-height: 22px; --row-icon: 14px;
      --radius-sm: 4px; --radius-md: 6px;
    }
    *, *::before, *::after { box-sizing: border-box; }
    html, body { height: 100%; margin: 0; }
    body {
      background: var(--surface-base); color: var(--text-primary);
      font-family: var(--font-ui); font-size: 0.875rem; line-height: 1.2;
      user-select: none; overflow: hidden;
    }
    .variant-tag {
      position: fixed; top: 8px; left: 50%; transform: translateX(-50%);
      z-index: 10; padding: 2px 10px; border-radius: 999px;
      background: var(--accent); color: var(--surface-base);
      font-size: var(--text-xs); font-weight: 600; letter-spacing: 0.02em;
    }
    .app { display: grid; grid-template-rows: 1fr auto auto; height: 100%; }
    .panes { display: grid; grid-template-columns: 1fr 1fr; gap: 1px; background: var(--border-subtle); min-height: 0; }
    .pane { display: flex; flex-direction: column; background: var(--surface-base); min-height: 0; min-width: 0; }
    .pane[data-active="true"] .pane__path { color: var(--text-primary); border-bottom-color: var(--accent); }
    .pane__path {
      padding: var(--space-2) var(--space-3); font-family: var(--font-mono); font-size: var(--text-sm);
      color: var(--text-secondary); background: var(--surface-raised);
      border-bottom: 2px solid transparent; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
    }
    .tabstrip { display: flex; gap: 2px; padding: var(--space-1) var(--space-2) 0; background: var(--surface-sunken); }
    .tabstrip__tab {
      padding: var(--space-1) var(--space-3); border-radius: var(--radius-md) var(--radius-md) 0 0;
      color: var(--text-secondary); font-size: var(--text-sm); white-space: nowrap;
    }
    .tabstrip__tab--active { background: var(--surface-raised); color: var(--text-primary); box-shadow: inset 0 2px 0 var(--accent); }
    .panel { flex: 1; min-height: 0; overflow: hidden; padding-top: 2px; }
    .row {
      display: flex; align-items: center; gap: var(--space-2);
      height: var(--row-height); padding: 0 var(--space-2);
      border-radius: var(--radius-sm); font-size: var(--text-sm); white-space: nowrap;
    }
    .row__icon { width: var(--row-icon); height: var(--row-icon); flex: 0 0 auto; color: var(--text-secondary); }
    .row__name { flex: 1; overflow: hidden; text-overflow: ellipsis; }
    .row__size { flex: 0 0 auto; color: var(--text-secondary); font-variant-numeric: tabular-nums; }
    .row--dir .row__name { color: var(--entry-dir); font-weight: 500; }
    .row--dir .row__icon { color: var(--entry-dir); }
    .row--link .row__name, .row--link .row__icon { color: var(--entry-symlink); }
    .row--hidden { opacity: 0.6; }
    .row--selected { background: var(--selection-bg); color: var(--selection-text); }
    .row--selected .row__name, .row--selected .row__size, .row--selected .row__icon { color: var(--selection-text); }
    .pane[data-active="false"] .row--selected { background: var(--selection-bg-inactive); color: var(--text-primary); }
    .pane[data-active="false"] .row--selected .row__name { color: var(--text-primary); }
    .pane[data-active="false"] .row--selected .row__size,
    .pane[data-active="false"] .row--selected .row__icon { color: var(--text-secondary); }
    .row--cursor { outline: 2px solid var(--cursor-outline); outline-offset: -2px; }
    .pane[data-active="false"] .row--cursor { outline-color: var(--cursor-outline-inactive); }
    .progress-strip {
      display: flex; align-items: center; gap: var(--space-3); margin: 0;
      padding: var(--space-2) var(--space-3); border-top: 1px solid var(--border-subtle);
      background: var(--surface-raised); color: var(--text-secondary); font-size: var(--text-xs);
    }
    .progress-strip__track { flex: 1; height: 4px; border-radius: 999px; background: var(--surface-sunken); }
    .statusbar {
      display: flex; align-items: center; gap: var(--space-4);
      padding: var(--space-1) var(--space-3); background: var(--surface-sunken);
      border-top: 1px solid var(--border-subtle); font-size: var(--text-xs); color: var(--text-secondary);
    }
    .statusbar > span:first-child { font-weight: 600; letter-spacing: 0.02em; color: var(--text-primary); }
    </style>
  </head>
  <body>
    <div class="variant-tag">${theme.label}</div>
    <div class="app">
      <div class="panes">
${pane("left", "true", ENTRIES)}
${pane("right", "false", ENTRIES.map((e) => ({ ...e, selected: e.name === "docs", cursor: false })))}
      </div>
      <div class="progress-strip"><span class="progress-strip__track"></span><span>Queue idle</span></div>
      <footer class="statusbar"><span>Quickthorn</span><span>3 selected · 26 entries</span></footer>
    </div>
  </body>
</html>
`;
}

for (const [slug, theme] of Object.entries(THEMES)) {
  writeFileSync(join(here, `${slug}.html`), template(theme));
  console.log(`wrote ${slug}.html`);
}
