import { readFileSync } from "node:fs";
import ts from "typescript";
import { describe, expect, it, vi } from "vitest";

import type { FileDestination } from "../generated/api";
import { NativeDragController, type NativeDragEvent } from "./nativeDrag";
import { PointerDrag } from "./pointerDrag";

/**
 * Task 2.4 (`pane-mouse-actions`): the new pane mouse entry points never commit
 * an inline rename draft. The folder context menu and each of its actions, a
 * drag start, and a drop onto a child row, the background or the other pane all
 * leave the edited row the way a click-away does, so they suspend the draft with
 * its text and captured identity (`inline-rename`). Wheel scroll and resize keep
 * the landed rule: only recycling the edited row suspends it.
 *
 * The drag controllers are covered by value. The shell and panel are not
 * mountable under `environment: "node"`, so their wiring is pinned by source,
 * as `paneRenameShell.source.test.ts` does for the landed entry points.
 */

const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const shell = ts.createSourceFile("main.tsx", main, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
const compact = (text: string) => text.replace(/\s+/g, "");

const SUSPEND = 'suspendRename("left-the-row")';
const COMMITS = /submitRenameDraft|applyPaneRenameKey|renameKeyDown|settlePaneRename|"file\.rename"/;

function find<T extends ts.Node>(match: (node: ts.Node) => node is T): T | undefined {
  let found: T | undefined;
  const visit = (node: ts.Node) => {
    if (found != null) return;
    if (match(node)) {
      found = node;
      return;
    }
    ts.forEachChild(node, visit);
  };
  visit(shell);
  return found;
}

function functionBody(name: string): string {
  const declaration = find((node): node is ts.FunctionDeclaration =>
    ts.isFunctionDeclaration(node) && node.name?.text === name && node.body != null);
  return declaration?.body?.getText(shell) ?? "";
}

function constructedWith(constructor: string): string {
  const expression = find((node): node is ts.NewExpression =>
    ts.isNewExpression(node) && node.expression.getText(shell) === constructor);
  return expression?.arguments?.[0]?.getText(shell) ?? "";
}

function calledWith(callee: string): string {
  const call = find((node): node is ts.CallExpression =>
    ts.isCallExpression(node) && node.expression.getText(shell) === callee);
  return call?.arguments[0]?.getText(shell) ?? "";
}

const source = { source_id: 8, pane: "left" as const, tab: 1, generation: 2, fallback_index: 3 };
const paneFolder: FileDestination = { pane: "right", tab: 2, path: "/right", source_id: 7 };
const childRow: FileDestination = { ...paneFolder, row: { index: 4, generation: 3, entry_token: "t-4" } };
const leftPane: FileDestination = { pane: "left", tab: 1, path: "/left", source_id: 6 };

describe("a drag start suspends the draft instead of committing it", () => {
  it("tells the shell once when a pointer gesture becomes a drag, before the drag begins", () => {
    const calls: string[] = [];
    const drag = new PointerDrag({
      native: () => {
        calls.push("native");
        return false;
      },
      start: () => calls.push("start"),
      began: () => calls.push("began"),
      over: () => undefined,
      leave: () => undefined,
      drop: () => calls.push("drop"),
      cancel: () => calls.push("cancel"),
    });

    // A press that never travels is a click; the click path owns that.
    drag.down(source, "Sftp", 10, 10);
    drag.up(false, false, childRow);
    drag.down(source, "Sftp", 10, 10);
    drag.move(12, 10, true, false, false, childRow);
    expect(calls).toEqual([]);

    drag.move(30, 10, true, false, false, childRow);
    drag.move(40, 10, true, false, false, childRow);
    drag.up(false, false, childRow);
    expect(calls).toEqual(["began", "native", "start", "drop"]);
  });
});

describe("a drop onto a pane suspends the draft instead of committing it", () => {
  function native(calls: string[]) {
    const deps = {
      prepare: vi.fn(async () => 4), start: vi.fn(async () => {}), cancel: vi.fn(async () => {}),
      finish: vi.fn(async () => {}), feedback: vi.fn(), message: vi.fn(), accepted: vi.fn(),
      importFiles: vi.fn(async () => {
        calls.push("import");
        return 9;
      }),
      dropped: () => calls.push("dropped"),
    };
    return new NativeDragController(deps);
  }

  it.each([
    ["a child row", childRow, false],
    ["the background", paneFolder, false],
    ["the other pane of a drag out of Quickthorn", paneFolder, true],
  ] as const)("reports a drop onto %s once, before importing", async (_name, target, withinQuickthorn) => {
    const calls: string[] = [];
    const drag = native(calls);
    const over: NativeDragEvent = {
      id: 30, kind: "over", x: 1, y: 2, withinQuickthorn, sourcePane: withinQuickthorn ? "left" : null, shift: false, ctrl: false,
    };
    await drag.event(over, target);
    expect(calls).toEqual([]);

    const drop = { ...over, kind: "drop" as const, paths: ["/a"] };
    await drag.event(drop, target);
    // A repeated native callback for the same drop is not a second drop.
    await drag.event(drop, target);
    expect(calls).toEqual(["dropped", "import"]);
  });

  it("does not report a drop that landed on no pane", async () => {
    const calls: string[] = [];
    const drag = native(calls);
    const over: NativeDragEvent = { id: 31, kind: "over", x: 1, y: 2, withinQuickthorn: true, sourcePane: "left", shift: false, ctrl: false };
    await drag.event(over, paneFolder);
    await drag.event({ ...over, kind: "drop", paths: ["/a"] }, null);
    // The same-pane drop of a drag out of Quickthorn is no drop target either.
    await drag.event({ ...over, id: 32, kind: "drop", paths: ["/a"] }, leftPane);
    expect(calls).toEqual([]);
  });
});

describe("the shell wires every new entry point to suspend, never to submit", () => {
  it("suspends before the folder menu opens and before each folder action runs", () => {
    const open = functionBody("openFolderContextMenu");
    expect(open.indexOf(SUSPEND)).toBeGreaterThan(-1);
    expect(open.indexOf(SUSPEND)).toBeLessThan(open.indexOf("await "));

    const activate = functionBody("activateOpenFolderContextMenu");
    expect(activate.indexOf(SUSPEND)).toBeGreaterThan(-1);
    expect(activate.indexOf(SUSPEND)).toBeLessThan(activate.indexOf("activateFolderContextMenuCommand("));
  });

  it("keeps rename submission out of every folder menu path", () => {
    for (const name of ["openFolderContextMenu", "activateOpenFolderContextMenu", "performFolderMenuAction", "validateFolderToken"]) {
      const body = functionBody(name);
      expect(body, name).not.toBe("");
      expect(body, name).not.toMatch(COMMITS);
    }
  });

  it("builds the drag controllers with the suspension and no rename submission", () => {
    const pointer = constructedWith("PointerDrag");
    expect(compact(pointer)).toContain(compact(`began: () => ${SUSPEND}`));
    expect(pointer).not.toMatch(COMMITS);

    const nativeDrag = constructedWith("NativeDragController");
    expect(compact(nativeDrag)).toContain(compact(`dropped: () => ${SUSPEND}`));
    expect(nativeDrag).not.toMatch(COMMITS);

    const orchestrator = calledWith("createDragDropOrchestrator");
    expect(orchestrator).not.toBe("");
    expect(orchestrator).not.toMatch(COMMITS);
  });
});

describe("scroll and resize keep the landed recycle rule", () => {
  it("selecting text inside the editor never arms a row drag", () => {
    const start = panel.indexOf('class="row__rename row__rename-input"');
    expect(start).toBeGreaterThan(-1);
    const editor = panel.slice(start, panel.indexOf("/>", start));
    expect(editor).toContain("onMouseDown={(event) => event.stopPropagation()}");
  });

  it("only moves the listing on resize and wheel; an editor recycled away is what suspends", () => {
    const factory = compact(panel).match(/createViewportResizeCorrection\(\{(.*?)\}\);/)?.[1] ?? "";
    expect(factory).not.toBe("");
    expect(factory).not.toMatch(/renam|suspend/i);
    expect(panel).toContain("onScroll={() => void fetchWindow()}");
    expect(panel).toContain("onRenameEditorUnmounted?.()");
    expect(main).toContain("onRenameEditorUnmounted={() => renameScrolled()}");
    const scrolled = functionBody("renameScrolled");
    expect(scrolled).toContain('suspendRename("scrolled")');
    expect(scrolled).not.toMatch(COMMITS);
  });
});
