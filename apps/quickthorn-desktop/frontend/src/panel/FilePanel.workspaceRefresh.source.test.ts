import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

/**
 * Task 1.2 — pane-redesign composition and the contracts that must not slip.
 */
const here = dirname(fileURLToPath(import.meta.url));
const panel = readFileSync(resolve(here, "./FilePanel.tsx"), "utf8");
const styles = readFileSync(resolve(here, "../styles/base.css"), "utf8");
const main = readFileSync(resolve(here, "../main.tsx"), "utf8");
const paneSource = main.slice(main.indexOf("function Pane("), main.indexOf("function App("));

describe("workspace-pane-redesign expected composition", () => {
  it("shows the stem in Name while Ext stays a separate cell (UX-23, TC)", () => {
    expect(panel).toContain('<span class="row__name">{fileNameParts(entry().row).stem}</span>');
    expect(panel).toContain('class="row__extension"');
    expect(panel).toContain("fileNameParts(entry().row).extension");
    expect(panel).toContain("aria-label={entry().row.name}");
  });

  it("places capacity once in a pane footer below the listing, with a selection summary", () => {
    const footer = panel.indexOf('class="panel__footer"');
    const capacity = panel.indexOf('class="panel__capacity"');
    const scroller = panel.indexOf('class="panel__scroller"');
    const filter = panel.indexOf('class="panel__filter"');

    expect(footer).toBeGreaterThanOrEqual(0);
    expect(capacity).toBeGreaterThan(footer);
    expect(scroller).toBeGreaterThan(filter);
    expect(footer).toBeGreaterThan(scroller);
    expect(panel).toContain("paneSelectionSummary(");
    expect(panel).toContain("query({ SelectionSummary: { tab: props.tab } })");
    expect(panel).toContain("paneFooterTestId(props.side)");
    expect(styles).toMatch(/\.panel__footer\s*\{[^}]*flex:\s*0 0/s);
  });

  it("keeps a filter toggle on the path strip and expands the field underneath", () => {
    const pathFilter = panel.indexOf('class="panel__path-filter"');
    const chrome = panel.indexOf('class="panel__chrome"');
    const filter = panel.indexOf('class="panel__filter"');
    const capacity = panel.indexOf('class="panel__capacity"');

    expect(pathFilter).toBeGreaterThanOrEqual(0);
    expect(chrome).toBeGreaterThan(pathFilter);
    expect(filter).toBeGreaterThan(chrome);
    expect(capacity).toBeGreaterThan(filter);
    expect(panel).toContain('class="panel__filter-toggle"');
    expect(panel).toContain('"panel__filter--open": filterExpanded()');
    expect(panel).toContain('placeholder="Filter files..."');
    expect(styles).toMatch(/\.panel__filter\s*\{[^}]*display:\s*none/s);
    expect(styles).toMatch(/\.panel__filter--open\s*\{[^}]*display:\s*flex/s);
    expect(paneSource).toContain("tabstrip__new");
    expect(paneSource).toContain("tabstrip__active-mark");
    // The action-role bar marks the active tab's LABEL, at the label's own
    // width, rather than ruling the whole cell — which is what the approved
    // reference draws (76px bar inside a 166px tab, daylight-workspace.png
    // region left-tabs). Anchored to the `.tabstrip__label` selector so moving
    // it back onto the cell fails here.
    expect(styles).toMatch(
      /\.tabstrip__tab--active\s+\.tabstrip__label\s*\{[^}]*box-shadow:\s*inset 0 -2px 0 var\(--action\)/s,
    );
  });
});

describe("workspace-pane-redesign protected contracts", () => {
  it("keeps cursor and selection as independent classes so both can apply at once", () => {
    expect(panel).toContain('"row--selected": displayedSelected(entry().row,entry().index)');
    expect(panel).toContain('"row--cursor": displayedCursorIndex() === entry().index');
    expect(styles).toMatch(/\.row--selected\s*\{[^}]*background:\s*var\(--selection-bg\)/s);
    expect(styles).toMatch(/\.row--cursor\s*\{[^}]*outline:\s*2px solid var\(--cursor-outline\)/s);
    expect(styles).toMatch(/\.pane\[data-active="false"\]\s+\.row--selected\s*\{/s);
    expect(styles).toMatch(/\.pane\[data-active="false"\]\s+\.row--cursor\s*\{/s);
  });

  it("keeps Name/Ext/Size/Modified tracks shared between headers and rows", () => {
    // Header and rows share one rule; a column set's extra track (Media,
    // Permissions) is appended by one more rule that also names both.
    expect(styles.match(/grid-template-columns:\s*var\(--panel-columns\)/g) ?? []).toHaveLength(3);
    expect(styles).toMatch(/\.panel--set-col \.panel__sort,\s*\.panel--set-col \.row\s*\{\s*grid-template-columns: var\(--panel-columns\) 6\.5rem;/);
    expect(styles).toContain(`--panel-columns: minmax(0, 1fr) var(--col-ext, 4rem) var(--col-size, 5rem)
    var(--col-modified, 8rem);`);
    expect(panel).toContain('class="row__name-cell"');
    expect(panel).toContain('class="row__extension"');
    expect(panel).toContain('class="row__size"');
    expect(panel).toContain('class="row__modified"');
    expect(panel).toContain('style={{ height: `${rowHeight()}px` }}');
  });
});
