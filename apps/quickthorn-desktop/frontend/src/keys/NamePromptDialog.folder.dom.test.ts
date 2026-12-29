/** @vitest-environment jsdom */
/**
 * UX-12 — New folder (F7) accepts nested paths and says why it refuses one
 * inline, staying open, instead of closing and leaving a failed job behind.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import { newFolderPathProblem } from "./namePrompt";
import { NamePrompt } from "./NamePromptDialog";

const disposers: (() => void)[] = [];

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
});

function mount(onConfirm: (name: string) => void): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(
    () =>
      NamePrompt({
        commandId: "file.mkdir",
        onConfirm,
        onCancel: () => undefined,
        validate: newFolderPathProblem,
      }),
    host,
  );
  disposers.push(() => {
    dispose();
    host.remove();
  });
  return host;
}

function type(host: HTMLElement, text: string): void {
  const input = host.querySelector<HTMLInputElement>(".name-prompt__input")!;
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
}

describe("newFolderPathProblem", () => {
  it("leaves Enter on Cancel to the button instead of creating the typed folder", () => {
    const onConfirm = vi.fn();
    const host = mount(onConfirm);
    const field = host.querySelector<HTMLInputElement>("input")!;
    field.value = "draft";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    const cancel = host.querySelector<HTMLButtonElement>("button")!;
    cancel.focus();
    cancel.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    expect(onConfirm).not.toHaveBeenCalled();
  });
  it("accepts names and relative folder paths with either separator", () => {
    for (const ok of ["made", "new_dir_test/sub_nested", "a\\b\\c", "a/b/", "  spaced name  "]) {
      expect(newFolderPathProblem(ok), ok).toBeNull();
    }
  });

  it("refuses what core refuses, with a reason", () => {
    expect(newFolderPathProblem("/abs")).toMatch(/absolute/);
    expect(newFolderPathProblem("\\abs")).toMatch(/absolute/);
    expect(newFolderPathProblem("C:\\temp")).toMatch(/absolute/);
    expect(newFolderPathProblem("a/../b")).toMatch(/cannot be used/);
    expect(newFolderPathProblem("./a")).toMatch(/cannot be used/);
    expect(newFolderPathProblem("a//b")).toMatch(/empty name/);
    expect(newFolderPathProblem("a/ /b")).toMatch(/only spaces/);
    expect(newFolderPathProblem("   ")).toMatch(/Enter a folder name/);
  });
});

describe("New folder dialog", () => {
  it("keeps the dialog open with an inline reason for an unusable path", () => {
    const onConfirm = vi.fn();
    const host = mount(onConfirm);

    type(host, "../escape");

    expect(onConfirm).not.toHaveBeenCalled();
    const error = host.querySelector('[data-testid="name-prompt-error"]');
    expect(error?.textContent).toMatch(/cannot be used/);
    expect(host.querySelector(".name-prompt__input")!.getAttribute("aria-invalid")).toBe("true");
  });

  it("confirms a nested path", () => {
    const onConfirm = vi.fn();
    const host = mount(onConfirm);

    type(host, "new_dir_test/sub_nested");

    expect(onConfirm).toHaveBeenCalledWith("new_dir_test/sub_nested");
    expect(host.querySelector('[data-testid="name-prompt-error"]')).toBeNull();
  });
});
