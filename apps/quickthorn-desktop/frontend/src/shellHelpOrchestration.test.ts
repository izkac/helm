import { describe, expect, it, vi } from "vitest";

import { fnBarMenuItems } from "./fnbar/fnBar";
import { routeKeyDown } from "./keys/keyboardRoute";
import { createHelpOverlayLifecycle } from "./overlays/helpFocus";
import { routeExecutedShellOverlay } from "./overlays/routing";
import { createShellCommandActivator } from "./shellCommandRoute";

function closedOverlays() {
  return {
    introOpen: false,
    namePromptOpen: false,
    paletteOpen: false,
    helpOpen: false,
    hotlistOpen: false,
    historyOpen: false,
    locationsOpen: false,
    settingsOpen: false,
    viewerOpen: false,
    findOpen: false,
    multiRenameOpen: false,
    connectionsOpen: false,
    contextMenuOpen: false,
  };
}

describe("Keyboard Help entry-point orchestration", () => {
  it("routes F1, palette confirm, and fn-bar Menu through gateway then the shared post-execute route", async () => {
    const gateway = vi.fn(async (_id: string) => {
      expect(helpOpen).toBe(false);
    });
    const entries: string[] = [];
    let helpOpen = false;
    const lifecycle = createHelpOverlayLifecycle({
      getOpen: () => helpOpen,
      setOpen: (open) => {
        helpOpen = open;
      },
      capture: vi.fn(),
      restore: vi.fn(),
    });
    const postExecute = (id: string) =>
      routeExecutedShellOverlay(id, (target) => {
        if (target === "help") lifecycle.open();
      });
    const shellDeps = () => ({
      execute: gateway,
      activeTab: () => 1,
      confirmDelete: {
        mark: () => ({ tab: 1, executions: 0, invalidations: 0 }),
        request: () => true,
      },
      onExecuted: postExecute,
      onNeedsName: vi.fn(),
      onNeedsRename: () => {},
      onNeedsHotlist: vi.fn(),
      onFailed: vi.fn(),
    });
    const activate = createShellCommandActivator(shellDeps());
    const activateShellCommand = async (entry: string, id: string) => {
      entries.push(entry);
      await activate(id);
    };

    // F1 is already resolved to the registered command by core. Its resolver
    // feed owns the same gateway execution; onExecuted owns only shell routing.
    await routeKeyDown(
      {
        key: "F1",
        ctrlKey: false,
        altKey: false,
        shiftKey: false,
        preventDefault: vi.fn(),
      },
      {
        overlays: closedOverlays,
        activeTab: () => 1,
        gate: {
          mark: () => ({ tab: 1, executions: 0, invalidations: 0 }),
          noteExecution: vi.fn(),
          pending: () => null,
          request: () => true,
        },
        feed: async () => {
          entries.push("F1");
          await gateway("ui.help_open");
          return { kind: "executed", id: "ui.help_open" };
        },
        setPending: vi.fn(),
        onExecuted: postExecute,
        onNeedsName: vi.fn(),
        onNeedsRename: () => {},
        onNeedsHotlist: vi.fn(),
        onFailed: vi.fn(),
        onUnbound: vi.fn(),
      },
    );
    expect(helpOpen).toBe(true);
    lifecycle.close();

    await activateShellCommand("palette-confirm", "ui.help_open");
    expect(helpOpen).toBe(true);
    lifecycle.close();

    const helpMenuItem = fnBarMenuItems([
      {
        id: "ui.help_open",
        title: "Keyboard Help",
        category: "Ui",
        bindings: ["F1"],
        args_schema: {},
      },
    ]).find((item) => item.id === "ui.help_open");
    expect(helpMenuItem?.label).toBe("Keyboard Help");
    await activateShellCommand("fnbar-menu", helpMenuItem!.id);
    expect(helpOpen).toBe(true);

    expect(entries).toEqual(["F1", "palette-confirm", "fnbar-menu"]);
    expect(gateway.mock.calls).toEqual([
      ["ui.help_open"],
      ["ui.help_open"],
      ["ui.help_open"],
    ]);
  });

  it("does not open Help for a different successfully executed command", async () => {
    let helpOpen = false;
    const lifecycle = createHelpOverlayLifecycle({
      getOpen: () => helpOpen,
      setOpen: (open) => {
        helpOpen = open;
      },
      capture: vi.fn(),
      restore: vi.fn(),
    });
    const target = routeExecutedShellOverlay("ui.theme_cycle", (routed) => {
      if (routed === "help") lifecycle.open();
    });
    expect(target).toBeNull();
    expect(helpOpen).toBe(false);
  });
});
