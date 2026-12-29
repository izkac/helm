import { describe, expect, it } from "vitest";

import type { Category, CommandInfo } from "../generated/api";
import {
  HELP_CATEGORIES,
  helpCategoryTestId,
  helpCommandRowTestId,
  helpCommandsQuery,
  helpCountLabel,
  helpDetailsTestId,
  helpFiltersAreInitial,
  helpFiltersRestrictBeyondQuery,
  helpGroupForCommand,
  helpResultHeading,
  helpTitleSegments,
  initialHelpFilters,
  normalizeChordSpacing,
  projectHelp,
  type HelpFilters,
} from "./help";

function command(
  id: string,
  title: string,
  category: Category,
  bindings: string[],
): CommandInfo {
  return { id, title, category, bindings, args_schema: {} };
}

const REGISTRY: CommandInfo[] = [
  command("panel.swap", "Swap panes", "Panel", ["Ctrl+U"]),
  command("panel.switch", "Switch active pane", "Panel", ["Tab"]),
  command("nav.parent", "Parent directory", "Navigation", ["Backspace", "Ctrl+PgUp"]),
  command("connections.save", "Save connection", "Navigation", []),
  command("connections.connect", "Connect saved location", "Navigation", []),
  command("file.copy", "Copy files", "File", ["F5"]),
  command("file.move", "Move files", "File", ["F6"]),
  command("cursor.down", "Cursor down", "Cursor", ["Down"]),
  command("select.copy_paths", "Copy paths to clipboard", "Selection", []),
  command("tabs.next", "Next tab", "Tabs", ["Ctrl+Tab"]),
  command("nav.history_list", "History", "History", ["Alt+Down"]),
  command("hotlist.go", "Go to saved place", "Hotlist", ["Ctrl+D"]),
  command("palette.open", "Command palette", "Palette", ["Ctrl+P"]),
  command("ui.help_open", "Keyboard Help", "Ui", ["F1"]),
];

function filters(overrides: Partial<HelpFilters> = {}): HelpFilters {
  return { ...initialHelpFilters(), ...overrides };
}

function idsFor(overrides: Partial<HelpFilters> = {}, registry = REGISTRY): string[] {
  return projectHelp(registry, filters(overrides)).groups.flatMap((group) =>
    group.rows.map((row) => row.id),
  );
}

describe("Help presentation groups", () => {
  it("keeps one fixed navigation order that selecting a category never reorders", () => {
    expect(HELP_CATEGORIES.map((category) => category.label)).toEqual([
      "All commands",
      "Files",
      "Navigation",
      "Panes",
      "Selection",
      "Tabs & history",
      "Locations",
      "Interface",
    ]);
    expect(HELP_CATEGORIES.findIndex((category) => category.id === "panes")).toBe(3);
    const selected = projectHelp(REGISTRY, filters({ category: "panes" }));
    expect(HELP_CATEGORIES[3]!.id).toBe("panes");
    expect(selected.heading).toBe("Panes");
  });

  it("maps every registered category onto its visible group", () => {
    expect(helpGroupForCommand(command("file.copy", "Copy", "File", []))).toBe("files");
    expect(helpGroupForCommand(command("nav.parent", "Up", "Navigation", []))).toBe("navigation");
    expect(helpGroupForCommand(command("panel.swap", "Swap", "Panel", []))).toBe("panes");
    expect(helpGroupForCommand(command("cursor.down", "Down", "Cursor", []))).toBe("selection");
    expect(helpGroupForCommand(command("select.all", "All", "Selection", []))).toBe("selection");
    expect(helpGroupForCommand(command("tabs.next", "Next", "Tabs", []))).toBe("tabs-history");
    expect(helpGroupForCommand(command("nav.history_list", "H", "History", []))).toBe("tabs-history");
    expect(helpGroupForCommand(command("hotlist.go", "Go", "Hotlist", []))).toBe("locations");
    expect(helpGroupForCommand(command("palette.open", "P", "Palette", []))).toBe("interface");
    expect(helpGroupForCommand(command("ui.help_open", "Help", "Ui", []))).toBe("interface");
  });

  it("overrides connections.* into Locations exactly once, keeping the raw category", () => {
    const projection = projectHelp(REGISTRY, filters());
    const locations = projection.groups.find((group) => group.label === "Locations");
    expect(locations?.rows.map((row) => row.id)).toEqual([
      "connections.save",
      "connections.connect",
      "hotlist.go",
    ]);
    const navigation = projection.groups.find((group) => group.label === "Navigation");
    expect(navigation?.rows.map((row) => row.id)).toEqual(["nav.parent"]);
    expect(locations?.rows[0]?.rawCategory).toBe("Navigation");
    expect(projection.counts.locations).toBe(3);
    expect(projection.counts.navigation).toBe(1);
    const ids = idsFor();
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("keeps an unknown category reachable in a labelled fallback group", () => {
    const registry = [
      ...REGISTRY,
      command("plugin.run", "Run plugin", "Wormhole" as Category, ["Ctrl+9"]),
    ];
    const projection = projectHelp(registry, filters());
    const fallback = projection.groups.find((group) => group.label === "Wormhole");
    expect(fallback?.rows.map((row) => row.id)).toEqual(["plugin.run"]);
    expect(projection.count).toBe(registry.length);
    expect(projection.counts.all).toBe(registry.length);
    // Not silently counted under a fixed group it does not belong to.
    expect(
      Object.entries(projection.counts)
        .filter(([id]) => id !== "all")
        .reduce((total, [, count]) => total + count, 0),
    ).toBe(registry.length - 1);
  });

  it("shows the complete unique id set with cleared filters, and deduplicates repeats", () => {
    expect(new Set(idsFor())).toEqual(new Set(REGISTRY.map((entry) => entry.id)));
    const doubled = [...REGISTRY, command("file.copy", "Copy files", "File", ["F5"])];
    expect(idsFor({}, doubled).filter((id) => id === "file.copy")).toEqual(["file.copy"]);
  });

  it("keeps registry order inside a group", () => {
    const files = projectHelp(REGISTRY, filters()).groups.find(
      (group) => group.label === "Files",
    );
    expect(files?.rows.map((row) => row.id)).toEqual(["file.copy", "file.move"]);
  });
});

describe("Help search", () => {
  it("matches title, stable id, raw category, visible category and every live binding", () => {
    expect(idsFor({ query: "parent" })).toEqual(["nav.parent"]);
    expect(idsFor({ query: "help_open" })).toEqual(["ui.help_open"]);
    expect(idsFor({ query: "Hotlist" })).toEqual(["hotlist.go"]);
    expect(idsFor({ query: "Tabs & history" })).toEqual(["tabs.next", "nav.history_list"]);
    expect(idsFor({ query: "F5" })).toEqual(["file.copy"]);
    expect(idsFor({ query: "ctrl+pgup" })).toEqual(["nav.parent"]);
  });

  it("normalizes chord spacing so Ctrl + U and Ctrl+U find the same binding", () => {
    expect(normalizeChordSpacing("Ctrl + U")).toBe("Ctrl+U");
    expect(idsFor({ query: "Ctrl + U" })).toEqual(["panel.swap"]);
    expect(idsFor({ query: "Ctrl+U" })).toEqual(["panel.swap"]);
  });

  it("requires every trimmed, case-insensitive token to match some field", () => {
    expect(idsFor({ query: "  COPY   f5 " })).toEqual(["file.copy"]);
    expect(idsFor({ query: "copy backspace" })).toEqual([]);
    expect(idsFor({ query: "teleport" })).toEqual([]);
  });

  it("shows the matched category once as secondary context and flattens the list", () => {
    const projection = projectHelp(REGISTRY, filters({ query: "copy" }));
    expect(projection.showGroupContext).toBe(true);
    expect(projection.heading).toBe("Search results");
    expect(projection.groups.map((group) => group.label)).toEqual([null]);
    expect(projection.groups[0]!.rows.map((row) => [row.id, row.groupLabel])).toEqual([
      ["file.copy", "Files"],
      ["select.copy_paths", "Selection"],
    ]);
    expect(projectHelp(REGISTRY, filters()).showGroupContext).toBe(false);
  });

  it("splits the title around each matched token", () => {
    expect(helpTitleSegments("Copy files", ["copy"])).toEqual([
      { text: "Copy", match: true },
      { text: " files", match: false },
    ]);
    expect(helpTitleSegments("Copy files", [])).toEqual([
      { text: "Copy files", match: false },
    ]);
  });
});

describe("Help filter intersection and counts", () => {
  it("intersects search, category and Without shortcuts", () => {
    expect(idsFor({ query: "copy", category: "files" })).toEqual(["file.copy"]);
    expect(idsFor({ query: "copy", category: "files", unassignedOnly: true })).toEqual([]);
    // Fixed group order, not registry order: Selection precedes Locations.
    expect(idsFor({ unassignedOnly: true })).toEqual([
      "select.copy_paths",
      "connections.save",
      "connections.connect",
    ]);
  });

  it("counts each category after search and unassigned, before category narrowing", () => {
    const projection = projectHelp(REGISTRY, filters({ query: "copy", category: "files" }));
    expect(projection.count).toBe(1);
    expect(projection.counts.all).toBe(2);
    expect(projection.counts.files).toBe(1);
    expect(projection.counts.selection).toBe(1);
    expect(projection.counts.panes).toBe(0);
  });

  it("names the heading for each filter shape", () => {
    expect(helpResultHeading(filters())).toBe("All commands");
    expect(helpResultHeading(filters({ unassignedOnly: true }))).toBe(
      "Commands without shortcuts",
    );
    expect(helpResultHeading(filters({ category: "tabs-history" }))).toBe("Tabs & history");
    expect(helpResultHeading(filters({ query: "copy", category: "files" }))).toBe(
      "Search results",
    );
  });

  it("separates a cleared query from cleared filters", () => {
    expect(helpFiltersAreInitial(initialHelpFilters())).toBe(true);
    expect(helpFiltersAreInitial(filters({ query: "copy" }))).toBe(false);
    expect(helpFiltersRestrictBeyondQuery(filters({ query: "copy" }))).toBe(false);
    expect(helpFiltersRestrictBeyondQuery(filters({ category: "files" }))).toBe(true);
    expect(helpFiltersRestrictBeyondQuery(filters({ unassignedOnly: true }))).toBe(true);
  });
});

describe("Help rows", () => {
  it("keeps all live bindings and uses plain unassigned text, never a fake keycap", () => {
    const rows = projectHelp(REGISTRY, filters()).groups.flatMap((group) => group.rows);
    expect(rows.find((row) => row.id === "nav.parent")).toMatchObject({
      bindings: ["Backspace", "Ctrl+PgUp"],
      unbound: false,
    });
    expect(rows.find((row) => row.id === "connections.save")).toMatchObject({
      bindings: [],
      unbound: true,
    });
    expect(rows.every((row) => !row.bindings.includes("Unbound"))).toBe(true);
  });
});

describe("Help query and test hooks", () => {
  it("creates a fresh unfiltered Commands query for each open and retry", () => {
    const first = helpCommandsQuery();
    const second = helpCommandsQuery();
    expect(first).toEqual({ Commands: { query: null } });
    expect(second).toEqual(first);
    expect(second).not.toBe(first);
    expect((second as { Commands: object }).Commands).not.toBe(
      (first as { Commands: object }).Commands,
    );
  });

  it("derives stable hooks and truthful counts", () => {
    expect(helpCommandRowTestId("ui.settings_open")).toBe("help-command-ui-settings-open");
    expect(helpDetailsTestId("panel.swap")).toBe("help-details-panel-swap");
    expect(helpCategoryTestId("tabs-history")).toBe("help-category-tabs-history");
    expect(helpCountLabel(0)).toBe("0 commands");
    expect(helpCountLabel(1)).toBe("1 command");
    expect(helpCountLabel(94)).toBe("94 commands");
  });
});
