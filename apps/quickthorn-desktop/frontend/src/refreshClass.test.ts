import { readFileSync } from "node:fs";
import { join } from "node:path";

import { describe, expect, it } from "vitest";

import { isCursorOrSelectionOnly, paneChromeIdentity, reordersActiveWindow } from "./refreshClass";

describe("workspace refresh class", () => {
  it("refreshes both active tab windows after Compare Directories", () => {
    const shell = readFileSync(join(__dirname, "main.tsx"), "utf8");
    expect(shell).toMatch(/if \(id === "panel\.compare_dirs"\) \{[\s\S]*?setStale\(ws\.left\.active_tab,[^\n]*\);\s*setStale\(ws\.right\.active_tab,/);
  });

  it("treats cursor and selection chords as light refreshes", () => {
    expect(isCursorOrSelectionOnly("cursor.down")).toBe(true);
    expect(isCursorOrSelectionOnly("cursor.page_up")).toBe(true);
    expect(isCursorOrSelectionOnly("select.toggle")).toBe(true);
    expect(isCursorOrSelectionOnly("select.all")).toBe(true);
  });

  it("still requires a full workspace reload for path and file ops", () => {
    expect(isCursorOrSelectionOnly("nav.parent")).toBe(false);
    expect(isCursorOrSelectionOnly("nav.enter")).toBe(false);
    expect(isCursorOrSelectionOnly("panel.switch")).toBe(false);
    expect(isCursorOrSelectionOnly("file.mkdir")).toBe(false);
  });
});

/**
 * UX-10 native check (2026-11-21): on a fed Find-results pane, Ctrl+F3..F6
 * (`view.sort`) re-sorted the hits in core but the pane kept its old rows and
 * header. A fed re-sort emits no listing event, and the header's chrome
 * identity came from the folder's sort underneath, which does not move.
 */
describe("fed pane keyboard sort (UX-10)", () => {
  it("re-queries the active window after view.sort", () => {
    expect(reordersActiveWindow("view.sort")).toBe(true);
    expect(reordersActiveWindow("nav.parent")).toBe(false);
  });

  it("a fed pane's chrome identity follows its revision; a folder pane's does not", () => {
    const folder = { path: "/C/w", listing_kind: "directory", sort_key: "Name", sort_direction: "Asc" };
    const fed = { ...folder, listing_kind: "find_results" };
    expect(paneChromeIdentity(folder, 1)).toBe(paneChromeIdentity(folder, 2));
    expect(paneChromeIdentity(fed, 1)).not.toBe(paneChromeIdentity(fed, 2));
  });

  it("the shell uses both", () => {
    const shell = readFileSync(join(__dirname, "main.tsx"), "utf8");
    expect(shell).toContain("chromeIdentity={paneChromeIdentity(fileTab(), props.revisionOf(fileTab().tab))}");
    expect(shell).toContain("if (reordersActiveWindow(id)");
  });
});
