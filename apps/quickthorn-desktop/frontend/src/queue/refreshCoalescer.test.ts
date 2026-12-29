import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { createJobRefreshCoalescer } from "./refreshCoalescer";

describe("createJobRefreshCoalescer", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  // Regression: a 135k-file copy refreshed the queue once per JobUpdated,
  // thousands of times a second, and Pause/Cancel queued behind it.
  it("collapses a burst into one immediate and one trailing refresh", async () => {
    const calls: number[][] = [];
    const invalidate = createJobRefreshCoalescer(async (jobs) => {
      calls.push(jobs);
    }, 100);

    invalidate(1);
    for (let i = 0; i < 1000; i += 1) invalidate(1);
    invalidate(2);
    await vi.advanceTimersByTimeAsync(0);
    expect(calls).toEqual([[1]]);

    await vi.advanceTimersByTimeAsync(100);
    expect(calls).toEqual([[1], [1, 2]]);

    await vi.advanceTimersByTimeAsync(1000);
    expect(calls).toHaveLength(2);
  });

  it("keeps the gap when events trickle in slower than a refresh completes", async () => {
    const calls: number[][] = [];
    const invalidate = createJobRefreshCoalescer(async (jobs) => {
      calls.push(jobs);
    }, 100);

    for (let t = 0; t < 1000; t += 5) {
      invalidate(3);
      await vi.advanceTimersByTimeAsync(5);
    }
    await vi.advanceTimersByTimeAsync(200);
    expect(calls.length).toBeLessThanOrEqual(11);
    expect(calls.length).toBeGreaterThanOrEqual(10);
  });

  it("refreshes again after a failed refresh when invalidated", async () => {
    let fail = true;
    const calls: number[][] = [];
    const invalidate = createJobRefreshCoalescer(async (jobs) => {
      calls.push(jobs);
      if (fail) throw new Error("engine absent");
    }, 100);

    invalidate(7);
    await vi.advanceTimersByTimeAsync(0);
    fail = false;
    invalidate(7);
    await vi.advanceTimersByTimeAsync(100);
    expect(calls).toEqual([[7], [7]]);
  });

  it("refreshes immediately with zero gap while still coalescing in-flight bursts", async () => {
    const calls: number[][] = [];
    let release!: () => void;
    const invalidate = createJobRefreshCoalescer(async (jobs) => {
      calls.push(jobs);
      if (calls.length === 1) {
        await new Promise<void>((resolve) => {
          release = resolve;
        });
      }
    }, 0);

    invalidate(1);
    expect(calls).toEqual([[1]]);
    invalidate(1);
    invalidate(2);
    expect(calls).toHaveLength(1);
    release();
    await Promise.resolve();
    await Promise.resolve();
    expect(calls).toEqual([[1], [1, 2]]);
  });
});
