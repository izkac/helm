import { beforeEach, describe, expect, it, vi } from "vitest";

import type { SelectionStyleChoice, SettingsSnapshot } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  SELECTION_STYLE_OPTIONS,
  SelectionStyleListController,
  loadSelectionOpacity,
  loadSelectionStyle,
  selectSelectionOpacity,
  selectSelectionStyle,
} = await import("./appearance");
const { EXPLICIT_SELECTION_STYLES } = await import("../theme");

function settingsFixture(
  selection_style?: SelectionStyleChoice,
  selection_opacity?: number,
): SettingsSnapshot {
  return {
    ui: {
      first_run_seen: true,
      theme: "system",
      ...(selection_style === undefined ? {} : { selection_style }),
      ...(selection_opacity === undefined ? {} : { selection_opacity }),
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
  private props = new Map<string, string>();
  style = {
    setProperty: (name: string, value: string) => this.props.set(name, value),
    removeProperty: (name: string) => this.props.delete(name),
    getPropertyValue: (name: string) => this.props.get(name) ?? "",
  };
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

describe("SELECTION_STYLE_OPTIONS", () => {
  it("is fill plus every explicit selection style theme.ts recognizes", () => {
    expect(SELECTION_STYLE_OPTIONS.map((option) => option.id)).toEqual([
      "fill",
      ...EXPLICIT_SELECTION_STYLES,
    ]);
  });
});

describe("loadSelectionStyle and selectSelectionStyle", () => {
  it("defaults absent selection_style to fill", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture() });
    await expect(loadSelectionStyle()).resolves.toBe("fill");
  });

  it("persists and applies data-selection-style from the store read-back", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("square") });

    const persisted = await selectSelectionStyle("square");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { selection_style: "square" } });
    expect(persisted).toBe("square");
    expect(root.getAttribute("data-selection-style")).toBe("square");
  });

  it("clears data-selection-style when fill is selected", async () => {
    root.setAttribute("data-selection-style", "bar");
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("fill") });

    await selectSelectionStyle("fill");

    expect(root.getAttribute("data-selection-style")).toBeNull();
  });

  it("drives SelectionStyleListController through highlight and commit", async () => {
    queryMock.mockResolvedValue({ Settings: settingsFixture("minimal") });
    let applied: SelectionStyleChoice | null = null;
    const controller = new SelectionStyleListController({
      onHighlightChange: () => {},
      onSelectionStyleApplied: (style) => {
        applied = style;
      },
      onError: () => {},
    });
    controller.initialize("fill");
    controller.move(3);
    await controller.confirmHighlighted();
    expect(applied).toBe("minimal");
    expect(root.getAttribute("data-selection-style")).toBe("minimal");
  });
});

describe("loadSelectionOpacity and selectSelectionOpacity", () => {
  it("defaults absent selection_opacity to 100", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture() });
    await expect(loadSelectionOpacity()).resolves.toBe(100);
  });

  it("persists normalized opacity and sets CSS var and soft-text attribute", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("fill", 35) });

    const persisted = await selectSelectionOpacity(35);

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { selection_opacity: 35 } });
    expect(persisted).toBe(35);
    expect(root.style.getPropertyValue("--selection-opacity")).toBe("35%");
    expect(root.getAttribute("data-selection-tinted")).toBe("true");
    expect(root.getAttribute("data-selection-soft")).toBe("true");
  });

  it("clears opacity attributes when restored to 100%", async () => {
    root.style.setProperty("--selection-opacity", "40%");
    root.setAttribute("data-selection-tinted", "true");
    root.setAttribute("data-selection-soft", "true");
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("fill", 100) });

    await selectSelectionOpacity(100);

    expect(root.style.getPropertyValue("--selection-opacity")).toBe("");
    expect(root.getAttribute("data-selection-tinted")).toBeNull();
    expect(root.getAttribute("data-selection-soft")).toBeNull();
  });
});
