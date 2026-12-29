/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

const boundary = vi.hoisted(() => ({ query: vi.fn() }));
vi.mock("./api", () => ({ query: boundary.query }));
const { HelpOverlay } = await import("./overlays/HelpOverlay");
let dispose: (() => void) | undefined;
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  boundary.query.mockImplementation(async request => {
    if (request === "FolderPickerBindings") return { FolderPickerBindings: {
      open: "Enter", new_tab: "Ctrl+Enter", other: "Alt+Enter", quick_key_modifier: "Alt",
      copy_here: "Ctrl+K, Ctrl+C", move_here: null,
    } };
    if (request.Commands) return { Commands: [{ id: "file.copy", title: "Copy", category: "File", bindings: ["F5"], description: null, args_schema: {} }] };
    throw new Error("Help must not query favorite rows");
  });
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); });

it("6.2 Keyboard Help shows actual picker metadata independently from global chords", async () => {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(HelpOverlay, { onDismissed: vi.fn(), onCustomize: vi.fn() }), host);
  for (let count = 0; count < 30; count++) await Promise.resolve();
  const scoped = host.querySelector('[data-testid="help-picker-shortcuts"]');
  expect(scoped?.textContent).toContain("Ctrl+K, Ctrl+C");
  expect(scoped?.textContent).toContain("Move selection here");
  expect(scoped?.textContent).toContain("No shortcut");
  expect(host.querySelector('[data-testid="help-command-file-copy"]')?.textContent).toContain("F5");
  expect(boundary.query.mock.calls.some(([request]) => request === "FolderPickerBindings")).toBe(true);
});

it("UX-16 picker-scoped keys follow the global shortcuts, keycaps on the label's line", async () => {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(HelpOverlay, { onDismissed: vi.fn(), onCustomize: vi.fn() }), host);
  for (let count = 0; count < 30; count++) await Promise.resolve();
  const scoped = host.querySelector('[data-testid="help-picker-shortcuts"]')!;
  const global = host.querySelector('[data-testid="help-command-file-copy"]')!;
  expect(global.compareDocumentPosition(scoped) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  const row = [...scoped.querySelectorAll(".help-overlay__scoped-row")]
    .find(candidate => candidate.textContent?.includes("Copy selection here"))!;
  // Title and caps are siblings inside one flex row, not stacked blocks.
  expect(row.querySelector(".help-overlay__command-title")?.textContent).toBe("Copy selection here");
  expect(row.querySelector(".help-overlay__bindings")?.parentElement).toBe(row);
});
