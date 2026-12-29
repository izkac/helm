/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { SettingsSnapshot } from "../generated/api";
import { searchSettings } from "../overlays/settingsSearch";
import type { SettingsPatch } from "../overlays/setting-controls";
import { ToolsSection } from "../overlays/ToolsSection";

const { query, dispatch } = vi.hoisted(() => ({ query: vi.fn(), dispatch: vi.fn() }));
vi.mock("../api", () => ({ query, pickEditorExecutable: vi.fn(), pickTerminalExecutable: vi.fn() }));
vi.mock("../coreCommandGateway", () => ({ dispatch }));

let dispose: (() => void) | undefined;
let settings: SettingsSnapshot;

beforeEach(() => {
  settings = {
    ui: { first_run_seen: true, theme: "system" },
    tools: { editor: "", remote_edit_sync_mode: "auto", remote_edit_max_bytes: 33_554_432 },
    keymap: { preset: "quickthorn-default" },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
  };
  query.mockReset().mockImplementation(async (request: unknown) =>
    request === "Settings" ? { Settings: settings } : { EditorDiagnostics: { detected: [] } });
  dispatch.mockReset().mockImplementation(async ({ UpdateSettings }: { UpdateSettings: SettingsPatch }) => {
    const { remote_edit_sync_mode: mode, remote_edit_max_bytes: bytes } = UpdateSettings;
    if (mode === "auto" || mode === "prompt") settings.tools.remote_edit_sync_mode = mode;
    if (typeof bytes === "number") settings.tools.remote_edit_max_bytes = bytes;
  });
});

afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

async function mount() {
  const host = document.createElement("main");
  document.body.append(host);
  dispose = render(() => createComponent(ToolsSection, {}), host);
  const limit = await vi.waitFor(() => {
    const input = host.querySelector<HTMLInputElement>("#tools-remote-edit-max-bytes");
    expect(input).not.toBeNull();
    return input!;
  });
  const get = <T extends HTMLElement>(id: string) => host.querySelector<T>(`[data-testid="${id}"]`)!;
  return {
    host, limit,
    auto: get("tools-remote-edit-sync-auto"),
    prompt: get("tools-remote-edit-sync-prompt"),
    save: get<HTMLButtonElement>("tools-remote-edit-max-bytes-save"),
    saved: get("tools-remote-edit-max-bytes-stored"),
  };
}

function enter(input: HTMLInputElement, text: string) {
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

it("loads saved edit settings and finds them by setting ID or plain wording", async () => {
  const { auto, limit, saved } = await mount();
  expect(auto.getAttribute("aria-checked")).toBe("true");
  expect(limit.value).toBe("32");
  expect(saved.textContent).toContain("32 MB");
  expect(searchSettings("tools.remote_edit_sync_mode")[0]?.section).toBe("tools");
  expect(searchSettings("edit size limit")[0]?.id).toBe("tools.remote_edit_max_bytes");
});

it("shows prompt and 64 MB when an older settings snapshot omits the fields", async () => {
  delete settings.tools.remote_edit_sync_mode;
  delete settings.tools.remote_edit_max_bytes;
  const { prompt, limit } = await mount();
  expect(prompt.getAttribute("aria-checked")).toBe("true");
  expect(limit.value).toBe("64");
});

it("persists the selected mode and restores the last saved choice after a refusal", async () => {
  const { auto, prompt, host } = await mount();
  prompt.click();
  await vi.waitFor(() => expect(settings.tools.remote_edit_sync_mode).toBe("prompt"));
  expect(dispatch).toHaveBeenLastCalledWith({ UpdateSettings: { remote_edit_sync_mode: "prompt" } });
  dispatch.mockRejectedValueOnce(new Error("Settings file is read-only"));
  auto.click();
  await vi.waitFor(() => {
    expect(prompt.getAttribute("aria-checked")).toBe("true");
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("read-only");
  });
});

it("validates the limit before saving and surfaces core errors without changing the saved value", async () => {
  const { host, limit, save, saved } = await mount();
  enter(limit, "0");
  expect(save.disabled).toBe(true);
  expect(limit.getAttribute("aria-invalid")).toBe("true");
  expect(dispatch).not.toHaveBeenCalled();
  enter(limit, "1.5");
  save.click();
  await vi.waitFor(() => expect(saved.textContent).toContain("Saved: 1.5 MB"));
  expect(dispatch).toHaveBeenLastCalledWith({ UpdateSettings: { remote_edit_max_bytes: 1_572_864 } });
  dispatch.mockRejectedValueOnce(new Error("Size limit rejected by core"));
  enter(limit, "2");
  save.click();
  await vi.waitFor(() => expect(host.querySelector('[role="alert"]')?.textContent).toContain("rejected by core"));
  expect(saved.textContent).toContain("Saved: 1.5 MB");
  expect(settings.tools.remote_edit_max_bytes).toBe(1_572_864);
});
