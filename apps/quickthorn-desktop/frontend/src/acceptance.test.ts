import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
const bridge = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => bridge);
import { runAcceptance, type Report } from "./acceptance";

beforeEach(() => {
  vi.useFakeTimers();
  bridge.invoke.mockReset();
  vi.stubGlobal("document", { documentElement: { getAttribute: () => null } });
  vi.stubGlobal("requestAnimationFrame", (frame: FrameRequestCallback) =>
    setTimeout(() => frame(performance.now()), 16));
});
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

describe("acceptance phase ordering", () => {
  it.each([0, 2])("starts its writer only after all idle queries and counts only %i later events", async (laterEvents) => {
    const offsets: number[] = [];
    const order: string[] = [];
    let events = 7; // Startup invalidations must not satisfy event-phase proof.
    let report: Report | undefined;
    bridge.invoke.mockImplementation(async (command: string, args?: { report: Report }) => {
      if (command === "begin_acceptance_scroll") {
        order.push("writer");
        setTimeout(() => { events += laterEvents; }, 16);
      }
      if (command === "report_acceptance") report = args?.report;
    });
    const run = runAcceptance({
      scroller: () => ({ scrollHeight: 90000, clientHeight: 800, scrollTop: 0 }) as HTMLElement,
      renderedRows: () => 120,
      total: () => 5000,
      eventsReceived: () => events,
      roundtrips: () => [],
      timeOneQuery: async offset => { offsets.push(offset); order.push("query"); return 2; },
    });
    await vi.advanceTimersByTimeAsync(399);
    expect(offsets).toEqual([]);
    expect(bridge.invoke).not.toHaveBeenCalled();
    await vi.runAllTimersAsync();
    await run;
    expect(offsets).toEqual(Array.from({ length: 60 }, (_, i) => i * 37));
    expect.soft(order).toEqual([...offsets.map(() => "query"), "writer"]);
    expect(report?.roundtrip_ms).toEqual(offsets.map(() => 2));
    expect(report?.frame_ms).toHaveLength(600);
    expect.soft(report?.events_received).toBe(laterEvents);
  });
});
