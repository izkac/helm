/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { ConfirmDeletePrompt } from "./ConfirmDeletePrompt";

let dispose: (() => void) | undefined;
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
});
afterEach(() => {
  dispose?.();
  document.body.innerHTML = "";
  vi.restoreAllMocks();
});

function mount(commandId = "file.trash") {
  const host = document.createElement("div");
  document.body.append(host);
  const callbacks = { onAccept: vi.fn(), onAcceptPermanent: vi.fn(), onDismiss: vi.fn() };
  dispose = render(() => createComponent(ConfirmDeletePrompt, {
    request: { commandId, target: "/owned/delete-me.txt" }, ...callbacks,
  }), host);
  const dialog = host.querySelector("dialog")!;
  const button = (name: string) => host.querySelector<HTMLButtonElement>(`[data-testid="confirm-delete-${name}"]`)!;
  return { host, dialog, button, callbacks };
}
function key(key: string, options: KeyboardEventInit = {}) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...options });
  document.activeElement!.dispatchEvent(event);
  return event;
}

it("F8 delete prompt arrows reach every action from the default and wrap without deciding", () => {
  const { dialog, button, callbacks } = mount();
  const escaped = vi.fn();
  window.addEventListener("keydown", escaped);
  // UX-14: the default action holds the focus ring, not the whole dialog.
  expect(document.activeElement).toBe(button("accept"));
  expect(dialog.contains(document.activeElement)).toBe(true);
  // Display order: Delete permanently (apart, left) · Cancel · Delete.
  for (const [arrow, action] of [
    ["ArrowLeft", "cancel"], ["ArrowLeft", "permanent"],
    ["ArrowRight", "cancel"], ["ArrowRight", "accept"],
    ["ArrowRight", "permanent"], ["ArrowLeft", "accept"],
  ] as const) {
    expect(key(arrow).defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(button(action));
  }
  expect(escaped).not.toHaveBeenCalled();
  Object.values(callbacks).forEach(callback => expect(callback).not.toHaveBeenCalled());
  window.removeEventListener("keydown", escaped);
});

it("permanent-delete prompt arrows cycle only its two actions", () => {
  const { button } = mount("file.delete_permanent");
  key("ArrowRight");
  expect(document.activeElement).toBe(button("cancel"));
  key("ArrowLeft");
  expect(document.activeElement).toBe(button("accept"));
  key("ArrowLeft");
  expect(document.activeElement).toBe(button("cancel"));
});

it.each(["cancel", "permanent", "accept"])("arrow-selected %s keeps native button activation and answers once", action => {
  const { button, callbacks } = mount();
  for (let step = 0; step < { cancel: 1, permanent: 2, accept: 3 }[action]!; step++) key("ArrowLeft");
  expect(document.activeElement).toBe(button(action));
  // jsdom does not synthesize the native Enter click; leave Enter unconsumed
  // and exercise the click callback separately. Native acceptance covers both.
  expect(key("Enter").defaultPrevented).toBe(false);
  button(action).click();
  button(action).click();
  const selected = { cancel: "onDismiss", permanent: "onAcceptPermanent", accept: "onAccept" }[action] as keyof typeof callbacks;
  for (const [name, callback] of Object.entries(callbacks)) expect(callback).toHaveBeenCalledTimes(name === selected ? 1 : 0);
});

it("retains long-list scrolling, Tab, modified arrows and initial Enter", () => {
  const { host, dialog, callbacks } = mount();
  const body = host.querySelector<HTMLElement>(".shell-overlay__body")!;
  body.focus();
  for (const arrow of ["ArrowUp", "ArrowDown"]) expect(key(arrow).defaultPrevented).toBe(false);
  expect(document.activeElement).toBe(body);
  expect(key("Tab").defaultPrevented).toBe(false);
  for (const options of [{ ctrlKey: true }, { altKey: true }, { metaKey: true }, { isComposing: true }]) {
    expect(key("ArrowLeft", options).defaultPrevented).toBe(false);
    expect(document.activeElement).toBe(body);
  }
  dialog.focus();
  expect(key("Enter").defaultPrevented).toBe(true);
  expect(callbacks.onAccept).toHaveBeenCalledOnce();
  expect(callbacks.onAcceptPermanent).not.toHaveBeenCalled();
  expect(callbacks.onDismiss).not.toHaveBeenCalled();
});

it("UX-14: permanent delete is danger-styled; trash stays calm with Delete permanently set apart", () => {
  const permanent = mount("file.delete_permanent");
  expect(permanent.dialog.classList.contains("confirm-delete--danger")).toBe(true);
  expect(permanent.dialog.classList.contains("confirm-delete--trash")).toBe(false);
  expect(permanent.dialog.getAttribute("data-delete-mode")).toBe("permanent");
  expect(permanent.button("accept").classList.contains("shell-overlay__btn--danger")).toBe(true);
  expect(permanent.button("accept").classList.contains("confirm-delete__accept--danger")).toBe(true);
  expect(permanent.button("accept").classList.contains("shell-overlay__btn--primary")).toBe(false);
  expect(permanent.button("accept").textContent).toContain("Delete permanently");
  expect(permanent.button("accept").querySelector(".confirm-delete__keycap")?.textContent).toBe("Enter");
  expect(permanent.host.querySelector(".confirm-delete__warning--danger")).not.toBeNull();
  expect(permanent.host.querySelector('[data-testid="confirm-delete-badge"]')?.textContent).toBe(
    "Permanent · Skips Trash",
  );
  // Moving focus off the accept button hides the Enter keycap so it never lies.
  key("ArrowLeft");
  expect(document.activeElement).toBe(permanent.button("cancel"));
  expect(permanent.button("accept").querySelector(".confirm-delete__keycap")).toBeNull();
  key("ArrowRight");
  expect(document.activeElement).toBe(permanent.button("accept"));
  expect(permanent.button("accept").querySelector(".confirm-delete__keycap")?.textContent).toBe("Enter");
  dispose?.();
  document.body.innerHTML = "";

  const trash = mount("file.trash");
  expect(trash.dialog.classList.contains("confirm-delete--trash")).toBe(true);
  expect(trash.dialog.classList.contains("confirm-delete--danger")).toBe(false);
  expect(trash.dialog.getAttribute("data-delete-mode")).toBe("trash");
  expect(trash.button("accept").classList.contains("shell-overlay__btn--primary")).toBe(true);
  expect(trash.button("accept").classList.contains("confirm-delete__accept--danger")).toBe(false);
  expect(trash.button("accept").textContent).toContain("Move to Trash");
  expect(trash.button("accept").querySelector(".confirm-delete__keycap")?.textContent).toBe("Enter");
  expect(trash.host.querySelector(".confirm-delete__warning--danger")).toBeNull();
  expect(trash.host.querySelector('[data-testid="confirm-delete-badge"]')?.textContent).toBe(
    "Recoverable · Trash",
  );
  const actions = [...trash.host.querySelectorAll(".shell-overlay__actions button")];
  expect(actions.map(b => b.getAttribute("data-testid"))).toEqual([
    "confirm-delete-permanent", "confirm-delete-cancel", "confirm-delete-accept",
  ]);
  expect(trash.button("permanent").classList.contains("confirm-delete__permanent")).toBe(true);
});
