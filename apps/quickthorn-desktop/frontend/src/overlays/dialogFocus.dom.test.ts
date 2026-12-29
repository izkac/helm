/** @vitest-environment jsdom */
import { afterEach, expect, it } from "vitest";

import { restoreDialogFocus } from "./dialog";

afterEach(() => { document.body.innerHTML = ""; });

function dialogWith(html: string): HTMLDialogElement {
  const dialog = document.createElement("dialog");
  dialog.setAttribute("open", "");
  dialog.innerHTML = html;
  document.body.append(dialog);
  return dialog;
}

/**
 * Review 2026-11-19, FV1: "Add current folder", "Save", "Add path" and
 * "Remove favorite" disable themselves while they run; focus fell to the page
 * body and arrow keys did nothing in the dialog afterwards.
 */
it("returns focus to the dialog when a self-disabling button dropped it", () => {
  const dialog = dialogWith('<input id="search"><button id="add">Add current folder</button>');
  const add = dialog.querySelector<HTMLButtonElement>("#add")!;
  add.focus();
  add.disabled = true;

  expect(restoreDialogFocus(dialog, () => dialog.querySelector<HTMLElement>("#search"))).toBe(true);

  expect(document.activeElement).toBe(dialog.querySelector("#search"));
});

it("leaves focus alone when it is still inside the dialog", () => {
  const dialog = dialogWith('<input id="search"><button id="undo">Undo</button>');
  dialog.querySelector<HTMLButtonElement>("#undo")!.focus();

  expect(restoreDialogFocus(dialog, () => dialog.querySelector<HTMLElement>("#search"))).toBe(false);

  expect(document.activeElement).toBe(dialog.querySelector("#undo"));
});

it("does not pull focus from a dialog opened on top, or into a closed dialog", () => {
  const below = dialogWith('<input id="search">');
  const above = dialogWith('<input id="name">');
  expect(restoreDialogFocus(below, () => below.querySelector<HTMLElement>("#search"))).toBe(false);
  expect(document.activeElement).toBe(document.body);
  above.remove();
  below.removeAttribute("open");
  expect(restoreDialogFocus(below, () => below.querySelector<HTMLElement>("#search"))).toBe(false);
});
