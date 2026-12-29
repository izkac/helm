/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 4.1 — how the Find dialog is hidden,
 * rendered for real (jsdom) over the real controller and a fake core session
 * (FIND.md "Four different ways to leave or stop"; desktop-find "Jump, show
 * in pane, hide and discard act through core commands").
 *
 * - Close (footer), the header X, Escape and Alt+F7 all HIDE: no
 *   `find.cancel`, and a remount over the same controller (how the shell
 *   reopens) shows the same draft, page, results, cursor, scroll and
 *   edited-draft marker without searching again.
 * - A nested surface (a saved search's delete confirmation) takes Escape
 *   before the dialog.
 *
 * jsdom has no native dialog cancel: {@link pressEscape} plays the browser's
 * part (keydown, then — unless a handler took it — `cancel` and `close`).
 */
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  byTestId,
  clickTestId,
  key,
  maybeTestId,
  mountFind,
  mountWith,
  settle,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";
import { draftFromArgs, type FakeHit } from "./findTestBackend";

afterEach(() => unmountAll());

const HITS: FakeHit[] = Array.from({ length: 12 }, (_, index) => ({
  path: `/search/dir${index % 3}/file-${index}.txt`,
  size: 100 + index,
}));

function dialog(): HTMLDialogElement {
  return byTestId<HTMLDialogElement>("find-overlay");
}

function cursorRow(): HTMLElement | null {
  return byTestId("find-results").querySelector<HTMLElement>('[role="option"][aria-selected="true"]');
}

/** Escape as the browser delivers it to a modal dialog. */
async function pressEscape(target: Element): Promise<KeyboardEvent> {
  const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  if (!event.defaultPrevented) {
    const host = target.closest("dialog");
    if (host != null) {
      const cancel = new Event("cancel", { cancelable: true });
      host.dispatchEvent(cancel);
      if (!cancel.defaultPrevented) host.close();
    }
  }
  await settle();
  return event;
}

async function searched(options: Partial<Parameters<typeof mountFind>[0]> = {}) {
  const onClose = vi.fn();
  const onDiscarded = vi.fn();
  const invoker = document.createElement("button");
  invoker.textContent = "Find files";
  document.body.append(invoker);
  invoker.focus();
  const mounted = mountFind({ hits: HITS, activePanePath: "/search", onClose, onDiscarded, ...options });
  await settle();
  await typeInto("find-name-input", "file");
  await clickTestId("find-start");
  return { ...mounted, onClose, onDiscarded, invoker };
}

describe("every dismissal route hides without cancelling", () => {
  const routes: Array<[string, () => Promise<void>]> = [
    ["the footer Close button", () => clickTestId("find-cancel")],
    ["the header X", () => clickTestId("find-close")],
    ["Escape", async () => void (await pressEscape(byTestId("find-results")))],
    ["Alt+F7", () => key(byTestId("find-results"), "F7", { altKey: true })],
  ];

  for (const [name, dismiss] of routes) {
    it(`${name} hides the dialog and keeps the search`, async () => {
      const { backend, controller, onClose, invoker } = await searched({ complete: false });
      await dismiss();
      expect(dialog().open, "the dialog is hidden").toBe(false);
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(onClose.mock.calls[0]).toEqual([false, invoker]);
      expect(backend.executed(), "hiding never dispatches find.cancel").not.toContain("find.cancel");
      expect(controller.snapshot().session, "the search is still the workspace's").toBe(backend.session);
    });
  }

  it("the footer's hide button is labelled Close, not Cancel", async () => {
    await searched();
    expect(byTestId("find-cancel").textContent?.trim()).toBe("Close");
  });
});

describe("reopening shows the same dialog state", () => {
  it("keeps draft, results, cursor, scroll and the edited-draft marker across hide and reopen", async () => {
    const { backend, controller, unmount, onClose } = await searched();
    byTestId("find-hit-4").click();
    await settle();
    byTestId("find-results").scrollTop = 72;
    await typeInto("find-name-input", "file-1");
    expect(maybeTestId("find-draft-changed"), "the edited draft is marked").not.toBeNull();
    const starts = backend.starts().length;

    await pressEscape(byTestId("find-name-input"));
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();
    expect(maybeTestId("find-overlay")).toBeNull();

    mountWith(controller, { activePanePath: "/search", resumeOnMount: true, onClose });
    await settle();
    expect(dialog().open).toBe(true);
    expect(byTestId<HTMLInputElement>("find-name-input").value).toBe("file-1");
    expect(maybeTestId("find-draft-changed"), "the marker survives the reopen").not.toBeNull();
    expect(cursorRow()?.dataset.testid).toBe("find-hit-4");
    expect(byTestId("find-results").scrollTop, "the result scroll is restored").toBe(72);
    expect(byTestId("find-results").querySelectorAll('[role="option"]')).toHaveLength(HITS.length);
    expect(backend.starts().length, "reopening never searches again").toBe(starts);
  });

  it("reopens on the page it was hidden from", async () => {
    const { controller, unmount } = await searched();
    await clickTestId("find-advanced-toggle");
    await clickTestId("find-close");
    unmount();
    mountWith(controller, { activePanePath: "/search", resumeOnMount: true });
    await settle();
    expect(byTestId("find-advanced-toggle").getAttribute("aria-selected")).toBe("true");
  });
});

describe("nested surfaces take Escape first", () => {
  it("a saved search's delete confirmation closes before the dialog", async () => {
    const { onClose } = await searched({
      saved: [{ name: "Logs", criteria: draftFromArgs({ name: "*.log", scope: "current_pane" }) }],
    });
    await clickTestId("find-tab-saved");
    await clickTestId("find-saved-delete");
    const keep = byTestId("find-saved-delete-cancel");
    const first = await pressEscape(keep);
    expect(first.defaultPrevented).toBe(true);
    expect(maybeTestId("find-saved-delete-confirm")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();
  });
});

