import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import type { Command, FileDestination, WorkspaceSnapshot } from "../generated/api";
import { QUICKTHORN_DRAG_MIME, beginDrag, decideDrop, emptyDragState, type DropRequest } from "./dragDrop";
import { createDragDropOrchestrator } from "./dragDropOrchestrator";
import { NativeDragController } from "./nativeDrag";
import { PointerDrag } from "./pointerDrag";

const paneFolder: FileDestination = { pane: "right", tab: 21, path: "/right", source_id: 7 };
const child: FileDestination = { ...paneFolder, row: { index: 11, generation: 33, entry_token: "t-child" } };
const source = { source_id: 5, pane: "left" as const, tab: 11, generation: 313, fallback_index: 7 };
const dragSource = { pane: "left" as const, tab: 11, index: 7, generation: 313 };

function dropRequest(overrides: Partial<DropRequest> = {}): DropRequest {
  return { pane: "right", tab: 21, types: [QUICKTHORN_DRAG_MIME], ctrlKey: false, shiftKey: false, ...overrides };
}

describe("internal drop carries the drop-time destination", () => {
  it("drops onto the child row hovered at release, inside the first captured folder", () => {
    const drop = vi.fn(), cancel = vi.fn();
    const drag = new PointerDrag({ native: () => false, start: vi.fn(), over: vi.fn(), drop, cancel });
    drag.down(source, "Sftp", 10, 10);
    drag.move(30, 10, true, false, false, paneFolder);
    drag.up(false, false, child);
    expect(drop).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ pane: "right", tab: 21, destination: child }));
    expect(cancel).not.toHaveBeenCalled();
  });

  it("still cancels when the folder changed, whatever row is under the pointer", () => {
    const drop = vi.fn(), cancel = vi.fn();
    const drag = new PointerDrag({ native: () => false, start: vi.fn(), over: vi.fn(), drop, cancel });
    drag.down(source, "Sftp", 10, 10);
    drag.move(30, 10, true, false, false, paneFolder);
    drag.up(false, false, { ...child, path: "/right/docs" });
    expect(drop).not.toHaveBeenCalled();
    expect(cancel).toHaveBeenCalledTimes(1);
  });

  it("puts the destination on the operation only when it names the request's pane and tab", () => {
    const live = beginDrag(emptyDragState(), dragSource);
    expect(decideDrop(live, dropRequest({ destination: child }))?.destination).toEqual(child);
    expect(decideDrop(live, dropRequest({ destination: { ...child, tab: 22 } }))).toBeNull();
    expect(decideDrop(live, dropRequest({ destination: { ...child, pane: "left" } }))).toBeNull();
  });

  it.each([
    [{ ctrlKey: false, shiftKey: false }, "copy"],
    [{ ctrlKey: true, shiftKey: false }, "copy"],
    [{ ctrlKey: false, shiftKey: true }, "move"],
    [{ ctrlKey: true, shiftKey: true }, "copy"],
  ] as const)("hands the gateway the destination with modifiers %o as %s", async (modifiers, effect) => {
    let state = emptyDragState();
    const transfer = vi.fn(async () => "executed" as const);
    const orchestrator = createDragDropOrchestrator({
      state: () => state,
      setState: (next) => { state = next; },
      transfer,
      refreshWorkspace: async () => ({}) as never,
      publishFeedback: () => undefined,
      onExecuted: () => undefined,
      onError: () => undefined,
    });
    orchestrator.start(dragSource);
    orchestrator.over(dropRequest({ destination: paneFolder }));
    expect(await orchestrator.drop(dropRequest({ ...modifiers, destination: child }))).toBe("executed");
    expect(transfer).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
      sourcePane: "left", sourceIndex: 7, destinationPane: "right", destinationTab: 21, destination: child, effect,
    }));
  });
});

describe("gateway transfer sends the captured destination to core", () => {
  const workspace = { active_side: "left", left: { active_tab: 11 }, right: { active_tab: 21 } } as unknown as WorkspaceSnapshot;
  function intent(effect: "copy" | "move", destination: FileDestination) {
    return {
      sourcePane: "left" as const, sourceTab: 11, sourceIndex: 7, sourceGeneration: 313,
      destinationPane: "right" as const, destinationTab: 21, effect, destination,
      refreshWorkspace: async () => workspace,
    };
  }

  it.each(["copy", "move"] as const)("file.%s carries the destination after the source cursor lands", async (effect) => {
    const sent: Command[] = [];
    const gateway = new CoreCommandGateway(async (command) => { sent.push(command); return null; });
    await expect(gateway.transfer(intent(effect, child))).resolves.toBe("executed");
    expect(sent).toEqual([
      { Execute: { id: "tab.activate", args: { tab: 11 } } },
      { Execute: { id: "cursor.to", args: { index: 7, generation: 313 } } },
      { Execute: { id: `file.${effect}`, args: { destination: child } } },
    ]);
  });

  it("refuses a destination that names another pane or tab than the transfer", async () => {
    const sent: Command[] = [];
    const gateway = new CoreCommandGateway(async (command) => { sent.push(command); return null; });
    await expect(gateway.transfer(intent("copy", { ...child, tab: 22 }))).resolves.toBe("stale");
    expect(sent).toEqual([]);
  });
});

describe("native import carries the drop-time destination", () => {
  function fixture() {
    const deps = { prepare: vi.fn(async () => 4), start: vi.fn(async () => {}), cancel: vi.fn(async () => {}),
      finish: vi.fn(async () => {}), importFiles: vi.fn(async () => 9), feedback: vi.fn(), message: vi.fn(), accepted: vi.fn() };
    return { deps, drag: new NativeDragController(deps) };
  }
  const over = { id: 12, kind: "over" as const, x: 1, y: 2, withinQuickthorn: false, sourcePane: null, shift: false, ctrl: false };

  it("imports into the child row under the drop, not the first hovered folder", async () => {
    const { deps, drag } = fixture();
    await drag.event(over, paneFolder);
    await drag.event({ ...over, kind: "drop", paths: ["/external/a.txt"] }, child);
    expect(deps.importFiles).toHaveBeenCalledExactlyOnceWith(child, ["/external/a.txt"], false);
    expect(deps.finish).toHaveBeenCalledWith(12, true);
  });

  it("refuses a drop whose folder changed even over a child row", async () => {
    const { deps, drag } = fixture();
    await drag.event(over, paneFolder);
    await drag.event({ ...over, kind: "drop", paths: ["/external/a.txt"] }, { ...child, path: "/right/docs" });
    expect(deps.importFiles).not.toHaveBeenCalled();
    expect(deps.finish).toHaveBeenCalledWith(12, false);
  });
});

describe("production drop target wiring", () => {
  const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
  const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

  it("resolves native and pointer drop targets through the pane's registered resolver", () => {
    expect(main).toContain("const resolve = dropTargetResolvers.get(`${side}:${tab.tab}`);");
    expect(main).toContain("resolve(folder, event.x, event.y)");
    expect(main.match(/registerDropTargetResolver=\{registerDropTargetResolver\}/g)).toHaveLength(2);
    expect(main).toContain("registerDropTargetResolver={props.registerDropTargetResolver}");
  });

  it("registers a resolver that reads the currently rendered window at the pointer", () => {
    expect(panel).toContain("props.registerDropTargetResolver");
    expect(panel).toContain("document.elementFromPoint(x, y)");
    expect(panel).toContain("hoveredRowAt(");
    expect(panel).toContain("dropDestination(folder,");
    expect(panel).toContain("rowAt: (index) => rowAtListingIndex(rendered.rows, held()?.offset ?? 0, index)");
  });
});
