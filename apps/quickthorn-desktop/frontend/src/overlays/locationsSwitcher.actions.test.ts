/** The Locations menu's own actions take part in the filter (review 2026-11-19, NW4). */
import { describe, expect, it } from "vitest";

import { matchSwitcherActions } from "./locationsSwitcher";

describe("matchSwitcherActions", () => {
  it("offers every action when nothing is typed", () => {
    expect(matchSwitcherActions("")).toEqual(["trash", "manage", "browse", "connect"]);
  });

  it("finds an action by any part of its label, ignoring case", () => {
    expect(matchSwitcherActions("conn")).toEqual(["connect"]);
    expect(matchSwitcherActions(" MANAGE ")).toEqual(["manage"]);
    expect(matchSwitcherActions("net")).toEqual(["browse"]);
    expect(matchSwitcherActions("trash")).toEqual(["trash"]);
    expect(matchSwitcherActions("favorites")).toEqual([]);
  });

  it("offers nothing when no label matches, so Enter has nothing to open", () => {
    expect(matchSwitcherActions("zzz")).toEqual([]);
  });
});
