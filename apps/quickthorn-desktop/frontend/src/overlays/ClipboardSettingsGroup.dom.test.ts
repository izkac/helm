/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { ClipboardSettings } from "../generated/api";

const updateSettings = vi.hoisted(() => vi.fn());
vi.mock("./setting-controls", async (original) => ({
  ...(await original<typeof import("./setting-controls")>()),
  updateSettings,
}));
const { ClipboardSettingsGroup } = await import("./ClipboardSettingsGroup");

let stored: ClipboardSettings;
let dispose: () => void;
const saved = vi.fn();
const settle = () => new Promise((done) => setTimeout(done));
const byId = <T extends HTMLElement>(id: string) => document.querySelector<T>(`[data-testid="${id}"]`)!;
const chosen = () => document.querySelector('[role="radio"][aria-checked="true"]')?.textContent;
const reset = (label = "Clear copies after") => document.querySelector<HTMLButtonElement>(`button[aria-label="Reset ${label} to default"]`)!;

beforeEach(() => {
  stored = { clear_after: "1m", skip_history: false };
  saved.mockClear();
  updateSettings.mockReset().mockImplementation(async (patch: { clipboard: ClipboardSettings }) => {
    stored = { ...stored, ...patch.clipboard };
    return { clipboard: stored };
  });
  dispose = render(() => createComponent(ClipboardSettingsGroup, { initial: stored, onSaved: saved }), document.body);
});
afterEach(() => { dispose(); document.body.replaceChildren(); });

it("shows the stored choice, saves another, and resets to Off", async () => {
  expect(chosen()).toBe("1 min");
  byId("clipboard-clear-after-30s").click();
  await settle();
  expect(updateSettings).toHaveBeenLastCalledWith({ clipboard: { clear_after: "30s" } });
  expect(chosen()).toBe("30 sec");
  expect(saved).toHaveBeenLastCalledWith({ clear_after: "30s", skip_history: false });
  reset().click();
  await settle();
  expect(updateSettings).toHaveBeenLastCalledWith({ clipboard: { clear_after: "off" } });
  expect(chosen()).toBe("Off");
  expect(reset().disabled).toBe(true);
});

it("moves with the arrow keys", async () => {
  byId("clipboard-clear-after-list").dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
  await settle();
  expect(updateSettings).toHaveBeenLastCalledWith({ clipboard: { clear_after: "5m" } });
});

it("switches history marking on its own, and goes back when saving fails", async () => {
  const toggle = byId<HTMLInputElement>("clipboard-skip-history");
  toggle.click();
  await settle();
  expect(updateSettings).toHaveBeenLastCalledWith({ clipboard: { skip_history: true } });
  expect(toggle.checked).toBe(true);
  updateSettings.mockRejectedValueOnce(new Error("settings.toml is read-only"));
  toggle.click();
  await settle();
  expect(toggle.checked).toBe(true);
  expect(document.querySelector('[role="alert"]')?.textContent).toBe("settings.toml is read-only");
  reset("Keep copies out of clipboard history").click();
  await settle();
  expect(updateSettings).toHaveBeenLastCalledWith({ clipboard: { skip_history: false } });
  expect(toggle.checked).toBe(false);
});
