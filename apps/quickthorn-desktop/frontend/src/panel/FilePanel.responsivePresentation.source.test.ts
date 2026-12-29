import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const webkit = readFileSync(new URL("../../e2e/live-pane-chrome.spec.ts", import.meta.url), "utf8");

describe("FilePanel responsive presentation contract", () => {
  it("keeps the root app grid track shrinkable within the viewport", () => {
    expect(styles).toMatch(/\.app\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\);/s);
  });

  it("shares exact Name, Ext, Size, and Modified columns between headers and rows", () => {
    // Header and rows share one rule; a column set's extra track (Media,
    // Permissions) is appended by one more rule that also names both.
    expect(styles.match(/grid-template-columns:\s*var\(--panel-columns\)/g) ?? []).toHaveLength(3);
    expect(styles).toMatch(/\.panel--set-col \.panel__sort,\s*\.panel--set-col \.row\s*\{\s*grid-template-columns: var\(--panel-columns\) 6\.5rem;/);
    expect(panel).toContain('class="row__name-cell"');
    expect(panel).toContain('class="row__name"');
    expect(panel).toContain('class="row__extension"');
    expect(panel).toContain('class="row__size"');
    expect(panel).toContain('class="row__modified"');
    expect(panel).toContain("formatModified(entry().row.mtime)");
    expect(panel).not.toContain("Modified unavailable");
  });

  it("adapts from each named pane container without hiding chrome", () => {
    expect(styles).toMatch(/\.pane\s*\{[^}]*container-name:\s*file-pane;/s);
    expect(styles).toMatch(/\.pane\s*\{[^}]*container-type:\s*inline-size;/s);
    expect(styles).toContain("@container file-pane (max-width:");
    expect(styles).not.toMatch(/@media[^\{]*max-width[^\{]*\{[^}]*\.panel__/s);
    for (const selector of [".panel__sort", ".panel__breadcrumbs", ".panel__drive-menu", ".panel__refresh", ".panel__filter-toggle"]) {
      expect(styles).not.toMatch(new RegExp(`${selector.replace(".", "\\.")}\\s*\\{[^}]*display:\\s*none`, "s"));
    }
  });

  it("keeps exact pane-labelled native controls and virtual list semantics", () => {
    expect(panel).toContain('aria-label={`${paneLabel()} sort controls`}');
    expect(panel).toContain("aria-label={header.accessibleName}");
    expect(panel).toContain("aria-pressed={header.pressed}");
    expect(panel).toContain('class="panel__sort-direction" aria-hidden="true"');
    expect(panel).not.toContain("aria-sort");
    expect(panel).toContain('aria-label={`${paneLabel()} location`}');
    expect(panel).toContain('aria-current={index() === snapshot().breadcrumbs.length - 1 ? "location" : undefined}');
    expect(panel).toContain('aria-label={`Refresh ${paneLabel().toLowerCase()} (Ctrl+R)`}');
    expect(panel).toContain('title="Refresh pane (Ctrl+R)"');
    expect(panel).toContain('onClick={() => void refreshCurrentPane()}');
    expect(panel).toContain("phosphorPaths.arrowClockwise");
    expect(panel).toContain('aria-label={`${paneLabel()} quick filter`}');
    expect(panel.match(/role="status"/g)).toHaveLength(1);
    expect(panel).toContain('aria-live="polite"');
    expect(panel).toContain('data-announcement-count={announcementCount()}');
    expect(panel).toContain('const changed = status.publish(initialReading()');
    expect(panel).toContain(': panelStatus(state(), filterMatchStatus(chrome()?.filter ?? null, window_())));');
    expect(panel).toContain('role="alert"');
    expect(panel).toContain('role="listbox"');
    expect(panel).toContain('aria-multiselectable="true"');
    expect(panel).toContain('aria-activedescendant={renderedCursorOptionId()}');
    expect(panel).toContain('role="option"');
    expect(panel).toContain("const option = () => virtualOptionMetadata(props.side, entry(), listingTotal());");
    expect(panel).toContain("aria-posinset={option().posInSet}");
    expect(panel).toContain("aria-setsize={option().setSize}");
  });

  it("keeps strong focus rules and no motion on rows or virtual containers", () => {
    expect(styles).toMatch(/:focus-visible\s*\{[^}]*outline:\s*2px solid var\(--accent\)/s);
    expect(styles).toMatch(/\.panel__scroller:focus-visible\s*\{[^}]*outline:\s*none/s);
    const rowBlock = styles.match(/\.row\s*\{([\s\S]*?)\n\}/)?.[1] ?? "";
    expect(rowBlock).not.toMatch(/(?:transition|animation)\s*:/);
  });

  it("crosses the pane container threshold through the production splitter in WebKit", () => {
    expect(webkit).toContain('getByTestId("pane-separator")');
    expect(webkit).toContain("new PointerEvent");
    expect(webkit).toContain("getBoundingClientRect().width");
    expect(webkit).toContain("30 * 16");
    expect(webkit).toContain("document.activeElement");
  });
});
