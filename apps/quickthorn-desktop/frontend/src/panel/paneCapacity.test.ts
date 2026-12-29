import { describe, expect, it } from "vitest";
import { paneCapacityPresentation, runPaneCapacityHydration } from "./paneCapacity";

const GIB = 1024 ** 3;

describe("paneCapacityPresentation", () => {
  it("formats free-of-total copy for wide and narrow panes", () => {
    const total = 200 * GIB;
    const available = 75 * GIB;

    expect(paneCapacityPresentation({ total_bytes: total, available_bytes: available })).toEqual({
      state: "known",
      level: "normal",
      totalBytes: total,
      availableBytes: available,
      usedBytes: total - available,
      usedRatio: (total - available) / total,
      usedCopy: "125 GB used",
      freeCopy: "75 GB free",
      totalCopy: "200 GB",
      wideCopy: "75 GB free of 200 GB",
      narrowCopy: "75 GB free",
      meterText: "125 GB used, 75 GB free, 200 GB total",
    });
  });

  it("classifies low and critical free-space thresholds without flagging healthy small drives", () => {
    expect(
      paneCapacityPresentation({ total_bytes: 320 * GIB, available_bytes: 15 * GIB }).level,
    ).toBe("critical");
    expect(
      paneCapacityPresentation({ total_bytes: 129 * GIB, available_bytes: 13 * GIB }).level,
    ).toBe("low");
    expect(
      paneCapacityPresentation({ total_bytes: 100 * GIB, available_bytes: 8 * GIB }).level,
    ).toBe("low");
    expect(
      paneCapacityPresentation({ total_bytes: 100 * GIB, available_bytes: 1 * GIB }).level,
    ).toBe("critical");
    expect(
      paneCapacityPresentation({ total_bytes: 8 * GIB, available_bytes: 6 * GIB }).level,
    ).toBe("normal");
  });

  it("clamps used space without clamping the raw free value", () => {
    const total = 8 * GIB;
    const available = total + 2 * GIB;

    expect(paneCapacityPresentation({ total_bytes: total, available_bytes: available })).toMatchObject({
      usedBytes: 0,
      availableBytes: available,
      usedRatio: 0,
      usedCopy: "0 B used",
      freeCopy: "10 GB free",
      totalCopy: "8.0 GB",
      wideCopy: "10 GB free of 8.0 GB",
      narrowCopy: "10 GB free",
    });
  });

  it("keeps a known zero pair truthful without a determinate meter", () => {
    expect(paneCapacityPresentation({ total_bytes: 0, available_bytes: 0 })).toEqual({
      state: "known",
      level: "normal",
      totalBytes: 0,
      availableBytes: 0,
      usedBytes: 0,
      usedRatio: null,
      usedCopy: "0 B used",
      freeCopy: "0 B free",
      totalCopy: "0 B",
      wideCopy: "0 B free of 0 B",
      narrowCopy: "0 B free",
      meterText: null,
    });
  });

  it("reports unavailable capacity without fabricating values", () => {
    expect(paneCapacityPresentation(null)).toEqual({
      state: "unavailable",
      level: "normal",
      totalBytes: null,
      availableBytes: null,
      usedBytes: null,
      usedRatio: null,
      usedCopy: null,
      freeCopy: null,
      totalCopy: null,
      wideCopy: "Space unavailable",
      narrowCopy: "Space unavailable",
      meterText: null,
    });
  });

  it("distinguishes pending space from settled unavailable space while known capacity wins", () => {
    expect(paneCapacityPresentation(null, true)).toMatchObject({
      state: "pending",
      wideCopy: "Checking space…",
      narrowCopy: "Checking space…",
      usedRatio: null,
    });
    expect(paneCapacityPresentation(null, false)).toMatchObject({
      state: "unavailable",
      wideCopy: "Space unavailable",
      narrowCopy: "Space unavailable",
      usedRatio: null,
    });
    expect(
      paneCapacityPresentation({ total_bytes: 200 * GIB, available_bytes: 75 * GIB }, true),
    ).toMatchObject({ state: "known", freeCopy: "75 GB free" });
  });

  it("settles once after successful startup hydration", async () => {
    let resolveHydration: (() => void) | undefined;
    const hydration = new Promise<void>((resolve) => {
      resolveHydration = resolve;
    });
    const events: string[] = [];

    const run = runPaneCapacityHydration({
      hydrate: () => {
        events.push("hydrate");
        return hydration;
      },
      settle: () => events.push("settle"),
      reportFailure: () => events.push("report"),
    });

    expect(events).toEqual(["hydrate"]);
    resolveHydration!();
    await run;
    expect(events).toEqual(["hydrate", "settle"]);
  });

  it("reports a rejected startup hydration and still settles once", async () => {
    const failure = new Error("worker unavailable");
    const events: unknown[] = [];

    await runPaneCapacityHydration({
      hydrate: () => Promise.reject(failure),
      settle: () => events.push("settle"),
      reportFailure: (error) => events.push(error),
    });

    expect(events).toEqual([failure, "settle"]);
  });
});
