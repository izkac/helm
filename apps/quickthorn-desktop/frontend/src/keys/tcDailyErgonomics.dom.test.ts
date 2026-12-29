/** @vitest-environment jsdom */
/**
 * Daily TC ergonomics — Task 3.1 desktop presentation tests:
 *  - chord transcription for Ctrl+Equal, Alt+Num +, Alt+Num -, Num /
 *  - NamePrompt "Open in editor" checkbox for `file.create` (and absent on `file.mkdir`)
 *  - Tools settings load/write/controller + Settings Search entry for
 *    `tools.open_created_file_in_editor`
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";

import type { SettingsSnapshot } from "../generated/api";
import { chordFromEvent, type KeyEventLike } from "./chord";
import { confirmedFileCreateArgs } from "./namePrompt";
import { NamePrompt } from "./NamePromptDialog";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  createOpenCreatedFileInEditorController,
  loadToolsSettings,
  writeOpenCreatedFileInEditor,
} = await import("../overlays/tools");
const { searchSettings } = await import("../overlays/settingsSearch");

const disposers: (() => void)[] = [];

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
});

beforeEach(() => {
  queryMock.mockReset();
  dispatchMock.mockReset();
  dispatchMock.mockResolvedValue(null);
});

function press(key: string, mods: Partial<KeyEventLike> = {}): KeyEventLike {
  return { key, ctrlKey: false, altKey: false, shiftKey: false, ...mods };
}

function settingsFixture(openCreated: boolean): SettingsSnapshot {
  return {
    ui: { first_run_seen: true, theme: "system" },
    keymap: { preset: "quickthorn-default" },
    tools: { editor: "", open_created_file_in_editor: openCreated },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
  };
}

describe("daily TC ergonomics chord transcription", () => {
  it("transcribes Ctrl+Equal, Alt+Num +, Alt+Num -, and Num /", () => {
    expect(chordFromEvent(press("=", { ctrlKey: true }))).toBe("Ctrl+Equal");
    expect(chordFromEvent({ ...press("+", { altKey: true }), code: "NumpadAdd" })).toBe("Alt+Num +");
    expect(chordFromEvent({ ...press("-", { altKey: true }), code: "NumpadSubtract" })).toBe("Alt+Num -");
    expect(chordFromEvent({ ...press("/"), code: "NumpadDivide" })).toBe("Num /");
  });
});

describe("file.create argument helper and NamePrompt checkbox", () => {
  it("builds file.create Execute args with optional open_in_editor", () => {
    expect(confirmedFileCreateArgs("  draft.txt  ", true)).toEqual({
      name: "draft.txt",
      open_in_editor: true,
    });
    expect(confirmedFileCreateArgs("draft.txt", false)).toEqual({
      name: "draft.txt",
      open_in_editor: false,
    });
    expect(confirmedFileCreateArgs("   ", true)).toBeNull();
  });

  it("pre-fills and submits the Open in editor checkbox for file.create", () => {
    const onConfirm = vi.fn();
    const host = document.createElement("div");
    document.body.append(host);
    const dispose = render(
      () =>
        NamePrompt({
          commandId: "file.create",
          initialOpenInEditor: true,
          onConfirm,
          onCancel: () => undefined,
        }),
      host,
    );
    disposers.push(() => {
      dispose();
      host.remove();
    });

    const checkbox = host.querySelector<HTMLInputElement>('[data-testid="name-prompt-open-in-editor"]');
    expect(checkbox).not.toBeNull();
    expect(checkbox!.checked).toBe(true);

    // Toggle off and submit via Enter in the name input.
    checkbox!.checked = false;
    checkbox!.dispatchEvent(new Event("change", { bubbles: true }));

    const input = host.querySelector<HTMLInputElement>(".name-prompt__input")!;
    input.value = "notes.md";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));

    expect(onConfirm).toHaveBeenCalledWith("notes.md", false);
  });

  it("does not render the Open in editor checkbox for file.mkdir", () => {
    const onConfirm = vi.fn();
    const host = document.createElement("div");
    document.body.append(host);
    const dispose = render(
      () =>
        NamePrompt({
          commandId: "file.mkdir",
          initialOpenInEditor: true,
          onConfirm,
          onCancel: () => undefined,
        }),
      host,
    );
    disposers.push(() => {
      dispose();
      host.remove();
    });

    expect(host.querySelector('[data-testid="name-prompt-open-in-editor"]')).toBeNull();
    const input = host.querySelector<HTMLInputElement>(".name-prompt__input")!;
    input.value = "subdir";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));

    expect(onConfirm).toHaveBeenCalledWith("subdir");
  });
});

describe("Tools setting tools.open_created_file_in_editor", () => {
  it("loads, persists, and rolls back open_created_file_in_editor", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture(true) });
    const loaded = await loadToolsSettings();
    expect(loaded.openCreatedFileInEditor).toBe(true);

    queryMock.mockResolvedValueOnce({ Settings: settingsFixture(true) });
    const written = await writeOpenCreatedFileInEditor(true);
    expect(written).toBe(true);
    expect(dispatchMock).toHaveBeenCalledWith({
      UpdateSettings: { open_created_file_in_editor: true },
    });

    let current = false;
    const errors: string[] = [];
    const controller = createOpenCreatedFileInEditorController({
      onValueChange: (value) => {
        current = value;
      },
      onError: (msg) => {
        if (msg !== null) errors.push(msg);
      },
    });
    controller.initialize(false);
    dispatchMock.mockRejectedValueOnce(new Error("read-only store"));
    await controller.set(true);
    expect(current).toBe(false);
    expect(errors).toContain("read-only store");
  });

  it("is indexed in Settings Search", () => {
    const hits = searchSettings("open created file");
    expect(hits.map((entry) => entry.id)).toContain("tools.open-created-file-in-editor");
    expect(searchSettings("shift+f4").map((entry) => entry.id)).toContain(
      "tools.open-created-file-in-editor",
    );
  });
});
