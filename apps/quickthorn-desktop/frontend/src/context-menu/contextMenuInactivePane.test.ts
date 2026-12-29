/**
 * UX-15b / UX-15c (2026-11-20 desktop audit).
 *
 * (b) Right-click in the inactive pane did nothing: the press and the native
 * `contextmenu` event that follows the release on Windows each published an
 * open, both read the old active side, and each toggled `panel.switch` — the
 * second switched straight back, so neither menu opened.
 * (c) A dismissed menu (Esc) left the right-clicked row marked.
 */
import { describe, expect, it, vi } from "vitest";

import {
  createContextMenuDismissal,
  openContextMenuAfterCursorPlacement,
  serializeContextMenuOpens,
  type ContextMenuIntent,
} from "./contextMenuOrchestration";

function intent(side: "left" | "right", token?: number): ContextMenuIntent {
  return {
    side, tab: side === "left" ? 1 : 2, index: 3, anchor: { x: 0, y: 0 },
    origin: {} as HTMLElement,
    ...(token == null ? {} : { scope: { token, count: 1, name: "a", revision: 1, parent_only: false } }),
  } as ContextMenuIntent;
}

/** A shell whose pane switch is a toggle that lands after a round trip. */
function shell() {
  let active: "left" | "right" = "left";
  const published: ContextMenuIntent[] = [];
  const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
  const open = (current: ContextMenuIntent) => openContextMenuAfterCursorPlacement(current, {
    prepareScope: async (target) => {
      if (target.side !== active) {
        await tick();
        active = active === "left" ? "right" : "left";
      }
      await tick();
      return target.side === active ? { token: 1, count: 1, name: "a", revision: 1, parent_only: false } as never : null;
    },
    isCurrent: (identity) => identity.side === active,
    publishOpen: (opened) => published.push(opened),
  });
  return { open, published, active: () => active };
}

describe("right-click in the inactive pane", () => {
  it("unserialized double publish toggles the pane back and opens nothing (the bug)", async () => {
    const s = shell();
    const results = await Promise.all([s.open(intent("right")), s.open(intent("right"))]);
    expect(results).toEqual([false, false]);
    expect(s.active()).toBe("left");
  });

  it("serialized opens activate the pointed pane once and open its menu", async () => {
    const s = shell();
    const open = serializeContextMenuOpens(s.open);
    const results = await Promise.all([open(intent("right")), open(intent("right"))]);
    expect(s.active()).toBe("right");
    expect(results).toContain(true);
    expect(s.published.length).toBeGreaterThan(0);
    expect(s.published.every((opened) => opened.side === "right")).toBe(true);
  });

  it("a failed open does not block the next one", async () => {
    let calls = 0;
    const open = serializeContextMenuOpens(async () => {
      calls += 1;
      if (calls === 1) throw new Error("refused");
      return true;
    });
    await expect(open(intent("left"))).rejects.toThrow("refused");
    await expect(open(intent("left"))).resolves.toBe(true);
  });
});

describe("dismissing a row menu releases its scope", () => {
  it("Esc / click-away releases once", () => {
    const release = vi.fn(async () => {});
    const dismissal = createContextMenuDismissal(release);
    const dismissed = intent("left", 7);
    expect(dismissal.dismissed(dismissed)).toBe(true);
    expect(dismissal.dismissed(dismissed)).toBe(false);
    expect(release).toHaveBeenCalledExactlyOnceWith(7);

    expect(dismissal.dismissed(intent("left"))).toBe(false);
    expect(release).toHaveBeenCalledTimes(1);
  });
});
