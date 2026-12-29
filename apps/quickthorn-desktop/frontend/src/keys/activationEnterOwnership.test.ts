import { describe, expect, it } from "vitest";

import type { OverlayChordState } from "../overlays/suppress";
import { routeKeyDown, type KeyboardRouteDeps } from "./keyboardRoute";

// DEFERRED: Enter-during-inline-rename vs launch is owned by pane-inline-rename
// task 3.3. This file only keeps overlay/editable Enter from feeding file.activate.
import type { ChosenSetMark, ConfirmDeleteRequest } from "./confirmDelete";
import type { FeedOutcome } from "./resolver";

class FakeGate {
  executions = 0;
  invalidations = 0;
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
    void request;
    void mark;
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

function harness() {
  const gate = new FakeGate();
  const fed: unknown[] = [];
  const executed: string[] = [];
  const overlays = closedOverlays();
  const deps: KeyboardRouteDeps = {
    overlays: () => overlays,
    activeTab: () => 1,
    gate,
    feed: async (event) => {
      fed.push(event);
      const outcome: FeedOutcome = { kind: "executed", id: "file.activate" };
      return outcome;
    },
    setPending: () => undefined,
    onExecuted: (id) => {
      executed.push(id);
    },
    onNeedsName: () => undefined,
    onNeedsRename: () => {},
    onNeedsHotlist: () => undefined,
    onFailed: () => undefined,
    onUnbound: () => undefined,
  };
  return { deps, overlays, fed, executed, gate };
}

function enterEvent(prevented: { count: number }) {
  return {
    key: "Enter",
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    metaKey: false,
    preventDefault: () => {
      prevented.count += 1;
    },
  };
}

describe("Enter ownership vs pane item activation", () => {
  it.each([
    ["name prompt", { namePromptOpen: true } as const],
    ["palette", { paletteOpen: true } as const],
    ["viewer", { viewerOpen: true } as const],
    ["help dialog", { helpOpen: true } as const],
    ["context menu", { contextMenuOpen: true } as const],
  ])("does not feed pane Enter while the %s owns it", async (_label, patch) => {
    const h = harness();
    Object.assign(h.overlays, patch);
    const prevented = { count: 0 };

    await routeKeyDown(enterEvent(prevented), h.deps);

    expect(h.fed).toEqual([]);
    expect(h.executed).toEqual([]);
    expect(
      Object.entries(h.overlays).filter(([, open]) => open).map(([name]) => name),
    ).toHaveLength(1);
  });

  it("does not feed pane Enter from an editable text input", async () => {
    const h = harness();
    const prevented = { count: 0 };

    await routeKeyDown(
      { ...enterEvent(prevented), target: { tagName: "INPUT" } },
      h.deps,
    );

    expect(h.fed).toEqual([]);
    expect(h.executed).toEqual([]);
  });

  // pane-inline-rename task 3.3. The inline rename editor's input is the
  // "editable text input" above, and the panel's own key handler consumes
  // Enter before the shell sees it. This is the discriminating half of the
  // pair: outside an editor the SAME key and the SAME row must still launch.
  it("feeds pane Enter from a non-editable row target, so the launcher keeps working", async () => {
    const h = harness();
    const prevented = { count: 0 };

    await routeKeyDown(
      { ...enterEvent(prevented), target: { tagName: "DIV" } },
      h.deps,
    );

    expect(h.fed, "Enter outside the editor reaches the activation feed").toHaveLength(1);
    expect(h.executed).toEqual(["file.activate"]);
  });
});
