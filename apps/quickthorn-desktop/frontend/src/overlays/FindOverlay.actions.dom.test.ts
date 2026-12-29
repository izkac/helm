/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 4.2 — Discard search, Jump, Show in pane,
 * Open containing folder and Stop search in the Find dialog, rendered for
 * real (jsdom) over the real controller and a fake core session (FIND.md
 * "Four different ways to leave or stop"; desktop-find "Jump, show in pane,
 * hide and discard act through core commands").
 *
 * - Discard search states its workspace scope before anything is sent,
 *   dispatches `find.cancel`, and says "discarded" only after core accepted;
 *   a refusal keeps the dialog and its rows with a visible, retryable error.
 *   Its open confirmation takes Escape before the dialog.
 * - A refused Jump / Show in pane / Stop search is shown in the dialog (not
 *   only logged), the dialog stays, and the action can be tried again; the
 *   dialog closes only after core accepted Jump / Show in pane.
 *
 * jsdom has no native dialog cancel: {@link pressEscape} plays the browser's
 * part (keydown, then — unless a handler took it — `cancel` and `close`).
 */
import { render } from "solid-js/web";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  byTestId,
  clickTestId,
  key,
  maybeTestId,
  mountFind,
  mountWith,
  settle,
  shown,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";
import { createFindController } from "./find";
import { FindBackgroundStatus } from "./FindBackgroundStatus";
import { apiError, findBackend, type FakeHit } from "./findTestBackend";

afterEach(() => unmountAll());

const HITS: FakeHit[] = Array.from({ length: 12 }, (_, index) => ({
  path: `/search/dir${index % 3}/file-${index}.txt`,
  size: 100 + index,
}));

function dialog(): HTMLDialogElement {
  return byTestId<HTMLDialogElement>("find-overlay");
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

describe("Discard search", () => {
  it("explains its workspace scope before dispatching, and reports discarded only after core accepts", async () => {
    const { backend, onClose, onDiscarded } = await searched();
    await clickTestId("find-discard");
    const confirm = byTestId("find-discard-confirmation");
    expect(confirm.textContent).toMatch(/every pane/i);
    expect(confirm.textContent).toMatch(/results/i);
    expect(backend.executed(), "nothing is sent before the scope is confirmed").not.toContain("find.cancel");

    const release = backend.holdCommand("find.cancel");
    byTestId("find-discard-confirm").click();
    await settle();
    expect(backend.executed()).toContain("find.cancel");
    expect(maybeTestId("find-discarded"), "no claim while core has not answered").toBeNull();

    release();
    await settle();
    expect(byTestId("find-discarded").textContent).toMatch(/discarded/i);
    expect(onDiscarded).toHaveBeenCalledTimes(1);
    expect(maybeTestId("find-hit-0"), "the discarded rows are gone").toBeNull();
    expect(dialog().open, "the dialog stays to report the outcome").toBe(true);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("a refused discard keeps the dialog and its rows with a visible, retryable error", async () => {
    const { backend, onClose, onDiscarded } = await searched();
    backend.failCommand("find.cancel", apiError("Internal", "the workspace is busy"));
    await clickTestId("find-discard");
    await clickTestId("find-discard-confirm");

    const alert = byTestId("find-action-error");
    expect(alert.getAttribute("role")).toBe("alert");
    expect(alert.textContent).toContain("the workspace is busy");
    expect(maybeTestId("find-discarded")).toBeNull();
    expect(maybeTestId("find-hit-0"), "the rows stay").not.toBeNull();
    expect(onDiscarded).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();

    backend.failCommand("find.cancel", null);
    await clickTestId("find-action-retry");
    expect(backend.executed().filter((id) => id === "find.cancel")).toHaveLength(2);
    expect(maybeTestId("find-discarded")).not.toBeNull();
    expect(maybeTestId("find-action-error")).toBeNull();
  });
});

describe("nested surfaces take Escape first", () => {
  it("an open Discard confirmation closes before the dialog", async () => {
    const { onClose, backend } = await searched();
    await clickTestId("find-discard");
    const first = await pressEscape(byTestId("find-discard-keep"));
    expect(first.defaultPrevented).toBe(true);
    expect(maybeTestId("find-discard-confirmation")).toBeNull();
    expect(dialog().open).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
    expect(backend.executed()).not.toContain("find.cancel");

    await pressEscape(byTestId("find-discard"));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(backend.executed()).not.toContain("find.cancel");
  });
});

describe("refused actions stay visible and retryable; success closes", () => {
  const actions: Array<[string, string, () => Promise<void>]> = [
    ["Jump", "find.jump", () => clickTestId("find-jump")],
    ["Show in pane", "find.feed_to_listbox", () => clickTestId("find-feed")],
  ];

  for (const [label, id, act] of actions) {
    it(`${label}: a refusal keeps the dialog with the reason; a retry that core accepts closes it`, async () => {
      const { backend, onClose } = await searched();
      backend.failCommand(id, apiError("Internal", `${id} refused by core`));
      await act();
      expect(dialog().open).toBe(true);
      expect(onClose).not.toHaveBeenCalled();
      const alert = byTestId("find-action-error");
      expect(alert.getAttribute("role")).toBe("alert");
      expect(alert.textContent).toContain(`${id} refused by core`);
      expect(maybeTestId("find-hit-0"), "the rows stay").not.toBeNull();

      backend.failCommand(id, null);
      await clickTestId("find-action-retry");
      expect(backend.executed().filter((entry) => entry === id)).toHaveLength(2);
      expect(onClose).toHaveBeenCalledTimes(1);
      expect(onClose.mock.calls[0]).toEqual([true, null]);
    });
  }

  it("Open containing folder in the preview shares Jump's path and failure reporting", async () => {
    const { backend, onClose } = await searched({
      previews: { [HITS[0]!.path]: { content: { kind: "unsupported", reason: "binary" } } },
    });
    await key(byTestId("find-results"), "F3");
    backend.failCommand("find.jump", apiError("Internal", "folder is gone"));
    await clickTestId("find-preview-open-folder");
    expect(byTestId("find-action-error").textContent).toContain("folder is gone");
    expect(onClose).not.toHaveBeenCalled();
  });

  it("Stop search: a refusal is shown with the search still running; a retry stops it", async () => {
    const { backend } = await searched({ complete: false });
    expect(byTestId("find-start").textContent?.trim()).toBe("Stop search");
    backend.failCommand("find.stop", apiError("Internal", "stop refused"));
    await clickTestId("find-start");
    expect(byTestId("find-action-error").textContent).toContain("stop refused");
    expect(byTestId("find-start").textContent?.trim(), "still running, still stoppable").toBe("Stop search");

    backend.failCommand("find.stop", null);
    await clickTestId("find-action-retry");
    expect(byTestId("find-footer").textContent).toMatch(/^Stopped/);
    expect(maybeTestId("find-action-error")).toBeNull();
    expect(shown(byTestId("find-results"))).toBe(true);
  });
});

describe("the background status's Stop", () => {
  it("a refused Stop is said in the status and Stop stays available", async () => {
    const backend = findBackend({ hits: HITS, complete: false });
    const controller = createFindController({ query: backend.query, dispatch: backend.dispatch, pollMs: 60_000 });
    controller.setOpen(true);
    controller.setForm({ name: "file", scope: "custom", root: "/search" });
    await controller.start();
    controller.hide();
    const host = document.createElement("div");
    document.body.append(host);
    const dispose = render(() => FindBackgroundStatus({ controller, onReopen: () => undefined }), host);
    try {
      await settle();
      backend.failCommand("find.stop", apiError("Internal", "stop was refused"));
      byTestId("find-background-stop").click();
      await settle();
      expect(byTestId("find-background-error").textContent).toContain("stop was refused");
      expect(maybeTestId("find-background-stop")).not.toBeNull();

      backend.failCommand("find.stop", null);
      byTestId("find-background-stop").click();
      await settle();
      expect(maybeTestId("find-background-error")).toBeNull();
      expect(byTestId("find-background").textContent).toMatch(/Stopped/);
    } finally {
      dispose();
    }
  });
});

/** The executed `find.jump` args, in order. */
function jumps(backend: ReturnType<typeof findBackend>): unknown[] {
  return backend.commands.flatMap((command) => {
    const call = (command as { Execute?: { id: string; args?: unknown } }).Execute;
    return call?.id === "find.jump" ? [call.args] : [];
  });
}

describe("Try again after the dialog was hidden and reopened", () => {
  async function hideAndReopen(controller: Parameters<typeof mountWith>[0], unmount: () => void) {
    await pressEscape(byTestId("find-results"));
    unmount();
    controller.hide();
    const onClose = vi.fn();
    mountWith(controller, { activePanePath: "/search", resumeOnMount: true, onClose });
    await settle();
    return onClose;
  }

  it("retries a refused Jump for the same match", async () => {
    const { backend, controller, unmount } = await searched();
    byTestId("find-hit-2").click();
    await settle();
    backend.failCommand("find.jump", apiError("Internal", "jump refused"));
    await clickTestId("find-jump");
    const onClose = await hideAndReopen(controller, unmount);
    expect(byTestId("find-action-error").textContent).toContain("jump refused");

    backend.failCommand("find.jump", null);
    await clickTestId("find-action-retry");
    const hit = { session: backend.session, hit: 2 };
    expect(jumps(backend)).toEqual([hit, hit]);
    expect(onClose).toHaveBeenCalledWith(true, null);
  });

  it("retries a refused Show in pane", async () => {
    const { backend, controller, unmount } = await searched();
    backend.failCommand("find.feed_to_listbox", apiError("Internal", "feed refused"));
    await clickTestId("find-feed");
    const onClose = await hideAndReopen(controller, unmount);
    backend.failCommand("find.feed_to_listbox", null);
    await clickTestId("find-action-retry");
    expect(backend.executed().filter((id) => id === "find.feed_to_listbox")).toHaveLength(2);
    expect(onClose).toHaveBeenCalledWith(true, null);
  });

  it("retries a Stop the statusbar was refused, from the reopened dialog", async () => {
    const { backend, controller, unmount } = await searched({ complete: false });
    await pressEscape(byTestId("find-results"));
    unmount();
    controller.hide();
    const host = document.createElement("div");
    document.body.append(host);
    const dispose = render(() => FindBackgroundStatus({ controller, onReopen: () => undefined }), host);
    try {
      await settle();
      backend.failCommand("find.stop", apiError("Internal", "stop refused"));
      byTestId("find-background-stop").click();
      await settle();
      expect(maybeTestId("find-background-error")).not.toBeNull();
    } finally {
      dispose();
    }

    mountWith(controller, { activePanePath: "/search", resumeOnMount: true });
    await settle();
    expect(byTestId("find-action-error").textContent).toContain("stop refused");
    backend.failCommand("find.stop", null);
    await clickTestId("find-action-retry");
    expect(backend.executed().filter((id) => id === "find.stop")).toHaveLength(2);
    expect(byTestId("find-footer").textContent).toMatch(/^Stopped/);
    expect(maybeTestId("find-action-error")).toBeNull();
  });
});

describe("an action that lands after the dialog was hidden", () => {
  it("Escape during an in-flight Jump: once core accepts, the panes are refreshed", async () => {
    const onPanesChanged = vi.fn();
    const { backend, unmount, onClose } = await searched({ onPanesChanged });
    const release = backend.holdCommand("find.jump");
    byTestId("find-jump").click();
    await settle();
    await pressEscape(byTestId("find-results"));
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();

    release();
    await settle();
    expect(jumps(backend)).toHaveLength(1);
    expect(onPanesChanged, "the jump moved a pane: the shell must refetch").toHaveBeenCalledTimes(1);
    expect(onClose, "the hidden dialog is not closed a second time").toHaveBeenCalledTimes(1);
  });
});

