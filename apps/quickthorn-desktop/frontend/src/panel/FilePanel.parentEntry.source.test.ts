import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

// pane-parent-entry: FilePanel renders the core-emitted parent row by its wire
// flag. These pin the wiring the virtualized pane cannot show in a unit test;
// the drawn row is proven in the desktop acceptance run.
const source = readFileSync(fileURLToPath(new URL("./FilePanel.tsx", import.meta.url)), "utf8");
const compact = source.replace(/\s+/g, "");

describe("FilePanel parent entry wiring", () => {
  it("sizes the virtualized view as content plus the parent row", () => {
    expect(source).toContain("const listingTotal = () => initialReading() ? 0 : viewLength(window_(), props.total);");
  });

  it("keeps the footer item count to content entries", () => {
    expect(compact).toContain("listingTotal:contentTotal(window_(),props.total),");
  });

  it("identifies the row by the flag and never by its name", () => {
    expect(source).toContain("isParentRow(entry().row)");
    expect(source).not.toMatch(/\.name\s*===\s*"\.\."/);
  });

  it("draws no selection checkbox on the parent row", () => {
    expect(compact).toContain(
      '<Showwhen={!isParentRow(entry().row)}fallback={<spanclass="row__check-slot"aria-hidden="true"/>}><inputtype="checkbox"',
    );
  });

  it("draws the up-arrow glyph instead of the folder icon", () => {
    expect(compact).toContain("<ParentEntryIcon/>");
    expect(source).toContain("phosphorPaths.arrowUp");
  });

  it("leaves Ext, Size and Modified empty on the parent row", () => {
    expect(compact).toContain("parentEntryCells(entry().row).size");
    expect(compact).toContain("parentEntryCells(entry().row).modified");
    expect(compact).toContain("parentEntryCells(entry().row).extension");
  });

  it("never arms a drag from the parent row", () => {
    expect(compact).toContain("if(isParentRow(entry().row))return;props.onPointerDragDown(");
  });

  it("activates the parent row through the same gateway route as any row", () => {
    // No second way up: double-click forwards the view index to core, which
    // runs nav.parent for the parent entry.
    const dbl = compact.slice(compact.indexOf("onDblClick={()=>{"), compact.indexOf("onContextMenu={(event)=>openNativeContextMenu"));
    expect(dbl).toContain("props.onRowActivate({index:entry().index,");
    expect(dbl).not.toContain("isParentRow");
  });
});
