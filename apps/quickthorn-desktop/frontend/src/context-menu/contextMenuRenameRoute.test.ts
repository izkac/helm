import { readFileSync } from "node:fs";
import { describe, expect, it, vi } from "vitest";

import { activateContextMenuCommand, type ContextMenuIntent } from "./contextMenuOrchestration";
import { routeShellCommand } from "../shellCommandRoute";

/**
 * The desktop-shell contract: a context action reaches the workspace through
 * the shell's *one* command-id entry point, and the menu component holds no
 * cursor or selection state and sends no bridge command itself.
 *
 * `pane-inline-rename` widened `file.rename` from the generic name dialog to
 * the row's inline editor, so this pins the menu path to the widened route:
 * the same `routeShellCommand` the palette and the fn-bar call.
 */
const source = readFileSync(new URL("./ContextMenu.tsx", import.meta.url), "utf8");
const orchestration = readFileSync(
  new URL("./contextMenuOrchestration.ts", import.meta.url),
  "utf8",
);

const intent: ContextMenuIntent = {
  side: "left",
  tab: 9,
  index: 3,
  anchor: { x: 10, y: 10 },
  origin: {} as HTMLElement,
};

function shellDependencies() {
  return {
    execute: vi.fn(async () => undefined),
    activeTab: () => 9,
    confirmDelete: {
      mark: () => ({ tab: 9, executions: 0, invalidations: 0 }),
      request: () => true,
    },
    onExecuted: vi.fn(),
    onNeedsName: vi.fn(),
    onNeedsRename: vi.fn(),
    onNeedsHotlist: vi.fn(),
    onFailed: vi.fn(),
  };
}

describe("context-menu Rename reaches the one shell command route", () => {
  it("closes, validates, then routes file.rename to the inline editor", async () => {
    const order: string[] = [];
    const deps = shellDependencies();
    let calls = 0;

    const routed = await activateContextMenuCommand(intent, "file.rename", {
      close: () => order.push("close"),
      isCurrent: () => true,
      // This is exactly what main.tsx passes: the shared route, not a bridge
      // command and not a second rename path.
      route: async (id) => {
        order.push("route");
        calls += 1;
        return routeShellCommand(id, deps);
      },
      validate: async () => {
        order.push("validate");
        return true;
      },
    });

    expect(routed).toBe(true);
    // Validation precedes the close, and the close precedes the dispatch.
    expect(order).toEqual(["validate", "close", "route"]);
    expect(calls).toBe(1);
    // The inline editor's own outcome — not the generic NameArgs dialog.
    expect(deps.onNeedsRename).toHaveBeenCalledWith("file.rename");
    expect(deps.onNeedsName).not.toHaveBeenCalled();
    expect(deps.execute).not.toHaveBeenCalled();
  });

  it("still routes the dialog-backed commands to the name dialog", async () => {
    for (const id of ["file.mkdir", "file.create"]) {
      const deps = shellDependencies();
      await activateContextMenuCommand(intent, id, {
        close: () => {},
        isCurrent: () => true,
        route: (routedId) => routeShellCommand(routedId, deps),
        validate: async () => true,
      });
      expect(deps.onNeedsName).toHaveBeenCalledWith(id);
      expect(deps.onNeedsRename).not.toHaveBeenCalled();
    }
  });

  it("dispatches nothing when the menu's scope has gone stale", async () => {
    const deps = shellDependencies();
    const routed = vi.fn(async (id: string) => routeShellCommand(id, deps));

    const accepted = await activateContextMenuCommand(intent, "file.rename", {
      close: () => {},
      isCurrent: () => true,
      route: routed,
      validate: async () => false,
    });

    expect(accepted).toBe(false);
    expect(routed).not.toHaveBeenCalled();
    expect(deps.onNeedsRename).not.toHaveBeenCalled();
  });
});

describe("the menu component holds no cursor state and sends no bridge command", () => {
  it("never imports a command transport boundary", () => {
    expect(source).not.toMatch(/coreCommandBridge|dispatch_command|@tauri-apps\/api\/core/);
    expect(source).not.toMatch(/CoreCommandGateway/);
  });

  it("reports the chosen id to the shell instead of acting on it", () => {
    // The menu's only output is `onActivate(id)`; the shell owns resolution.
    expect(source).toContain("onActivate");
    expect(orchestration).toContain("dependencies.route(id)");
  });
});
