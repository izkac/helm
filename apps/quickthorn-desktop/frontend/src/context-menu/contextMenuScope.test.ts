import { describe, expect, it, vi } from "vitest";

import type { ContextScope } from "../generated/api";
import {
  activateContextMenuCommand,
  contextMenuActionRequiresValidation,
  contextPrepareArgs,
  formatContextMenuScope,
  openContextMenuAfterCursorPlacement,
  type ContextMenuIntent,
} from "./contextMenuOrchestration";

const origin = {} as HTMLElement;

function intent(overrides: Partial<ContextMenuIntent> = {}): ContextMenuIntent {
  return {
    side: "right",
    tab: 42,
    index: 8,
    anchor: { x: 120, y: 80 },
    origin,
    invocation: "pointer",
    ...overrides,
  };
}

function scope(overrides: Partial<ContextScope> = {}): ContextScope {
  return {
    count: 3,
    name: "beta.txt",
    token: 91,
    revision: 4,
    parent_only: false,
    ...overrides,
  };
}

describe("context menu captured scope", () => {
  it("prepares pointer targets with the row index and omits index for keyboard", () => {
    const pointer = intent({
      invocation: "pointer",
      index: 8,
      source: { pane: "right", tab: 42, source_id: 7, generation: 3, fallback_index: 8 },
    });
    const keyboard = intent({ invocation: "keyboard", index: 8 });
    const pointerArgs = contextPrepareArgs(pointer);
    const keyboardArgs = contextPrepareArgs(keyboard);

    expect(pointerArgs.index).toBe(pointer.index);
    expect(pointerArgs.generation).toBe(pointer.source?.generation);
    expect(pointerArgs.source_id).toBe(pointer.source?.source_id);
    expect(keyboardArgs.index).toBeUndefined();
    expect(Object.prototype.hasOwnProperty.call(keyboardArgs, "index")).toBe(false);
  });

  it("publishes the prepared count and name before the menu opens", async () => {
    const captured = scope({ count: 12, name: "gamma.log", token: 55 });
    const publishOpen = vi.fn();
    const prepareScope = vi.fn(async () => captured);

    await openContextMenuAfterCursorPlacement(intent(), {
      prepareScope,
      isCurrent: () => true,
      publishOpen,
    });

    expect(prepareScope).toHaveBeenCalled();
    expect(publishOpen).toHaveBeenCalledWith(
      expect.objectContaining({
        scope: captured,
      }),
    );
    const header = formatContextMenuScope(captured);
    expect(header).toContain(captured.name);
    expect(header).toContain(String(captured.count));
  });

  it("refuses Copy when context validation is stale and does not route", async () => {
    expect(contextMenuActionRequiresValidation("file.copy")).toBe(true);
    expect(contextMenuActionRequiresValidation("file.move")).toBe(true);
    expect(contextMenuActionRequiresValidation("view.open")).toBe(false);

    const order: string[] = [];
    const route = vi.fn(async () => {
      order.push("route");
    });
    const prepared = intent({ scope: scope({ token: 91 }) });

    await expect(
      activateContextMenuCommand(prepared, "file.copy", {
        close: () => order.push("close"),
        isCurrent: () => true,
        validate: async () => {
          order.push("validate");
          return false;
        },
        route,
      }),
    ).resolves.toBe(false);
    expect(order).toEqual(["validate", "close"]);
    expect(route).not.toHaveBeenCalled();
  });

  it("validates then copies only while the captured token is still live", async () => {
    const order: string[] = [];
    const route = vi.fn(async () => {
      order.push("route");
    });
    const prepared = intent({ scope: scope({ token: 91 }) });

    await expect(
      activateContextMenuCommand(prepared, "file.copy", {
        close: () => order.push("close"),
        isCurrent: () => true,
        validate: async (current) => {
          order.push("validate");
          return current.scope?.token === 91;
        },
        route,
      }),
    ).resolves.toBe(true);
    expect(order).toEqual(["validate", "close", "route"]);
    expect(route).toHaveBeenCalledWith("file.copy");
  });
});
