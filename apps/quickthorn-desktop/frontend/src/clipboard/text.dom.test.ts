/** @vitest-environment jsdom */
import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn(async (_command: string, _args: unknown) => {}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
const { clipboardPrivacyActive, guardSelectionCopy, writeClipboardText } = await import("./text");

let stop: (() => void) | undefined;
let active = true;
const failed = vi.fn();

/** Fire what the browser fires for Ctrl+C / Ctrl+X; answers whether it was taken over. */
function press(type: "copy" | "cut"): boolean {
  const event = new Event(type, { bubbles: true, cancelable: true });
  (document.activeElement ?? document.body).dispatchEvent(event);
  return event.defaultPrevented;
}

function field(value: string, type = "text"): HTMLInputElement {
  const input = document.createElement("input");
  input.type = type;
  input.value = value;
  document.body.append(input);
  input.focus();
  return input;
}

beforeEach(() => {
  active = true;
  invoke.mockClear();
  failed.mockClear();
  document.execCommand = vi.fn(() => true);
  stop = guardSelectionCopy(() => active, failed);
});
afterEach(() => {
  stop?.();
  document.getSelection()?.removeAllRanges();
  document.body.replaceChildren();
});

describe("text copied by hand", () => {
  it("takes the selected part of a text field", () => {
    field("open sesame").setSelectionRange(5, 11);
    expect(press("copy")).toBe(true);
    expect(invoke).toHaveBeenCalledExactlyOnceWith("clipboard_write_text", { text: "sesame" });
    expect(document.execCommand).not.toHaveBeenCalled();
  });

  it("takes text selected on the page, such as a file preview", () => {
    const preview = document.createElement("p");
    preview.textContent = "token=abc";
    document.body.append(preview);
    document.getSelection()!.selectAllChildren(preview);
    expect(press("copy")).toBe(true);
    expect(invoke).toHaveBeenCalledExactlyOnceWith("clipboard_write_text", { text: "token=abc" });
  });

  it("removes cut text through the field's own editing, so undo still works", () => {
    field("secret").select();
    expect(press("cut")).toBe(true);
    expect(document.execCommand).toHaveBeenCalledExactlyOnceWith("delete");
    expect(invoke).toHaveBeenCalledExactlyOnceWith("clipboard_write_text", { text: "secret" });
  });

  it("leaves the browser alone with both settings off, nothing selected, or a password", () => {
    active = false;
    field("secret").select();
    expect(press("copy")).toBe(false);
    active = true;
    field("secret").setSelectionRange(2, 2);
    expect(press("copy")).toBe(false);
    field("hunter2", "password").select();
    expect(press("copy")).toBe(false);
    expect(invoke).not.toHaveBeenCalled();
  });

  it("reports a copy that did not reach the clipboard", async () => {
    invoke.mockRejectedValueOnce("Clipboard is busy");
    field("secret").select();
    press("copy");
    await vi.waitFor(() => expect(failed).toHaveBeenCalledExactlyOnceWith("Clipboard is busy"));
  });
});

it("is needed when either setting is on", () => {
  expect(clipboardPrivacyActive(undefined)).toBe(false);
  expect(clipboardPrivacyActive({ clear_after: "off", skip_history: false })).toBe(false);
  expect(clipboardPrivacyActive({ clear_after: "30s", skip_history: false })).toBe(true);
  expect(clipboardPrivacyActive({ clear_after: "off", skip_history: true })).toBe(true);
});

it("every copy in the app goes through the desktop, where the settings apply", async () => {
  await writeClipboardText("x");
  expect(invoke).toHaveBeenCalledWith("clipboard_write_text", { text: "x" });
  const root = resolve(import.meta.dirname, "..");
  const direct = readdirSync(root, { recursive: true, encoding: "utf8" })
    .filter((file) => /\.tsx?$/.test(file) && !/\.test\.tsx?$/.test(file) && !/Fixture\.ts$/.test(file))
    .filter((file) => readFileSync(join(root, file), "utf8").includes("navigator.clipboard"));
  expect(direct).toEqual([]);
});
