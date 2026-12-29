/** @vitest-environment jsdom */
// Preparation for project-places 7.3. These exercise the existing Config and
// gateway owners. Raw IPC fixture data anticipates task 4.4; no shadow generated
// settings type or not-yet-existing Project controller is defined here.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Command, Query, SettingsSnapshot } from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({
  query: boundary.query,
  configDiagnostics: async () => ({ queueError: null, settingsError: null, sessionError: null, connectionsError: null,
    keymapError: null, hotlistError: null, suggestionsError: null, discoveryError: null }),
}));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
const { SettingsOverlay } = await import("./SettingsOverlay");

const base: SettingsSnapshot = {
  ui: { first_run_seen: true, theme: "system" }, keymap: { preset: "quickthorn-default" }, tools: { editor: "" },
  viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
  panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
  safety: { confirm_permanent_delete: true, confirm_trash: true },
};
let storedProject: boolean | undefined, recentFolders: boolean, suggestions: boolean;
let commands: Command[], order: string[];
let writeReply: (() => Promise<unknown>) | null, dispose: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 60; i++) await Promise.resolve(); };
const updates = () => commands.filter(command => typeof command !== "string" && "UpdateSettings" in command);

beforeEach(() => {
  storedProject = true; recentFolders = true; suggestions = false; commands = []; order = []; writeReply = null;
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query) => {
    if (request === "Settings") {
      order.push(`read:${storedProject}`);
      return { Settings: { ...base, navigation: {
        record_recent_folders: recentFolders, folder_suggestions: suggestions,
        suggest_network_folders: false, suggest_removable_folders: false, suggestion_exclusions: [],
        ...(storedProject === undefined ? {} : { project_places: storedProject }),
      } } };
    }
    if (typeof request !== "string" && "FolderSuggestions" in request)
      return { FolderSuggestions: { records: [], total: 0, more: false, epoch: 1, status: { kind: "disabled_by_setting" } } };
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  boundary.send.mockImplementation(async (command: Command) => {
    commands.push(command);
    if (typeof command !== "string" && "UpdateSettings" in command) {
      order.push("write");
      if (writeReply) return writeReply();
      const value: unknown = Reflect.get(command.UpdateSettings, "project_places");
      if (typeof value === "boolean") storedProject = value;
      return null;
    }
    throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
  });
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });

async function panel() {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(SettingsOverlay, { initialSection: "general", onDismissed: vi.fn(), onCommandRegistryChange: vi.fn() }), host);
  await settle();
  // A setup failure must never masquerade as the missing Project feature.
  expect(document.querySelector('[data-testid="general-record-recent-folders"]'), "existing General controls loaded").not.toBeNull();
}
function projectToggle(): HTMLInputElement {
  const element = document.querySelector<HTMLInputElement>('[data-setting-id="general.project-places"]');
  expect(element, "Project places native checkbox in General → Navigation").not.toBeNull();
  return element!;
}
function activateNativeSpace(toggle: HTMLInputElement) {
  toggle.focus();
  const key = new KeyboardEvent("keydown", { key: " ", bubbles: true, cancelable: true });
  toggle.dispatchEvent(key);
  expect(key.defaultPrevented, "Config permits the checkbox's native Space action").toBe(false);
  // jsdom does not synthesize the browser's default Space click. Invoke that
  // native activation; the real input/change handlers and gateway still run.
  toggle.click();
  toggle.dispatchEvent(new KeyboardEvent("keyup", { key: " ", bubbles: true }));
}

it.each([[true, true], [false, false], [undefined, true]] as const)("initializes Project places from readback %s (legacy absent defaults on)", async (stored, expected) => {
  storedProject = stored; await panel();
  expect(projectToggle().checked).toBe(expected);
  expect(boundary.query).toHaveBeenCalledWith("Settings");
  expect(updates()).toEqual([]);
});

it("uses a labeled native checkbox in Navigation and explains local navigation-only data", async () => {
  await panel(); const toggle = projectToggle();
  expect(toggle.type).toBe("checkbox"); expect(toggle.tabIndex).toBe(0);
  expect(document.querySelector(`label[for="${toggle.id}"]`)?.textContent).toMatch(/project places/i);
  const help = document.getElementById(toggle.getAttribute("aria-describedby")!);
  expect(help?.textContent).toMatch(/local/i); expect(help?.textContent).toContain(".quickthorn/places.toml"); expect(help?.textContent).toMatch(/only navigat/i);
  const heads = [...document.querySelectorAll(".appearance-group__label")];
  const navigation = heads.find(head => head.textContent === "Navigation")!, safety = heads.find(head => head.textContent === "Safety")!;
  expect(navigation.compareDocumentPosition(toggle) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
  expect(toggle.compareDocumentPosition(safety) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
});

it("native keyboard activation sends only the Project patch and re-queries acknowledged settings", async () => {
  await panel(); const toggle = projectToggle(); order = [];
  activateNativeSpace(toggle); await settle();
  expect(document.activeElement).toBe(toggle);
  expect(updates()).toEqual([{ UpdateSettings: { project_places: false } }]);
  expect(order).toEqual(["write", "read:false"]);
  expect(toggle.checked).toBe(false);
});

it("displays the acknowledged readback rather than claiming the requested value was saved", async () => {
  writeReply = async () => null; // The store still reports true after accepting the command.
  await panel(); const toggle = projectToggle(); order = [];
  toggle.click(); await settle();
  expect(updates()).toEqual([{ UpdateSettings: { project_places: false } }]);
  expect(order).toEqual(["write", "read:true"]);
  expect(toggle.checked).toBe(true);
});

it("a refused write retains the prior acknowledged value and the actual settings-file error", async () => {
  writeReply = async () => { throw new Error("settings.toml: access denied while replacing file"); };
  await panel(); const toggle = projectToggle(); order = [];
  toggle.click(); await settle();
  expect(updates()).toEqual([{ UpdateSettings: { project_places: false } }]);
  expect(order).toEqual(["write"]); expect(storedProject).toBe(true); expect(toggle.checked).toBe(true);
  expect(document.querySelector('[data-testid="general-error"]')?.textContent).toContain("settings.toml: access denied while replacing file");
});

it("waits for the write before re-querying and reading the acknowledged disabled value", async () => {
  let acknowledge!: () => void;
  writeReply = () => new Promise(resolve => { acknowledge = () => { storedProject = false; resolve(null); }; });
  await panel(); const toggle = projectToggle(); order = [];
  toggle.click(); await settle(); expect(order).toEqual(["write"]);
  acknowledge(); await settle();
  expect(order).toEqual(["write", "read:false"]); expect(toggle.checked).toBe(false);
});

it("a remounted UI reads the acknowledged disabled value (not a process-restart persistence proof)", async () => {
  await panel(); projectToggle().click(); await settle(); expect(storedProject).toBe(false);
  dispose?.(); dispose = undefined; document.body.replaceChildren();
  await panel(); expect(projectToggle().checked).toBe(false);
  expect(updates()).toEqual([{ UpdateSettings: { project_places: false } }]);
});

it("does not nest Project places under recent-folder or suggestion switches", async () => {
  recentFolders = false; suggestions = false; await panel();
  const toggle = projectToggle(); expect(toggle.disabled).toBe(false); expect(toggle.checked).toBe(true);
  toggle.click(); await settle();
  expect(updates()).toEqual([{ UpdateSettings: { project_places: false } }]);
  expect(recentFolders).toBe(false); expect(suggestions).toBe(false);
});

it.each(["project", "places", ".quickthorn", "favorites"])("actual Config sidebar search finds and focuses the General control by %s", async word => {
  await panel();
  const input = document.querySelector<HTMLInputElement>('[data-testid="settings-search-input"]')!;
  input.value = word; input.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  const result = document.querySelector<HTMLElement>('[data-testid="settings-search-result-general.project-places"]');
  expect(result, `Project places search result for ${word}`).not.toBeNull(); expect(result?.textContent).toContain("General");
  result!.click(); await settle();
  expect(document.activeElement).toBe(projectToggle());
});
