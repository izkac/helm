import { describe, expect, it } from "vitest";

import type { PaneSide, Row, WindowResult } from "../generated/api";
import { panelEmptyCopy, panelState } from "./panelState";
import { activeRowOptionId, rowOptionId, virtualOptionMetadata } from "./virtualListAccessibility";
import { placeRows } from "./window";

function row(name: string): Row {
  return { is_dir: false, is_hidden: false, is_symlink: false, name, selected: false, size: name.length };
}

function window_(overrides: Partial<WindowResult>): WindowResult {
  return { complete: true, cursor_index: null, enumeration_phase: "Complete", generation: 9, listing_error: null, rows: [], total: 0, ...overrides };
}

describe("reviewed listing lifecycle invariants", () => {
  it("lets Complete and exact total decide ready versus empty even when legacy fields disagree", () => {
    const pageOutsideSlice = window_({ complete: false, rows: [], total: row("not-mounted").name.length });
    const zeroTotalWithRows = window_({ complete: false, rows: [row("stale")], total: 0 });

    expect(panelState(null, pageOutsideSlice)).toEqual({ kind: "ready" });
    expect(panelState(null, zeroTotalWithRows)).toEqual({ kind: "empty" });
  });

  it("uses filter-aware empty copy only while a committed filter is active", () => {
    expect(panelEmptyCopy("needle")).toEqual({ title: "No matching files", hint: "Clear the quick filter to show all files." });
    expect(panelEmptyCopy(null)).toEqual({ title: "This folder is empty", hint: "Nothing here yet — new files will appear automatically." });
  });

  it.each(["left", "right"] as PaneSide[])("describes the bounded %s options in the exact full result", (side) => {
    const offset = row("offset-fixture").name.length;
    const total = offset + row("tail-fixture").name.length;
    const placed = placeRows([row("a"), row("b")], offset, offset + 1);

    expect(virtualOptionMetadata(side, placed[1]!, total)).toEqual({
      id: rowOptionId(side, offset + 1),
      posInSet: offset + 2,
      setSize: total,
    });
    expect(activeRowOptionId(side, placed)).toBe(rowOptionId(side, offset + 1));
    expect(activeRowOptionId(side, placeRows([row("a")], offset, offset - 1))).toBeUndefined();
  });
});

