/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { SettingsOverlay } from "./SettingsOverlay";

const { query, dispatch } = vi.hoisted(() => ({
  query: vi.fn(),
  dispatch: vi.fn(),
}));
vi.mock("../api", () => ({ query }));
vi.mock("../coreCommandGateway", () => ({ dispatch }));
vi.mock("./AppearanceSection", () => ({ AppearanceSection: () => null }));
vi.mock("./KeymapSection", () => ({ KeymapSection: () => null }));
vi.mock("./ToolsSection", () => ({ ToolsSection: () => null }));
vi.mock("./GeneralSection", () => ({ GeneralSection: () => null }));
vi.mock("./VcsSection", () => ({ VcsSection: () => null }));

const descriptions = [
  {
    id: "schedule.daily",
    label: "Check daily",
    description:
      "Installs a user-level daily task in your operating system’s scheduler.",
    allowedValues: "On or Off",
    default: "Off",
    riskNote:
      "Runs quickthorn-cli managed run-scheduled once per day as your user; by default it writes a report and changes no files.",
    synonyms: ["schedule", "daily", "timer"],
  },
  {
    id: "root.id",
    label: "Managed location name",
    description: "Names a location.",
    allowedValues: "id",
    default: "None",
    synonyms: ["location"],
  },
  {
    id: "root.<id>.quarantine_days",
    label: "Days to keep quarantined folders",
    description: "Days before purge.",
    allowedValues: "Whole days",
    default: "Unset",
    synonyms: ["quarantine"],
  },
  {
    id: "root.<id>.auto_quarantine",
    label: "Set aside expired folders automatically",
    description:
      "Moves expired folders from closed sessions into quarantine during the daily check.",
    allowedValues: "true or false",
    default: "Off",
    riskNote:
      "During the daily check, Quickthorn will move expired folders from closed sessions in this location into quarantine; open sessions stay untouched.",
    synonyms: ["auto", "automatic", "quarantine"],
  },
  {
    id: "root.<id>.auto_purge",
    label: "Delete set-aside folders after N days",
    description:
      "Permanently deletes quarantined folders after the keep period.",
    allowedValues: "true or false",
    default: "Off",
    riskNote:
      "During the daily check, Quickthorn will permanently delete quarantined folders in this location once they pass the quarantine keep period; deleted folders cannot be restored.",
    synonyms: ["auto", "purge", "delete"],
  },
];

function makeSnapshot(
  installed: boolean,
  autoQuarantine = false,
  autoPurge = false,
) {
  return {
    kinds: [],
    tools: [],
    descriptions,
    schedule: {
      installed,
      backend: "Windows Task Scheduler",
      taskName: "QuickthornManagedFoldersCheck",
    },
    values: [
      {
        key: "root.scratch.id",
        descriptionId: "root.id",
        value: "scratch",
        source: { kind: "user", path: "/managed.toml" },
      },
      {
        key: "root.scratch.quarantine_days",
        descriptionId: "root.<id>.quarantine_days",
        value: 7,
        defaultValue: null,
        source: { kind: "user", path: "/managed.toml" },
      },
      {
        key: "root.scratch.auto_quarantine",
        descriptionId: "root.<id>.auto_quarantine",
        value: autoQuarantine,
        defaultValue: false,
        source: autoQuarantine
          ? { kind: "user", path: "/managed.toml" }
          : { kind: "default" },
      },
      {
        key: "root.scratch.auto_purge",
        descriptionId: "root.<id>.auto_purge",
        value: autoPurge,
        defaultValue: false,
        source: autoPurge
          ? { kind: "user", path: "/managed.toml" }
          : { kind: "default" },
      },
    ],
  };
}

let dispose: (() => void) | undefined;

function mount() {
  dispose = render(
    () =>
      createComponent(SettingsOverlay, {
        onDismissed: vi.fn(),
        onCommandRegistryChange: vi.fn(),
        initialSection: "managed",
      }),
    document.body,
  );
  document.getElementById("settings-section-option-managed")?.click();
}

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) =>
    setTimeout(() => cb(Date.now()), 0),
  );
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
  }
  query.mockReset();
  dispatch.mockReset();
});

afterEach(() => {
  dispose?.();
  vi.unstubAllGlobals();
});

it("retires only the previous daily check after confirmation and preserves the legacy policy", async () => {
  let installed = true;
  let autoQ = true;
  query.mockImplementation(async () => ({
    ManagedSettings: makeSnapshot(installed, autoQ),
  }));
  dispatch.mockImplementation(async (command: Record<string, unknown>) => {
    if ("SetManagedSchedule" in command) {
      const req = command.SetManagedSchedule as { enabled: boolean };
      installed = req.enabled;
      return {
        ManagedSchedule: {
          installed,
          backend: "Windows Task Scheduler",
          taskName: "QuickthornManagedFoldersCheck",
        },
      };
    }
    if ("EditManagedSettings" in command) {
      const req = command.EditManagedSettings as {
        edit: { setting?: string; value?: string };
        dry_run: boolean;
      };
      if (!req.dry_run && req.edit.setting === "root.scratch.auto_quarantine") {
        autoQ = req.edit.value === "true";
      }
      return { ManagedSettingsChange: { dryRun: req.dry_run, files: [] } };
    }
    return {};
  });

  mount();
  const button = (label: string) =>
    Array.from(
      document.querySelectorAll<HTMLButtonElement>(
        ".managed-settings > details button",
      ),
    ).find((el) => el.textContent?.trim().startsWith(label))!;
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("Daily check on"),
  );
  document.querySelector<HTMLDetailsElement>(
    ".managed-settings > details",
  )!.open = true;
  button("Stop daily check").click();
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("Drive checks continue"),
  );
  button("Cancel").click();
  expect(installed).toBe(true);
  expect(dispatch).not.toHaveBeenCalled();
  button("Stop daily check").click();
  await vi.waitFor(() => expect(button("Confirm").disabled).toBe(false));
  button("Confirm").click();
  await vi.waitFor(() => expect(installed).toBe(false));
  expect(autoQ).toBe(true);
  expect(dispatch).toHaveBeenCalledTimes(1);
});
