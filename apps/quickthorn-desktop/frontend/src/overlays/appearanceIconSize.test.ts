import { beforeEach, describe, expect, it, vi } from "vitest";

import type { IconSizeChoice, SettingsSnapshot } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  ICON_SIZE_OPTIONS,
  IconSizeListController,
  iconSizeOptionIndex,
  loadIconSize,
  selectIconSize,
} = await import("./appearance");
const { EXPLICIT_ICON_SIZES, ICON_SIZE_PX } = await import("../theme");

/** Shape-complete `SettingsSnapshot`; only the two `ui` picks vary. */
function settingsFixture(icon_size?: IconSizeChoice, density?: "compact" | "default" | "comfortable"): SettingsSnapshot {
  return {
    ui: {
      first_run_seen: true,
      theme: "system",
      ...(density === undefined ? {} : { density }),
      ...(icon_size === undefined ? {} : { icon_size }),
    },
    keymap: { preset: "quickthorn-default" },
    tools: { editor: "" },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
  };
}

/** Real attribute store, so "applied live" is observable state, not a spy. */
class FakeRootElement {
  private attrs = new Map<string, string>();
  getAttribute(name: string): string | null {
    return this.attrs.has(name) ? this.attrs.get(name)! : null;
  }
  setAttribute(name: string, value: string): void {
    this.attrs.set(name, value);
  }
  removeAttribute(name: string): void {
    this.attrs.delete(name);
  }
}

let root: FakeRootElement;

beforeEach(() => {
  queryMock.mockReset();
  dispatchMock.mockReset();
  dispatchMock.mockResolvedValue(null);
  root = new FakeRootElement();
  vi.stubGlobal("document", { documentElement: root });
});

describe("ICON_SIZE_OPTIONS", () => {
  it("is the shipped default plus every explicit size theme.ts recognizes, derived rather than retyped", () => {
    expect(ICON_SIZE_OPTIONS.map((option) => option.id)).toEqual([
      "medium",
      ...EXPLICIT_ICON_SIZES,
    ]);
  });

  it("has no duplicate ids and no blank label", () => {
    const ids = ICON_SIZE_OPTIONS.map((option) => option.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const option of ICON_SIZE_OPTIONS) {
      expect(option.label.trim().length).toBeGreaterThan(0);
    }
  });

  it("covers every size the tokens define a pixel value for", () => {
    expect(new Set(ICON_SIZE_OPTIONS.map((option) => option.id)))
      .toEqual(new Set(Object.keys(ICON_SIZE_PX)));
  });
});

describe("loadIconSize", () => {
  it("returns the icon size Query::Settings actually holds, not a hardcoded default", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("large") });

    await expect(loadIconSize()).resolves.toBe("large");
    expect(queryMock).toHaveBeenCalledWith("Settings");
  });

  it('defaults to "medium" when the wire snapshot omits the additive field', async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture() });

    await expect(loadIconSize()).resolves.toBe("medium");
  });

  it("rejects when the bridge answers a different query", async () => {
    queryMock.mockResolvedValueOnce({ Workspace: {} });

    await expect(loadIconSize()).rejects.toThrow("expected a Settings result");
  });
});

describe("selectIconSize", () => {
  it("dispatches UpdateSettings with the picked size and nothing else", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("large") });

    await selectIconSize("large");

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { icon_size: "large" } });
  });

  it("re-queries after writing and returns what the store actually holds — so a refused write reads back as refused, not as saved", async () => {
    // The store kept `small`: the write for `large` did not take.
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("small") });

    const persisted = await selectIconSize("large");

    expect(persisted).toBe("small");
    expect(persisted).not.toBe("large");
    expect(root.getAttribute("data-icon-size")).toBe("small");
  });

  it("genuinely sets data-icon-size on the root element to the re-queried value", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("large") });

    await selectIconSize("small");

    expect(root.getAttribute("data-icon-size")).toBe("large");
  });

  it('clears data-icon-size when the persisted size is the shipped default', async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("medium") });

    await selectIconSize("large");

    expect(root.getAttribute("data-icon-size")).toBeNull();
  });

  it("re-reads settings and nothing else — no directory enumeration", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("large") });

    await selectIconSize("large");

    expect(queryMock.mock.calls.map(([name]) => name)).toEqual(["Settings"]);
    expect(dispatchMock.mock.calls.flatMap(([command]) => Object.keys(command as object)))
      .toEqual(["UpdateSettings"]);
  });

  it("leaves the density attribute alone", async () => {
    root.setAttribute("data-density", "compact");
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("large", "compact") });

    await selectIconSize("large");

    expect(root.getAttribute("data-density")).toBe("compact");
    expect(root.getAttribute("data-icon-size")).toBe("large");
  });
});

describe("iconSizeOptionIndex", () => {
  it("finds the option matching the given size, not a stand-in constant", () => {
    expect(iconSizeOptionIndex("large")).toBe(
      ICON_SIZE_OPTIONS.findIndex((option) => option.id === "large"),
    );
    expect(iconSizeOptionIndex("large")).toBeGreaterThan(0);
  });

  it("falls back to 0 for null (size not loaded yet)", () => {
    expect(iconSizeOptionIndex(null)).toBe(0);
  });
});

describe("IconSizeListController", () => {
  it("moves the highlight synchronously and applies the selection through the store round trip", async () => {
    const wanted = ICON_SIZE_OPTIONS[1]!.id;
    queryMock.mockResolvedValue({ Settings: settingsFixture(wanted) });
    const highlights: number[] = [];
    let applied: IconSizeChoice | null = null;
    const controller = new IconSizeListController({
      onHighlightChange: (index) => highlights.push(index),
      onIconSizeApplied: (size) => { applied = size; },
      onError: () => {},
    });
    controller.initialize("medium");

    controller.move(1);
    expect(controller.highlightIndex()).toBe(1);

    await controller.confirmHighlighted();
    expect(applied).toBe(wanted);
    expect(root.getAttribute("data-icon-size")).toBe(wanted);
    expect(highlights.length).toBeGreaterThan(0);
  });

  it("reports a refused write instead of showing the rejected choice as applied", async () => {
    queryMock.mockResolvedValue({ Settings: settingsFixture("medium") });
    dispatchMock.mockRejectedValueOnce(new Error("SettingsInvalidChoice: ui.icon_size"));
    let applied: IconSizeChoice | null = null;
    let error: string | null = null;
    const controller = new IconSizeListController({
      onHighlightChange: () => {},
      onIconSizeApplied: (size) => { applied = size; },
      onError: (message) => { error = message; },
    });
    controller.initialize("medium");

    await controller.select(ICON_SIZE_OPTIONS.findIndex((option) => option.id === "large"));

    expect(error).toContain("ui.icon_size");
    expect(applied).not.toBe("large");
    expect(root.getAttribute("data-icon-size")).toBeNull();
  });
});
