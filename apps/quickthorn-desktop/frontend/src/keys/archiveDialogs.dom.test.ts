/** @vitest-environment jsdom */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createComponent, createSignal, type Component } from "solid-js";
import { render } from "solid-js/web";

import { ArchiveTestResultDialog } from "./ArchiveTestResultDialog";
import { argumentPromptKind } from "./namePrompt";
import { UnpackDialog } from "./UnpackDialog";

let dispose: (() => void) | undefined;
const dialog = HTMLDialogElement.prototype;

beforeEach(() => {
  dialog.showModal = function () { this.open = true; };
  dialog.close = function () {
    this.open = false;
    this.dispatchEvent(new Event("close"));
  };
});

afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  Reflect.deleteProperty(dialog, "showModal");
  Reflect.deleteProperty(dialog, "close");
});

function mount<T extends object>(component: Component<T>, props: T) {
  const root = document.createElement("div");
  document.body.append(root);
  dispose = render(() => createComponent(component, props), root);
  return root;
}

function press(key: string) {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  document.activeElement?.dispatchEvent(event);
  return event;
}

function unpack() {
  const onConfirm = vi.fn();
  const onCancel = vi.fn();
  const initialDestination = "/inactive";
  const [activeDestination, changeDestination] = createSignal(initialDestination);
  const root = mount(UnpackDialog, {
    get initialDestination() { return activeDestination(); }, onConfirm, onCancel,
  });
  const [destination, subdirs, preserve, filter] = root.querySelectorAll("input");
  expect(root.querySelector("dialog")?.open).toBe(true);
  expect(root.querySelector("details")?.open).toBe(false);
  const summary = root.querySelector("summary")!;
  expect(summary.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))).toBe(true);
  expect(onConfirm).not.toHaveBeenCalled();
  summary.click();
  return { destination: destination!, subdirs: subdirs!, preserve: preserve!, filter: filter!,
    initialDestination, changeDestination, onConfirm, onCancel };
}

describe("Unpack dialog", () => {
  it("uses the argument prompt route", () => {
    expect(argumentPromptKind("file.unpack")).toBe("unpack");
  });

  it("focuses the inactive pane destination and submits the entered options on Enter", () => {
    const { destination, subdirs, preserve, filter, initialDestination, changeDestination, onConfirm } = unpack();
    expect(document.activeElement).toBe(destination);
    expect(destination.value).toBe(initialDestination);
    expect(subdirs.checked).toBe(false);
    expect(preserve.checked).toBe(true);

    const enteredDestination = "/unpacked files";
    destination.value = enteredDestination;
    changeDestination("/inactive-updated");
    expect(destination.value).toBe(enteredDestination);
    subdirs.click();
    preserve.click();
    filter.value = "*.txt";
    expect(press("Enter").defaultPrevented).toBe(true);
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith({
      dest: enteredDestination, each_to_separate_subdir: true, preserve_paths: false, filter: filter.value,
    });
  });

  it("cancels on Escape without confirming", () => {
    const { onConfirm, onCancel } = unpack();
    expect(press("Escape").defaultPrevented).toBe(true);
    expect(onCancel).toHaveBeenCalledOnce();
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("leaves blank destination and wildcard to core defaults", () => {
    const { destination, onConfirm } = unpack();
    destination.value = " ";
    press("Enter");
    expect(onConfirm).toHaveBeenCalledExactlyOnceWith({
      each_to_separate_subdir: false, preserve_paths: true,
    });
  });
});

describe("Test Archive result dialog", () => {
  it("shows checks, member failures, container failures and overflow", () => {
    const failures = [
      { archive: "/archives/backup.zip", member: "bad.txt", failure: { Corrupt: "checksum mismatch" } },
      { archive: "/archives/locked.zip", failure: "Encrypted" },
    ] as const;
    const archives = { representative: failures[0].archive, count: failures.length };
    const root = mount(ArchiveTestResultDialog, {
      report: { archives, summary: { checked: 5, ok: 4, failures: [...failures], overflow: 2 } },
      onClose: vi.fn(),
    });
    expect(root.querySelector("dialog")?.open).toBe(true);
    expect(root.textContent).toContain(archives.representative);
    expect(root.textContent).toContain("4 of 5 members verified");
    expect(root.textContent).toContain("bad.txt");
    expect(root.textContent).toContain("Corrupt");
    expect(root.textContent).toContain("checksum mismatch");
    expect(root.textContent).toContain(failures[1].archive);
    expect(root.textContent).toContain("Encrypted");
    expect(root.textContent).toContain("2 additional failures");
    expect(root.textContent).not.toContain("No errors");
  });

  it("shows No errors for a clean test", () => {
    const onClose = vi.fn();
    const root = mount(ArchiveTestResultDialog, {
      report: { archives: { count: 1, representative: "/clean.7z" },
        summary: { checked: 1, ok: 1, failures: [], overflow: 0 } },
      onClose,
    });
    expect(root.textContent).toContain("/clean.7z");
    expect(root.textContent).toContain("1 of 1 member verified");
    expect(root.textContent).toContain("No errors");
    root.querySelector("button")?.click();
    expect(onClose).toHaveBeenCalledOnce();
  });
});
