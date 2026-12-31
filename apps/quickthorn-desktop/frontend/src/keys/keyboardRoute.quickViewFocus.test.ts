import { describe, expect, it } from "vitest";

import type { OverlayChordState } from "../overlays/suppress";
import type { ChosenSetMark, ConfirmDeleteRequest } from "./confirmDelete";
import { routeKeyDown, type KeyboardRouteDeps } from "./keyboardRoute";
import type { FeedOutcome } from "./resolver";

/**
 * Focused quick-view preview routing (quick-view-focus-and-rich-preview,
 * task 2.1): while the keydown target sits inside the focused quick-view
 * preview scroller, nav keys must reach native scrolling untouched, Esc/Tab
 * must exit back to the active pane rows without dispatching a chord, and
 * every other key must still route through core as usual. New file per the
 * implementer brief's file guard — `keyboardRoute.test.ts` is pre-existing
 * and edit-denied.
 */

class FakeGate {
  executions = 0;
  mark(tab: number | null): ChosenSetMark {
    return { tab, executions: this.executions, invalidations: 0 };
  }
  noteExecution(): void {
    this.executions += 1;
  }
  pending(): ConfirmDeleteRequest | null {
    return null;
  }
  request(): boolean {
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

interface Harness {
  deps: KeyboardRouteDeps;
  fed: unknown[];
  prevented: number;
  executed: { id: string }[];
  restored: number;
}

function harness(feed: (event: unknown) => Promise<FeedOutcome>): Harness {
  const h: Harness = {
    fed: [],
    prevented: 0,
    executed: [],
    restored: 0,
    deps: undefined as unknown as KeyboardRouteDeps,
  };
  h.deps = {
    overlays: () => closedOverlays(),
    activeTab: () => 1,
    gate: new FakeGate(),
    feed: (event) => {
      h.fed.push(event);
      return feed(event);
    },
    // The scroller predicate under test: any target carrying
    // `preview: true` counts as "inside the focused quick-view preview".
    isQuickViewPreviewFocused: (event) =>
      (event.target as { preview?: boolean } | undefined)?.preview === true,
    restoreQuickViewFocus: () => {
      h.restored += 1;
    },
    setPending: () => {},
    onExecuted: (id) => h.executed.push({ id }),
    onNeedsName: () => {},
    onNeedsRename: () => {},
    onNeedsHotlist: () => {},
    onFailed: () => {},
    onUnbound: () => {},
  };
  return h;
}

function focusedPreviewEvent(key: string, mods: Record<string, boolean> = {}) {
  let prevented = 0;
  return {
    value: {
      key,
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      metaKey: false,
      ...mods,
      target: { preview: true },
      preventDefault: () => {
        prevented += 1;
      },
    },
    prevented: () => prevented,
  };
}

describe("focused quick-view preview: nav keys reach native scrolling", () => {
  it.each(["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", "PageDown", "PageUp", "Home", "End", " "])(
    "does not feed %j to the keymap and does not preventDefault it",
    async (key) => {
      const h = harness(() => Promise.resolve({ kind: "executed", id: "cursor.down" }));
      const event = focusedPreviewEvent(key);

      await routeKeyDown(event.value, h.deps);

      expect(h.fed).toEqual([]);
      expect(event.prevented()).toBe(0);
      expect(h.executed).toEqual([]);
    },
  );
});

describe("focused quick-view preview: Shift+Space scrolls back", () => {
  it("leaves Shift+Space native but still routes Shift+Down", async () => {
    const h = harness(() => Promise.resolve({ kind: "unbound", sequence: [] }));
    const space = focusedPreviewEvent(" ", { shiftKey: true });
    await routeKeyDown(space.value, h.deps);
    expect(h.fed).toEqual([]);
    expect(space.prevented()).toBe(0);
    await routeKeyDown(focusedPreviewEvent("ArrowDown", { shiftKey: true }).value, h.deps);
    expect(h.fed).toHaveLength(1);
  });
});

describe("unfocused quick view: Down still feeds the keymap as today", () => {
  it("feeds and claims Down when the target is not the focused preview", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "cursor.down" }));
    let prevented = 0;
    const event = {
      key: "ArrowDown",
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      metaKey: false,
      target: { preview: false },
      preventDefault: () => {
        prevented += 1;
      },
    };

    await routeKeyDown(event, h.deps);

    expect(h.fed).toHaveLength(1);
    // The eager native-default claim plus the post-resolution claim for a
    // bound, non-unbound outcome (both pre-existing behavior — see
    // `keyboardRoute.test.ts`'s "claims %j before core resolution lands").
    expect(prevented).toBe(2);
    expect(h.executed).toEqual([{ id: "cursor.down" }]);
  });
});

describe("focused quick-view preview: Esc/Tab exit without dispatching", () => {
  it.each(["Escape", "Tab"])(
    "swallows %j, restores focus, and never feeds the resolver",
    async (key) => {
      const h = harness(() => Promise.resolve({ kind: "executed", id: "panel.switch" }));
      const event = focusedPreviewEvent(key);

      await routeKeyDown(event.value, h.deps);

      expect(h.fed).toEqual([]);
      expect(event.prevented()).toBe(1);
      expect(h.executed).toEqual([]);
      expect(h.restored).toBe(1);
    },
  );

  it("Tab while focused never dispatches panel.switch even if core would resolve it that way", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "panel.switch" }));
    const event = focusedPreviewEvent("Tab");

    await routeKeyDown(event.value, h.deps);

    expect(h.executed.some((e) => e.id === "panel.switch")).toBe(false);
  });
});

describe("focused quick-view preview: every other key routes as normal", () => {
  it.each([
    { key: "p", ctrlKey: true },
    { key: "F5" },
  ])("still feeds and claims %o while focused", async (mods) => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "palette.open" }));
    const event = focusedPreviewEvent(mods.key, { ctrlKey: mods.ctrlKey ?? false });

    await routeKeyDown(event.value, h.deps);

    expect(h.fed).toHaveLength(1);
    expect(h.executed).toEqual([{ id: "palette.open" }]);
  });
});
