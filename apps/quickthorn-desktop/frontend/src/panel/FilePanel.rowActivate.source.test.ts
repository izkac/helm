import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

function rowDblClickMarkup(): string {
  const row = panel.indexOf('class="row"');
  expect(row, "row markup").toBeGreaterThanOrEqual(0);
  const start = panel.indexOf("onDblClick=", row);
  expect(start, "row double-click handler").toBeGreaterThan(row);
  const checkbox = panel.indexOf('class="row__check"', start);
  expect(checkbox, "checkbox follows row dblclick").toBeGreaterThan(start);
  return panel.slice(start, checkbox);
}

function checkboxMarkup(): string {
  const start = panel.indexOf('class="row__check"');
  expect(start, "row checkbox").toBeGreaterThanOrEqual(0);
  const icon = panel.indexOf("<EntryIcon", start);
  expect(icon, "checkbox precedes icon").toBeGreaterThan(start);
  return panel.slice(start - 80, icon);
}

describe("FilePanel native row activation identity", () => {
  it("double-click hands file.activate the clicked row's source identity", () => {
    const markup = rowDblClickMarkup();
    expect(markup).toContain("source_id");
    expect(markup).toContain("generation");
    expect(markup).toContain("entry().index");
    expect(markup).toContain("props.side");
    expect(markup).toContain("props.tab");
    expect(markup).not.toMatch(/onDblClick=\{\(\) => props\.onRowActivate\(entry\(\)\.index\)\}/);
  });

  it("checkbox and context-menu events do not also call row activation", () => {
    const checkbox = checkboxMarkup();
    expect(checkbox).toMatch(/onDblClick=\{[\s\S]*?event\.stopPropagation\(\)/);
    expect(checkbox).not.toContain("props.onRowActivate");
    expect(checkbox).not.toContain("props.onRowClick");

    const context = panel.slice(
      panel.indexOf("function publishRowContextMenu"),
      panel.indexOf("function publishRowContextMenu") + 500,
    );
    expect(context).toContain("props.onContextMenu");
    expect(context).not.toContain("props.onRowActivate");
  });
});
