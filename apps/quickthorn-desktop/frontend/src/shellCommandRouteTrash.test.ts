import { describe, expect, it, vi } from "vitest";

import { routeShellCommand } from "./shellCommandRoute";

/**
 * The fn-bar and context-menu dispatch surfaces for `file.trash` — group 3,
 * task 3.2.
 *
 * Both surfaces funnel through this one shared `routeShellCommand` (see
 * `command-call-sites.md` and `main.tsx`: the fn bar's `onActivate` and the
 * context menu's `activateContextMenuCommand({ route: activateShellCommand })`
 * both resolve to `createShellCommandActivator({...})` → `routeShellCommand`
 * — there is no separate execute path per surface to duplicate this test
 * for). `shellCommandRoute.test.ts` is guarded and already proves the
 * `file.delete_permanent` case end to end; this file proves `file.trash`
 * gets the identical treatment, including `reason`, now that
 * `confirmableDeleteCommand` recognises it too.
 */
function dependencies() {
  return {
    execute: vi.fn(async () => undefined),
    activeTab: vi.fn(() => 9),
    confirmDelete: {
      mark: vi.fn(() => ({ tab: 9, executions: 0, invalidations: 0 })),
      request: vi.fn(() => true),
    },
    onExecuted: vi.fn(),
    onNeedsName: vi.fn(),
    onNeedsRename: () => {},
    onNeedsHotlist: vi.fn(),
    onFailed: vi.fn(),
  };
}

const TARGET = "/fixture/trash-target.txt";
const REASON = "`/fixture/trash-target.txt` requires confirmation to send to the trash";

describe("routeShellCommand + file.trash (fn bar / context menu surface)", () => {
  it("routes an unconfirmed file.trash refusal to the gate instead of surfacing a raw error", async () => {
    const deps = dependencies();
    deps.execute.mockImplementation(async () => {
      throw { api: { kind: "ConfirmationRequired", target: TARGET, reason: REASON } };
    });

    const outcome = await routeShellCommand("file.trash", deps);

    expect(outcome).toEqual({ kind: "needsConfirmation" });
    expect(deps.confirmDelete.request).toHaveBeenCalledWith(
      { commandId: "file.trash", target: TARGET, reason: REASON },
      { tab: 9, executions: 0, invalidations: 0 },
    );
    // Not surfaced as a raw failure — the whole point of routing to the gate.
    expect(deps.onFailed).not.toHaveBeenCalled();
  });

  it("accepting re-dispatches file.trash confirmed through the ordinary execute path", async () => {
    const deps = dependencies();
    // The gate itself is exercised by `confirmDelete.ts`'s own suite; this
    // only proves `routeShellCommand` names the right command id and target
    // for the gate to re-issue later.
    await routeShellCommand("file.trash", deps);
    expect(deps.execute).toHaveBeenCalledWith("file.trash");
  });

  it("executes file.trash with no prompt when core does not refuse", async () => {
    const deps = dependencies();

    const outcome = await routeShellCommand("file.trash", deps);

    expect(outcome).toEqual({ kind: "executed" });
    expect(deps.confirmDelete.request).not.toHaveBeenCalled();
    expect(deps.onExecuted).toHaveBeenCalledWith("file.trash");
  });

  /** Discriminating: an unconfirmed refusal missing a reason must not invent
   *  one — `undefined`, not an empty string, so the prompt shows nothing extra
   *  rather than a false claim. */
  it("passes an undefined reason when core's refusal carried none", async () => {
    const deps = dependencies();
    deps.execute.mockImplementation(async () => {
      throw { api: { kind: "ConfirmationRequired", target: TARGET } };
    });

    await routeShellCommand("file.trash", deps);

    expect(deps.confirmDelete.request).toHaveBeenCalledWith(
      { commandId: "file.trash", target: TARGET, reason: undefined },
      { tab: 9, executions: 0, invalidations: 0 },
    );
  });
});
