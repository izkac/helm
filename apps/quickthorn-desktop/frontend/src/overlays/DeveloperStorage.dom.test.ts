// @vitest-environment jsdom
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import { query } from "../api";
import { DeveloperStorage } from "./DeveloperStorage";

vi.mock("../api", () => ({
  query: vi.fn(),
  pickFolder: vi.fn(async () => "S:\\Projects"),
}));
let dispose: () => void;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  vi.clearAllMocks();
});
function mount(enabled = false, routed = false) {
  vi.mocked(query).mockImplementation(async (q) => {
    if (typeof q !== "object" || !("DeveloperStorage" in q))
      throw Error("Unexpected request");
    const r = q.DeveloperStorage.request;
    return {
      DeveloperStorage: {
        enabled: enabled || r.action === "configure",
        scheduled: false,
        scheduledRequested: true,
        automatic: !!r.automatic,
        preferences: routed
          ? { routes: ["cargo"], home: "S:\\Dev" }
          : undefined,
        tools: ["cargo", "jest", "npm"].map((id) => ({
          id,
          name: id === "cargo" ? "Cargo" : id === "jest" ? "Jest" : "npm",
          installed: true,
          selected: true,
          evidence: [],
          capability: "Monitor only",
          routed: false,
        })),
        inventory: { state: "scanning", visited: 12, blocked: [] },
        health: enabled ? "Schedule needs repair" : "Off",
        drives: [
          {
            volume: "S",
            folders: ["S:\\Projects", "S:\\tmp"],
            reserve: 100,
            free: 50,
            shortfall: 50,
          },
        ],
        items: [],
        total: 0,
        pendingCount: 0,
        estimated: 20,
        incomplete: false,
        measured: 40,
        removed: 0,
        recovered: 0,
        notes: [],
        plan: r.action === "clean" ? "review" : null,
      },
    };
  });
  dispose = render(() => createComponent(DeveloperStorage, {}), document.body);
}
function click(label: string) {
  const button = Array.from(document.querySelectorAll("button")).find(
    (b) => b.textContent?.trim() === label,
  );
  expect(button, label).toBeDefined();
  button!.click();
}
it("reviews protection before enabling without any wiring request", async () => {
  mount();
  await vi.waitFor(() => click("Choose folder"));
  await vi.waitFor(() =>
    expect(
      document.querySelector<HTMLInputElement>(".storage-folder")?.value,
    ).toBe("S:\\Projects"),
  );
  click("Review setup");
  await vi.waitFor(() => click("Enable monitoring"));
  await vi.waitFor(() =>
    expect(query).toHaveBeenCalledWith({
      DeveloperStorage: {
        request: expect.objectContaining({
          action: "configure",
          yes: true,
          watch: ["S:\\Projects"],
        }),
      },
    }),
  );
  expect(
    vi
      .mocked(query)
      .mock.calls.every(
        ([q]) => typeof q === "object" && "DeveloperStorage" in q,
      ),
  ).toBe(true);
});
it("keeps Stop cleanup reachable during a confirmed deletion", async () => {
  mount(true);
  await vi.waitFor(() => click("Free space now"));
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("cannot be undone"),
  );
  vi.mocked(query).mockImplementationOnce(() => new Promise(() => {}));
  click("Delete permanently");
  await vi.waitFor(() => click("Stop cleanup"));
  await vi.waitFor(() =>
    expect(query).toHaveBeenCalledWith({
      DeveloperStorage: { request: { action: "cancel", yes: true } },
    }),
  );
});

it("shows the shortfall and cancels permanent cleanup without applying it", async () => {
  mount(true);
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("Schedule needs repair"),
  );
  expect(document.body.textContent).toContain("short");
  click("Free space now");
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("cannot be undone"),
  );
  click("Cancel");
  expect(JSON.stringify(vi.mocked(query).mock.calls)).not.toContain(
    '"yes":true',
  );
});

it("edits all folders on a drive without losing the second scope", async () => {
  mount(true);
  await vi.waitFor(() => click("2 folders"));
  const values = [
    ...document.querySelectorAll<HTMLInputElement>(".storage-folder"),
  ].map((e) => e.value);
  expect(values).toEqual(["S:\\Projects", "S:\\tmp"]);
});

it("defaults detected tools on, preserves mixed choices on Back and separates permissions", async () => {
  mount();
  await vi.waitFor(() => click("Choose folder"));
  const tool = () =>
    document.querySelector<HTMLInputElement>('[aria-label="Monitor Jest"]')!;
  await vi.waitFor(() => expect(tool()?.checked).toBe(true));
  tool().click();
  expect(
    document.querySelector<HTMLInputElement>(
      '[aria-label="All detected tools"]',
    )?.indeterminate,
  ).toBe(true);
  click("Review setup");
  await vi.waitFor(() => click("Back"));
  expect(tool().checked).toBe(false);
  expect(query).toHaveBeenCalledWith({
    DeveloperStorage: {
      request: expect.objectContaining({
        excludedTools: ["jest"],
        automatic: false,
        dryRun: true,
      }),
    },
  });
});
it("separates activity from drive readings and keeps tool names compact", async () => {
  mount(true);
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("Scanning folders"),
  );
  expect(document.body.textContent).toContain("Cargo, Jest, npm");
  expect(document.querySelector('[aria-label="Monitor Jest"]')).toBeNull();
  click("Edit tools");
  expect(document.querySelector('[aria-label="Monitor Jest"]')).toBeTruthy();
});
it("restores keyboard focus after leaving tool choices", async () => {
  mount(true);
  await vi.waitFor(() => click("Edit tools"));
  const tool = document.querySelector<HTMLInputElement>(
    '[aria-label="Monitor Jest"]',
  )!;
  tool.focus();
  tool.dispatchEvent(
    new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
  );
  await vi.waitFor(() =>
    expect(document.activeElement?.textContent?.trim()).toBe("Edit tools"),
  );
});

it("keeps an existing developer folder editable and restores focus after applying", async () => {
  mount(true, true);
  await vi.waitFor(() => click("Change folder"));
  const home = document.querySelector<HTMLInputElement>(
    '[aria-label="Developer folder"]',
  );
  expect(home?.value).toBe("S:\\Dev");
  click("Review changes");
  await vi.waitFor(() => click("Apply changes"));
  await vi.waitFor(() =>
    expect(document.activeElement?.textContent?.trim()).toBe("Change folder"),
  );
});
it("adds a folder without overwriting an existing drive goal", async () => {
  mount(true);
  await vi.waitFor(() => click("Add folder"));
  click("Choose folder");
  await vi.waitFor(() =>
    expect(
      document.querySelector<HTMLInputElement>(".storage-folder")?.value,
    ).toBe("S:\\Projects"),
  );
  click("Review changes");
  await vi.waitFor(() =>
    expect(query).toHaveBeenCalledWith({
      DeveloperStorage: { request: expect.objectContaining({ keepFree: "" }) },
    }),
  );
});
