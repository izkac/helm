import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";

import type { FileDestination, Row } from "../generated/api";
import { QUICKTHORN_DRAG_MIME, emptyDragState, type DropRequest } from "./dragDrop";
import { createDragDropOrchestrator } from "./dragDropOrchestrator";
import { dropTargetPresentation, type DropTargetFeedback, type DropTargetListing } from "./dropTargetFeedback";
import { NativeDragController, type NativeDragEvent } from "./nativeDrag";
import { PointerDrag } from "./pointerDrag";

/**
 * Task 2.1 (`pane-mouse-actions`): drag feedback names the exact target the
 * drop submits — a child directory or the pane folder — with its Copy/Move
 * effect, and clears on every terminal path.
 */

const WINDOW_OFFSET = 5;
const GENERATION = 41;
const SOURCE_ID = 9;

function row(name: string, is_dir: boolean): Row {
  return { name, size: 1, mtime: 0, is_dir, is_symlink: false, is_hidden: false, selected: false } as Row;
}

// Two directories side by side: a label that names the wrong one must fail.
const rows: Row[] = [row("alpha.txt", false), row("docs", true), row("zeta", true)];
const DOCS_INDEX = WINDOW_OFFSET + 1;
const ZETA_INDEX = WINDOW_OFFSET + 2;
const FILE_INDEX = WINDOW_OFFSET;

const paneFolder: FileDestination = { pane: "right", tab: 21, path: "/srv/dest", source_id: SOURCE_ID };
const childAt = (index: number): FileDestination => ({
  ...paneFolder,
  row: { index, generation: GENERATION, entry_token: `token-${index}` },
});

const listing: DropTargetListing = {
  pane: "right",
  tab: 21,
  source_id: SOURCE_ID,
  generation: GENERATION,
  folderPath: paneFolder.path,
  rowAt: (index) => rows[index - WINDOW_OFFSET] ?? null,
};

const lastSegment = (path: string) => path.split("/").filter(Boolean).at(-1) ?? path;

const request = (destination: FileDestination | undefined, modifiers: Partial<DropRequest> = {}): DropRequest => ({
  pane: "right",
  tab: 21,
  types: [QUICKTHORN_DRAG_MIME],
  ctrlKey: false,
  shiftKey: false,
  ...(destination == null ? {} : { destination }),
  ...modifiers,
});

function internal(outcome: "executed" | "stale" | Error = "executed") {
  let state = emptyDragState();
  const targets: Array<DropTargetFeedback | null> = [];
  const transfer = vi.fn(async () => {
    if (outcome instanceof Error) throw outcome;
    return outcome;
  });
  const orchestrator = createDragDropOrchestrator({
    state: () => state,
    setState: (next) => { state = next; },
    transfer,
    refreshWorkspace: async () => ({}) as never,
    publishFeedback: () => undefined,
    publishTarget: (target) => targets.push(target),
    onExecuted: () => undefined,
    onError: () => undefined,
  });
  orchestrator.start({ pane: "left", tab: 11, index: 3, generation: 5 });
  return { orchestrator, targets, transfer };
}

describe("drop target feedback names the destination the drop submits", () => {
  it("labels the hovered child directory with the effect a drop would submit", async () => {
    const h = internal();
    const hovered = childAt(DOCS_INDEX);

    h.orchestrator.over(request(hovered));
    expect(dropTargetPresentation(h.targets.at(-1) ?? null, listing)).toEqual({
      rowIndex: DOCS_INDEX,
      label: `Copy into ${rows[DOCS_INDEX - WINDOW_OFFSET]!.name}`,
    });

    h.orchestrator.over(request(hovered, { shiftKey: true }));
    expect(dropTargetPresentation(h.targets.at(-1) ?? null, listing)?.label).toBe("Move into docs");

    // Ctrl wins when both modifiers are held.
    h.orchestrator.over(request(hovered, { shiftKey: true, ctrlKey: true }));
    const shown = h.targets.at(-1)!;
    expect(dropTargetPresentation(shown, listing)?.label).toBe("Copy into docs");

    expect(await h.orchestrator.drop(request(hovered, { shiftKey: true, ctrlKey: true }))).toBe("executed");
    expect(h.transfer).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      destination: shown.destination,
      effect: shown.effect,
    }));
  });

  it("follows the pointer to another child rather than keeping the first one", () => {
    const h = internal();
    h.orchestrator.over(request(childAt(DOCS_INDEX)));
    h.orchestrator.over(request(childAt(ZETA_INDEX)));
    expect(dropTargetPresentation(h.targets.at(-1) ?? null, listing)).toEqual({
      rowIndex: ZETA_INDEX,
      label: `Copy into ${rows[ZETA_INDEX - WINDOW_OFFSET]!.name}`,
    });
  });

  it("labels the pane folder over background or an ordinary file", () => {
    const h = internal();
    h.orchestrator.over(request(paneFolder));
    expect(dropTargetPresentation(h.targets.at(-1) ?? null, listing)).toEqual({
      rowIndex: null,
      label: `Copy into ${lastSegment(paneFolder.path)}`,
    });

    // A request with no captured destination is core's pane-folder fallback.
    h.orchestrator.over(request(undefined, { shiftKey: true }));
    expect(dropTargetPresentation(h.targets.at(-1) ?? null, listing)).toEqual({
      rowIndex: null,
      label: `Move into ${lastSegment(listing.folderPath!)}`,
    });
  });

  it("names root and Windows folders by their own path", () => {
    const target: DropTargetFeedback = { pane: "right", tab: 21, effect: "copy", destination: { ...paneFolder, path: "/" } };
    expect(dropTargetPresentation(target, listing)?.label).toBe("Copy into /");
    const windows: DropTargetFeedback = { ...target, destination: { ...paneFolder, path: "C:\\Users\\dest\\" } };
    expect(dropTargetPresentation(windows, listing)?.label).toBe("Copy into dest");
  });

  it("shows nothing it cannot name truthfully in this pane's rendered window", () => {
    const child: DropTargetFeedback = { pane: "right", tab: 21, effect: "copy", destination: childAt(DOCS_INDEX) };
    expect(dropTargetPresentation(child, listing)).not.toBeNull();
    expect(dropTargetPresentation(child, { ...listing, pane: "left" })).toBeNull();
    expect(dropTargetPresentation(child, { ...listing, tab: 22 })).toBeNull();
    expect(dropTargetPresentation(child, { ...listing, generation: GENERATION + 1 })).toBeNull();
    expect(dropTargetPresentation(child, { ...listing, source_id: SOURCE_ID + 1 })).toBeNull();
    expect(dropTargetPresentation({ ...child, destination: childAt(FILE_INDEX) }, listing)).toBeNull();
    expect(dropTargetPresentation({ ...child, destination: childAt(WINDOW_OFFSET + rows.length) }, listing)).toBeNull();
    expect(dropTargetPresentation(null, listing)).toBeNull();
  });
});

describe("internal drag target feedback clears on every terminal path", () => {
  const hovered = childAt(DOCS_INDEX);
  it.each([
    ["drop", async (h: ReturnType<typeof internal>) => { await h.orchestrator.drop(request(hovered)); }, "executed"],
    ["cancellation", async (h: ReturnType<typeof internal>) => { h.orchestrator.cancel(); }, "executed"],
    ["drag end", async (h: ReturnType<typeof internal>) => { h.orchestrator.end(); }, "executed"],
    ["leave", async (h: ReturnType<typeof internal>) => { h.orchestrator.leave("right"); }, "executed"],
    ["refusal", async (h: ReturnType<typeof internal>) => {
      expect(await h.orchestrator.drop(request({ ...hovered, tab: 22 }, { tab: 22 }))).toBe("refused");
    }, "executed"],
    ["stale refusal", async (h: ReturnType<typeof internal>) => {
      expect(await h.orchestrator.drop(request(hovered))).toBe("refused");
    }, "stale"],
    ["failure", async (h: ReturnType<typeof internal>) => {
      expect(await h.orchestrator.drop(request(hovered))).toBe("failed");
    }, new Error("copy failed")],
  ] as const)("clears after %s", async (_name, terminal, outcome) => {
    const h = internal(outcome);
    h.orchestrator.over(request(hovered));
    expect(h.targets.at(-1)).not.toBeNull();
    await terminal(h);
    expect(h.targets.at(-1)).toBeNull();
  });

  it("keeps the target when a different pane is left", () => {
    const h = internal();
    h.orchestrator.over(request(hovered));
    h.orchestrator.leave("left");
    expect(h.targets.at(-1)?.destination).toEqual(hovered);
  });

  it("clears when the pointer drag moves off its captured destination, and returns with it", () => {
    const h = internal();
    const drag = new PointerDrag({
      native: () => false,
      start: () => undefined,
      over: (next) => h.orchestrator.over(next),
      leave: (pane) => h.orchestrator.leave(pane),
      drop: (next) => void h.orchestrator.drop(next),
      cancel: () => h.orchestrator.cancel(),
    });
    const source = { source_id: 8, pane: "left" as const, tab: 11, generation: 5, fallback_index: 3 };
    drag.down(source, "Sftp", 10, 10);
    drag.move(40, 10, true, false, false, hovered);
    expect(h.targets.at(-1)?.destination).toEqual(hovered);

    // The synthetic parent row and other non-targets resolve to no destination.
    drag.move(41, 10, true, false, false, null);
    expect(h.targets.at(-1)).toBeNull();

    drag.move(42, 10, true, false, false, childAt(ZETA_INDEX));
    expect(h.targets.at(-1)?.destination).toEqual(childAt(ZETA_INDEX));

    // Back over the source pane is no destination either.
    drag.move(43, 10, true, false, false, { pane: "left", tab: 11, path: "/srv/src" });
    expect(h.targets.at(-1)).toBeNull();

    drag.move(44, 10, true, false, false, hovered);
    // A navigated destination pane is not the captured one.
    drag.move(45, 10, true, false, false, { ...hovered, path: "/elsewhere" });
    expect(h.targets.at(-1)).toBeNull();
  });
});

describe("native drag target feedback", () => {
  function native() {
    const deps = {
      prepare: vi.fn(async () => 4), start: vi.fn(async () => {}), cancel: vi.fn(async () => {}),
      finish: vi.fn(async () => {}), importFiles: vi.fn(async () => 9), feedback: vi.fn(), message: vi.fn(),
      accepted: vi.fn(), target: vi.fn<(target: DropTargetFeedback | null) => void>(),
    };
    return { deps, drag: new NativeDragController(deps) };
  }
  const over: NativeDragEvent = { id: 12, kind: "over", x: 1, y: 2, withinQuickthorn: true, sourcePane: "left", shift: true, ctrl: false };

  it("labels the hovered child and imports into that same destination", async () => {
    const { deps, drag } = native();
    const hovered = childAt(DOCS_INDEX);
    await drag.event(over, hovered);
    const shown = deps.target.mock.lastCall?.[0] ?? null;
    expect(dropTargetPresentation(shown, listing)).toEqual({ rowIndex: DOCS_INDEX, label: "Move into docs" });

    await drag.event({ ...over, kind: "drop", paths: ["/a"] }, hovered);
    expect(deps.importFiles).toHaveBeenCalledExactlyOnceWith(shown!.destination, ["/a"], shown!.effect === "move");
    expect(deps.target).toHaveBeenLastCalledWith(null);
  });

  it.each([
    ["leave", { kind: "leave" as const }, null],
    ["drag end", { kind: "end" as const }, null],
    ["failure", { kind: "error" as const, error: "native failed" }, null],
    ["drop", { kind: "drop" as const, paths: ["/a"] }, childAt(DOCS_INDEX)],
    ["refusal", { kind: "over" as const }, { ...childAt(DOCS_INDEX), path: "/navigated" }],
  ])("clears after %s", async (_name, terminal, target) => {
    const { deps, drag } = native();
    await drag.event(over, childAt(DOCS_INDEX));
    expect(deps.target.mock.lastCall?.[0]).not.toBeNull();
    await drag.event({ ...over, ...terminal }, target);
    expect(deps.target).toHaveBeenLastCalledWith(null);
  });
});

describe("drop target presentation leaves row geometry alone", () => {
  const css = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
  const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
  const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

  it("paints the target row with theme tokens only", () => {
    const rule = css.match(/\.row--drop-target\s*\{([\s\S]*?)\}/)?.[1] ?? "";
    expect(rule).toMatch(/var\(--accent\)/);
    // The row keeps its hairline paint alongside the highlight.
    expect(rule).toContain("var(--row-divider)");
    expect(rule).not.toMatch(
      /(^|[;{\s])(height|min-height|max-height|padding[\w-]*|margin[\w-]*|border[\w-]*|display|grid[\w-]*|gap|font[\w-]*|line-height|transform|position|inset|top|bottom|contain)\s*:/,
    );
    expect(rule).not.toMatch(/#[0-9a-f]{3,8}|rgba?\(|oklch\(/i);
    expect(rule).not.toMatch(/transition|animation/);

    const label = css.match(/\.panel__drop-target\s*\{([\s\S]*?)\}/)?.[1] ?? "";
    expect(label).toContain("position: absolute");
    expect(label).toContain("pointer-events: none");
    expect(label).toMatch(/var\(--accent\)/);
    expect(label).not.toMatch(/#[0-9a-f]{3,8}|rgba?\(|oklch\(/i);
  });

  it("renders the row highlight and label from the shell's published target", () => {
    expect(panel).toContain("dropTargetPresentation(props.dropTarget ?? null, {");
    expect(panel).toContain('"row--drop-target": dropTargetRow() === entry().index');
    expect(panel).toContain("data-testid={`pane-${props.side}-drop-target`}");
    expect(main).toContain("publishTarget: setDropTarget");
    expect(main).toContain("target: setDropTarget");
    expect(main).toContain("leave: pane => dragDrop.leave(pane)");
    expect(main.match(/dropTarget=\{dropTarget\(\)\}/g)).toHaveLength(2);
    expect(main).toContain("dropTarget={props.dropTarget}");
  });
});
