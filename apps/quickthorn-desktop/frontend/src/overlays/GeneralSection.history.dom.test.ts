/** @vitest-environment jsdom */
// history-tab-improvements 6.4: Settings → General → History. "Keep history
// for" (days, Forever = 0) and "Keep at most" (entries) write through the
// shared settings command. Lowering a limit asks core for a dry-run count
// first and saves only after the user confirms; the range messages come from
// the store's refusal, not from numbers the UI keeps.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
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
const { CoreError } = await import("../coreError");

// The fake store's own ranges. Messages under test must be derived from what
// the fake core reports, so these appear only in the fake's refusal text.
const RANGES = { history_keep_days: { key: "history.keep_days", min: 0, max: 3650 },
  history_keep_jobs: { key: "history.keep_jobs", min: 10, max: 100_000 } } as const;
type Field = keyof typeof RANGES;

const base: SettingsSnapshot = {
  ui: { first_run_seen: true, theme: "system" }, keymap: { preset: "quickthorn-default" }, tools: { editor: "" },
  viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
  panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
  safety: { confirm_permanent_delete: true, confirm_trash: true },
};
let history: { keep_days: number; keep_jobs: number };
/** Age in days of every finished job History holds, newest first. */
let finishedAges: number[];
let commands: Command[];
let refreshed: number;
let dispose: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 80; i++) await Promise.resolve(); };

/** What a policy would remove from the fixture — the fake core's count. */
function wouldRemove(days: number, jobs: number): number {
  return finishedAges.filter((age, index) => index >= jobs || (days !== 0 && age > days)).length;
}

beforeEach(() => {
  history = { keep_days: 90, keep_jobs: 1000 };
  finishedAges = Array.from({ length: 214 }, (_, index) => index % 60);
  commands = []; refreshed = 0;
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query) => {
    if (request === "Settings") return { Settings: { ...base, history: { ...history }, navigation: {
      record_recent_folders: true, folder_suggestions: false, suggest_network_folders: false,
      suggest_removable_folders: false, suggestion_exclusions: [] } } };
    if (typeof request !== "string" && "FolderSuggestions" in request)
      return { FolderSuggestions: { records: [], total: 0, more: false, epoch: 1, status: { kind: "disabled_by_setting" } } };
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  boundary.send.mockImplementation(async (command: Command) => {
    commands.push(command);
    if (typeof command === "string" || !("UpdateSettings" in command)) throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
    const patch = command.UpdateSettings;
    const next = { keep_days: patch.history_keep_days ?? history.keep_days, keep_jobs: patch.history_keep_jobs ?? history.keep_jobs };
    for (const field of ["history_keep_days", "history_keep_jobs"] as Field[]) {
      const value = patch[field];
      const range = RANGES[field];
      if (value != null && (value < range.min || value > range.max)) {
        throw new CoreError({ kind: "SettingsInvalidChoice", target: range.key,
          reason: `invalid value \`${value}\` for key \`${range.key}\` (expected ${range.min}..=${range.max})`,
          action: "check the field's accepted values and retry" } as never);
      }
    }
    const removed = wouldRemove(next.keep_days, next.keep_jobs);
    if (patch.dry_run) return { HistorySettingsUpdated: { removed, apply_on_next_open: false } };
    history = next;
    finishedAges = finishedAges.filter((age, index) => index < next.keep_jobs && (next.keep_days === 0 || age <= next.keep_days));
    return { HistorySettingsUpdated: { removed, apply_on_next_open: false } };
  });
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });

async function panel() {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(SettingsOverlay, {
    initialSection: "general", onDismissed: vi.fn(), onCommandRegistryChange: vi.fn(),
    onHistorySettingsSaved: () => { refreshed += 1; },
  }), host);
  await settle();
  expect(document.querySelector('[data-testid="general-show-hidden"]'), "existing General controls loaded").not.toBeNull();
}
const byId = <T extends HTMLElement>(id: string): T => {
  const element = document.querySelector<T>(`[data-setting-id="${id}"]`);
  expect(element, `control ${id}`).not.toBeNull();
  return element!;
};
const daysInput = () => byId<HTMLInputElement>("history.keep_days");
const jobsInput = () => byId<HTMLInputElement>("history.keep_jobs");
const forever = () => {
  const element = document.querySelector<HTMLInputElement>('[data-testid="history-keep-forever"]');
  expect(element, "Forever switch").not.toBeNull();
  return element!;
};
const confirmBox = () => document.querySelector<HTMLElement>('[data-testid="history-confirm"]');
const updates = () => commands.flatMap(command => typeof command !== "string" && "UpdateSettings" in command ? [command.UpdateSettings] : []);
const saves = () => updates().filter(patch => !patch.dry_run);
const dryRuns = () => updates().filter(patch => patch.dry_run === true);
const fmt = (value: number) => value.toLocaleString("en-US");

async function enter(input: HTMLInputElement, text: string) {
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  await settle();
}
async function click(element: HTMLElement) { element.click(); await settle(); }

it("shows the stored History limits under General, with Forever for zero days", async () => {
  history = { keep_days: 45, keep_jobs: 750 };
  await panel();
  const group = document.querySelector('[data-testid="history-settings"]');
  expect(group?.textContent).toContain("Keep history for");
  expect(group?.textContent).toContain("Keep at most");
  expect(daysInput().value).toBe(String(history.keep_days));
  expect(jobsInput().value).toBe(String(history.keep_jobs));
  expect(forever().checked).toBe(false);
  expect(daysInput().disabled).toBe(false);
  expect(commands).toEqual([]);

  dispose?.(); document.body.replaceChildren();
  history = { keep_days: 0, keep_jobs: 750 };
  await panel();
  expect(forever().checked, "0 days reads as Forever").toBe(true);
  expect(daysInput().disabled).toBe(true);
});

it("Forever saves zero days without a preview; turning it off previews the day limit first", async () => {
  history = { keep_days: 30, keep_jobs: 1000 };
  finishedAges = [1, 2, 3];
  await panel();
  forever().click(); await settle();
  expect(saves()).toEqual([{ history_keep_days: 0 }]);
  expect(dryRuns()).toEqual([]);
  expect(history.keep_days).toBe(0);
  expect(forever().checked).toBe(true);
  expect(daysInput().disabled).toBe(true);
  expect(refreshed).toBe(1);

  commands = [];
  forever().click(); await settle();
  // Leaving Forever is lowering: the day count is previewed, nothing would go, so it saves.
  expect(wouldRemove(30, 1000)).toBe(0);
  expect(dryRuns()).toEqual([{ history_keep_days: 30, dry_run: true }]);
  expect(saves()).toEqual([{ history_keep_days: 30 }]);
  expect(confirmBox()).toBeNull();
  expect(forever().checked).toBe(false);
  expect(daysInput().value).toBe("30");
});

it("an out-of-range value shows the store's range and saves nothing", async () => {
  await panel();
  const before = { ...history };
  await enter(jobsInput(), "5");
  const alert = document.querySelector('[data-testid="history-keep-jobs-error"]');
  const range = RANGES.history_keep_jobs;
  expect(alert?.textContent).toContain(`${fmt(range.min)} to ${fmt(range.max)}`);
  expect(alert?.textContent).not.toContain("history.keep_jobs");
  expect(saves()).toEqual([]);
  expect(history).toEqual(before);
  expect(jobsInput().value, "the typed value stays for fixing").toBe("5");
  expect(jobsInput().getAttribute("aria-invalid")).toBe("true");
  expect(confirmBox()).toBeNull();

  commands = [];
  await enter(daysInput(), "4000");
  const days = RANGES.history_keep_days;
  expect(document.querySelector('[data-testid="history-keep-days-error"]')?.textContent)
    .toContain(`${fmt(days.min)} to ${fmt(days.max)}`);
  expect(history).toEqual(before);

  commands = [];
  await enter(daysInput(), "two weeks");
  expect(document.querySelector('[data-testid="history-keep-days-error"]')?.textContent).toContain("whole number");
  expect(commands, "a value that is not a number is never sent").toEqual([]);
});

it("lowering asks with the number of entries and saves only on confirm", async () => {
  await panel();
  const total = finishedAges.length;
  const expected = wouldRemove(history.keep_days, 100);
  expect(expected).toBe(total - 100);
  await enter(jobsInput(), "100");
  expect(dryRuns()).toEqual([{ history_keep_jobs: 100, dry_run: true }]);
  expect(saves(), "nothing is saved before the user confirms").toEqual([]);
  const box = confirmBox();
  expect(box?.getAttribute("role")).toBe("alertdialog");
  expect(box?.textContent).toContain(`Remove ${fmt(expected)} entries from History?`);
  expect(finishedAges.length).toBe(total);

  await click(document.querySelector<HTMLElement>('[data-testid="history-confirm-yes"]')!);
  expect(saves()).toEqual([{ history_keep_jobs: 100 }]);
  expect(history.keep_jobs).toBe(100);
  expect(finishedAges.length).toBe(100);
  expect(confirmBox()).toBeNull();
  expect(jobsInput().value).toBe("100");
  expect(refreshed, "History reloads after the save").toBe(1);
});

it("cancel sends no save and restores the stored value", async () => {
  await panel();
  const before = { ...history };
  const expected = wouldRemove(7, history.keep_jobs);
  expect(expected).toBeGreaterThan(0);
  await enter(daysInput(), "7");
  expect(confirmBox()?.textContent).toContain(`Remove ${fmt(expected)} entries from History?`);
  await click(document.querySelector<HTMLElement>('[data-testid="history-confirm-cancel"]')!);
  expect(saves()).toEqual([]);
  expect(history).toEqual(before);
  expect(daysInput().value).toBe(String(before.keep_days));
  expect(confirmBox()).toBeNull();
  expect(refreshed).toBe(0);
});

it("lowering that removes nothing saves without asking", async () => {
  await panel();
  expect(wouldRemove(history.keep_days, 500)).toBe(0);
  await enter(jobsInput(), "500");
  expect(dryRuns()).toEqual([{ history_keep_jobs: 500, dry_run: true }]);
  expect(saves()).toEqual([{ history_keep_jobs: 500 }]);
  expect(confirmBox()).toBeNull();
  expect(refreshed).toBe(1);
});

it("raising saves at once without a dry run", async () => {
  await panel();
  await enter(jobsInput(), "2000");
  await enter(daysInput(), "120");
  expect(dryRuns()).toEqual([]);
  expect(saves()).toEqual([{ history_keep_jobs: 2000 }, { history_keep_days: 120 }]);
  expect(history).toEqual({ keep_days: 120, keep_jobs: 2000 });
  expect(confirmBox()).toBeNull();
  expect(refreshed).toBe(2);
});

it("the app reloads the queue's History after a History setting is saved", () => {
  const main = readFileSync(resolve(__dirname, "../main.tsx"), "utf8");
  const overlay = main.slice(main.indexOf("<SettingsOverlay"), main.indexOf("onDismissed={", main.indexOf("<SettingsOverlay")));
  expect(overlay).toMatch(/onHistorySettingsSaved=\{\(\) => void queue\.syncAfterHistoryCleared\(\)\.catch\(\(\) => \{\}\)\}/);
});

it("Reset to default writes the store defaults through the same raise and lower paths", async () => {
  history = { keep_days: 0, keep_jobs: 750 };
  await panel();
  const resets = () => [...document.querySelectorAll<HTMLButtonElement>('[data-testid="history-settings"] button')]
    .filter(button => button.textContent === "Reset to default");
  expect(resets().length).toBe(2);
  // quickthorn_api::HistorySettingsSnapshot::default() is 90 days / 1,000 jobs.
  await click(resets()[1]!);
  expect(saves()).toEqual([{ history_keep_jobs: 1000 }]);
  expect(dryRuns()).toEqual([]);
  expect(resets()[1]!.disabled, "nothing left to reset").toBe(true);

  commands = [];
  expect(wouldRemove(90, 1000)).toBe(0);
  await click(resets()[0]!);
  // Leaving Forever lowers the limit, so it is previewed first.
  expect(dryRuns()).toEqual([{ history_keep_days: 90, dry_run: true }]);
  expect(saves()).toEqual([{ history_keep_days: 90 }]);
  expect(forever().checked).toBe(false);
  expect(daysInput().value).toBe("90");
});
