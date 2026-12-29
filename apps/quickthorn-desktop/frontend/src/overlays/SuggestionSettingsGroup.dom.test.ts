/** @vitest-environment jsdom */
// folder-suggestions 9.4: suggestion controls in General → Navigation. Every
// write goes through the shared settings / command path, and the panel shows
// what core stored and reported.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Command, Query, QueryResult } from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
const { SuggestionSettingsGroup } = await import("./SuggestionSettingsGroup");
const { searchSettings } = await import("./settingsSearch");
const { CoreError } = await import("../coreError");

interface Navigation { record_recent_folders: boolean; folder_suggestions: boolean; suggest_network_folders: boolean; suggest_removable_folders: boolean; suggestion_exclusions: string[] }
let navigation: Navigation;
let count: number;
let commands: Command[];
let updateReply: (patch: Record<string, unknown>) => unknown;
let disposers: (() => void)[] = [];

async function settle() { for (let i = 0; i < 40; i++) await Promise.resolve(); }
function host() { const element = document.createElement("div"); document.body.append(element); return element; }

beforeEach(() => {
  navigation = { record_recent_folders: true, folder_suggestions: true, suggest_network_folders: false, suggest_removable_folders: false, suggestion_exclusions: ["~/private/**"] };
  count = 137; commands = [];
  updateReply = patch => {
    const before = navigation.folder_suggestions;
    if ("folder_suggestions" in patch) navigation.folder_suggestions = patch.folder_suggestions as boolean;
    if ("suggest_network_folders" in patch) navigation.suggest_network_folders = patch.suggest_network_folders as boolean;
    if ("suggestion_exclusions" in patch) navigation.suggestion_exclusions = patch.suggestion_exclusions as string[];
    if (before && navigation.folder_suggestions === false) return { SuggestionSettingsUpdated: { disabled: { kind: "deleted" }, fresh: false } };
    if ("suggestion_exclusions" in patch) return { SuggestionSettingsUpdated: { purge: "completed", fresh: false } };
    return null;
  };
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query): Promise<QueryResult> => {
    if (request === "Settings") return { Settings: { navigation: { ...navigation } } } as unknown as QueryResult;
    const q = request as Record<string, any>;
    if (q.FolderSuggestions) return { FolderSuggestions: { records: [], total: count, more: false, epoch: 1, status: { kind: "enabled" } } } as unknown as QueryResult;
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  boundary.send.mockImplementation(async (command: Command) => {
    commands.push(command);
    if (typeof command !== "string" && "UpdateSettings" in command) return updateReply(command.UpdateSettings as Record<string, unknown>);
    if (typeof command !== "string" && "Execute" in command && command.Execute.id === "folders.clear_suggestions") {
      const removed = count; count = 0; return { ClearSuggestions: { removed } };
    }
    throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
  });
});
afterEach(() => { disposers.forEach(dispose => dispose()); disposers = []; document.body.replaceChildren(); });

async function panel(recentFolders = true) {
  disposers.push(render(() => createComponent(SuggestionSettingsGroup, { recentFolders }), host()));
  await settle();
}
const byTest = <T extends HTMLElement>(id: string) => document.querySelector<T>(`[data-testid="${id}"]`);
const updates = () => commands.filter(c => typeof c !== "string" && "UpdateSettings" in c).map(c => (c as { UpdateSettings: unknown }).UpdateSettings);

it("turning suggestions off shows the stored off state and reports that learned folders were deleted", async () => {
  await panel();
  const toggle = byTest<HTMLInputElement>("general-folder-suggestions")!;
  expect(toggle.checked).toBe(true);
  toggle.checked = false; toggle.dispatchEvent(new Event("change", { bubbles: true })); await settle();
  expect(updates()).toEqual([{ folder_suggestions: false }]);
  expect(toggle.checked).toBe(false);
  expect(byTest("suggestion-settings-status")?.textContent).toContain("Learned folders were deleted");
});

it("a remaining file is named in the outcome instead of claiming deletion", async () => {
  updateReply = patch => { navigation.folder_suggestions = patch.folder_suggestions as boolean;
    return { SuggestionSettingsUpdated: { disabled: { kind: "remaining", paths: ["C:\\data\\folder-suggestions.toml"] }, fresh: false } }; };
  await panel();
  const toggle = byTest<HTMLInputElement>("general-folder-suggestions")!;
  toggle.checked = false; toggle.dispatchEvent(new Event("change", { bubbles: true })); await settle();
  const status = byTest("suggestion-settings-status")!.textContent!;
  expect(status).toContain("could not be deleted");
  expect(status).toContain("folder-suggestions.toml");
  expect(status).not.toContain("were deleted.");
});

it("nested controls are disabled and shown effectively off while recent folders are off", async () => {
  await panel(false);
  for (const id of ["general-folder-suggestions", "general-suggest-network", "general-suggest-removable"]) {
    const control = byTest<HTMLInputElement>(id)!;
    expect(control.disabled, id).toBe(true);
    expect(control.checked, id).toBe(false);
  }
  expect(byTest<HTMLButtonElement>("clear-suggestions")!.disabled).toBe(true);
});

it("Clear asks with the stored count; Cancel changes nothing and Confirm reports the count cleared", async () => {
  await panel();
  byTest<HTMLButtonElement>("clear-suggestions")!.click(); await settle();
  expect(byTest("clear-confirm")?.textContent).toContain("137 learned folders");
  byTest<HTMLButtonElement>("clear-confirm-cancel")!.click(); await settle();
  expect(commands.filter(c => typeof c !== "string" && "Execute" in c)).toEqual([]);
  expect(byTest("clear-confirm")).toBeNull();
  byTest<HTMLButtonElement>("clear-suggestions")!.click(); await settle();
  byTest<HTMLButtonElement>("clear-confirm-yes")!.click(); await settle();
  expect(byTest("suggestion-settings-status")?.textContent).toContain("137 folders cleared");
});

it("an invalid exclusion keeps the draft with the typed reason and leaves the stored list unchanged", async () => {
  updateReply = () => { throw new CoreError({ kind: "SettingsInvalidChoice", reason: "navigation.suggestion_exclusions: `docs/private` must start with `/`, `~` or `**`" } as never); };
  await panel();
  const input = byTest<HTMLInputElement>("suggestion-exclusion-input")!;
  input.value = "docs/private"; input.dispatchEvent(new InputEvent("input", { bubbles: true })); await settle();
  byTest<HTMLButtonElement>("suggestion-exclusion-add")!.click(); await settle();
  expect(byTest("suggestion-exclusion-error")?.textContent).toContain("docs/private");
  expect(byTest<HTMLInputElement>("suggestion-exclusion-input")!.value).toBe("docs/private");
  expect([...document.querySelectorAll(".suggestion-exclusions__item code")].map(code => code.textContent)).toEqual(["~/private/**"]);
});

it("adding a valid exclusion stores it, shows the count and reports the purge", async () => {
  await panel();
  const input = byTest<HTMLInputElement>("suggestion-exclusion-input")!;
  input.value = "**/node_modules"; input.dispatchEvent(new InputEvent("input", { bubbles: true })); await settle();
  byTest<HTMLButtonElement>("suggestion-exclusion-add")!.click(); await settle();
  expect(updates()).toEqual([{ suggestion_exclusions: ["~/private/**", "**/node_modules"] }]);
  expect(byTest("suggestion-exclusion-count")?.textContent).toContain("2 of 64");
  expect(byTest("suggestion-settings-status")?.textContent).toContain("Matching suggestions were removed");
  expect(byTest<HTMLInputElement>("suggestion-exclusion-input")!.value).toBe("");
});

it("settings search finds the controls under suggestions, frequent, history and exclude", () => {
  for (const word of ["suggestions", "frequent", "history", "exclude"]) {
    const ids = searchSettings(word).map(entry => entry.id);
    expect(ids.some(id => id.startsWith("general.") && /suggest|exclusion/.test(id)), word).toBe(true);
  }
});

it("turning off Keep recent folders reports the suggestion deletion outcome in the group", async () => {
  // Group-9 review: the master switch wrote through a path that dropped
  // SuggestionSettingsUpdated, so neither Deleted nor Remaining was shown.
  const { writeRecordRecentFolders } = await import("./general");
  for (const [disabled, expected] of [
    [{ kind: "deleted" }, "Learned folders were deleted"],
    [{ kind: "remaining", paths: ["C:/fixture/retained-folder-suggestions.toml"] }, "retained-folder-suggestions.toml"],
  ] as const) {
    navigation.record_recent_folders = true;
    updateReply = patch => { navigation.record_recent_folders = patch.record_recent_folders as boolean;
      return { SuggestionSettingsUpdated: { disabled, fresh: false } }; };
    await panel();
    expect(await writeRecordRecentFolders(false)).toBe(false);
    await settle();
    expect(byTest("suggestion-settings-status")?.textContent).toContain(expected);
    disposers.forEach(dispose => dispose()); disposers = []; document.body.replaceChildren();
  }
});
