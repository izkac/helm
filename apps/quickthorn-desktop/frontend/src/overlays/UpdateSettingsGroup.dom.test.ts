/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { createUpdates } from "../updates/updates";

const updateSettings = vi.hoisted(() => vi.fn());
vi.mock("./setting-controls", async (original) => ({
  ...(await original<typeof import("./setting-controls")>()),
  updateSettings,
}));
const { UpdateSettingsGroup } = await import("./UpdateSettingsGroup");

const settle = () => new Promise((done) => setTimeout(done));
const byId = <T extends HTMLElement>(id: string) => document.querySelector<T>(`[data-testid="${id}"]`)!;
const reset = () => document.querySelector<HTMLButtonElement>('button[aria-label^="Reset"]')!;
let dispose = () => {};
afterEach(() => { dispose(); document.body.replaceChildren(); });

it("is on by default, switches off, resets, and goes back when saving fails", async () => {
  updateSettings.mockImplementation(async (patch: { updates: { check: boolean } }) => patch);
  const updates = createUpdates({
    automatic: vi.fn(async () => null), check: vi.fn(), skip: vi.fn(), openRelease: vi.fn(),
  });
  const changed = vi.spyOn(updates, "settingChanged");
  dispose = render(() => createComponent(UpdateSettingsGroup, { updates }), document.body);
  const toggle = byId<HTMLInputElement>("updates-check");
  expect(toggle.checked).toBe(true);
  expect(reset().disabled).toBe(true);
  toggle.click();
  await settle();
  expect(updateSettings).toHaveBeenLastCalledWith({ updates: { check: false } });
  expect(changed).toHaveBeenLastCalledWith(false);
  updateSettings.mockRejectedValueOnce(new Error("settings.toml is read-only"));
  toggle.click();
  await settle();
  expect(toggle.checked).toBe(false);
  expect(document.querySelector('[role="alert"]')?.textContent).toBe("settings.toml is read-only");
  reset().click();
  await settle();
  expect(toggle.checked).toBe(true);
  expect(changed).toHaveBeenLastCalledWith(true);
});

it("checks now even when switched off, and shows the answer in place", async () => {
  const check = vi.fn(async () => ({ current: "0.9.3", latest: "0.9.3", available: false, url: "" }));
  const updates = createUpdates({ automatic: vi.fn(async () => null), check, skip: vi.fn(), openRelease: vi.fn() });
  dispose = render(() => createComponent(UpdateSettingsGroup, { initial: { check: false }, updates }), document.body);
  byId("updates-check-now").click();
  expect(byId<HTMLButtonElement>("updates-check-now").disabled).toBe(true);
  await settle();
  expect(byId("updates-result").textContent).toBe("Quickthorn 0.9.3 is up to date.");
});
