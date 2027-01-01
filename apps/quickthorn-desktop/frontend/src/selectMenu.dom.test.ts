/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { installSelectMenu } from "./selectMenu";

let field: HTMLSelectElement;
let dispose: () => void;
const menu = () => document.querySelector(".select-menu");
const press = (target: HTMLElement) =>
  target.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
const key = (key: string) =>
  field.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));

beforeEach(() => {
  document.body.innerHTML = `<dialog open><select aria-label="View">
    <option hidden>Loading</option><option selected>Files</option>
    <option disabled>Locked</option><option>Folders</option><option>Pictures</option>
  </select></dialog>`;
  field = document.querySelector("select")!;
  vi.stubGlobal("matchMedia", () => ({ matches: false }));
  HTMLElement.prototype.showPopover = vi.fn();
  HTMLElement.prototype.scrollIntoView = vi.fn();
  dispose = installSelectMenu();
});

afterEach(() => {
  dispose();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(HTMLElement.prototype, "showPopover");
  Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
  document.body.replaceChildren();
});

it("keeps the active option separate from the selection until commit", () => {
  const events: string[] = [];
  for (const name of ["input", "change"]) field.addEventListener(name, () => events.push(name));
  expect(press(field)).toBe(false);
  expect(menu()?.parentElement).toBe(field.closest("dialog"));
  expect(menu()?.textContent).not.toContain("Loading");
  key("ArrowDown");
  expect(menu()?.querySelector("[data-active]")?.textContent).toBe("Folders");
  expect(menu()?.querySelector('[aria-selected="true"]')?.textContent).toBe("Files");
  expect(events).toEqual([]);
  key("Enter");
  expect(field.value).toBe("Folders");
  expect(events).toEqual(["input", "change"]);
  expect(menu()).toBeNull();
  press(field);
  key("Enter");
  expect(events).toEqual(["input", "change"]);
});

it("supports type-ahead, dismissal, and a second trigger click", () => {
  press(field);
  key("p");
  expect(document.getElementById(field.getAttribute("aria-activedescendant")!)?.textContent).toBe("Pictures");
  press(document.body);
  expect(menu()).toBeNull();
  expect(field.value).toBe("Files");
  press(field);
  press(field);
  expect(menu()).toBeNull();
  press(field);
  expect(key("Tab")).toBe(true);
  expect(field.hasAttribute("aria-expanded")).toBe(false);
});

it("dismisses a stale menu when choices change", async () => {
  press(field);
  field.options[1]!.remove();
  await Promise.resolve();
  expect(menu()).toBeNull();
});

it("leaves disabled and multi-select fields alone", () => {
  field.disabled = true;
  expect(press(field)).toBe(true);
  field.disabled = false;
  field.multiple = true;
  expect(press(field)).toBe(true);
  expect(menu()).toBeNull();
});

it("releases keyboard handling when a dialog is removed without blur", async () => {
  press(field);
  field.closest("dialog")!.remove();
  await Promise.resolve();
  expect(field.hasAttribute("aria-expanded")).toBe(false);
  expect(document.body.dispatchEvent(new KeyboardEvent("keydown", {
    key: "Enter", cancelable: true, bubbles: true,
  }))).toBe(true);
});
