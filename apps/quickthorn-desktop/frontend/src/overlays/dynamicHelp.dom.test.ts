/** @vitest-environment jsdom */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { CommandInfo, FolderPickerBindings, Query } from "../generated/api";

// Selected fields from actual Commands/FolderPickerBindings replies. Provenance:
// task 8.1 capture-inputs.py and catalog-process.json; schemas are irrelevant here.
const catalog = JSON.parse(readFileSync(resolve(process.cwd(), "src/overlays/fixtures/dynamicHelpCatalog.json"), "utf8")) as {
  commands: CommandInfo[]; bindings: FolderPickerBindings;
};
const boundary = vi.hoisted(() => ({ query: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));
const { HelpOverlay } = await import("./HelpOverlay");
let dispose: (() => void) | undefined;
let bindings: FolderPickerBindings;
async function settle() { for (let i = 0; i < 60; i++) await Promise.resolve(); }
async function open() {
  const host = document.body.appendChild(document.createElement("div"));
  dispose = render(() => createComponent(HelpOverlay, { onDismissed() {}, onCustomize() {} }), host);
  await settle();
}
async function search(value: string) {
  const input = document.querySelector<HTMLInputElement>('[data-testid="help-search"]')!;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
}
beforeEach(() => {
  bindings = structuredClone(catalog.bindings);
  boundary.query.mockReset();
  boundary.query.mockImplementation(async (request: Query) => {
    if (request === "FolderPickerBindings") return { FolderPickerBindings: bindings };
    if (typeof request !== "string" && "Commands" in request) {
      expect(request.Commands.query).toBeNull();
      return { Commands: catalog.commands };
    }
    throw new Error(`Unexpected Help query: ${JSON.stringify(request)}`);
  });
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });

it("8.1 Help displays the live native-input and creation command descriptions without running them", async () => {
  await open();
  for (const id of ["hotlist.add", "hotlist.edit", "hotlist.create_missing_folder"]) {
    const command = catalog.commands.find(command => command.id === id)!;
    await search(id);
    const row = document.querySelector<HTMLElement>(`[data-command-id="${id}"]`)!;
    expect(row.textContent).toContain(command.title);
    row.click(); await settle();
    const detail = document.getElementById(`help-panel-${id}`)!;
    expect(detail.textContent).toContain(command.description);
  }
  for (const word of ["dynamic", "template", "date folder", "environment variable", "Native variable", "confirmation"]) {
    await search(word);
    const expected = catalog.commands.filter(command => `${command.title} ${command.description}`.toLowerCase().includes(word.toLowerCase()));
    for (const command of expected) expect(document.querySelector(`[data-command-id="${command.id}"]`)).not.toBeNull();
  }
  expect(boundary.query.mock.calls.every(([q]) => q === "FolderPickerBindings" || (typeof q !== "string" && "Commands" in q))).toBe(true);
});

it.each([catalog.bindings.show_target, "Ctrl+K, T", null])("8.1 Help discovers scoped Show target with effective binding %s", async chord => {
  bindings.show_target = chord;
  await open();
  await search("Show target");
  const section = document.querySelector('[data-testid="help-picker-shortcuts"]')!;
  expect(section, "Show target must remain discoverable even without a key").not.toBeNull();
  const row = [...section.querySelectorAll("p")].find(row => row.textContent?.includes("Show target"))!;
  expect(row.textContent).toContain(chord ?? "No shortcut");
  if (chord !== catalog.bindings.show_target) expect(section.textContent).not.toContain(catalog.bindings.show_target!);
  expect(section.textContent).toContain("dynamic");
  expect(section.textContent).toContain("newest");
  expect(section.textContent).toContain("repo");
  expect(section.textContent).toContain("Escape");
  expect(document.querySelector('[data-testid="help-no-matches"]')).toBeNull();
  // No global command or chord is manufactured to advertise this scoped action.
  expect(catalog.commands.some(command => command.id === "folders.show_target")).toBe(false);
});

// favorites-only-picker 5.3
it.each([["Ctrl+D", "Ctrl+D"], ["Ctrl+G", "Ctrl+G"], ["Ctrl+K, F", "No shortcut"]])("Help names the picker's view, fold and group keys, with the picker shortcut bound to %s", async (chord, shown) => {
  const go = catalog.commands.find(command => command.id === "hotlist.go")!;
  boundary.query.mockImplementation(async (request: Query) => request === "FolderPickerBindings" ? { FolderPickerBindings: bindings }
    : { Commands: [{ ...go, bindings: [chord], binding_details: [{ chord: "Ctrl+1", args: { id: "saved" } }, { chord, args: null }] }] });
  await open();
  const section = document.querySelector('[data-testid="help-picker-shortcuts"]')!;
  const row = (title: string) => [...section.querySelectorAll("p")].find(row => row.textContent?.startsWith(title))?.textContent;
  expect(section.querySelector("h4")?.textContent).toBe("Favorites picker");
  expect(row("Next view")).toBe("Next view" + shown);
  expect(row("Fold group")).toContain("Left"); expect(row("Unfold group")).toContain("Right");
  expect(row("Previous group")).toContain("Ctrl+Up"); expect(row("Next group")).toContain("Ctrl+Down");
  expect(section.textContent).not.toContain("Ctrl+1");
});
