/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

const boundary = vi.hoisted(() => ({ query: vi.fn(), pickerBindings: {} as Record<string, string | null> }));
vi.mock("./api", () => ({ query: boundary.query }));
const { HelpOverlay } = await import("./overlays/HelpOverlay");
let dispose: (() => void) | undefined;

beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  boundary.query.mockImplementation(async request => {
    if (request === "FolderPickerBindings") return { FolderPickerBindings: {
      open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt",
      copy_here: "F5", move_here: "F6",
      pair_current_tabs: "F3", pair_swapped: "F4", add_both_panes: "F7", undo_open: "F8",
      ...boundary.pickerBindings,
    } };
    if (request.Commands) return { Commands: [{ id: "file.copy", title: "Copy", category: "File", bindings: ["F5"], description: null, args_schema: {} }] };
    throw new Error("Help must not query favorite rows");
  });
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); boundary.pickerBindings = {}; });

async function scopedHelp(): Promise<string> {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(HelpOverlay, { onDismissed: vi.fn(), onCustomize: vi.fn() }), host);
  for (let count = 0; count < 30; count++) await Promise.resolve();
  return host.querySelector('[data-testid="help-picker-shortcuts"]')?.textContent ?? "";
}

it("favorite-places Keyboard Help lists the scoped place actions with their default keys", async () => {
  const scoped = await scopedHelp();
  for (const [title, key] of [["Open pair in current tabs", "F3"], ["Open pair swapped", "F4"],
    ["Add both panes as pair", "F7"], ["Undo open", "F8"]]) {
    expect(scoped).toContain(title);
    expect(scoped).toContain(key);
  }
});

it("favorite-places Keyboard Help follows a rebound place action and shows an unbound one as unassigned", async () => {
  boundary.pickerBindings = { pair_current_tabs: "F9", undo_open: null };
  const scoped = await scopedHelp();
  expect(scoped).toContain("F9");
  expect(scoped).not.toContain("F3");
  expect(scoped).toContain("Undo open");
  expect(scoped).toContain("No shortcut");
  expect(scoped).not.toContain("F8");
});
