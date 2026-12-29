import { readFileSync } from "node:fs";

import { beforeEach, describe, expect, it, vi } from "vitest";

import type { RowHoverColorChoice, SettingsSnapshot } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  ROW_HOVER_COLOR_OPTIONS,
  RowHoverColorListController,
  loadRowHover,
  loadRowHoverColor,
  selectRowHover,
  selectRowHoverColor,
} = await import("./appearance");
const { EXPLICIT_ROW_HOVER_COLORS, applyRowHover, applyRowHoverColor } = await import("../theme");

function settingsFixture(
  row_hover?: boolean,
  row_hover_color?: RowHoverColorChoice,
): SettingsSnapshot {
  return {
    ui: {
      first_run_seen: true,
      theme: "system",
      ...(row_hover === undefined ? {} : { row_hover }),
      ...(row_hover_color === undefined ? {} : { row_hover_color }),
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

describe("ROW_HOVER_COLOR_OPTIONS", () => {
  it("is subtle plus every explicit hover color theme.ts recognizes", () => {
    expect(ROW_HOVER_COLOR_OPTIONS.map((option) => option.id)).toEqual([
      "subtle",
      ...EXPLICIT_ROW_HOVER_COLORS,
    ]);
  });
});

describe("loadRowHover and selectRowHover", () => {
  it("defaults absent row_hover to true", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture() });
    await expect(loadRowHover()).resolves.toBe(true);
  });

  it("persists false and sets data-row-hover=off from store read-back", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture(false) });

    const persisted = await selectRowHover(false);

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { row_hover: false } });
    expect(persisted).toBe(false);
    expect(root.getAttribute("data-row-hover")).toBe("off");
  });

  it("clears data-row-hover when restored to true", async () => {
    root.setAttribute("data-row-hover", "off");
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture(true) });

    await selectRowHover(true);

    expect(root.getAttribute("data-row-hover")).toBeNull();
  });

  it("applyRowHover handles nullish values safely as enabled", () => {
    root.setAttribute("data-row-hover", "off");
    applyRowHover(undefined);
    expect(root.getAttribute("data-row-hover")).toBeNull();
  });
});

describe("loadRowHoverColor and selectRowHoverColor", () => {
  it("defaults absent row_hover_color to subtle", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture() });
    await expect(loadRowHoverColor()).resolves.toBe("subtle");
  });

  it("persists and applies data-row-hover-color from store read-back", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture(true, "teal") });

    const persisted = await selectRowHoverColor("teal");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { row_hover_color: "teal" } });
    expect(persisted).toBe("teal");
    expect(root.getAttribute("data-row-hover-color")).toBe("teal");
  });

  it("clears data-row-hover-color when subtle is selected", async () => {
    root.setAttribute("data-row-hover-color", "purple");
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture(true, "subtle") });

    await selectRowHoverColor("subtle");

    expect(root.getAttribute("data-row-hover-color")).toBeNull();
  });

  it("falls back to subtle for unrecognized values without throwing", () => {
    root.setAttribute("data-row-hover-color", "green");
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    applyRowHoverColor("neon");
    expect(root.getAttribute("data-row-hover-color")).toBeNull();
    warn.mockRestore();
  });

  it("drives RowHoverColorListController through highlight and commit", async () => {
    queryMock.mockResolvedValue({ Settings: settingsFixture(true, "rose") });
    let applied: RowHoverColorChoice | null = null;
    const controller = new RowHoverColorListController({
      onHighlightChange: () => {},
      onRowHoverColorApplied: (color) => {
        applied = color;
      },
      onError: () => {},
    });
    controller.initialize("subtle");
    controller.move(4);
    await controller.confirmHighlighted();
    expect(applied).toBe("rose");
    expect(root.getAttribute("data-row-hover-color")).toBe("rose");
  });
});

describe("active-row vs mouse-hover CSS separation", () => {
  it("uses distinct --cursor-bg and --pane-row-hover tokens and never mixes hover onto cursor rows", () => {
    const baseCss = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
    expect(baseCss).toMatch(
      /:root\[data-cursor-style="bar"\]\s+\.row--cursor:not\(\.row--selected\)\s*\{\s*background:\s*var\(--cursor-bg\);/,
    );
    expect(baseCss).toContain(
      ':root:not([data-row-hover="off"]) .row:hover:not(.row--selected):not(.row--cursor)',
    );
    expect(baseCss).toContain("background: var(--pane-row-hover);");
  });
});
