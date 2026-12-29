import { describe, expect, it, vi } from "vitest";

import { CoreCommandGateway } from "../coreCommandGateway";
import type { ChosenScope } from "../generated/api";
import { ConfirmDeleteGate } from "../keys/confirmDelete";
import { routeShellCommand } from "../shellCommandRoute";
import {
  activateContextMenuCommand,
  createContextMenuDismissal,
  deriveKeyboardContextMenuIntent,
  openContextMenuAfterCursorPlacement,
  type ContextMenuIntent,
} from "./contextMenuOrchestration";

const intent: ContextMenuIntent = {
  side: "right",
  tab: 42,
  index: 8,
  anchor: { x: 120, y: 80 },
  origin: {} as HTMLElement,
};

describe("context menu orchestration", () => {
  it("publishes only after pointer routing lands and identity is still current", async () => {
    const order: string[] = [];
    const placeCursor = vi.fn(async () => {
      order.push("place");
      return true;
    });
    const publishOpen = vi.fn(() => order.push("publish"));

    await openContextMenuAfterCursorPlacement(intent, {
      placeCursor,
      isCurrent: ({ side, tab }) => side === "right" && tab === 42,
      publishOpen,
    });

    expect(order).toEqual(["place", "publish"]);
    expect(placeCursor).toHaveBeenCalledWith("right", 8);
    expect(publishOpen).toHaveBeenCalledWith(intent);
  });

  it.each([
    { placed: false, current: true },
    { placed: true, current: false },
  ])("refuses a failed or stale open: %o", async ({ placed, current }) => {
    const publishOpen = vi.fn();
    await openContextMenuAfterCursorPlacement(intent, {
      placeCursor: async () => placed,
      isCurrent: () => current,
      publishOpen,
    });
    expect(publishOpen).not.toHaveBeenCalled();
  });

  it("uses the core cursor and the rendered active row for Shift+F10", () => {
    const row = { getBoundingClientRect: () => ({ left: 14, bottom: 61 }) } as HTMLElement;
    const result = deriveKeyboardContextMenuIntent({
      side: "left",
      tab: 7,
      windowOffset: 20,
      renderedRowCount: 5,
      cursorIndex: 23,
      origin: {} as HTMLElement,
      rowForIndex: (index) => (index === 23 ? row : null),
    });

    expect(result).toMatchObject({
      side: "left",
      tab: 7,
      index: 23,
      anchor: { x: 14, y: 61 },
    });
  });

  it.each([null, 19, 25])("refuses an unavailable cursor target: %s", (cursorIndex) => {
    expect(
      deriveKeyboardContextMenuIntent({
        side: "left",
        tab: 7,
        windowOffset: 20,
        renderedRowCount: 5,
        cursorIndex,
        origin: {} as HTMLElement,
        rowForIndex: () => null,
      }),
    ).toBeNull();
  });

  it("closes before dispatch and refuses a stale pane or tab", async () => {
    const order: string[] = [];
    const route = vi.fn(async () => {
      order.push("route");
    });

    await expect(
      activateContextMenuCommand(intent, "view.open", {
        close: () => order.push("close"),
        isCurrent: () => true,
        route,
      }),
    ).resolves.toBe(true);
    expect(order).toEqual(["close", "route"]);
    expect(route).toHaveBeenCalledWith("view.open");

    order.length = 0;
    route.mockClear();
    await expect(
      activateContextMenuCommand(intent, "view.open", {
        close: () => order.push("close"),
        isCurrent: ({ side, tab }) => side === "right" && tab === 99,
        route,
      }),
    ).resolves.toBe(false);
    expect(order).toEqual(["close"]);
    expect(route).not.toHaveBeenCalled();
  });
});

describe("row menu scope lifetime", () => {
  const scoped = (): ContextMenuIntent => ({
    ...intent,
    scope: { token: 7, count: 1, name: "target.txt", revision: 1, parent_only: false },
  });

  it("releases once after the route settles, even if the menu dismisses during activation", async () => {
    const release = vi.fn(async () => {});
    const lifetime = createContextMenuDismissal(release);
    const current = scoped();
    let settleRoute!: () => void;
    const route = new Promise<void>((resolve) => { settleRoute = resolve; });
    const activation = lifetime.activate(current, () =>
      activateContextMenuCommand(current, "view.open", {
        close: () => {},
        isCurrent: () => true,
        route: () => route,
      }),
    );

    expect(lifetime.dismissed(current)).toBe(false);
    expect(release).not.toHaveBeenCalled();
    settleRoute();
    await expect(activation).resolves.toBe(true);
    expect(lifetime.dismissed(current)).toBe(false);
    expect(release).toHaveBeenCalledExactlyOnceWith(7);
  });

  it("releases after a refused activation", async () => {
    const release = vi.fn(async () => {});
    const lifetime = createContextMenuDismissal(release);
    const current = scoped();
    const route = vi.fn(async () => {});

    await expect(lifetime.activate(current, () =>
      activateContextMenuCommand(current, "view.open", {
        close: () => {},
        isCurrent: () => false,
        route,
      }),
    )).resolves.toBe(false);
    expect(route).not.toHaveBeenCalled();
    expect(release).toHaveBeenCalledExactlyOnceWith(7);
  });

  it("releases when the route rejects", async () => {
    const release = vi.fn(async () => {});
    const lifetime = createContextMenuDismissal(release);
    const current = scoped();
    const error = new Error("route failed");

    await expect(lifetime.activate(current, () =>
      activateContextMenuCommand(current, "view.open", {
        close: () => {},
        isCurrent: () => true,
        route: async () => { throw error; },
      }),
    )).rejects.toBe(error);
    expect(release).toHaveBeenCalledExactlyOnceWith(7);
  });

  it("uses the same captured row for the delete refusal and its confirmation after release", async () => {
    const capture: ChosenScope = {
      pane: "right",
      tab: 42,
      source: { kind: "directory", source_id: 1, generation: 1, epoch: 1, selection_revision: 1, cursor_token: "target.txt" },
    };
    const execute = vi.fn(async (_id: string, _args?: Record<string, unknown>) => {})
      .mockRejectedValueOnce({ api: { kind: "ConfirmationRequired", target: "/target.txt" } });
    const confirmDelete = new ConfirmDeleteGate(execute, {
      onPromptChange: () => {},
      onError: () => {},
      onDeleted: () => {},
    });
    const release = vi.fn(async () => {});
    await createContextMenuDismissal(release).activate(scoped(), async () => {
      await routeShellCommand("file.trash", {
        execute,
        activeTab: () => capture.tab,
        confirmDelete,
        onExecuted: () => {},
        onNeedsName: () => {},
        onNeedsRename: () => {},
        onNeedsHotlist: () => {},
        onFailed: () => {},
      }, capture);
      return true;
    });

    expect(release).toHaveBeenCalledExactlyOnceWith(7);
    await confirmDelete.accept();
    expect(execute.mock.calls).toEqual([
      ["file.trash", { capture }],
      ["file.trash", { confirmed: true, capture }],
    ]);
  });

  it("does not execute Pack when its context scope no longer validates", async () => {
    const error = new Error("context target changed");
    const send = vi.fn(async () => null).mockRejectedValueOnce(error);
    const gateway = new CoreCommandGateway(send);

    await expect(gateway.executeContextPack(7, { name: "target.zip" })).rejects.toBe(error);
    expect(send.mock.calls).toEqual([[{
      Execute: { id: "select.context_validate", args: { token: 7 } },
    }]]);
  });
});
