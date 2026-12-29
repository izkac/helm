import { describe, expect, it, vi } from "vitest";

import { routeShellCommand } from "./shellCommandRoute";

function dependencies() {
  return {
    execute: vi.fn(async () => undefined),
    activeTab: vi.fn(() => 17),
    confirmDelete: {
      mark: vi.fn(() => ({ tab: 17, executions: 2, invalidations: 1 })),
      request: vi.fn(() => true),
    },
    onExecuted: vi.fn(),
    onNeedsName: vi.fn(),
    onNeedsRename: vi.fn(),
    onNeedsHotlist: vi.fn(),
    onFailed: vi.fn(),
  };
}

describe("shared shell command route", () => {
  it("executes an ordinary id then runs post-execute handling exactly once", async () => {
    const deps = dependencies();

    await expect(routeShellCommand("view.open", deps)).resolves.toEqual({ kind: "executed" });

    expect(deps.execute).toHaveBeenCalledOnce();
    expect(deps.execute).toHaveBeenCalledWith("view.open");
    expect(deps.onExecuted).toHaveBeenCalledOnce();
    expect(deps.onExecuted).toHaveBeenCalledWith("view.open");
  });

  // UX-02: Pack… (context menu), the palette and the fn-bar open the Pack and
  // pattern dialogs; dispatching these without an argument did nothing.
  it.each(["file.mkdir", "file.create", "file.pack", "select.pattern", "select.pattern_deselect"])(
    "opens the argument dialog without dispatching %s",
    async (id) => {
      const deps = dependencies();
      await expect(routeShellCommand(id, deps)).resolves.toEqual({ kind: "needsName" });
      expect(deps.execute).not.toHaveBeenCalled();
      expect(deps.onNeedsName).toHaveBeenCalledWith(id);
    },
  );

  it("opens the inline rename editor for file.rename instead of the name dialog", async () => {
    const deps = dependencies();
    await expect(routeShellCommand("file.rename", deps)).resolves.toEqual({
      kind: "needsRename",
    });
    expect(deps.execute).not.toHaveBeenCalled();
    expect(deps.onNeedsRename).toHaveBeenCalledWith("file.rename");
    // The generic dialog must not also open: one command, one editor.
    expect(deps.onNeedsName).not.toHaveBeenCalled();
  });

  it("keeps hotlist.go picker-only", async () => {
    const deps = dependencies();
    await expect(routeShellCommand("hotlist.go", deps)).resolves.toEqual({ kind: "needsHotlist" });
    expect(deps.execute).not.toHaveBeenCalled();
    expect(deps.onNeedsHotlist).toHaveBeenCalledOnce();
  });

  it("takes the chosen-set mark before delete dispatch and routes a typed refusal to the gate", async () => {
    const order: string[] = [];
    const refusal = {
      api: { kind: "ConfirmationRequired", target: "/fixture/target.txt" },
    };
    const deps = dependencies();
    deps.confirmDelete.mark.mockImplementation(() => {
      order.push("mark");
      return { tab: 17, executions: 2, invalidations: 1 };
    });
    deps.execute.mockImplementation(async () => {
      order.push("execute");
      throw refusal;
    });
    deps.confirmDelete.request.mockImplementation(() => {
      order.push("request");
      return true;
    });

    await expect(routeShellCommand("file.delete_permanent", deps)).resolves.toEqual({
      kind: "needsConfirmation",
    });
    expect(order).toEqual(["mark", "execute", "request"]);
    expect(deps.confirmDelete.request).toHaveBeenCalledWith(
      { commandId: "file.delete_permanent", target: "/fixture/target.txt" },
      { tab: 17, executions: 2, invalidations: 1 },
    );
    expect(deps.onFailed).not.toHaveBeenCalled();
  });

  it("reports ordinary failures without post-execute handling", async () => {
    const deps = dependencies();
    deps.execute.mockRejectedValue(new Error("core unavailable"));

    await expect(routeShellCommand("file.copy", deps)).resolves.toEqual({ kind: "failed" });
    expect(deps.onFailed).toHaveBeenCalledWith("core unavailable");
    expect(deps.onExecuted).not.toHaveBeenCalled();
  });
});

describe("find.start from shell chrome opens the panel without executing", () => {
  it("reports executed and routes the overlay, dispatching nothing", async () => {
    const executed: string[] = [];
    const dispatched: string[] = [];
    const outcome = await routeShellCommand("find.start", {
      execute: async (id) => {
        dispatched.push(id);
      },
      activeTab: () => 1,
      confirmDelete: {
        mark: (tab) => ({ tab, executions: 0, invalidations: 0 }),
        request: () => true,
      },
      onExecuted: (id) => executed.push(id),
      onNeedsName: () => {},
      onNeedsRename: () => {},
      onNeedsHotlist: () => {},
      onFailed: () => {},
    });
    expect(outcome).toEqual({ kind: "executed" });
    expect(executed).toEqual(["find.start"]);
    expect(dispatched).toEqual([]);
  });
});
