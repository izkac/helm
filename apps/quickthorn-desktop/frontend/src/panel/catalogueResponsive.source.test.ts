/**
 * Catalogue responsiveness, theming and motion (task 5.4).
 *
 * The pane is the container, not the viewport: a 25% split at 1280×800 and a
 * 50% split at 1024×768 are the same width problem, so the narrow rules key
 * off the pane's own container query exactly as the file pane's do.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const tokens = readFileSync(new URL("../styles/tokens.css", import.meta.url), "utf8");
const panel = readFileSync(new URL("./CataloguePanel.tsx", import.meta.url), "utf8");

const network = readFileSync(new URL("./network.css", import.meta.url), "utf8");

describe("narrow pane splits", () => {
  it("sizes the status and action columns against the available pane width", () => {
    const narrow = network.slice(network.indexOf("@container network (max-width: 550px)"));
    expect(narrow).toContain("td.catalogue__state");
    expect(narrow).toContain("td.catalogue__actions");
    expect(narrow).toContain(".net-split .shell-overlay__list");
    expect(panel).not.toContain('class="catalogue__type"');
  });

  it("keeps the search field and Connect together as the pane shrinks", () => {
    expect(network).toMatch(/\.net-tools \.catalogue__filter\s*\{[^}]*min-width: 0/);
    const tools = panel.slice(panel.indexOf('class="net-tools"'), panel.indexOf('class="net-scroll"'));
    expect(tools).toContain("{filterField()}");
    expect(tools).toContain('data-testid="catalogue-connect"');
  });
  it("never lets a catalogue pane push the workspace sideways", () => {
    const base = styles.match(/\.catalogue\s*\{[^}]*\}/s)?.[0] ?? "";
    expect(base).toContain("min-width: 0");
    expect(base).toContain("overflow: auto");
    expect(styles).toMatch(/\.catalogue__table\s*\{[^}]*table-layout:\s*fixed/s);
    expect(styles).toMatch(/\.catalogue__name[^{]*\{[^}]*text-overflow:\s*ellipsis/s);
  });
});

describe("long names, addresses and identifiers", () => {
  it("truncates row text but wraps the full value where it can be read and copied", () => {
    expect(styles).toMatch(/\.catalogue__detail-address\s*\{[^}]*overflow-wrap:\s*anywhere/s);
    expect(styles).toMatch(/\.mount-choice__option-detail\s*\{[^}]*overflow-wrap:\s*anywhere/s);
    expect(styles).toMatch(/\.mount-choice__address\s*\{[^}]*overflow-wrap:\s*anywhere/s);
    // The truncated row still carries its full name to assistive tech.
    expect(panel).toContain("aria-label={catalogueRowAriaLabel(row) +");
    expect(panel).toContain("aria-label={shareRowAriaLabel(share)}");
    expect(panel).toContain('data-testid="catalogue-copy-address"');
  });
});

describe("themes, density, icon size, enlarged text and motion", () => {
  it("carries no colour literal anywhere in the catalogue or chooser rules", () => {
    const rules = [
      ...(styles.match(/\.catalogue[^{]*\{[^}]*\}/gs) ?? []),
      ...(styles.match(/\.mount-choice[^{]*\{[^}]*\}/gs) ?? []),
    ].join("\n");
    expect(rules.length).toBeGreaterThan(0);
    expect(rules).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(|hsla?\(/i);
  });

  it("owns a catalogue row height that follows density without borrowing the file row", () => {
    expect(styles).toMatch(/\.catalogue\s*\{[^}]*--catalogue-row-height:\s*44px/s);
    // Density re-picks it without touching the file-row token blocks.
    expect(styles).toMatch(/:root\[data-density="compact"\] \.catalogue\s*\{[^}]*--catalogue-row-height/s);
    expect(styles).toMatch(/:root\[data-density="comfortable"\] \.catalogue\s*\{[^}]*--catalogue-row-height/s);
    expect(tokens).not.toContain("--catalogue-row-height");
    // The endpoint rows keep their own pitch; only the compact share table
    // borrows the file-row height, and it says so in its own selector.
    expect(styles).not.toMatch(/(^|\n)\.catalogue__row\s*\{[^}]*height:\s*var\(--row-height\)/s);
  });

  it("sizes its icons from the shared icon token and keeps rows from growing with text", () => {
    expect(styles).toMatch(/\.catalogue__status-dot\s*\{[^}]*width:\s*var\(--space-2\)/s);
    expect(styles).toMatch(/\.catalogue__row\s*\{[^}]*min-height:\s*var\(--catalogue-row-height\)/s);
    expect(styles).toMatch(/\.catalogue__row\s*\{[^}]*height:\s*auto/s);
  });

  it("stands still under prefers-reduced-motion", () => {
    expect(styles).toMatch(
      /@media \(prefers-reduced-motion: reduce\) \{\s*\.catalogue[^}]*\{[^}]*(animation|transition):\s*none/s,
    );
  });
});

describe("server share rows stay compact and fixed height", () => {
  it("keeps Status in its own column on the same line as the share name", () => {
    expect(panel).toContain('class="catalogue__table catalogue__table--shares net-table"');
    expect(network).toMatch(/\.net-table \.catalogue__row td\s*\{[^}]*height: 58px/);
    expect(styles).toMatch(/\.catalogue__state\s*\{[^}]*white-space:\s*nowrap/s);
    // No table cell may carry a block or flex display: that takes it out of
    // the table's column grid, which is how Status came to sit under the name.
    for (const cell of [
      "catalogue__name-cell",
      "catalogue__share-name",
      "catalogue__state",
      "catalogue__type",
      "catalogue__actions",
    ]) {
      const rule = styles.match(new RegExp(`(^|\\n)\\.${cell}\\s*\\{[^}]*\\}`, "s"))?.[0] ?? "";
      expect(rule, cell).not.toMatch(/display:\s*(block|flex|grid|inline-flex)/);
    }
    expect(styles).toMatch(/\.catalogue__name-stack\s*\{[^}]*display:\s*flex/s);
    expect(styles).toMatch(/\.catalogue__state-inner\s*\{[^}]*display:\s*flex/s);
    // Fixed columns: the name takes the slack and truncates; Status and the
    // overflow trigger keep their width.
    expect(styles).toMatch(/\.catalogue__table--shares\s+th:nth-child\(2\)\s*\{[^}]*width:/s);
    expect(styles).toMatch(/\.catalogue__table--shares\s+th:nth-child\(3\)\s*\{[^}]*width:/s);
    // The truncated share name still carries its full accessible name.
    expect(panel).toContain("aria-label={shareRowAriaLabel(share)}");
  });
});
