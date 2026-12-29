import { describe, expect, it } from "vitest";

import {
  DEFAULT_FILTER,
  HISTORY_TYPE_OPTIONS,
  filtersEqual,
  historyCountsView,
  historyEmptyText,
  isFiltered,
  toQueryFilter,
  type HistoryFilterState,
} from "./historyFilter";

function state(partial: Partial<HistoryFilterState>): HistoryFilterState {
  return { ...DEFAULT_FILTER, ...partial };
}

describe("toQueryFilter — paths typed the way rows show them", () => {
  it("turns Windows spellings into core's logical path on Windows", () => {
    expect(toQueryFilter(state({ path: "C:\\Users\\me" }), "windows")).toEqual({ path: "/C/Users/me" });
    expect(toQueryFilter(state({ path: "projects\\quickthorn" }), "windows")).toEqual({ path: "projects/quickthorn" });
    expect(toQueryFilter(state({ path: "\\\\nas\\share\\x" }), "windows")).toEqual({ path: "/remote/smb/nas/share/x" });
  });

  it("leaves paths alone elsewhere, where a backslash is part of a name", () => {
    expect(toQueryFilter(state({ path: "a\\b" }), "posix")).toEqual({ path: "a\\b" });
  });
});

describe("toQueryFilter — filter state to the History window query", () => {
  it("sends no filter for the default state, so the wire stays as before", () => {
    expect(DEFAULT_FILTER).toEqual({ status: "all", kinds: [], path: "" });
    expect(toQueryFilter(DEFAULT_FILTER)).toBeUndefined();
  });

  it("maps each status segment to core's status group", () => {
    expect(toQueryFilter(state({ status: "problems" }))).toEqual({ status: "Problems" });
    expect(toQueryFilter(state({ status: "completed" }))).toEqual({ status: "Completed" });
    expect(toQueryFilter(state({ status: "cancelled" }))).toEqual({ status: "Cancelled" });
  });

  it("sends the chosen operation types", () => {
    expect(toQueryFilter(state({ kinds: ["copy", "delete-and-trash"] }))).toEqual({
      kinds: ["copy", "delete-and-trash"],
    });
  });

  it("trims the path text and treats blank text as no path filter", () => {
    expect(toQueryFilter(state({ path: "  lisbon " }))).toEqual({ path: "lisbon" });
    expect(toQueryFilter(state({ path: "   " }))).toBeUndefined();
  });

  it("combines status, types and path", () => {
    expect(toQueryFilter({ status: "problems", kinds: ["move"], path: "E:\\Backup" })).toEqual({
      status: "Problems",
      kinds: ["move"],
      path: "E:\\Backup",
    });
  });
});

describe("filtersEqual — same History query", () => {
  it("ignores surrounding blanks in the path and the order of types", () => {
    expect(filtersEqual(state({ path: "lisbon" }), state({ path: " lisbon  " }))).toBe(true);
    expect(filtersEqual(state({ kinds: ["copy", "move"] }), state({ kinds: ["move", "copy"] }))).toBe(true);
    expect(filtersEqual(DEFAULT_FILTER, state({ path: "  " }))).toBe(true);
  });

  it("tells apart a different status, type set or path", () => {
    expect(filtersEqual(DEFAULT_FILTER, state({ status: "problems" }))).toBe(false);
    expect(filtersEqual(state({ kinds: ["copy"] }), state({ kinds: ["copy", "move"] }))).toBe(false);
    expect(filtersEqual(state({ kinds: ["copy", "copy"] }), state({ kinds: ["copy", "move"] }))).toBe(false);
    expect(filtersEqual(state({ path: "lisbon" }), state({ path: "porto" }))).toBe(false);
  });
});

describe("historyCountsView — counts for the strip", () => {
  it("is undefined until core reports counts", () => {
    expect(historyCountsView(undefined)).toBeUndefined();
    expect(historyCountsView(null)).toBeUndefined();
  });

  it("adds All as the sum of the three status groups core reported", () => {
    const counts = { problems: 2, completed: 205, cancelled: 7 };
    expect(historyCountsView(counts)).toEqual({
      all: counts.problems + counts.completed + counts.cancelled,
      problems: 2,
      completed: 205,
      cancelled: 7,
    });
  });
});

describe("historyEmptyText — an empty result names the filter that emptied it", () => {
  it("names the status alone", () => {
    expect(historyEmptyText(state({ status: "problems" }))).toBe("No problems in History");
    expect(historyEmptyText(state({ status: "completed" }))).toBe("No completed operations in History");
    expect(historyEmptyText(state({ status: "cancelled" }))).toBe("No cancelled operations in History");
  });

  it("quotes the path text as typed, trimmed", () => {
    expect(historyEmptyText(state({ path: "  lisbon " }))).toBe('No History entries match "lisbon"');
  });

  it("names the type, and combines it with status and path", () => {
    expect(historyEmptyText(state({ kinds: ["copy"] }))).toBe("No copy operations in History");
    expect(historyEmptyText(state({ kinds: ["delete-and-trash"], status: "problems" }))).toBe(
      "No delete & trash operations with problems in History",
    );
    expect(historyEmptyText(state({ kinds: ["move"], status: "cancelled", path: "iso" }))).toBe(
      'No cancelled move operations match "iso"',
    );
  });
});

describe("isFiltered — whether anything narrows History", () => {
  it("is false for the default and a blank path, true otherwise", () => {
    expect(isFiltered(DEFAULT_FILTER)).toBe(false);
    expect(isFiltered(state({ path: "   " }))).toBe(false);
    expect(isFiltered(state({ status: "problems" }))).toBe(true);
    expect(isFiltered(state({ kinds: ["archive"] }))).toBe(true);
    expect(isFiltered(state({ path: "x" }))).toBe(true);
  });
});

describe("HISTORY_TYPE_OPTIONS — the type menu", () => {
  it("lists All types and every operation group in the spec's order", () => {
    expect(HISTORY_TYPE_OPTIONS.map((option) => option.label)).toEqual([
      "All types",
      "Copy",
      "Move",
      "Delete & Trash",
      "Rename",
      "New folder",
      "Create links",
      "Attributes",
      "Archive",
      "Other",
    ]);
    expect(HISTORY_TYPE_OPTIONS[0]?.kind).toBeUndefined();
    expect(HISTORY_TYPE_OPTIONS.slice(1).map((option) => option.kind)).toEqual([
      "copy",
      "move",
      "delete-and-trash",
      "rename",
      "new-folder",
      "create-links",
      "attributes",
      "archive",
      "other",
    ]);
  });
});
