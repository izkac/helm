import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const icons = readFileSync(new URL("./fileTypeIcons.ts", import.meta.url), "utf8");

describe("file detail production wiring", () => {
  it("renders separate name and extension with the full filename as its exact accessible name", () => {
    expect(panel).toContain("aria-label={entry().row.name}");
    expect(panel).toContain("title={entry().row.name}");
    // UX-23 (TC): with the Ext column beside it, Name shows the stem; the
    // row's aria-label and title keep the full filename.
    expect(panel).toContain('<span class="row__name">{fileNameParts(entry().row).stem}</span>');
    expect(panel).toContain('class="row__extension"');
    expect(panel).toContain("fileNameParts(entry().row).extension");
    expect(panel).toContain('async function sortByHeader(key: VisibleSortKey)');
  });
  it("enriches only the bounded projection and cleans up its pane-owned controller", () => {
    expect(panel).toContain("createFileTypeIcons({ publish: setIconPaths })");
    expect(panel).toContain("fileIcons.setWindow(");
    expect(panel).toContain("props.chromeIdentity");
    expect(panel).toContain("onCleanup(() => fileIcons.dispose())");
    expect(panel).toContain("iconPaths().get(fileTypeKey(entry().row))");
    expect(panel).toContain("<FileArtwork role={fileRole(fileTypeKey(props.row))} options={icons()} />");
    expect(icons).toContain('import("./fileTypeIconCatalog")');
    expect(icons).not.toMatch(/\b(query|invoke|fetch|readFile|stat)\s*\(/);
  });
  it("aligns all four column tracks and preserves row height at compact pane widths", () => {
    // UX-23: the user's dragged widths (`--col-*`) win; these are the defaults.
    expect(styles).toContain(`--panel-columns: minmax(0, 1fr) var(--col-ext, 4rem) var(--col-size, 5rem)
    var(--col-modified, 8rem);`);
    expect(styles).toContain(`--panel-columns: minmax(0, 1fr) var(--col-ext, 3rem) var(--col-size, 4rem)
      var(--col-modified, 6rem);`);
    expect(styles).toMatch(/\.panel__sort\s*\{[^}]*gap: var\(--space-2\);[^}]*padding-inline: var\(--row-padding-x\);/s);
    expect(panel).toContain('style={{ height: `${rowHeight()}px` }}');
    expect(styles).toContain('.row__extension');
  });
});
