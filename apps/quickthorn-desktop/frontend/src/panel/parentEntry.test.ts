import { describe, expect, it } from "vitest";
import type { Row } from "../generated/api";
import { contentTotal, isParentRow, parentEntryCells, viewLength } from "./parentEntry";

function row(overrides: Partial<Row>): Row {
  return {
    name: "entry",
    size: 0,
    is_dir: false,
    is_symlink: false,
    is_hidden: false,
    mtime: null,
    selected: false,
    ...overrides,
  } as Row;
}

describe("parent entry (pane-parent-entry)", () => {
  it("sizes the view for the content rows plus the pinned parent row", () => {
    const content = 9;
    expect(viewLength({ total: content, has_parent_entry: true }, 0)).toBe(content + 1);
    expect(viewLength({ total: content, has_parent_entry: false }, 0)).toBe(content);
    expect(viewLength({ total: content }, 0)).toBe(content);
  });

  it("falls back to the bootstrap total before any window has landed", () => {
    const bootstrap = 42;
    expect(viewLength(null, bootstrap)).toBe(bootstrap);
    expect(viewLength(undefined, bootstrap)).toBe(bootstrap);
    expect(contentTotal(null, bootstrap)).toBe(bootstrap);
  });

  it("counts content only for the footer, never the parent row", () => {
    const content = 9;
    expect(contentTotal({ total: content, has_parent_entry: true }, 0)).toBe(content);
  });

  it("identifies the parent row by the wire flag, never by its name", () => {
    expect(isParentRow(row({ name: "..", is_dir: true, is_parent: true }))).toBe(true);
    expect(isParentRow(row({ name: "..", is_dir: true }))).toBe(false);
    expect(isParentRow(row({ name: "..", is_dir: true, is_parent: false }))).toBe(false);
    expect(isParentRow(row({ name: "anything", is_dir: true, is_parent: true }))).toBe(true);
  });

  it("draws empty Ext, Size and Modified cells rather than the em dash a real folder shows", () => {
    const parent = row({ name: "..", is_dir: true, is_parent: true, mtime: 1_700_000_000 });
    expect(parentEntryCells(parent)).toEqual({ extension: "", size: "", modified: "" });
  });
});
