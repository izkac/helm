/** @vitest-environment jsdom */
// multi-step-undo-and-redo 3.2: Settings → General → Undo history. "Undo steps
// to keep" and "Disk space for undo backups" read `SettingsSnapshot.ops` and
// write through `UpdateSettings { ops }`. Core owns the ranges: the messages
// under test come from the fake store's refusal, never from numbers the UI
// keeps. Settings search finds both by label, synonym and id.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import type { Command, OpsSettingsUpdate, Query, SettingsSnapshot } from "../generated/api";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({
  query: boundary.query,
  configDiagnostics: async () => ({ queueError: null, settingsError: null, sessionError: null, connectionsError: null,
    keymapError: null, hotlistError: null, suggestionsError: null, discoveryError: null }),
}));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
const { SettingsOverlay } = await import("./SettingsOverlay");
const { CoreError } = await import("../coreError");

type Field = keyof Required<OpsSettingsUpdate>;
// The fake store's own ranges, as core reports them in its refusal.
const RANGES: Record<Field, { key: string; min: number; max: number }> = {
  undo_max_steps: { key: "ops.undo_max_steps", min: 1, max: 1_000 },
  undo_backup_max_mb: { key: "ops.undo_backup_max_mb", min: 1, max: 1_048_576 },
};
const base: SettingsSnapshot = {
  ui: { first_run_seen: true, theme: "system" }, keymap: { preset: "quickthorn-default" }, tools: { editor: "" },
  viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
  panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
  safety: { confirm_permanent_delete: true, confirm_trash: true },
};
let ops: Record<Field, number>;
let commands: Command[];
let saved: number;
let dispose: (() => void) | undefined;
const settle = async () => { for (let i = 0; i < 80; i++) await Promise.resolve(); };

beforeEach(() => {
  ops = { undo_max_steps: 35, undo_backup_max_mb: 2_048 };
  commands = []; saved = 0;
  boundary.query.mockReset(); boundary.send.mockReset();
  boundary.query.mockImplementation(async (request: Query) => {
    if (request === "Settings") return { Settings: { ...base, ops: { ...ops } } };
    if (typeof request !== "string" && "FolderSuggestions" in request)
      return { FolderSuggestions: { records: [], total: 0, more: false, epoch: 1, status: { kind: "disabled_by_setting" } } };
    throw new Error(`Unexpected query: ${JSON.stringify(request)}`);
  });
  boundary.send.mockImplementation(async (command: Command) => {
    commands.push(command);
    if (typeof command === "string" || !("UpdateSettings" in command) || !command.UpdateSettings.ops)
      throw new Error(`Unexpected command: ${JSON.stringify(command)}`);
    const patch = command.UpdateSettings.ops;
    for (const field of Object.keys(RANGES) as Field[]) {
      const value = patch[field];
      const range = RANGES[field];
      if (value != null && (value < range.min || value > range.max)) {
        throw new CoreError({ kind: "SettingsInvalidChoice", target: range.key,
          reason: `invalid value \`${value}\` for key \`${range.key}\` (expected ${range.min}..=${range.max})`,
          action: "check the field's accepted values and retry" } as never);
      }
    }
    ops = { ...ops, ...Object.fromEntries(Object.entries(patch).filter(([, value]) => value != null)) };
    return null;
  });
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
});
afterEach(() => { dispose?.(); dispose = undefined; document.body.replaceChildren(); });

async function panel() {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(SettingsOverlay, {
    initialSection: "general", onDismissed: vi.fn(), onCommandRegistryChange: vi.fn(),
    onUndoSettingsSaved: () => { saved += 1; },
  }), host);
  await settle();
}
const input = (id: string) => {
  const element = document.querySelector<HTMLInputElement>(`[data-setting-id="${id}"]`);
  expect(element, `control ${id}`).not.toBeNull();
  return element!;
};
const steps = () => input("ops.undo_max_steps");
const backups = () => input("ops.undo_backup_max_mb");
const group = () => document.querySelector<HTMLElement>('[data-testid="undo-settings"]');
const opsUpdates = () => commands.flatMap(command => typeof command !== "string" && "UpdateSettings" in command ? [command.UpdateSettings] : []);
const fmt = (value: number) => value.toLocaleString("en-US");
async function enter(element: HTMLInputElement, text: string) {
  element.value = text;
  element.dispatchEvent(new Event("input", { bubbles: true }));
  element.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  await settle();
}

it("shows the stored undo limits under General with plain labels and what happens past them", async () => {
  await panel();
  const text = group()?.textContent ?? "";
  expect(text).toContain("Undo history");
  expect(text).toContain("Undo steps to keep");
  expect(text).toContain("Disk space for undo backups");
  expect(text).toMatch(/oldest .*drop/i);
  expect(text).toMatch(/cannot be undone/);
  expect(steps().value).toBe(String(ops.undo_max_steps));
  expect(backups().value).toBe(String(ops.undo_backup_max_mb));
  for (const control of [steps(), backups()]) {
    const help = (control.getAttribute("aria-describedby") ?? "").split(/\s+/).map(id => document.getElementById(id)?.textContent ?? "");
    expect(help.join(" ").trim().length, "each field is described").toBeGreaterThan(0);
    expect(document.querySelector(`label[for="${control.id}"]`)?.textContent?.trim().length).toBeGreaterThan(0);
  }
  expect(commands).toEqual([]);
});

it("saves each limit through UpdateSettings with the ops object and tells the shell", async () => {
  await panel();
  const nextSteps = ops.undo_max_steps + 15;
  await enter(steps(), String(nextSteps));
  const nextMb = ops.undo_backup_max_mb / 2;
  await enter(backups(), fmt(nextMb));
  expect(opsUpdates()).toEqual([{ ops: { undo_max_steps: nextSteps } }, { ops: { undo_backup_max_mb: nextMb } }]);
  expect(ops).toEqual({ undo_max_steps: nextSteps, undo_backup_max_mb: nextMb });
  expect(steps().value).toBe(String(nextSteps));
  expect(saved).toBe(2);
  expect(document.querySelector('[data-testid="undo-settings-status"]')?.textContent).toContain("Saved");
});

it("shows core's range refusal with its fix and keeps the typed value", async () => {
  await panel();
  const before = { ...ops };
  await enter(steps(), "0");
  const range = RANGES.undo_max_steps;
  const alert = document.querySelector('[data-testid="undo-max-steps-error"]');
  expect(alert?.getAttribute("role")).toBe("alert");
  expect(alert?.textContent).toContain(`${fmt(range.min)} to ${fmt(range.max)}`);
  expect(alert?.textContent).not.toContain(range.key);
  expect(steps().getAttribute("aria-invalid")).toBe("true");
  expect(steps().value, "the typed value stays for fixing").toBe("0");
  expect(ops).toEqual(before);
  expect(saved).toBe(0);

  const mb = RANGES.undo_backup_max_mb;
  await enter(backups(), String(mb.max + 1));
  expect(document.querySelector('[data-testid="undo-backup-max-mb-error"]')?.textContent).toContain(`${fmt(mb.min)} to ${fmt(mb.max)}`);
  expect(ops).toEqual(before);

  commands = [];
  await enter(backups(), "lots");
  expect(document.querySelector('[data-testid="undo-backup-max-mb-error"]')?.textContent).toContain("whole number");
  expect(commands, "text that is not a number is never sent").toEqual([]);
});

it("Reset to default writes core's defaults", async () => {
  await panel();
  const resets = () => [...group()!.querySelectorAll<HTMLButtonElement>("button")].filter(button => button.textContent === "Reset to default");
  expect(resets()).toHaveLength(2);
  resets()[0]!.click(); await settle();
  resets()[1]!.click(); await settle();
  // quickthorn_api::OpsSettingsSnapshot::default() is 20 steps / 512 MiB.
  expect(opsUpdates()).toEqual([{ ops: { undo_max_steps: 20 } }, { ops: { undo_backup_max_mb: 512 } }]);
  expect(resets().every(button => button.disabled), "nothing left to reset").toBe(true);
});

it.each([
  ["undo steps", "ops.undo_max_steps"],
  ["redo", "ops.undo_max_steps"],
  ["ops.undo_max_steps", "ops.undo_max_steps"],
  ["backup", "ops.undo_backup_max_mb"],
  ["megabytes", "ops.undo_backup_max_mb"],
  ["ops.undo_backup_max_mb", "ops.undo_backup_max_mb"],
])("Settings search finds %s and jumps to its control", async (term, id) => {
  await panel();
  const search = document.querySelector<HTMLInputElement>('[data-testid="settings-search-input"]')!;
  search.value = term;
  search.dispatchEvent(new InputEvent("input", { bubbles: true }));
  await settle();
  const option = document.getElementById(`settings-search-option-${id}`);
  expect(option, `${term} finds ${id}`).not.toBeNull();
  option!.click();
  await vi.waitFor(() => expect(document.activeElement).toBe(input(id)));
});

it("the app refreshes the global undo status after an undo limit is saved", () => {
  const main = readFileSync(resolve(__dirname, "../main.tsx"), "utf8");
  const overlay = main.slice(main.indexOf("<SettingsOverlay"), main.indexOf("onDismissed={", main.indexOf("<SettingsOverlay")));
  expect(overlay).toMatch(/onUndoSettingsSaved=\{\(\) => void queue\.refreshUndo\(\)\.catch\(\(\) => \{\}\)\}/);
});
