/** @vitest-environment jsdom */
/**
 * Reading the split Quick View from the keyboard: focus enters the body, and
 * stays in the preview when another file replaces that body (N / P), instead
 * of the shell's "focus fell to the page" rule sending it back to the list.
 */
import { createRoot, createSignal } from "solid-js";
import { afterEach, beforeEach, expect, it } from "vitest";
import { createActivePaneFocus } from "../panel/activePaneFocus";
import { createQuickViewReader, focusQuickViewReader, quickViewReaderKeepsFocus } from "./quickViewReader";
import { focusPaneRows } from "./viewer";

const el = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`)!;
const flush = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); };
const cleanups: (() => void)[] = [];
let changes: boolean[];
let refresh: () => void;

function body(id: string) {
  const node = document.createElement("div");
  node.dataset.testid = id;
  node.dataset.previewBody = "";
  node.tabIndex = 0;
  return node;
}

beforeEach(() => {
  document.body.innerHTML = `
    <div data-testid="pane-left"><div data-testid="pane-left-rows" tabindex="0"></div></div>
    <div data-testid="pane-right"><div data-testid="quick-view" tabindex="-1">
      <button data-testid="expand"></button><div data-testid="slot"></div></div></div>`;
  el("slot").append(body("text"));
  changes = [];
  const reader = createQuickViewReader(el("quick-view"), (reading) => changes.push(reading));
  cleanups.push(reader.dispose);
  createRoot((dispose) => {
    cleanups.push(dispose);
    const [revision, setRevision] = createSignal(0);
    refresh = () => setRevision((n) => n + 1);
    createActivePaneFocus({
      activeSide: () => "left", activeFolder: () => "/work", overlayOwnsFocus: () => false,
      readerKeepsFocus: quickViewReaderKeepsFocus, operationPromptOpen: () => false,
      revision, focusPane: (side) => focusPaneRows(side),
    });
  });
});
afterEach(() => {
  for (const cleanup of cleanups.splice(0)) cleanup();
  document.body.innerHTML = "";
});

it("focuses the scrollable body and reports reading until the list has focus again", () => {
  expect(focusQuickViewReader()).toBe(true);
  expect(document.activeElement).toBe(el("text"));
  el("pane-left-rows").focus();
  expect(changes).toEqual([true, false]);
});

it("keeps reading while the next file loads and moves onto its body", async () => {
  focusQuickViewReader();
  el("text").remove();
  refresh();
  await flush();
  expect(document.activeElement).toBe(el("quick-view"));
  el("slot").append(body("image"));
  await flush();
  expect(document.activeElement).toBe(el("image"));
  expect(changes.at(-1)).toBe(true);
});

it("moves to the Git diff when it hides the file body", async () => {
  focusQuickViewReader();
  const diff = document.createElement("div");
  diff.dataset.testid = "quick-view-git-diff";
  diff.tabIndex = 0;
  el("quick-view").prepend(diff);
  el("slot").hidden = true;
  await flush();
  expect(document.activeElement).toBe(diff);
});

it("reads content without a body on the pane itself", () => {
  el("text").remove();
  focusQuickViewReader();
  expect(document.activeElement).toBe(el("quick-view"));
  expect(changes).toEqual([true]);
});

it("does not pull focus into the preview when the list is being used", async () => {
  await flush();
  el("pane-left-rows").focus();
  el("text").remove();
  el("slot").append(body("next"));
  refresh();
  await flush();
  expect(document.activeElement).toBe(el("pane-left-rows"));
});

it("lets the shell take back focus dropped by a click on bare chrome", async () => {
  focusQuickViewReader();
  el("text").blur();
  await flush();
  expect(document.activeElement).toBe(el("pane-left-rows"));
});

it("has nothing to focus once Quick View closes", () => {
  cleanups.shift()!();
  expect(focusQuickViewReader()).toBe(false);
  expect(quickViewReaderKeepsFocus()).toBe(false);
});
