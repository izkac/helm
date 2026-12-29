import { describe, expect, it } from "vitest";

import type { Row } from "../generated/api";
import { dropDestination, hoveredRowAt, type RenderedListing } from "./dropDestination";

const folder = { pane: "right" as const, tab: 21, path: "/right" };

function row(name: string, is_dir: boolean, entry_token?: string): Row {
  return {
    name,
    size: 0,
    is_dir,
    is_symlink: false,
    is_hidden: false,
    mtime: null,
    selected: false,
    pending_cut: false,
    ...(entry_token === undefined ? {} : { entry_token }),
  } as Row;
}

/** A window rendered from listing index 10: parent, child dir, file, dir without a token. */
function listing(overrides: Partial<RenderedListing> = {}): RenderedListing {
  const rows = [{ ...row("..", true), is_parent: true }, row("child", true, "t-child"), row("note.txt", false, "t-note"), row("bare", true)];
  return {
    source_id: 7,
    generation: 33,
    rowAt: (index) => rows[index - 10] ?? null,
    ...overrides,
  };
}

function rowElement(id: string, name: string) {
  const node = { id, getAttribute: (attribute: string) => (attribute === "aria-label" ? name : null) };
  return { closest: (selector: string) => (selector === ".row" ? node : null) } as unknown as Element;
}
const background = { closest: () => null } as unknown as Element;

describe("hovered row under the pointer", () => {
  it("reads a rendered row's index and name, and nothing over background", () => {
    expect(hoveredRowAt(rowElement("pane-right-row-11", "child"), "right")).toEqual({ index: 11, name: "child" });
    expect(hoveredRowAt(background, "right")).toBeNull();
    expect(hoveredRowAt(null, "right")).toBeNull();
  });

  it("never lets another pane's row node address this pane's listing", () => {
    const foreign = hoveredRowAt(rowElement("pane-left-row-11", "child"), "right");
    expect(foreign).not.toBeNull();
    expect(dropDestination(folder, listing(), foreign)).toBeNull();
  });
});

describe("drop destination from the rendered window", () => {
  it("targets a real child directory row with its captured identity", () => {
    expect(dropDestination(folder, listing(), { index: 11, name: "child" })).toEqual({
      ...folder,
      source_id: 7,
      row: { index: 11, generation: 33, entry_token: "t-child" },
    });
  });

  it("targets the pane folder over background or an ordinary file row", () => {
    const paneFolder = { ...folder, source_id: 7 };
    expect(dropDestination(folder, listing(), null)).toEqual(paneFolder);
    const overFile = dropDestination(folder, listing(), { index: 12, name: "note.txt" });
    expect(overFile).toEqual(paneFolder);
    expect(overFile).not.toHaveProperty("row");
  });

  it("refuses the synthetic parent row", () => {
    expect(dropDestination(folder, listing(), { index: 10, name: ".." })).toBeNull();
  });

  it("refuses a recycled or unrendered row node instead of guessing", () => {
    // The node still shows `docs`, but the current window holds `child` there.
    expect(dropDestination(folder, listing(), { index: 11, name: "docs" })).toBeNull();
    expect(dropDestination(folder, listing(), { index: 99, name: "child" })).toBeNull();
    expect(dropDestination(folder, listing({ source_id: null }), { index: 11, name: "child" })).toBeNull();
    expect(dropDestination(folder, null, { index: 11, name: "child" })).toBeNull();
  });

  it("keeps a pane folder usable before its listing identity is known, and omits a missing token", () => {
    expect(dropDestination(folder, null, null)).toEqual(folder);
    expect(dropDestination(folder, listing(), { index: 13, name: "bare" })).toEqual({
      ...folder,
      source_id: 7,
      row: { index: 13, generation: 33 },
    });
  });
});
