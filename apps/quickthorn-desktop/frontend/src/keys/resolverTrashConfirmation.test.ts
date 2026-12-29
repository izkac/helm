import { beforeEach, describe, expect, it, vi } from "vitest";

import type { ApiError, ChordResolution } from "../generated/api";
import type { ChosenSetMark, ConfirmDeleteRequest } from "./confirmDelete";
import { routeKeyDown, type KeyboardRouteDeps } from "./keyboardRoute";
import type { OverlayChordState } from "../overlays/suppress";

/**
 * The chord (keyboard) dispatch surface for `file.trash` — group 3, task 3.2.
 *
 * `resolver.test.ts` and `keyboardRoute.test.ts` are guarded and could not be
 * extended in place for this scenario (one `resolver.test.ts` assertion is
 * now stale: it used `file.trash` as the foil for "not this command", which
 * broke the moment `confirmableDeleteCommand` grew to include it — see this
 * unit's final report). This file proves, net-new, that F8/Delete's
 * `file.trash` refusal reaches the confirm-delete gate the same way
 * `file.delete_permanent`'s always has, including `reason`.
 */
const queryMock = vi.fn();
const executeMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  execute: (...args: unknown[]) => executeMock(...args),
}));

const { ChordResolver } = await import("./resolver");

function press(key: string, mods: Record<string, boolean> = {}) {
  return { key, ctrlKey: false, altKey: false, shiftKey: false, ...mods };
}

beforeEach(() => {
  queryMock.mockReset();
  executeMock.mockReset();
  executeMock.mockResolvedValue(undefined);
});

const TARGET = "/w/left/beta.txt";
const REASON = "`/w/left/beta.txt` requires confirmation to send to the trash";

function trashRefusal(reason: string): Error & { api: ApiError } {
  const err = new Error(reason) as Error & { api: ApiError };
  err.name = "CoreError";
  err.api = { kind: "ConfirmationRequired", reason, target: TARGET, action: null };
  return err;
}

describe("ChordResolver + file.trash", () => {
  function resolvesBareTrash() {
    queryMock.mockResolvedValueOnce({
      ChordResolution: { Command: { id: "file.trash" } } as ChordResolution,
    });
  }

  it("turns core's typed refusal of file.trash into needsConfirmation naming core's target", async () => {
    resolvesBareTrash();
    executeMock.mockRejectedValueOnce(trashRefusal(REASON));
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F8"));

    expect(executeMock).toHaveBeenCalledWith("file.trash", undefined, "F8");
    expect(outcome).toEqual({ kind: "needsConfirmation", id: "file.trash", target: TARGET });
  });

  /** Discriminating: `lastConfirmationReason` must carry the real refusal
   *  text, not merely become non-null. */
  it("exposes core's reason through lastConfirmationReason, off the outcome itself", async () => {
    resolvesBareTrash();
    executeMock.mockRejectedValueOnce(trashRefusal(REASON));
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F8"));

    expect(outcome).not.toHaveProperty("reason");
    expect(resolver.lastConfirmationReason).toBe(REASON);
  });

  it("resets lastConfirmationReason on the next feed, so it cannot leak into an unrelated one", async () => {
    resolvesBareTrash();
    executeMock.mockRejectedValueOnce(trashRefusal(REASON));
    const resolver = new ChordResolver();
    await resolver.feed(press("F8"));
    expect(resolver.lastConfirmationReason).toBe(REASON);

    queryMock.mockResolvedValueOnce({ ChordResolution: { Command: { id: "file.copy", args: {} } } });
    executeMock.mockResolvedValueOnce(undefined);
    await resolver.feed(press("F5"));

    expect(resolver.lastConfirmationReason).toBeNull();
  });

  it("trashes nothing when the refusal round trip has not happened yet", async () => {
    resolvesBareTrash();
    executeMock.mockRejectedValueOnce(trashRefusal(REASON));
    const resolver = new ChordResolver();

    await resolver.feed(press("F8"));

    // Only the one unconfirmed attempt was dispatched; nothing confirmed.
    expect(executeMock).toHaveBeenCalledTimes(1);
    expect(executeMock).toHaveBeenCalledWith("file.trash", undefined, "F8");
  });

  it("executes file.trash with no prompt when core does not refuse (setting off)", async () => {
    resolvesBareTrash();
    const resolver = new ChordResolver();

    const outcome = await resolver.feed(press("F8"));

    expect(outcome).toEqual({ kind: "executed", id: "file.trash" });
    expect(resolver.lastConfirmationReason).toBeNull();
  });
});

describe("keyboardRoute wires the reason through to the gate", () => {
  class FakeGate {
    executions = 0;
    invalidations = 0;
    readonly requested: { request: ConfirmDeleteRequest; mark: ChosenSetMark }[] = [];
    pendingRequest: ConfirmDeleteRequest | null = null;

    mark(tab: number | null): ChosenSetMark {
      return { tab, executions: this.executions, invalidations: this.invalidations };
    }
    noteExecution(): void {
      this.executions += 1;
    }
    pending(): ConfirmDeleteRequest | null {
      return this.pendingRequest;
    }
    request(request: ConfirmDeleteRequest, mark: ChosenSetMark): boolean {
      this.requested.push({ request, mark });
      return true;
    }
  }

  function closedOverlays(): Omit<OverlayChordState, "confirmDeleteOpen"> {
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

  function event() {
    return {
      key: "F8",
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      preventDefault: () => {},
    };
  }

  it("asks the gate with the reason the resolver exposed", async () => {
    const gate = new FakeGate();
    const deps: KeyboardRouteDeps = {
      overlays: () => closedOverlays(),
      activeTab: () => 3,
      gate,
      feed: async () =>
        ({ kind: "needsConfirmation", id: "file.trash", target: TARGET }) as const,
      confirmationReason: () => REASON,
      setPending: () => {},
      onExecuted: () => {},
      onNeedsName: () => {},
      onNeedsRename: () => {},
      onNeedsHotlist: () => {},
      onFailed: () => {},
      onUnbound: () => {},
    };

    await routeKeyDown(event(), deps);

    expect(gate.requested).toEqual([
      {
        request: { commandId: "file.trash", target: TARGET, reason: REASON },
        mark: { tab: 3, executions: 0, invalidations: 0 },
      },
    ]);
  });

  /** Discriminating: an absent reason source must not fabricate one. */
  it("asks the gate with an undefined reason when the caller supplies none", async () => {
    const gate = new FakeGate();
    const deps: KeyboardRouteDeps = {
      overlays: () => closedOverlays(),
      activeTab: () => 3,
      gate,
      feed: async () =>
        ({ kind: "needsConfirmation", id: "file.trash", target: TARGET }) as const,
      setPending: () => {},
      onExecuted: () => {},
      onNeedsName: () => {},
      onNeedsRename: () => {},
      onNeedsHotlist: () => {},
      onFailed: () => {},
      onUnbound: () => {},
    };

    await routeKeyDown(event(), deps);

    expect(gate.requested[0]?.request.reason).toBeUndefined();
    expect(gate.requested[0]?.request).toEqual({ commandId: "file.trash", target: TARGET });
  });
});
