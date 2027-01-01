/** @vitest-environment jsdom */
// UX-02: the Pack (Alt+F5) and Select/Deselect by pattern (Num +/Num -)
// dialogs own the keyboard: focus lands in the field, Enter applies, Esc
// cancels, and no key leaks to the shell's chord pipeline.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

import { CoreError } from "../coreError";
import { PackPrompt } from "./PackPromptDialog";
import { archivePromptDefaults } from "./archivePromptDefaults";
import { PatternPrompt } from "../overlays/PatternPromptDialog";
import { recordPattern, resetPatternHistory } from "../overlays/patternPrompt";

let dispose: (() => void) | undefined;
const leaked = vi.fn();
beforeEach(() => {
  resetPatternHistory();
  window.addEventListener("keydown", leaked);
});
afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.innerHTML = "";
  window.removeEventListener("keydown", leaked);
  leaked.mockReset();
});

function host() {
  const element = document.createElement("div");
  document.body.append(element);
  return element;
}
function key(key: string) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  document.activeElement!.dispatchEvent(event);
  return event;
}
function type(input: HTMLInputElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

describe("Pack dialog", () => {
  function mount(initialName = "report.zip", destinationNames: string[] = []) {
    const root = host();
    const callbacks = { onConfirm: vi.fn(), onCancel: vi.fn() };
    dispose = render(() => createComponent(PackPrompt, { initialName, destination: "/w/right", destinationNames, ...callbacks }), root);
    const name = root.querySelector<HTMLInputElement>('[data-testid="pack-prompt-name"]')!;
    const format = root.querySelector<HTMLSelectElement>('[data-testid="pack-prompt-format"]')!;
    return { root, name, format, callbacks };
  }

  it("focuses the name with only the stem selected and shows the other pane as destination", () => {
    const { root, name } = mount();
    expect(document.activeElement).toBe(name);
    expect([name.selectionStart, name.selectionEnd]).toEqual([0, "report".length]);
    expect(root.querySelector('[data-testid="pack-prompt-destination"]')!.textContent).toContain("/w/right");
  });

  it("opens in the modal layer and handles native cancellation once", () => {
    const { root, callbacks } = mount();
    const dialog = root.querySelector("dialog")!;
    expect(dialog.open).toBe(true);
    dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    expect(callbacks.onCancel).toHaveBeenCalledOnce();
    expect(callbacks.onConfirm).not.toHaveBeenCalled();
  });

  it("previews the submitted name and offers a distinct name for a known archive collision", () => {
    const { root, name, format, callbacks } = mount("report.zip", ["report.zip", "report (2).zip"]);
    const output = root.querySelector('[data-testid="pack-prompt-destination"]')!;
    expect(output.textContent).toContain("/w/right/report.zip");
    expect(callbacks.onConfirm).not.toHaveBeenCalled();
    root.querySelector<HTMLButtonElement>('[data-testid="pack-suggest-name"]')!.click();
    expect(name.value).toBe("report (3).zip");
    expect(document.activeElement).toBe(name);
    format.value = "tar.gz";
    format.dispatchEvent(new Event("change", { bubbles: true }));
    expect(output.textContent).toContain("/w/right/report (3).tar.gz");
    type(name, "notes");
    expect(output.textContent).toContain("/w/right/notes.tar.gz");
    key("Enter");
    expect(callbacks.onConfirm).toHaveBeenCalledWith("notes.tar.gz");
  });

  it("Enter packs under the typed name; the format picker rewrites the extension", () => {
    const { name, format, callbacks } = mount();
    format.value = "tar.gz";
    format.dispatchEvent(new Event("change", { bubbles: true }));
    expect(name.value).toBe("report.tar.gz");
    name.focus();
    type(name, "out");
    const enter = key("Enter");
    expect(enter.defaultPrevented).toBe(true);
    expect(callbacks.onConfirm).toHaveBeenCalledWith("out.tar.gz");
    expect(leaked).not.toHaveBeenCalled();
  });

  it.each(["Enter", "click"])("packs an unticked folder via %s even with a matching ZIP in the other pane", async action => {
    const root = host();
    const onConfirm = vi.fn();
    const defaults = await archivePromptDefaults({
      sourceTab: 1, folder: "/in", destination: "/out", selectedCount: 0,
      cursor: { name: "project", is_dir: true, index: 1 },
    }, vi.fn());
    dispose = render(() => createComponent(PackPrompt, {
      initialName: defaults.name, source: defaults.source, destination: defaults.destination,
      destinationNames: ["project.zip"], onConfirm, onCancel: vi.fn(),
    }), root);
    const create = root.querySelector<HTMLButtonElement>(".name-prompt__btn--primary")!;
    expect(create.disabled).toBe(false);
    expect(root.textContent).toContain("Active row");
    expect(root.textContent).toContain("/out/project.zip");
    expect(root.querySelector('[role="status"]')?.textContent).toContain("ask before replacing");
    if (action === "click") create.click();
    else key("Enter");
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith("project.zip");
  });

  it("checks matching masked ZIP passwords and sends AES only after confirmation", async () => {
    const { root, callbacks } = mount();
    root.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    expect(root.textContent).toMatch(/Windows Explorer.*AES/i);
    const [password, confirm] = root.querySelectorAll<HTMLInputElement>('input[type="password"]');
    expect([password!.autocomplete, confirm!.autocomplete]).toEqual(["off", "off"]);
    type(password!, "synthetic");
    type(confirm!, "different");
    key("Enter");
    expect(root.querySelector('[role="alert"]')!.textContent).toMatch(/match/i);
    expect(callbacks.onConfirm).not.toHaveBeenCalled();
    type(confirm!, "synthetic");
    key("Enter");
    expect(callbacks.onConfirm).toHaveBeenCalledWith("report.zip", {
      encryption: { method: "aes256", encrypt_names: false }, password: "synthetic",
    });
  });

  it("packs a ZIP without compression when asked, and only a ZIP", () => {
    const { root, name, format, callbacks } = mount();
    root.querySelector<HTMLInputElement>('[data-testid="pack-no-compression"]')!.click();
    key("Enter");
    expect(callbacks.onConfirm).toHaveBeenLastCalledWith("report.zip", { no_compression: true });
    format.value = "tar.xz";
    format.dispatchEvent(new Event("change", { bubbles: true }));
    expect(root.querySelector('[data-testid="pack-no-compression"]')).toBeNull();
    name.focus();
  });

  it("offers hidden names for 7z and shows its typed capability refusal inline", async () => {
    const { root, format, callbacks } = mount();
    callbacks.onConfirm.mockRejectedValue(new CoreError({ kind: { archive_encryption_unsupported: { method: "7z AES creation" } }, reason: "Unsupported" }));
    format.value = "7z";
    format.dispatchEvent(new Event("change", { bubbles: true }));
    root.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    root.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')[1]!.click();
    const [password, confirm] = root.querySelectorAll<HTMLInputElement>('input[type="password"]');
    type(password!, "synthetic");
    type(confirm!, "synthetic");
    key("Enter");
    await vi.waitFor(() => expect(root.querySelector('[role="alert"]')?.textContent).toMatch(/7z encryption.*unavailable/i));
    expect(password!.value).toBe("");
    expect(callbacks.onConfirm).toHaveBeenCalledWith("report.7z", {
      encryption: { method: "aes256", encrypt_names: true }, password: "synthetic",
    });
  });

  it("clears encryption fields when switching to a tar format", () => {
    const { root, name, format, callbacks } = mount();
    root.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    expect(root.querySelectorAll('input[type="password"]')).toHaveLength(2);
    format.value = "tar.xz";
    format.dispatchEvent(new Event("change", { bubbles: true }));
    expect(root.querySelector('input[type="password"]')).toBeNull();
    expect(root.querySelector('input[type="checkbox"]')).toBeNull();
    name.focus();
    key("Enter");
    expect(callbacks.onConfirm).toHaveBeenCalledWith("report.tar.xz");
  });

  it("Esc cancels without packing and an empty name never confirms", () => {
    const { name, callbacks } = mount();
    type(name, "  ");
    key("Enter");
    expect(callbacks.onConfirm).not.toHaveBeenCalled();
    key("Escape");
    expect(callbacks.onCancel).toHaveBeenCalledOnce();
    expect(leaked).not.toHaveBeenCalled();
  });
});

describe("Select / Deselect by pattern dialog", () => {
  function mount(commandId = "select.pattern") {
    const root = host();
    const callbacks = { onConfirm: vi.fn(), onCancel: vi.fn() };
    dispose = render(() => createComponent(PatternPrompt, { commandId, ...callbacks }), root);
    const input = root.querySelector<HTMLInputElement>('[data-testid="pattern-prompt-input"]')!;
    return { root, input, callbacks };
  }

  it("prefills *.* fully selected and focused, and Enter applies the typed pattern", () => {
    const { input, callbacks } = mount();
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe("*.*");
    expect([input.selectionStart, input.selectionEnd]).toEqual([0, 3]);
    type(input, "*.txt");
    expect(key("Enter").defaultPrevented).toBe(true);
    expect(callbacks.onConfirm).toHaveBeenCalledWith("*.txt");
    expect(leaked).not.toHaveBeenCalled();
  });

  it("prefills the last pattern and steps through recent patterns with Up/Down", () => {
    recordPattern("*.md");
    recordPattern("*.txt");
    const { root, input, callbacks } = mount("select.pattern_deselect");
    expect(root.textContent).toContain("Deselect by pattern");
    expect(input.value).toBe("*.txt");
    key("ArrowDown");
    expect(input.value).toBe("*.md");
    key("ArrowDown");
    expect(input.value).toBe("*.md");
    key("ArrowUp");
    expect(input.value).toBe("*.txt");
    root.querySelectorAll<HTMLButtonElement>('[data-testid="pattern-prompt-recent"]')[1]!.click();
    expect(callbacks.onConfirm).toHaveBeenCalledWith("*.md");
  });

  it("Esc cancels without applying", () => {
    const { callbacks } = mount();
    key("Escape");
    expect(callbacks.onCancel).toHaveBeenCalledOnce();
    expect(callbacks.onConfirm).not.toHaveBeenCalled();
    expect(leaked).not.toHaveBeenCalled();
  });
});
