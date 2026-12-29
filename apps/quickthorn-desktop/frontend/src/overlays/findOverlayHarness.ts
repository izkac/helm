/**
 * Test support: mount the real `FindOverlay` in jsdom over a real
 * `createFindController` and a {@link findBackend} fake core.
 *
 * jsdom has no `<dialog>` modal API, so `showModal`/`close` are polyfilled
 * the same way the connections overlay tests do (`open` + a `close` event).
 *
 * Not imported by any production module.
 */
import { expect } from "vitest";
import { render } from "solid-js/web";

import { createFindController, type FindController } from "./find";
import { FindOverlay, type FindOverlayProps } from "./FindOverlay";
import { findBackend, type FindBackendOptions } from "./findTestBackend";

const dialogPrototype = HTMLDialogElement.prototype as HTMLDialogElement & {
  showModal?: () => void;
  close?: () => void;
};
if (typeof dialogPrototype.showModal !== "function") {
  dialogPrototype.showModal = function showModal(this: HTMLDialogElement) {
    this.open = true;
  };
  dialogPrototype.close = function close(this: HTMLDialogElement) {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
}

const mounted: Array<() => void> = [];

export function unmountAll(): void {
  while (mounted.length > 0) mounted.pop()!();
  document.body.innerHTML = "";
}

export async function settle(): Promise<void> {
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
  await new Promise((resolve) => setTimeout(resolve, 0));
  for (let turn = 0; turn < 12; turn += 1) await Promise.resolve();
}

export type FindMountProps = Omit<FindOverlayProps, "controller" | "onClose"> & {
  onClose?: FindOverlayProps["onClose"];
};

export function mountFind(
  options: FindBackendOptions & FindMountProps,
) {
  const backend = findBackend(options);
  const controller = createFindController({
    query: backend.query,
    dispatch: backend.dispatch,
    storeStatus: backend.storeStatus,
    pollMs: 60_000,
  });
  const unmount = mountWith(controller, options);
  return { backend, controller, unmount };
}

/**
 * Mount the dialog over an existing controller — how the shell reopens a
 * hidden Find dialog (one controller per workspace session). Returns the
 * unmount (the shell's `<Show>` dropping the hidden dialog).
 */
export function mountWith(controller: FindController, props: FindMountProps): () => void {
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(
    () =>
      FindOverlay({
        controller,
        activePanePath: props.activePanePath,
        activeTab: props.activeTab,
        panes: props.panes,
        resumeOnMount: props.resumeOnMount,
        onClose: props.onClose ?? (() => undefined),
        onDiscarded: props.onDiscarded,
        onPanesChanged: props.onPanesChanged,
      }),
    host,
  );
  let disposed = false;
  const unmount = () => {
    if (disposed) return;
    disposed = true;
    dispose();
    host.remove();
  };
  mounted.push(unmount);
  return unmount;
}

export function byTestId<T extends HTMLElement = HTMLElement>(id: string): T {
  const found = document.querySelectorAll<T>(`[data-testid="${id}"]`);
  expect(found.length, `exactly one [data-testid="${id}"]`).toBe(1);
  return found[0]!;
}

export function maybeTestId<T extends HTMLElement = HTMLElement>(id: string): T | null {
  return document.querySelector<T>(`[data-testid="${id}"]`);
}

/** Type into a text control the way a user does: set the value, fire `input`. */
export async function typeInto(id: string, value: string): Promise<void> {
  const input = byTestId<HTMLInputElement>(id);
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
}

export async function key(target: Element, keyName: string, init: KeyboardEventInit = {}): Promise<void> {
  target.dispatchEvent(new KeyboardEvent("keydown", { key: keyName, bubbles: true, cancelable: true, ...init }));
  await settle();
}

/** The main page (outermost tab panel) an element sits on. */
export function pageOf(element: Element): HTMLElement | null {
  let page: HTMLElement | null = null;
  for (let node = element.parentElement; node != null; node = node.parentElement) {
    if (node.getAttribute("role") === "tabpanel") page = node;
  }
  return page;
}

/** Whether an element is rendered: neither it nor an ancestor is `hidden`. */
export function shown(element: Element): boolean {
  for (let node: Element | null = element; node != null; node = node.parentElement) {
    if ((node as HTMLElement).hidden) return false;
  }
  return true;
}

/** Run the dialog's form submit the way Enter / Search does. */
export async function clickTestId(id: string): Promise<void> {
  byTestId(id).click();
  await settle();
}
