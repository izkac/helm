import { describe, expect, it } from "vitest";

import { panelState, panelStatus } from "./panelState";
import type { Row, WindowResult } from "../generated/api";

/** F105: a Stalled or Cancelled window falls through `panelState`'s last
 * branch today, so a still-loading or just-stopped listing renders as a
 * finished "empty"/"ready" folder. These fixtures pin rows/total so an
 * unguarded branch lands on the wrong sibling, not just any wrong value. */
function row(name: string): Row {
  return {
    is_dir: false,
    is_hidden: false,
    is_symlink: false,
    name,
    selected: false,
    size: 0,
  };
}

function window_(overrides: Partial<WindowResult>): WindowResult {
  return {
    complete: true,
    enumeration_phase: "Complete",
    generation: 0,
    rows: [],
    total: 0,
    ...overrides,
  };
}

describe("panelState — Stalled and Cancelled routing (F105)", () => {
  it("is 'stalled' at zero rows — not 'empty', not 'failed'", () => {
    const state = panelState(null, window_({ complete: false, enumeration_phase: "Stalled", rows: [], total: 0 }));
    expect(state).toEqual({ kind: "stalled" });
  });

  it("is 'stalled' with rows already on screen — not 'ready', not 'failed'", () => {
    const rows = [row("a"), row("b")];
    const state = panelState(
      null,
      window_({ complete: false, enumeration_phase: "Stalled", rows, total: rows.length }),
    );
    expect(state).toEqual({ kind: "stalled" });
  });

  it("is 'cancelled' at zero rows — not 'empty', not 'failed'", () => {
    const state = panelState(null, window_({ complete: true, enumeration_phase: "Cancelled", rows: [], total: 0 }));
    expect(state).toEqual({ kind: "cancelled" });
  });

  it("is 'cancelled' with rows already on screen — not 'ready', not 'failed'", () => {
    const rows = [row("a"), row("b"), row("c")];
    const state = panelState(
      null,
      window_({ complete: true, enumeration_phase: "Cancelled", rows, total: rows.length }),
    );
    expect(state).toEqual({ kind: "cancelled" });
  });

  it("still lets a query-level failure outrank a Stalled or Cancelled window", () => {
    const stalled = panelState("disk read error", window_({ enumeration_phase: "Stalled" }));
    const cancelled = panelState("disk read error", window_({ enumeration_phase: "Cancelled" }));
    expect(stalled).toEqual({ kind: "failed", message: "disk read error" });
    expect(cancelled).toEqual({ kind: "failed", message: "disk read error" });
  });
});

describe("panelStatus — Stalled and Cancelled copy reads as neither streaming nor an error", () => {
  it("gives stalled its own non-empty copy, distinct from slow and streaming, with no error/fail wording", () => {
    const stalledCopy = panelStatus({ kind: "stalled" }, "");
    expect(stalledCopy.length).toBeGreaterThan(0);
    expect(stalledCopy).not.toEqual(panelStatus({ kind: "slow" }, ""));
    expect(stalledCopy).not.toEqual(panelStatus({ kind: "streaming" }, ""));
    expect(stalledCopy.toLowerCase()).not.toMatch(/error|fail/);
  });

  it("gives cancelled its own non-empty copy that does not read as an error", () => {
    const cancelledCopy = panelStatus({ kind: "cancelled" }, "");
    expect(cancelledCopy.length).toBeGreaterThan(0);
    expect(cancelledCopy.toLowerCase()).not.toMatch(/error|fail/);
  });

  it("describes stalled the way every sibling status describes, rather than instructing — the Cancel button already supplies the instruction", () => {
    expect(panelStatus({ kind: "stalled" }, "")).toBe("Reading has stalled.");
  });
});
