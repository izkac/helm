/** @vitest-environment jsdom */
/**
 * UX-01 (2026-11-20 desktop audit): one active-pane DOM focus invariant.
 * Startup, Tab, and overlays that close without restoring focus (Shift+F4
 * name prompt, History → Esc, Browse network) left focus on the body or on
 * the previous pane, so Type-to-Jump silently did nothing.
 */
import { afterEach, beforeEach, expect, it } from "vitest";
import { createRoot, createSignal } from "solid-js";

import type { PaneSide } from "../generated/api";
import { createActivePaneFocus } from "./activePaneFocus";
import { focusPaneRows } from "../overlays/viewer";

let dispose: (() => void) | undefined;
const flush = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); };

beforeEach(() => {
  document.body.innerHTML = `
    <div data-testid="pane-left"><button data-testid="pane-left-breadcrumb-0">C:</button><div data-testid="pane-left-rows" tabindex="0"></div></div>
    <div data-testid="pane-right"><div data-testid="pane-right-rows" tabindex="0"></div></div>
    <button data-testid="toolbar">Find</button>
    <button class="toolbar__nav-button" data-testid="toolbar-nav-up">Up</button>
    <div data-testid="dialog"><input data-testid="prompt" /></div>`;
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.innerHTML = ""; });

const el = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`)!;

function install(initial: PaneSide | null = "left") {
  return createRoot((d) => {
    dispose = d;
    const [side, setSide] = createSignal<PaneSide | null>(initial);
    const [overlay, setOverlay] = createSignal(false);
    const [operationPrompt, setOperationPrompt] = createSignal(false);
    const [revision, setRevision] = createSignal(0);
    const [folder, setFolder] = createSignal("/work/child");
    createActivePaneFocus({
      activeSide: side, activeFolder: folder, overlayOwnsFocus: () => overlay() || operationPrompt(),
      operationPromptOpen: operationPrompt, revision, focusPane: (s) => focusPaneRows(s),
    });
    return { setSide, setOverlay, setOperationPrompt, setFolder, bump: () => setRevision((n) => n + 1) };
  });
}

it("returns to the list when native dialog dismissal restores the Files button", async () => {
  const shell = install();
  await flush();
  shell.setOperationPrompt(true);
  el("prompt").focus();
  await flush();
  shell.setOperationPrompt(false);
  el("toolbar").focus();
  await flush();
  expect(document.activeElement).toBe(el("pane-left-rows"));
});

it("returns focus from Up to the listing when the folder changes, even with a subsequent Git refresh", async () => {
  const shell = install();
  await flush();
  el("toolbar-nav-up").focus();
  shell.bump();
  await flush();
  expect(document.activeElement).toBe(el("toolbar-nav-up"));
  shell.setFolder("/work");
  shell.bump();
  await flush();
  expect(document.activeElement).toBe(el("pane-left-rows"));
});

it("focuses the active pane rows at startup once the workspace is readable", async () => {
  const shell = install(null);
  await flush();
  expect(document.activeElement).toBe(document.body);
  shell.setSide("left");
  await flush();
  expect(document.activeElement).toBe(el("pane-left-rows"));
});

it("moves focus with Tab from the old pane's rows to the new active pane's rows", async () => {
  const shell = install();
  await flush();
  el("pane-left-rows").focus();
  shell.setSide("right");
  await flush();
  expect(document.activeElement).toBe(el("pane-right-rows"));
});

it("returns focus to the active pane when an overlay closes without restoring it", async () => {
  const shell = install();
  await flush();
  shell.setOverlay(true);
  el("prompt").focus();
  await flush();
  expect(document.activeElement).toBe(el("prompt"));
  // The prompt unmounts (Shift+F4 / History Esc): focus falls to the body.
  el("dialog").remove();
  shell.setOverlay(false);
  await flush();
  expect(document.activeElement).toBe(el("pane-left-rows"));
});

it("never moves focus while an overlay owns the keyboard", async () => {
  const shell = install();
  await flush();
  shell.setOverlay(true);
  (document.activeElement as HTMLElement).blur();
  shell.bump();
  await flush();
  expect(document.activeElement).toBe(document.body);
});

it("leaves a real control alone, even in the inactive pane", async () => {
  const shell = install();
  await flush();
  el("toolbar").focus();
  shell.bump();
  await flush();
  expect(document.activeElement).toBe(el("toolbar"));
  el("pane-left-breadcrumb-0").focus();
  shell.setSide("right");
  await flush();
  expect(document.activeElement).toBe(el("pane-left-breadcrumb-0"));
});

it("re-focuses the active pane when focus leaves for nowhere (removed element)", async () => {
  install();
  await flush();
  el("toolbar").focus();
  el("toolbar").blur();
  await flush();
  expect(document.activeElement).toBe(el("pane-left-rows"));
});
