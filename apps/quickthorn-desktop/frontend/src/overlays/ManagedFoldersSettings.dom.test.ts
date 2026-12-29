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

const keep = {
  id: "root.<id>.retain_days",
  label: "Keep for",
  description: "Sets the keep time for this location.",
  allowedValues: "Whole days",
  default: "Use the type default",
  synonyms: ["keep", "retention", "expiry", "age"],
};
const defaults = {
  kinds: [
    {
      id: "tmp",
      label: "Temporary",
      example: "Build and test output",
      retainDays: 1,
    },
  ],
  descriptions: [keep],
  values: [],
  tools: [
    {
      id: "cargo",
      description: "Rust build folders",
      detected: true,
      active: false,
    },
  ],
};
const proposed = {
  path: "/scratch/built",
  kind: "tmp",
  retainUntil: "2030-01-02T00:00:00Z",
  producer: "fixture",
  size: { state: "known", bytes: 42 },
  reasons: [],
  pins: [],
  state: "bound",
};
const window = {
  pending: false,
  offset: 0,
  total: 1,
  counts: { active: 1 },
  issues: [],
  rows: [{ folder: proposed, root: "scratch", group: "active" }],
};

let dispose: (() => void) | undefined;

function node<T extends HTMLElement>(id: string): T {
  const found = document.querySelector<T>(`[data-testid="${id}"]`);
  expect(found, id).not.toBeNull();
  return found!;
}

function input(id: string, value: string) {
  const field = node<HTMLInputElement>(id);
  field.value = value;
  field.dispatchEvent(new Event("input", { bubbles: true }));
}

function mount(initialSettingId?: string, activeFolderPath?: string) {
  dispose = render(
    () =>
      createComponent(SettingsOverlay, {
        onDismissed: vi.fn(),
        onCommandRegistryChange: vi.fn(),
        ...(initialSettingId
          ? { initialSection: "managed", initialSettingId }
          : {}),
        ...(activeFolderPath ? { activeFolderPath } : {}),
      }),
    document.body,
  );
  const managed = document.getElementById("settings-section-option-managed");
  expect(
    managed,
    "Managed Folders appears in Settings navigation",
  ).not.toBeNull();
  managed!.click();
}

beforeEach(() => {
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) =>
    setTimeout(() => callback(Date.now()), 0),
  );
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () {
      this.open = true;
    };
  }
  query
    .mockReset()
    .mockImplementation(async (request: unknown) =>
      request === "ManagedSettings"
        ? { ManagedSettings: defaults }
        : { ManagedReportWindow: window },
    );
  dispatch
    .mockReset()
    .mockResolvedValue({ ManagedSettingsChange: { dryRun: true, files: [] } });
});

afterEach(() => {
  dispose?.();
  vi.unstubAllGlobals();
});

it("finds a keep setting by synonym and renders the supplying project file", async () => {
  query.mockResolvedValue({
    ManagedSettings: {
      ...defaults,
      values: [
        {
          key: "root.scratch.id",
          descriptionId: "root.id",
          value: "scratch",
          source: { kind: "user", path: "/fixture/managed.toml" },
        },
        {
          key: "root.scratch.retain_days",
          descriptionId: keep.id,
          value: 5,
          defaultValue: 1,
          source: { kind: "project", path: "/fixture/.quickthorn/managed.toml" },
        },
      ],
    },
  });
  mount();
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("Previous settings"),
  );
  // "retention" also finds History's retention rows, listed first in General;
  // "expiry" is the keep setting's own synonym (managed/describe.rs).
  input("settings-search-input", "expiry");
  expect(node("settings-search-results").textContent).toContain(keep.label);
  node("settings-search-input").dispatchEvent(
    new KeyboardEvent("keydown", {
      key: "Enter",
      bubbles: true,
      cancelable: true,
    }),
  );
  await vi.waitFor(() =>
    expect(document.activeElement?.getAttribute("data-setting-id")).toBe(
      "root.scratch.retain_days",
    ),
  );
  expect(document.body.textContent).toContain("/fixture/.quickthorn/managed.toml");
});

const savedLocation = {
  key: "root.scratch.id",
  descriptionId: "root.id",
  value: "scratch",
  source: { kind: "user", path: "/fixture/managed.toml" },
};
it("reviews missing paths, cancels without writing and confirms the reviewed set once", async () => {
  const missingLocations = { scratch: "/tmp/scratch", other: "/tmp/other" };
  let removed = false;
  query.mockImplementation(async () => ({
    ManagedSettings: {
      ...defaults,
      values: removed
        ? []
        : [
            savedLocation,
            { ...savedLocation, key: "root.other.id", value: "other" },
          ],
    },
  }));
  dispatch.mockImplementation(async ({ EditManagedSettings: request }) => {
    if (!request.dry_run) removed = true;
    return {
      ManagedSettingsChange: {
        dryRun: request.dry_run,
        files: [],
        missingLocations,
      },
    };
  });
  mount();
  await vi.waitFor(() => node("managed-remove-missing").click());
  await vi.waitFor(() =>
    expect(node("managed-missing-review").textContent).toContain(
      "/tmp/scratch",
    ),
  );
  expect(node("managed-missing-review").textContent).toContain("/tmp/other");
  expect(document.activeElement).toBe(node("managed-missing-cancel"));
  node("managed-missing-cancel").click();
  expect(removed).toBe(false);
  node("managed-remove-missing").click();
  await vi.waitFor(() => node("managed-missing-confirm").click());
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("Removed 2 missing locations"),
  );
  expect(
    dispatch.mock.calls.filter(([cmd]) => !cmd.EditManagedSettings.dry_run),
  ).toEqual([
    [
      {
        EditManagedSettings: {
          edit: { action: "remove-missing", reviewed: missingLocations },
          dry_run: false,
        },
      },
    ],
  ]);
});

it("reports an empty missing-location check without writing", async () => {
  query.mockResolvedValue({
    ManagedSettings: { ...defaults, values: [savedLocation] },
  });
  mount();
  await vi.waitFor(() => node("managed-remove-missing").click());
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain(
      "No missing locations to remove",
    ),
  );
  expect(
    dispatch.mock.calls.map(([cmd]) => cmd.EditManagedSettings.dry_run),
  ).toEqual([true]);
});

it("unified_overview removes the second settings system and exposes existing effects", async () => {
  query.mockImplementation(async (q: unknown) =>
    q === "ManagedSettings"
      ? { ManagedSettings: { ...defaults, schedule: { installed: true } } }
      : {
          DeveloperStorage: {
            enabled: true,
            health: "Monitoring only",
            drives: [],
            notes: [],
            items: [],
          },
        },
  );
  mount();
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("Monitoring only"),
  );
  expect(document.body.textContent).not.toContain("Advanced settings");
  expect(document.body.textContent).toContain("Daily check");
});
