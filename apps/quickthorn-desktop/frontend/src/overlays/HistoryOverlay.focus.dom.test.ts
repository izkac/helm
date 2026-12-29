/** @vitest-environment jsdom */
/**
 * UX-15a (2026-11-20 desktop audit): Alt+Down History opened with focus on
 * Cancel and developer copy ("Back and forward stacks"). It must open on the
 * list, highlighted on the folder Back would open, so Enter navigates there.
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

const navigate = vi.fn(async () => {});
vi.mock("./history", async (original) => {
  const actual = await original<typeof import("./history")>();
  return {
    ...actual,
    loadTabHistory: async () => ({
      back: [{ kind: "file" as const, path: "/C/old" }, { kind: "file" as const, path: "/C/recent" }],
      forward: [{ kind: "file" as const, path: "/C/ahead" }],
    }),
    navigateToHistoryPath: (...args: unknown[]) => navigate(...(args as [])),
  };
});

import { HistoryOverlay } from "./HistoryOverlay";

let dispose: (() => void) | undefined;
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
    // The UA's rule: the first focusable descendant (Cancel) takes focus.
    this.querySelector<HTMLElement>("button")?.focus();
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.innerHTML = ""; navigate.mockClear(); });

const settle = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

it("opens with focus on the list, highlighted on the nearest previous folder; Enter navigates", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const onConfirm = vi.fn();
  const onCancel = vi.fn();
  dispose = render(() => createComponent(HistoryOverlay, { pane: "left", onConfirm, onCancel }), host);
  await settle();
  const list = host.querySelector<HTMLElement>('[data-testid="history-list"]')!;
  expect(document.activeElement).toBe(list);
  expect(host.textContent).not.toContain("stacks");
  const highlighted = host.querySelector('[aria-selected="true"]');
  expect(highlighted?.textContent).toContain("recent");
  list.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  await settle();
  expect(navigate).toHaveBeenCalledWith({ kind: "file" as const, path: "/C/recent" }, "left");
  expect(onConfirm).toHaveBeenCalledOnce();
  expect(onCancel).not.toHaveBeenCalled();
});
