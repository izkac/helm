import { describe, expect, it } from "vitest";

import type { Row, WindowResult } from "../generated/api";
import { panelState, panelStatus } from "./panelState";

function row(name: string): Row {
  return {
    is_dir: false,
    is_hidden: false,
    is_symlink: false,
    name,
    selected: false,
    size: name.length,
  };
}

function window_(overrides: Partial<WindowResult>): WindowResult {
  return {
    complete: true,
    cursor_index: null,
    enumeration_phase: "Complete",
    generation: 7,
    listing_error: null,
    rows: [],
    total: 0,
    ...overrides,
  };
}

describe("bounded listing lifecycle", () => {
  it("uses core lifecycle precedence from the exact current window", () => {
    const staleRows = [row("stale-one"), row("stale-two")];
    const landedRows = [row("landed")];

    expect(panelState(null, window_({
      complete: false,
      enumeration_phase: "Failed",
      listing_error: {
        kind: "ListingTimeout",
        reason: "provider stopped",
        action: "Retry the folder",
      },
      rows: staleRows,
      total: staleRows.length,
    }))).toEqual({ kind: "failed", message: "provider stopped" });
    expect(panelState(null, window_({
      complete: false,
      enumeration_phase: "Failed",
      rows: staleRows,
      total: staleRows.length,
    }))).toEqual({ kind: "failed", message: "Unable to read this folder." });
    expect(panelState(null, window_({
      complete: false,
      enumeration_phase: "Slow",
      rows: landedRows,
      total: landedRows.length,
    }))).toEqual({ kind: "slow" });
    expect(panelState(null, window_({
      complete: false,
      enumeration_phase: "Streaming",
      rows: [],
    }))).toEqual({ kind: "streaming" });
    expect(panelState(null, window_({
      complete: false,
      enumeration_phase: "Streaming",
      rows: landedRows,
      total: landedRows.length,
    }))).toEqual({ kind: "streaming" });
    expect(panelState(null, window_({ enumeration_phase: "Complete", rows: [] }))).toEqual({ kind: "empty" });
    expect(panelState(null, window_({
      enumeration_phase: "Complete",
      rows: landedRows,
      total: landedRows.length,
    }))).toEqual({ kind: "ready" });
  });

  it("shares nonfailure lifecycle and committed-filter copy in one status message", () => {
    const landedFixture = [row("one"), row("two"), row("three")];
    const matches = `${landedFixture.length} matches`;

    expect(panelStatus({ kind: "loading" }, "")).toBe("Loading…");
    expect(panelStatus({ kind: "streaming" }, matches)).toBe(`${matches} · Still reading…`);
    expect(panelStatus({ kind: "slow" }, matches)).toBe(`${matches} · Reading is taking longer than usual…`);
    expect(panelStatus({ kind: "ready" }, matches)).toBe(matches);
    expect(panelStatus({ kind: "empty" }, "")).toBe("This folder is empty");
    expect(panelStatus({ kind: "failed", message: "offline" }, matches)).toBe("");
  });
});
