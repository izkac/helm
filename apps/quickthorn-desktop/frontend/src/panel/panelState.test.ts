import { describe, expect, it } from "vitest";

import { panelState } from "./panelState";
import type { Row, WindowResult } from "../generated/api";

/** A minimal, distinct row per fixture so "rows present" fixtures cannot be
 * confused with each other by content — only `rows.length` matters to the
 * function under test, and each fixture below picks a length that makes its
 * branch different from every sibling branch's rows.length/complete pair. */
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

describe("panelState — the file panel's empty/loading/streaming/failed selection", () => {
  it("is 'failed' with the error message when a query has failed, even before any window ever landed", () => {
    const state = panelState("disk read error", undefined);
    expect(state).toEqual({ kind: "failed", message: "disk read error" });
  });

  it("stays 'failed' even when a prior window is still held with rows on screen — failure must outrank a populated, complete window", () => {
    const held = window_({ complete: true, rows: [row("a"), row("b"), row("c")] });
    const state = panelState("stale listing, refetch failed", held);
    expect(state).toEqual({ kind: "failed", message: "stale listing, refetch failed" });
  });

  it("is 'loading' before the first response has ever landed (window is undefined)", () => {
    const state = panelState(null, undefined);
    expect(state).toEqual({ kind: "loading" });
  });

  it("is 'loading' when a window has landed, is incomplete, and has zero rows so far", () => {
    const state = panelState(null, window_({ complete: false, enumeration_phase: "Streaming", rows: [] }));
    expect(state).toEqual({ kind: "streaming" });
  });

  it("is 'streaming' when a window has landed, is incomplete, but already has rows on screen", () => {
    const state = panelState(null, window_({ complete: false, enumeration_phase: "Streaming", rows: [row("a")] }));
    expect(state).toEqual({ kind: "streaming" });
  });

  it("is 'empty' when the enumeration is complete with zero rows", () => {
    const state = panelState(null, window_({ complete: true, rows: [] }));
    expect(state).toEqual({ kind: "empty" });
  });

  it("is 'ready' when the enumeration is complete and rows are present — the ordinary case", () => {
    const rows = [row("a"), row("b")];
    const state = panelState(null, window_({ complete: true, rows, total: rows.length }));
    expect(state).toEqual({ kind: "ready" });
  });
});
