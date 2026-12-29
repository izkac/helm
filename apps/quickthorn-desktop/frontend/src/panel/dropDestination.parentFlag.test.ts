import { describe, expect, it } from "vitest";

import type { Row } from "../generated/api";
import { dropDestination, type RenderedListing } from "./dropDestination";

// pane-parent-entry: the parent row is identified by `Row.is_parent`, never
// by the name `..` (frontend-api "A consumer never needs the name to identify it").
const folder = { pane: "left" as const, tab: 3, path: "/left" };

function dir(name: string, extra: Partial<Row> = {}): Row {
  return {
    name,
    size: 0,
    is_dir: true,
    is_symlink: false,
    is_hidden: false,
    mtime: null,
    selected: false,
    pending_cut: false,
    ...extra,
  } as Row;
}

function listingOf(rows: Row[]): RenderedListing {
  return { source_id: 5, generation: 8, rowAt: (index) => rows[index] ?? null };
}

describe("drop destination and the parent row flag", () => {
  it("refuses the flagged parent row whatever it is called", () => {
    const listing = listingOf([dir("Parent folder", { is_parent: true })]);
    expect(dropDestination(folder, listing, { index: 0, name: "Parent folder" })).toBeNull();
  });

  it("treats an unflagged directory row as a real child, even one named ..", () => {
    const listing = listingOf([dir("..", { entry_token: "t-dotdot" })]);
    expect(dropDestination(folder, listing, { index: 0, name: ".." })).toEqual({
      ...folder,
      source_id: 5,
      row: { index: 0, generation: 8, entry_token: "t-dotdot" },
    });
  });
});
