import { beforeEach, describe, expect, it, vi } from "vitest";

import type { CursorStyleChoice, SettingsSnapshot } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  CURSOR_STYLE_OPTIONS,
  CursorStyleListController,
  cursorStyleOptionIndex,
  loadCursorStyle,
  selectCursorStyle,
} = await import("./appearance");
const { EXPLICIT_CURSOR_STYLES } = await import("../theme");

function settingsFixture(cursor_style?: CursorStyleChoice): SettingsSnapshot {
  return {
    ui: {
      first_run_seen: true,
      theme: "system",
      ...(cursor_style === undefined ? {} : { cursor_style }),
    },
    keymap: { preset: "quickthorn-default" },
    tools: { editor: "" },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
  };
}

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

describe("CURSOR_STYLE_OPTIONS", () => {
  it("is the shipped default plus every explicit cursor style theme.ts recognizes", () => {
    expect(CURSOR_STYLE_OPTIONS.map((option) => option.id)).toEqual([
      "outline",
      ...EXPLICIT_CURSOR_STYLES,
    ]);
  });

  it("has no duplicate ids and no blank label", () => {
    const ids = CURSOR_STYLE_OPTIONS.map((option) => option.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const option of CURSOR_STYLE_OPTIONS) {
      expect(option.label.trim().length).toBeGreaterThan(0);
    }
  });
});

describe("loadCursorStyle", () => {
  it("returns the cursor style Query::Settings holds", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("bar") });

    await expect(loadCursorStyle()).resolves.toBe("bar");
    expect(queryMock).toHaveBeenCalledWith("Settings");
  });

  it('defaults to "outline" when the wire snapshot omits the additive field', async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture() });

    await expect(loadCursorStyle()).resolves.toBe("outline");
  });

  it("rejects when the bridge answers a different query", async () => {
    queryMock.mockResolvedValueOnce({ Workspace: {} });

    await expect(loadCursorStyle()).rejects.toThrow("expected a Settings result");
  });
});

describe("selectCursorStyle", () => {
  it("dispatches UpdateSettings with the picked cursor style", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("thin") });

    await selectCursorStyle("thin");

    expect(dispatchMock).toHaveBeenCalledTimes(1);
    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { cursor_style: "thin" } });
  });

  it("sets data-cursor-style on the root element to the re-queried value", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("underline") });

    const persisted = await selectCursorStyle("bar");

    expect(persisted).toBe("underline");
    expect(root.getAttribute("data-cursor-style")).toBe("underline");
  });

  it('clears data-cursor-style when the persisted style is "outline"', async () => {
    root.setAttribute("data-cursor-style", "bar");
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("outline") });

    await selectCursorStyle("outline");

    expect(root.getAttribute("data-cursor-style")).toBeNull();
  });
});

describe("cursorStyleOptionIndex", () => {
  it("finds the option matching the given style and falls back to 0 for null", () => {
    expect(cursorStyleOptionIndex("underline")).toBe(
      CURSOR_STYLE_OPTIONS.findIndex((option) => option.id === "underline"),
    );
    expect(cursorStyleOptionIndex(null)).toBe(0);
  });
});

describe("CursorStyleListController", () => {
  it("moves highlight synchronously and applies the chosen style through the round trip", async () => {
    queryMock.mockResolvedValue({ Settings: settingsFixture("bar") });
    let applied: CursorStyleChoice | null = null;
    const controller = new CursorStyleListController({
      onHighlightChange: () => {},
      onCursorStyleApplied: (style) => {
        applied = style;
      },
      onError: () => {},
    });
    controller.initialize("outline");

    controller.move(2);
    expect(controller.highlightIndex()).toBe(2);

    await controller.confirmHighlighted();
    expect(applied).toBe("bar");
    expect(root.getAttribute("data-cursor-style")).toBe("bar");
  });
});
