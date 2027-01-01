import { beforeEach, describe, expect, it, vi } from "vitest";

import type { CommandInfo } from "../generated/api";

const queryMock = vi.fn();
const executeMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  execute: (...args: unknown[]) => executeMock(...args),
}));

const {
  clampPaletteIndex,
  executePaletteCommand,
  formatPaletteBindings,
  highlightPaletteTitle,
  loadAllCommands,
  loadPaletteCommands,
  PALETTE_DEFAULT_PAGE_STEP,
  paletteCanRun,
  paletteCommandCountLabel,
  paletteKeyIndex,
  palettePageStep,
  rankPaletteCommands,
  recentPaletteIds,
  recordPaletteUse,
  resetPaletteRecent,
} = await import("./palette");

function command(partial: Partial<CommandInfo> & Pick<CommandInfo, "id" | "title">): CommandInfo {
  return {
    category: "Navigation",
    bindings: [],
    args_schema: {},
    ...partial,
  };
}

beforeEach(() => {
  resetPaletteRecent();
  queryMock.mockReset();
  executeMock.mockReset();
  executeMock.mockResolvedValue(undefined);
});

describe("loadPaletteCommands", () => {
  it("queries the full registry when the filter is empty or whitespace", async () => {
    const fixture = [
      command({ id: "nav.parent", title: "Parent" }),
      command({ id: "ui.theme_cycle", title: "Cycle Theme" }),
    ];
    queryMock.mockResolvedValueOnce({ Commands: fixture });

    const loaded = await loadPaletteCommands("   ");

    expect(queryMock).toHaveBeenCalledWith({ Commands: { query: null } });
    expect(loaded).toEqual(fixture);
  });

  it("passes the typed filter to Query::Commands for core fuzzy match", async () => {
    const fixture = [command({ id: "ui.theme_cycle", title: "Cycle Theme" })];
    queryMock.mockResolvedValueOnce({ Commands: fixture });

    const loaded = await loadPaletteCommands("theme");

    expect(queryMock).toHaveBeenCalledWith({ Commands: { query: "theme" } });
    expect(loaded).toEqual(fixture);
  });

  it("rejects when the bridge answers a different query", async () => {
    queryMock.mockResolvedValueOnce({ Workspace: {} });

    await expect(loadPaletteCommands("")).rejects.toThrow(/expected a Commands result/);
  });
});

describe("executePaletteCommand", () => {
  it("executes the selected command id through the normal execute path", async () => {
    await executePaletteCommand("ui.theme_cycle");

    expect(executeMock).toHaveBeenCalledWith("ui.theme_cycle");
  });

  it("is not used for hotlist.go — palette must open the picker instead", async () => {
    // Regression: confirming hotlist.go in the palette must not call
    // execute without a name (see shouldExecuteFromPalette / shell routing).
    const { shouldExecuteFromPalette } = await import("./routing");
    expect(shouldExecuteFromPalette("hotlist.go")).toBe(false);
    expect(executeMock).not.toHaveBeenCalled();
  });
});

describe("clampPaletteIndex", () => {
  it("stays at 0 for an empty list", () => {
    expect(clampPaletteIndex(3, 0)).toBe(0);
  });

  it("clamps to the last index of a non-empty list", () => {
    // Fixture length 3 → last valid index is 2 (derived, not hard-coded from a brief).
    const count = ["a", "b", "c"].length;
    expect(clampPaletteIndex(99, count)).toBe(count - 1);
    expect(clampPaletteIndex(-1, count)).toBe(0);
    expect(clampPaletteIndex(1, count)).toBe(1);
  });
});

describe("formatPaletteBindings", () => {
  it("joins multiple bindings and labels unbound commands", () => {
    expect(formatPaletteBindings(["Ctrl+P", "F1"])).toBe("Ctrl+P, F1");
    expect(formatPaletteBindings([])).toBe("unbound");
  });
});

describe("UX-16 palette contents and order", () => {
  it("hides plumbing and commands whose arguments the palette cannot supply", () => {
    expect(paletteCanRun(command({ id: "select.context_prepare", title: "Prepare", internal: true }))).toBe(false);
    expect(
      paletteCanRun(command({ id: "connections.attempt.begin", title: "Begin", requires_arguments: true })),
    ).toBe(false);
    expect(paletteCanRun(command({ id: "nav.parent", title: "Parent" }))).toBe(true);
    // The shell prompts for these arguments, so they stay listed.
    for (const id of ["file.mkdir", "file.rename", "file.pack", "select.pattern"]) {
      expect(paletteCanRun(command({ id, title: id, requires_arguments: true }))).toBe(true);
    }
  });

  it("keeps every command for the menus, which supply arguments themselves", async () => {
    const all = [
      command({ id: "view.sort", title: "Sort By", requires_arguments: true }),
      command({ id: "ui.theme_cycle", title: "Cycle Theme" }),
    ];
    queryMock.mockResolvedValueOnce({ Commands: all });

    expect(await loadAllCommands()).toEqual(all);
  });

  it("drops hidden commands from what the overlay loads", async () => {
    queryMock.mockResolvedValueOnce({
      Commands: [
        command({ id: "connections.attempt.begin", title: "Begin Connection Attempt", requires_arguments: true }),
        command({ id: "select.context_prepare", title: "Prepare Context Selection", internal: true }),
        command({ id: "ui.theme_cycle", title: "Cycle Theme" }),
      ],
    });

    const loaded = await loadPaletteCommands("");

    expect(loaded.map((c) => c.id)).toEqual(["ui.theme_cycle"]);
  });

  it("lists recent, then bound, then unbound commands for an empty filter", () => {
    const commands = [
      command({ id: "a.unbound", title: "A" }),
      command({ id: "b.bound", title: "B", bindings: ["F2"] }),
      command({ id: "c.unbound", title: "C" }),
      command({ id: "d.bound", title: "D", bindings: ["F3"] }),
    ];
    recordPaletteUse("d.bound");
    recordPaletteUse("c.unbound");

    expect(recentPaletteIds()).toEqual(["c.unbound", "d.bound"]);
    expect(rankPaletteCommands(commands, "").map((c) => c.id)).toEqual([
      "c.unbound",
      "d.bound",
      "b.bound",
      "a.unbound",
    ]);
    // A typed filter keeps core's fuzzy rank.
    expect(rankPaletteCommands(commands, "x").map((c) => c.id)).toEqual(commands.map((c) => c.id));
  });
});

describe("palettePageStep", () => {
  it("leaves one row of overlap based on visible rows", () => {
    // 440px viewport with 44px rows fits 10 rows → page step is 9.
    expect(palettePageStep(440, 44)).toBe(9);
    // Tiny viewport still steps by at least 1.
    expect(palettePageStep(50, 44)).toBe(1);
    expect(palettePageStep(20, 44)).toBe(1);
  });

  it("falls back when layout measurements are unavailable", () => {
    expect(palettePageStep(0, 44)).toBe(PALETTE_DEFAULT_PAGE_STEP);
    expect(palettePageStep(440, 0)).toBe(PALETTE_DEFAULT_PAGE_STEP);
    expect(palettePageStep(Number.NaN, 44, 6)).toBe(6);
  });
});

describe("paletteKeyIndex", () => {
  it("moves by single steps on ArrowDown / ArrowUp and clamps at ends", () => {
    expect(paletteKeyIndex(0, 12, "ArrowDown", { pageStep: 5 })).toBe(1);
    expect(paletteKeyIndex(11, 12, "ArrowDown", { pageStep: 5 })).toBe(11);
    expect(paletteKeyIndex(2, 12, "ArrowUp", { pageStep: 5 })).toBe(1);
    expect(paletteKeyIndex(0, 12, "ArrowUp", { pageStep: 5 })).toBe(0);
  });

  it("jumps by pageStep on PageDown / PageUp and clamps at boundaries", () => {
    expect(paletteKeyIndex(0, 20, "PageDown", { pageStep: 7 })).toBe(7);
    expect(paletteKeyIndex(16, 20, "PageDown", { pageStep: 7 })).toBe(19);
    expect(paletteKeyIndex(10, 20, "PageUp", { pageStep: 7 })).toBe(3);
    expect(paletteKeyIndex(2, 20, "PageUp", { pageStep: 7 })).toBe(0);
  });

  it("jumps on Home/End unless the user is editing a non-empty filter", () => {
    expect(paletteKeyIndex(5, 20, "Home", { pageStep: 7, filterActive: false })).toBe(0);
    expect(paletteKeyIndex(5, 20, "End", { pageStep: 7, filterActive: false })).toBe(19);
    // While editing a non-empty filter, plain Home/End stays with the text caret.
    expect(paletteKeyIndex(5, 20, "Home", { pageStep: 7, filterActive: true })).toBeNull();
    expect(paletteKeyIndex(5, 20, "End", { pageStep: 7, filterActive: true })).toBeNull();
    // Ctrl+Home / Ctrl+End always jump the list.
    expect(paletteKeyIndex(5, 20, "Home", { pageStep: 7, filterActive: true, ctrlKey: true })).toBe(0);
    expect(paletteKeyIndex(5, 20, "End", { pageStep: 7, filterActive: true, ctrlKey: true })).toBe(19);
  });

  it("ignores unrelated keys", () => {
    expect(paletteKeyIndex(0, 10, "a", { pageStep: 5 })).toBeNull();
    expect(paletteKeyIndex(0, 10, "ArrowLeft", { pageStep: 5 })).toBeNull();
  });
});

describe("highlightPaletteTitle", () => {
  it("highlights exact case-insensitive substring tokens", () => {
    expect(highlightPaletteTitle("Cursor Page Down", "page")).toEqual([
      { text: "Cursor ", match: false },
      { text: "Page", match: true },
      { text: " Down", match: false },
    ]);
    expect(highlightPaletteTitle("Open Settings", "open set")).toEqual([
      { text: "Open", match: true },
      { text: " ", match: false },
      { text: "Set", match: true },
      { text: "tings", match: false },
    ]);
  });

  it("falls back to fuzzy subsequence matching for single-token queries", () => {
    expect(highlightPaletteTitle("Open Settings", "opset")).toEqual([
      { text: "Op", match: true },
      { text: "en ", match: false },
      { text: "Set", match: true },
      { text: "tings", match: false },
    ]);
  });

  it("returns one unmatched segment when filter is empty or matched outside title", () => {
    expect(highlightPaletteTitle("Paste Files", "")).toEqual([{ text: "Paste Files", match: false }]);
    expect(highlightPaletteTitle("Paste Files", "zzz")).toEqual([{ text: "Paste Files", match: false }]);
  });
});

describe("paletteCommandCountLabel", () => {
  it("formats unfiltered and filtered counts cleanly", () => {
    expect(paletteCommandCountLabel(1, 1, false)).toBe("1 command");
    expect(paletteCommandCountLabel(42, 42, false)).toBe("42 commands");
    expect(paletteCommandCountLabel(3, 42, true)).toBe("3 of 42");
  });
});
