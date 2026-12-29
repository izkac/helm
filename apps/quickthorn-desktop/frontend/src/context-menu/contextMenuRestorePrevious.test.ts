import { describe, expect, it, vi } from "vitest";

import {
  activateContextMenuCommand,
  contextMenuActionRequiresValidation,
  type ContextMenuIntent,
} from "./contextMenuOrchestration";

/**
 * `pane-operation-reconciliation` task 2.4: activating the pane's named
 * Restore previous selection entry runs the existing `select.restore_previous`
 * command and nothing else (`specs/file-panel` — "makes Restore previous
 * selection available **without submitting another job**").
 *
 * The projector decides whether the entry is offered
 * (`contextMenuModel.test.ts`); this is what happens when it is clicked.
 */
const intent: ContextMenuIntent = {
  side: "left",
  tab: 7,
  index: 3,
  anchor: { x: 10, y: 20 },
  origin: {} as HTMLElement,
};

describe("Restore previous selection from the context menu", () => {
  it("routes the registry command itself, closing the menu first", async () => {
    const routed: string[] = [];
    const close = vi.fn();

    const activated = await activateContextMenuCommand(intent, "select.restore_previous", {
      close,
      isCurrent: ({ side, tab }) => side === intent.side && tab === intent.tab,
      route: async (id) => {
        routed.push(id);
      },
    });

    expect(activated).toBe(true);
    // The real command id, unchanged — not a shell-local action, and not a
    // second surface for it.
    expect(routed).toEqual(["select.restore_previous"]);
    expect(close).toHaveBeenCalled();
  });

  it("needs no chosen-set validation, unlike the row-scoped file actions", () => {
    // Restore replaces the tab's marks from core's own remembered selection;
    // it does not act on the row the menu was opened over, and it submits no
    // job. The mutating ids next to it in the roster do both, which is why
    // they are validated and this is not — a discriminating comparison, so
    // this cannot pass by the set simply being empty.
    expect(contextMenuActionRequiresValidation("select.restore_previous")).toBe(false);
    for (const rowScoped of ["file.trash", "file.rename", "select.toggle_size"]) {
      expect(contextMenuActionRequiresValidation(rowScoped)).toBe(true);
    }
  });

  it("does not dispatch once the menu's pane and tab are no longer current", async () => {
    const routed: string[] = [];

    const activated = await activateContextMenuCommand(intent, "select.restore_previous", {
      close: vi.fn(),
      isCurrent: () => false,
      route: async (id) => {
        routed.push(id);
      },
    });

    expect(activated).toBe(false);
    expect(routed).toEqual([]);
  });
});
