import { beforeEach, describe, expect, it, vi } from "vitest";

import type { DensityChoice, SettingsSnapshot, ThemeChoice } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  loadTheme,
  selectTheme,
  THEME_OPTIONS,
  themeOptionIndex,
  ThemeListController,
  loadDensity,
  selectDensity,
  DENSITY_OPTIONS,
  densityOptionIndex,
  DensityListController,
} = await import("./appearance");
const { EXPLICIT_THEMES, EXPLICIT_DENSITIES } = await import("../theme");

/** Shape-complete `SettingsSnapshot` fixture (same idiom as
 *  `intro/registry.test.ts`'s `settings()`) — only `ui.theme` varies per test. */
function settingsFixture(theme: ThemeChoice, density?: DensityChoice): SettingsSnapshot {
  return {
    ui: { first_run_seen: true, theme, ...(density === undefined ? {} : { density }) },
    keymap: { preset: "quickthorn-default" },
    tools: { editor: "" },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
  };
}

/**
 * Minimal stand-in for `document.documentElement` — a real attribute store
 * (Map-backed get/set/remove), not a spy that only records calls. Stubbed
 * as `globalThis.document` because vitest's `environment: "node"` (see
 * `../../vite.config.ts`) has no DOM; this is the smallest thing that makes
 * `applyAppearance`'s actual attribute mutation (imported unmocked from
 * `../theme`) observable, so "genuinely changes the applied attribute" is an
 * assertion on real resulting state rather than proof a function was called.
 */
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

describe("THEME_OPTIONS", () => {
  it("is system plus every explicit theme theme.ts recognizes, derived rather than retyped", () => {
    // Cross-checked against theme.ts's own EXPLICIT_THEMES set rather than a
    // second hand-typed list — the two must never be able to drift apart.
    expect(THEME_OPTIONS.map((option) => option.id)).toEqual([
      "system",
      ...EXPLICIT_THEMES,
    ]);
  });

  it("has no duplicate ids and no blank label", () => {
    const ids = THEME_OPTIONS.map((option) => option.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const option of THEME_OPTIONS) {
      expect(option.label.length).toBeGreaterThan(0);
    }
  });
});

// The theme list's clamp used to be its own `clampThemeIndex` helper; it is
// now `SettingChoiceController`'s (see `setting-controls.ts`), so the bound is
// asserted here through the controller that actually applies it — a stronger
// check than the helper's, since it also proves the controller was handed
// THEME_OPTIONS rather than some other list.
describe("the theme list's roving highlight stays inside THEME_OPTIONS", () => {
  it("clamps against THEME_OPTIONS' own length, not a stand-in number", () => {
    const recorder = recordThemeListCallbacks();
    const controller = new ThemeListController(recorder.callbacks);
    controller.initialize("system");

    controller.move(99);
    expect(controller.highlightIndex()).toBe(THEME_OPTIONS.length - 1);
    controller.move(-99);
    expect(controller.highlightIndex()).toBe(0);
  });

  it("passes an in-range move through unchanged", () => {
    // Discriminating: an off-by-one clamp would shift this to 0 or 2.
    const recorder = recordThemeListCallbacks();
    const controller = new ThemeListController(recorder.callbacks);
    controller.initialize("system");

    controller.move(1);
    expect(controller.highlightIndex()).toBe(1);
  });
});

describe("loadTheme", () => {
  it("returns the theme Query::Settings actually holds, not a hardcoded default", async () => {
    // Discriminating: "night-quickthorn" is neither the schema default ("system")
    // nor first in THEME_OPTIONS, so a stale-default bug reads back wrong.
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("night-quickthorn") });

    const theme = await loadTheme();

    expect(queryMock).toHaveBeenCalledWith("Settings");
    expect(theme).toBe("night-quickthorn");
  });

  it("rejects when the bridge answers a different query", async () => {
    queryMock.mockResolvedValueOnce({ Hotlist: [] });

    await expect(loadTheme()).rejects.toThrow(/expected a Settings result/);
  });
});

describe("selectTheme", () => {
  it("dispatches UpdateSettings with the picked theme", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("dark") });

    await selectTheme("dark");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { theme: "dark" } });
  });

  it("re-queries after writing and returns what the store actually holds — not the clicked value — so a refused write can never read back as saved", async () => {
    // The store "refuses" dark and keeps light: the re-query fixture
    // deliberately differs from what was dispatched.
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("light") });

    const persisted = await selectTheme("dark");

    expect(queryMock).toHaveBeenCalledWith("Settings");
    expect(persisted).toBe("light");
    expect(persisted).not.toBe("dark");
  });

  it("genuinely sets data-theme on the root element to the re-queried value, not the clicked one", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("light") });

    await selectTheme("dark");

    expect(root.getAttribute("data-theme")).toBe("light");
    expect(root.getAttribute("data-theme")).not.toBe("dark");
  });

  it("resolves a persisted system theme to the device's side", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("system") });

    await selectTheme("night-quickthorn");

    // No device query here, which reads as a light device.
    expect(root.getAttribute("data-theme")).toBe("light");
  });
});

describe("themeOptionIndex", () => {
  it("finds the option matching the given theme, not a stand-in constant", () => {
    // Discriminating: "night-quickthorn" is neither index 0 nor 1, so a hardcoded
    // return would fail this.
    expect(themeOptionIndex("night-quickthorn")).toBe(
      THEME_OPTIONS.findIndex((o) => o.id === "night-quickthorn"),
    );
    expect(themeOptionIndex("night-quickthorn")).toBeGreaterThan(0);
  });

  it("falls back to 0 for null (theme not loaded yet)", () => {
    expect(themeOptionIndex(null)).toBe(0);
  });
});

/** Records what `ThemeListController` reports through its callbacks, without
 *  a real solid-js signal or DOM — plain closure state, same idiom as
 *  `FakeRootElement` above. */
function recordThemeListCallbacks() {
  let highlightIndex = 0;
  let appliedTheme: ThemeChoice | null = null;
  let errorMessage: string | null = null;
  return {
    highlightIndex: () => highlightIndex,
    appliedTheme: () => appliedTheme,
    errorMessage: () => errorMessage,
    callbacks: {
      onHighlightChange: (index: number) => {
        highlightIndex = index;
      },
      onThemeApplied: (theme: ThemeChoice) => {
        appliedTheme = theme;
      },
      onError: (message: string | null) => {
        errorMessage = message;
      },
    },
  };
}

describe("ThemeListController", () => {
  beforeEach(() => {
    // These two tests only assert on the *synchronous* highlight index, not
    // on what eventually persists — but selectTheme's fire-and-forget round
    // trip must still resolve to something, not reject unhandled.
    dispatchMock.mockResolvedValue(null);
    queryMock.mockResolvedValue({ Settings: settingsFixture("system") });
  });

  it("three ArrowDown presses fired before any round trip settles land on index 3 (night-quickthorn), not a stale index", () => {
    // THEME_OPTIONS is [system(0), dark(1), light(2), night-quickthorn(3)] — see
    // the THEME_OPTIONS describe block above. Starting from system (index 0)
    // and calling move(1) three times back-to-back, with no await between
    // calls, is exactly "three ArrowDown presses before selectTheme's async
    // dispatch->requery round trip resolves" — the scenario a reviewer
    // measured landing on the wrong theme in the real app.
    const recorder = recordThemeListCallbacks();
    const controller = new ThemeListController(recorder.callbacks);
    controller.initialize("system");
    expect(recorder.highlightIndex()).toBe(0);

    controller.move(1);
    controller.move(1);
    controller.move(1);

    // Discriminating: the stale-index bug this guards against lands on 1
    // (every one of the three presses re-reads the same not-yet-updated
    // "current" theme and computes 0+1), not 3 — so a regression here fails
    // with an actual value distinct from the expected one, not a crash.
    expect(recorder.highlightIndex()).toBe(3);
  });

  it("Enter fired immediately after ArrowDown re-affirms the just-moved highlight, not the previous theme", () => {
    // Second reviewer's finding: ArrowDown then Enter, back-to-back with no
    // await between them, must not revert to the pre-ArrowDown theme.
    const recorder = recordThemeListCallbacks();
    const controller = new ThemeListController(recorder.callbacks);
    controller.initialize("system");

    controller.move(1); // ArrowDown: system -> dark (index 1)
    controller.confirmHighlighted(); // Enter, fired before the ArrowDown round trip settles

    // Discriminating: the revert bug this guards against sends this back to
    // 0 (system) because Enter's stale re-affirm read the pre-ArrowDown
    // theme.
    expect(recorder.highlightIndex()).toBe(1);
  });

  it("moves the highlight back off a theme the store refused", async () => {
    // The filed defect (in task 6.1's scope): `select` left the highlight —
    // and therefore `aria-selected` — on the refused theme while only an
    // error line said otherwise. A picker that shows a value the program did
    // not accept is worse than no picker at all.
    const recorder = recordThemeListCallbacks();
    const controller = new ThemeListController(recorder.callbacks);
    controller.initialize("system");
    const stored = themeOptionIndex("system");
    const refused = themeOptionIndex("night-quickthorn");
    // Discriminating: the refused row differs from the stored one.
    expect(refused).not.toBe(stored);

    dispatchMock.mockRejectedValueOnce(new Error("invalid theme `night-quickthorn`"));
    await controller.select(refused);

    expect(controller.highlightIndex()).toBe(stored);
    expect(recorder.highlightIndex()).toBe(stored);
    expect(recorder.errorMessage()).toMatch(/invalid theme/);
    expect(recorder.appliedTheme()).toBeNull();
  });

  it("settles the highlight onto the stored theme when the store keeps a different one", async () => {
    const recorder = recordThemeListCallbacks();
    const controller = new ThemeListController(recorder.callbacks);
    controller.initialize("system");
    // The write "succeeds" but the store still holds `light`, not the picked
    // `night-quickthorn` — discriminating: three distinct values.
    dispatchMock.mockResolvedValueOnce(null);
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("light") });

    await controller.select(themeOptionIndex("night-quickthorn"));

    expect(controller.highlightIndex()).toBe(themeOptionIndex("light"));
    expect(recorder.highlightIndex()).toBe(themeOptionIndex("light"));
    expect(recorder.appliedTheme()).toBe("light");
    expect(root.getAttribute("data-theme")).toBe("light");
  });
});

// --------------------------------------------------------------- density ---
// The density picker is the theme picker's twin (ADR-0072); these tests
// mirror the theme suites above one for one where behavior is picker-owned,
// and stay lean where DensityListController is a thin adapter over the
// already-tested SettingChoiceController.

describe("DENSITY_OPTIONS", () => {
  it("is default plus every explicit density theme.ts recognizes, derived rather than retyped", () => {
    expect(DENSITY_OPTIONS[0]?.id).toBe("default");
    expect(DENSITY_OPTIONS.slice(1).map((option) => option.id)).toEqual([...EXPLICIT_DENSITIES]);
  });

  it("has no duplicate ids and no blank label", () => {
    const ids = DENSITY_OPTIONS.map((option) => option.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const option of DENSITY_OPTIONS) {
      expect(option.label.trim().length).toBeGreaterThan(0);
    }
  });
});

describe("loadDensity", () => {
  it("returns the density Query::Settings actually holds, not a hardcoded default", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("system", "compact") });

    await expect(loadDensity()).resolves.toBe("compact");
    expect(queryMock).toHaveBeenCalledWith("Settings");
  });

  it("defaults to \"default\" when the wire snapshot omits the additive field", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("system") });

    await expect(loadDensity()).resolves.toBe("default");
  });

  it("rejects when the bridge answers a different query", async () => {
    queryMock.mockResolvedValueOnce({ Workspace: {} });

    await expect(loadDensity()).rejects.toThrow("expected a Settings result");
  });
});

describe("selectDensity", () => {
  it("dispatches UpdateSettings with the picked density", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("system", "compact") });

    await selectDensity("compact");

    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { density: "compact" } });
  });

  it("re-queries after writing and returns what the store actually holds — not the clicked value", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("system", "comfortable") });

    const persisted = await selectDensity("compact");

    expect(persisted).toBe("comfortable");
    expect(persisted).not.toBe("compact");
  });

  it("genuinely sets data-density on the root element to the re-queried value", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("system", "compact") });

    await selectDensity("comfortable");

    expect(root.getAttribute("data-density")).toBe("compact");
  });

  it("clears data-density when the persisted density is default, mirroring densityAttribute's null mapping", async () => {
    queryMock.mockResolvedValueOnce({ Settings: settingsFixture("system", "default") });

    await selectDensity("compact");

    expect(root.getAttribute("data-density")).toBeNull();
  });
});

describe("densityOptionIndex", () => {
  it("finds the option matching the given density, not a stand-in constant", () => {
    expect(densityOptionIndex("comfortable")).toBe(
      DENSITY_OPTIONS.findIndex((option) => option.id === "comfortable"),
    );
    expect(densityOptionIndex("comfortable")).toBeGreaterThan(0);
  });

  it("falls back to 0 for null (density not loaded yet)", () => {
    expect(densityOptionIndex(null)).toBe(0);
  });
});

describe("DensityListController", () => {
  it("moves the highlight synchronously and applies the selected density through the store round trip", async () => {
    queryMock.mockResolvedValue({ Settings: settingsFixture("system", "compact") });
    const highlights: number[] = [];
    let applied: DensityChoice | null = null;
    const controller = new DensityListController({
      onHighlightChange: (index) => highlights.push(index),
      onDensityApplied: (density) => {
        applied = density;
      },
      onError: () => {},
    });
    controller.initialize("default");

    controller.move(1);
    expect(controller.highlightIndex()).toBe(1);

    await controller.confirmHighlighted();
    expect(applied).toBe("compact");
    expect(root.getAttribute("data-density")).toBe("compact");
    expect(highlights.length).toBeGreaterThan(0);
  });
});
