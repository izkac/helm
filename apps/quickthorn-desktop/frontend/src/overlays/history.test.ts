import { beforeEach, describe, expect, it, vi } from "vitest";

import type { TabHistory } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  flattenHistoryRows,
  loadTabHistory,
  navigateToHistoryPath,
} = await import("./history");

beforeEach(() => {
  queryMock.mockReset();
  dispatchMock.mockReset();
  dispatchMock.mockResolvedValue(null);
});

describe("loadTabHistory", () => {
  it("returns back and forward stacks from Query::TabHistory", async () => {
    const fixture: TabHistory = {
      back: [{ kind: "file", path: "/a" }, { kind: "file", path: "/b" }],
      forward: [{ kind: "file", path: "/c" }],
    };
    queryMock.mockResolvedValueOnce({ TabHistory: fixture });

    const loaded = await loadTabHistory();

    expect(queryMock).toHaveBeenCalledWith("TabHistory");
    expect(loaded).toEqual(fixture);
    // Derived from fixture: back length and forward length stay distinct.
    expect(loaded.back).toHaveLength(fixture.back.length);
    expect(loaded.forward).toHaveLength(fixture.forward.length);
  });

  it("rejects when the bridge answers a different query", async () => {
    queryMock.mockResolvedValueOnce({ Hotlist: [] });

    await expect(loadTabHistory()).rejects.toThrow(/expected a TabHistory result/);
  });
});

describe("flattenHistoryRows", () => {
  it("labels back and forward sections from the stacks", () => {
    const fixture: TabHistory = {
      back: [{ kind: "file", path: "/old" }, { kind: "file", path: "/older" }],
      forward: [{ kind: "file", path: "/next" }],
    };
    const rows = flattenHistoryRows(fixture);

    expect(rows).toEqual([
      { section: "back", label: "/old", route: { kind: "file", path: "/old" } },
      { section: "back", label: "/older", route: { kind: "file", path: "/older" } },
      { section: "forward", label: "/next", route: { kind: "file", path: "/next" } },
    ]);
    // Discriminating: first back path ≠ last forward path, so a bug that
    // duplicated one stack into both sections would fail this equality.
    expect(rows[0]!.label).not.toBe(rows[rows.length - 1]!.label);
    expect(rows.filter((r) => r.section === "back")).toHaveLength(fixture.back.length);
    expect(rows.filter((r) => r.section === "forward")).toHaveLength(fixture.forward.length);
  });

  it("returns an empty list when both stacks are empty", () => {
    expect(flattenHistoryRows({ back: [], forward: [] })).toEqual([]);
  });
});

describe("navigateToHistoryPath", () => {
  it("dispatches Command::Navigate with the chosen path", async () => {
    await navigateToHistoryPath({ kind: "file", path: "/chosen" }, "left");

    expect(dispatchMock).toHaveBeenCalledWith({ NavigateRoute: { pane: "left", route: { kind: "file", path: "/chosen" } } });
  });
});
