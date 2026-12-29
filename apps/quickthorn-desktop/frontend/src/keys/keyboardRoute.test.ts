import { describe, expect, it } from "vitest";

import type { OverlayChordState } from "../overlays/suppress";
import {
  isQuickViewEditableShortcut,
  routeQuickViewLocalShortcut,
} from "../overlays/quickview";
import { focusQuickFilter, registerQuickFilter } from "../panel/quickFilterFocus";
import type { ChosenSetMark, ConfirmDeleteRequest } from "./confirmDelete";
import { CommandKeyHold, routeKeyDown, type KeyboardRouteDeps } from "./keyboardRoute";
import type { FeedOutcome } from "./resolver";

/**
 * A stand-in for `ConfirmDeleteGate` that records what the route asked it,
 * and counts the same way the real gate does — so "which mark was taken" is
 * observable as a number rather than as a call order.
 */
class FakeGate {
  executions = 0;
  invalidations = 0;
  pendingRequest: ConfirmDeleteRequest | null = null;
  readonly requested: { request: ConfirmDeleteRequest; mark: ChosenSetMark }[] = [];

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

interface Harness {
  deps: KeyboardRouteDeps;
  gate: FakeGate;
  fed: unknown[];
  prevented: number;
  pending: (readonly string[])[];
  executed: { id: string; pane?: "left" | "right"; rows?: number }[];
  named: string[];
  renamed: string[];
  hotlists: number;
  failures: string[];
  failurePanes: Array<"left" | "right" | undefined>;
  unbounds: number;
  overlays: Omit<OverlayChordState, "confirmDeleteOpen">;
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

function harness(
  feed: (event: unknown, gate: FakeGate) => Promise<FeedOutcome>,
  activeTab: number | null = 7,
): Harness {
  const gate = new FakeGate();
  const h: Harness = {
    gate,
    fed: [],
    prevented: 0,
    pending: [],
    executed: [],
    named: [],
    renamed: [],
    hotlists: 0,
    failures: [],
    failurePanes: [],
    unbounds: 0,
    overlays: closedOverlays(),
    deps: undefined as unknown as KeyboardRouteDeps,
  };
  h.deps = {
    overlays: () => h.overlays,
    activeTab: () => activeTab,
    gate,
    feed: (event) => {
      h.fed.push(event);
      return feed(event, gate);
    },
    setPending: (sequence) => h.pending.push(sequence),
    onExecuted: (id, pane, rows) =>
      h.executed.push({
        id,
        ...(pane === undefined ? {} : { pane }),
        ...(rows === undefined ? {} : { rows }),
      }),
    onNeedsName: (id) => h.named.push(id),
    onNeedsRename: (id) => h.renamed.push(id),
    onNeedsHotlist: () => {
      h.hotlists += 1;
    },
    onFailed: (message, pane) => {
      h.failures.push(message);
      h.failurePanes.push(pane);
    },
    onUnbound: () => {
      h.unbounds += 1;
    },
  };
  return h;
}

function press(key = "Delete", mods: Record<string, boolean> = { shiftKey: true }) {
  return { key, ctrlKey: false, altKey: false, shiftKey: false, ...mods };
}

function event(h: Harness, key = "Delete") {
  return { ...press(key), preventDefault: () => (h.prevented += 1) };
}

const CONFIRMATION: FeedOutcome = {
  kind: "needsConfirmation",
  id: "file.delete_permanent",
  target: "/w/left/beta.txt",
};

it("passes Shift+F2 through the workspace resolver", async () => {
  const h = harness(() => Promise.resolve({ kind: "executed", id: "panel.compare_dirs" }));

  await routeKeyDown(event(h, "F2"), h.deps);

  expect(h.fed).toEqual([expect.objectContaining({ key: "F2", shiftKey: true })]);
  expect(h.executed).toEqual([{ id: "panel.compare_dirs" }]);
});

describe("chord suppression while modal chrome owns focus", () => {
  it("does not feed or execute a bound workspace key while only Help is open", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "file.copy" }));
    h.overlays.helpOpen = true;

    await routeKeyDown({ ...event(h, "F5"), shiftKey: false }, h.deps);

    expect(h.fed).toEqual([]);
    expect(h.executed).toEqual([]);
    // F5's webview default (reload) is still claimed — nothing is fed.
    expect(h.prevented).toBe(1);
    expect(
      Object.entries(h.overlays).filter(([, open]) => open).map(([name]) => name),
    ).toEqual(["helpOpen"]);
  });

  it("does not feed the resolver while an overlay is open", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "nav.parent" }));
    h.overlays.settingsOpen = true;

    await routeKeyDown(event(h), h.deps);

    expect(h.fed).toEqual([]);
    expect(h.prevented).toBe(0);
  });

  it("does not feed a bound Tab chord while the context menu is open", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "panel.switch" }));
    h.overlays.contextMenuOpen = true;

    await routeKeyDown({ ...event(h, "Tab"), shiftKey: false }, h.deps);

    expect(h.fed).toEqual([]);
    expect(h.executed).toEqual([]);
    expect(h.prevented).toBe(0);
  });

  /**
   * The permanent-delete prompt's own membership, and the reason it is
   * derived here rather than passed in: the gate is the single source of
   * truth for "is that prompt open", so the caller has no separate flag it
   * could wire up wrong (or hard-wire to `false`).
   */
  it("does not feed the resolver while the delete confirmation is open", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "nav.parent" }));
    h.gate.pendingRequest = { commandId: "file.delete_permanent", target: "/w/left/beta.txt" };

    await routeKeyDown(event(h), h.deps);

    expect(h.fed).toEqual([]);
    // Discriminating: every other overlay is closed, so this one flag is
    // what suppressed the chord.
    expect(Object.values(h.overlays).some(Boolean)).toBe(false);
  });

  it("feeds the resolver when nothing owns focus", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "nav.parent" }));

    await routeKeyDown(event(h), h.deps);

    expect(h.fed).toHaveLength(1);
    expect(h.executed).toEqual([{ id: "nav.parent" }]);
  });
});

describe("shell-local shortcuts", () => {
  function installLocalShortcut(h: Harness) {
    let routed = 0;
    const deps = Object.assign(h.deps, {
      routeLocalShortcut: (keyEvent: Parameters<typeof routeKeyDown>[0]) => {
        routed += 1;
        keyEvent.preventDefault();
        return true;
      },
    });
    return { deps, routed: () => routed };
  }

  it("routes a shell-local shortcut before offering the key to core", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "wrong.command" }));
    const local = installLocalShortcut(h);

    await routeKeyDown({ ...event(h, "g"), ctrlKey: true }, local.deps);

    expect(local.routed()).toBe(1);
    expect(h.fed).toEqual([]);
    expect(h.executed).toEqual([]);
    expect(h.prevented).toBe(1);
  });

  it("does not offer a shell-local shortcut from an editable target", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "wrong.command" }));
    const local = installLocalShortcut(h);

    await routeKeyDown(
      { ...event(h, "g"), ctrlKey: true, target: { tagName: "INPUT" } },
      local.deps,
    );

    expect(local.routed()).toBe(0);
    expect(h.fed).toEqual([]);
    expect(h.prevented).toBe(0);
  });

  it("does not offer a shell-local shortcut while another overlay owns input", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "wrong.command" }));
    h.overlays.settingsOpen = true;
    const local = installLocalShortcut(h);

    await routeKeyDown({ ...event(h, "g"), ctrlKey: true }, local.deps);

    expect(local.routed()).toBe(0);
    expect(h.fed).toEqual([]);
    expect(h.prevented).toBe(0);
  });
});

describe("witnessing what may move the chosen set", () => {
  /** Every executed chord may have moved the cursor or the selection. */
  it("notes an executed command against the gate", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "nav.down" }));

    await routeKeyDown(event(h), h.deps);

    expect(h.gate.executions).toBe(1);
    expect(h.executed).toEqual([{ id: "nav.down" }]);
  });

  it("does not note anything for a chord that resolved to nothing", async () => {
    const h = harness(() => Promise.resolve({ kind: "unbound", sequence: ["Q"] }));

    await routeKeyDown(event(h), h.deps);

    expect(h.gate.executions).toBe(0);
    expect(h.unbounds).toBe(1);
  });
});

describe("the mark a confirmation is judged against", () => {
  /**
   * The whole soundness argument for re-issuing a confirmed delete against
   * whatever core resolves *then* rests on this one placement: the mark must
   * be taken **before** the delete is dispatched, not when the refusal comes
   * back. A command dispatched earlier can land while core is answering
   * this one — this fixture makes it do exactly that — and a mark taken
   * afterwards would record the moved state as if it were the named one, so
   * the gate would confirm a delete of something the prompt never showed.
   */
  it("takes the mark before dispatching, so a command landing mid-flight is caught", async () => {
    const h = harness((_event, gate) => {
      // An ArrowDown issued a moment earlier completes while core is
      // resolving this delete.
      gate.noteExecution();
      return Promise.resolve(CONFIRMATION);
    });

    await routeKeyDown(event(h), h.deps);

    expect(h.gate.requested).toHaveLength(1);
    expect(h.gate.requested[0]?.mark.executions).toBe(0);
    // …which is not what the gate would see now: the request is therefore
    // judged stale by the real gate.
    expect(h.gate.mark(7).executions).toBe(1);
  });

  it("marks against the tab the delete would resolve in", async () => {
    const h = harness(() => Promise.resolve(CONFIRMATION), 42);

    await routeKeyDown(event(h), h.deps);

    expect(h.gate.requested[0]?.mark.tab).toBe(42);
  });

  it("marks with an unknown tab when the shell cannot say which is active", async () => {
    const h = harness(() => Promise.resolve(CONFIRMATION), null);

    await routeKeyDown(event(h), h.deps);

    expect(h.gate.requested[0]?.mark.tab).toBeNull();
  });

  it("asks the gate for exactly what core named", async () => {
    const h = harness(() => Promise.resolve(CONFIRMATION));

    await routeKeyDown(event(h), h.deps);

    expect(h.gate.requested[0]?.request).toEqual({
      commandId: "file.delete_permanent",
      target: "/w/left/beta.txt",
    });
    // The prompt is the whole response — nothing was reported as a failure.
    expect(h.failures).toEqual([]);
  });
});

describe("the remaining outcomes", () => {
  it("claims the key for every outcome but an unbound one", async () => {
    const executed = harness(() => Promise.resolve({ kind: "executed", id: "nav.down" }));
    await routeKeyDown(event(executed), executed.deps);
    expect(executed.prevented).toBe(1);

    const unbound = harness(() => Promise.resolve({ kind: "unbound", sequence: ["Q"] }));
    await routeKeyDown(event(unbound), unbound.deps);
    expect(unbound.prevented).toBe(0);

    const ignored = harness(() => Promise.resolve({ kind: "ignored" }));
    await routeKeyDown(event(ignored), ignored.deps);
    expect(ignored.prevented).toBe(0);
  });

  it("shows a pending prefix and clears it on the next outcome", async () => {
    const pending = harness(() => Promise.resolve({ kind: "pending", sequence: ["Ctrl+K"] }));
    await routeKeyDown(event(pending), pending.deps);
    expect(pending.pending).toEqual([["Ctrl+K"]]);

    const done = harness(() => Promise.resolve({ kind: "executed", id: "some.command" }));
    await routeKeyDown(event(done), done.deps);
    expect(done.pending).toEqual([[]]);
  });

  it("routes needsName, needsRename, needsHotlist and failures to their handlers", async () => {
    const named = harness(() => Promise.resolve({ kind: "needsName", id: "file.mkdir" }));
    await routeKeyDown(event(named), named.deps);
    expect(named.named).toEqual(["file.mkdir"]);

    // Shift+F6: the inline editor's own outcome, never the generic dialog.
    const renamed = harness(() => Promise.resolve({ kind: "needsRename", id: "file.rename" }));
    await routeKeyDown(event(renamed), renamed.deps);
    expect(renamed.renamed).toEqual(["file.rename"]);
    expect(renamed.named).toEqual([]);

    const hotlist = harness(() => Promise.resolve({ kind: "needsHotlist" }));
    await routeKeyDown(event(hotlist), hotlist.deps);
    expect(hotlist.hotlists).toBe(1);

    const failed = harness(() => Promise.resolve({ kind: "failed", message: "no such tab" }));
    await routeKeyDown(event(failed), failed.deps);
    expect(failed.failures).toEqual(["no such tab"]);
  });

  it("carries the executed pane through", async () => {
    const h = harness(() =>
      Promise.resolve({ kind: "executed", id: "panel.drive_menu", pane: "right" }),
    );

    await routeKeyDown(event(h), h.deps);

    expect(h.executed).toEqual([{ id: "panel.drive_menu", pane: "right" }]);
  });

  it("carries the addressed pane through a failed dispatch", async () => {
    const h = harness(() =>
      Promise.resolve({ kind: "failed", message: "right failed", pane: "right" }),
    );

    await routeKeyDown(event(h), h.deps);

    expect(h.failures).toEqual(["right failed"]);
    expect(h.failurePanes).toEqual(["right"]);
  });

  it("notifies once per actual dispatch and carries its normalized rows", async () => {
    const outcomes: FeedOutcome[] = [
      { kind: "executed", id: "cursor.down", rows: 1 },
      { kind: "executed", id: "cursor.page_down", rows: 3 },
      { kind: "ignored" },
      { kind: "ignored" },
    ];
    const h = harness(() => Promise.resolve(outcomes.shift()!));

    await Promise.all([
      routeKeyDown(event(h, "ArrowDown"), h.deps),
      routeKeyDown(event(h, "ArrowDown"), h.deps),
      routeKeyDown(event(h, "ArrowDown"), h.deps),
      routeKeyDown(event(h, "ArrowDown"), h.deps),
    ]);

    expect(h.executed).toEqual([
      { id: "cursor.down", rows: 1 },
      { id: "cursor.page_down", rows: 3 },
    ]);
    expect(h.gate.executions).toBe(h.executed.length);
  });
});


describe("native editable target routing", () => {
  it("leaves normal Help search typing editable without feeding or preventing it", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "nav.parent" }));
    h.overlays.helpOpen = true;

    await routeKeyDown(
      {
        ...event(h, "c"),
        shiftKey: false,
        target: { tagName: "INPUT", id: "help-search" },
      },
      h.deps,
    );

    expect(h.fed).toEqual([]);
    expect(h.executed).toEqual([]);
    expect(h.prevented).toBe(0);
  });

  it.each(["INPUT", "TEXTAREA", "SELECT"])("ignores global chords from %s", async (tagName) => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "ui.quick_filter_open" }));
    await routeKeyDown({ ...event(h, "f"), ctrlKey: true, target: { tagName } }, h.deps);
    expect(h.fed).toEqual([]);
    expect(h.prevented).toBe(0);
  });

  it("ignores contenteditable without a Ctrl+F special case", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "ui.quick_filter_open" }));
    await routeKeyDown({ ...event(h, "f"), ctrlKey: true, target: { tagName: "DIV", isContentEditable: true } }, h.deps);
    expect(h.fed).toEqual([]);
  });

  it("ignores a descendant whose contenteditable ancestor owns the key", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "ui.quick_filter_open" }));
    const selectors: string[] = [];
    await routeKeyDown({
      ...event(h, "f"), ctrlKey: true,
      target: { tagName: "SPAN", closest: (selector: string) => { selectors.push(selector); return { tagName: "DIV" }; } },
    }, h.deps);
    expect(selectors).toEqual(["[contenteditable]"]);
    expect(h.fed).toEqual([]);
    expect(h.prevented).toBe(0);
  });
});

describe("viewer_search_shortcuts", () => {
  const quickViewSearchTarget = {
    tagName: "INPUT",
    getAttribute: (name: string) =>
      name === "data-testid" ? "quick-view-search-input" : null,
  };

  it("claims Ctrl+F from the Quick View search input before core resolves", async () => {
    let resolveFeed: ((outcome: FeedOutcome) => void) | undefined;
    const h = harness(
      () =>
        new Promise<FeedOutcome>((resolve) => {
          resolveFeed = resolve;
        }),
    );
    h.deps.allowEditableTarget = isQuickViewEditableShortcut;
    const focused: string[] = [];
    const unregister = registerQuickFilter("left", () => ({
      focus: () => focused.push("left-filter"),
    }));
    h.deps.onExecuted = (id) => {
      h.executed.push({ id });
      if (id === "ui.quick_filter_open") focusQuickFilter("left");
    };

    try {
      const routed = routeKeyDown(
        {
          ...event(h, "f"),
          ctrlKey: true,
          shiftKey: false,
          target: quickViewSearchTarget,
        },
        h.deps,
      );

      expect(h.prevented, "native Find must be claimed before the first await").toBe(1);
      expect(h.fed).toHaveLength(1);
      expect(h.executed).toEqual([]);
      expect(focused).toEqual([]);
      resolveFeed?.({ kind: "executed", id: "ui.quick_filter_open" });
      await routed;
      expect(h.executed).toEqual([{ id: "ui.quick_filter_open" }]);
      expect(focused).toEqual(["left-filter"]);
      expect(h.prevented).toBe(1);
    } finally {
      unregister();
    }
  });

  it("switches from the focused Quick View search input to goto on Ctrl+G", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "wrong.command" }));
    let opened = 0;
    h.deps.allowEditableTarget = isQuickViewEditableShortcut;
    h.deps.routeLocalShortcut = (keyEvent) =>
      routeQuickViewLocalShortcut(keyEvent, () => {
        opened += 1;
      });

    await routeKeyDown(
      {
        ...event(h, "g"),
        ctrlKey: true,
        shiftKey: false,
        target: quickViewSearchTarget,
      },
      h.deps,
    );

    expect(opened).toBe(1);
    expect(h.fed).toEqual([]);
    expect(h.prevented).toBe(1);
  });

  it.each(["settingsOpen", "findOpen"] as const)(
    "keeps %s authoritative over Quick View's focused input",
    async (overlay) => {
      const h = harness(() => Promise.resolve({ kind: "executed", id: "wrong.command" }));
      let opened = 0;
      h.overlays[overlay] = true;
      h.deps.allowEditableTarget = isQuickViewEditableShortcut;
      h.deps.routeLocalShortcut = (keyEvent) =>
        routeQuickViewLocalShortcut(keyEvent, () => {
          opened += 1;
        });

      await routeKeyDown(
        {
          ...event(h, "g"),
          ctrlKey: true,
          shiftKey: false,
          target: quickViewSearchTarget,
        },
        h.deps,
      );

      expect(opened).toBe(0);
      expect(h.fed).toEqual([]);
      expect(h.prevented).toBe(0);
    },
  );
});

describe("claiming native defaults during dispatch", () => {
  // The browser performs a key's default action (native scroll of the
  // focused pane, focus traversal) as soon as the keydown finishes
  // dispatching. preventDefault() after `await feed(...)` runs far too
  // late, so the claim for product-owned navigation keys must land in the
  // synchronous part of the route — BEFORE core has resolved anything.
  const NAV_KEYS = ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " ", "Tab", "Backspace"];

  // Bare presses: the shared `event()` helper defaults to Shift held (its
  // callers press Shift+Delete), and shifted variants are deliberately
  // NOT claimed.
  function navEvent(h: Harness, key: string, mods: Record<string, boolean> = {}) {
    return {
      key,
      ctrlKey: false,
      altKey: false,
      shiftKey: false,
      ...mods,
      preventDefault: () => (h.prevented += 1),
    };
  }

  it.each(NAV_KEYS)("claims %j before core resolution lands", (key) => {
    let resolve!: (outcome: FeedOutcome) => void;
    const h = harness(() => new Promise<FeedOutcome>((r) => (resolve = r)));
    const routed = routeKeyDown(navEvent(h, key), h.deps);
    // Synchronous section only — the feed promise is still unresolved.
    expect(h.prevented).toBe(1);
    resolve({ kind: "executed", id: "cursor.down" });
    return routed;
  });

  it("claims a navigation key even when core then reports it unbound", async () => {
    const h = harness(() => Promise.resolve({ kind: "unbound", sequence: ["Down"] }));
    await routeKeyDown(navEvent(h, "ArrowDown"), h.deps);
    expect(h.prevented).toBe(1);
  });

  it.each(["a", "Enter", "Delete"])("leaves %j to core's resolution", (key) => {
    let resolve!: (outcome: FeedOutcome) => void;
    const h = harness(() => new Promise<FeedOutcome>((r) => (resolve = r)));
    const routed = routeKeyDown(navEvent(h, key), h.deps);
    expect(h.prevented).toBe(0);
    resolve({ kind: "unbound", sequence: [key] });
    return routed;
  });

  it("claims pane Ctrl+A before the webview can select the next Shift+F8 dialog", async () => {
    const h = harness(async () => ({ kind: "executed", id: "select.all" }));
    const routed = routeKeyDown(navEvent(h, "a", { ctrlKey: true }), h.deps);
    expect(h.prevented).toBe(1);
    await routed;
    expect(h.executed).toEqual([{ id: "select.all" }]);
  });

  it("keeps Ctrl+A native in text fields", async () => {
    const h = harness(async () => ({ kind: "executed", id: "select.all" }));
    await routeKeyDown({ ...navEvent(h, "a", { ctrlKey: true }), target: { tagName: "INPUT" } }, h.deps);
    expect(h.prevented).toBe(0);
    expect(h.fed).toEqual([]);
  });

  it("claims F5 synchronously — its webview default reloads the page", () => {
    let resolve!: (outcome: FeedOutcome) => void;
    const h = harness(() => new Promise<FeedOutcome>((r) => (resolve = r)));
    const routed = routeKeyDown(navEvent(h, "F5"), h.deps);
    expect(h.prevented).toBe(1);
    resolve({ kind: "executed", id: "file.copy" });
    return routed;
  });

  it("claims Ctrl+P synchronously — its webview default opens print preview alongside Command Palette", () => {
    let resolve!: (outcome: FeedOutcome) => void;
    const h = harness(() => new Promise<FeedOutcome>((r) => (resolve = r)));
    const routed = routeKeyDown(navEvent(h, "p", { ctrlKey: true }), h.deps);
    expect(h.prevented).toBe(1);
    resolve({ kind: "executed", id: "palette.open" });
    return routed;
  });

  it("does not claim modified variants — those chords resolve normally", () => {
    let resolve!: (outcome: FeedOutcome) => void;
    const h = harness(() => new Promise<FeedOutcome>((r) => (resolve = r)));
    const routed = routeKeyDown(navEvent(h, "Home", { ctrlKey: true }), h.deps);
    expect(h.prevented).toBe(0);
    resolve({ kind: "unbound", sequence: ["Ctrl+Home"] });
    return routed;
  });

  it("does not claim keys typed into an editable target", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "cursor.down" }));
    await routeKeyDown({ ...navEvent(h, "ArrowDown"), target: { tagName: "INPUT" } }, h.deps);
    expect(h.prevented).toBe(0);
    expect(h.fed).toEqual([]);
  });

  it("does not claim keys while modal chrome suppresses chords", async () => {
    const h = harness(() => Promise.resolve({ kind: "executed", id: "cursor.down" }));
    h.overlays = { ...h.overlays, paletteOpen: true };
    await routeKeyDown(navEvent(h, "ArrowDown"), h.deps);
    expect(h.prevented).toBe(0);
    expect(h.fed).toEqual([]);
  });
});

/**
 * UX audit 2026-11-17 (D1): F5 opens the copy dialog only after core has
 * resolved the chord; an Enter typed in that ~50 ms went to the pane, opened
 * the row under the cursor and made the dialog's selection stale. Keys typed
 * while a command key is still being resolved now wait for it, and go to the
 * dialog it opened.
 */
describe("keys typed while a command key resolves", () => {
  function held() {
    let release!: () => void;
    const gateOpen = new Promise<void>((resolve) => { release = resolve; });
    const h = harness(async (fed) => {
      if ((fed as { key: string }).key === "F5") {
        await gateOpen;
        return { kind: "executed", id: "file.copy" };
      }
      return { kind: "executed", id: "file.activate" };
    });
    const handed: string[] = [];
    h.deps.hold = new CommandKeyHold();
    h.deps.handOverToModal = (keyEvent) => handed.push(keyEvent.key);
    return { h, handed, release };
  }

  it("hands an Enter typed before the dialog appears to the dialog, not the pane", async () => {
    const { h, handed, release } = held();
    const f5 = routeKeyDown({ ...event(h, "F5"), shiftKey: false }, h.deps);
    const enter = routeKeyDown({ ...event(h, "Enter"), shiftKey: false }, h.deps);
    // The dialog opens while F5 is being executed.
    h.overlays.transferRequestOpen = true;
    release();
    await Promise.all([f5, enter]);

    expect(h.fed.map((e) => (e as { key: string }).key)).toEqual(["F5"]);
    expect(handed).toEqual(["Enter"]);
  });

  it("routes a held key normally when the command opened nothing", async () => {
    const { h, handed, release } = held();
    const f5 = routeKeyDown({ ...event(h, "F5"), shiftKey: false }, h.deps);
    const enter = routeKeyDown({ ...event(h, "Enter"), shiftKey: false }, h.deps);
    await Promise.resolve();
    expect(h.fed.map((e) => (e as { key: string }).key)).toEqual(["F5"]);
    release();
    await Promise.all([f5, enter]);

    expect(h.fed.map((e) => (e as { key: string }).key)).toEqual(["F5", "Enter"]);
    expect(handed).toEqual([]);
  });

  it("does not hold cursor keys behind each other", async () => {
    const h = harness(() => new Promise<FeedOutcome>(() => undefined));
    h.deps.hold = new CommandKeyHold();
    void routeKeyDown({ ...event(h, "ArrowDown"), shiftKey: false }, h.deps);
    void routeKeyDown({ ...event(h, "ArrowDown"), shiftKey: false }, h.deps);
    await Promise.resolve();
    expect(h.fed).toHaveLength(2);
  });
});
