import { describe, expect, it } from "vitest";

import type { Observation } from "../generated/api";
import { preparingInto, routeDestination } from "./routeDestination";

function observation(partial: Partial<Observation> = {}): Observation {
  return {
    generation: 1,
    phase: "Transferring",
    route: { Transfer: { destination: "/Archive/Backup", sources: { count: 2, representative: "a.txt" } } },
    total: { Known: 200 },
    unit: "Bytes",
    timing: { elapsed: { KnownMs: 1000 }, eta_ms: null, rate_bytes_per_sec: null },
    file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 0, split_known: true },
    current_item: null,
    ...partial,
  };
}

describe("routeDestination — route is the destination, not the conflict target", () => {
  it("reads a Transfer destination from Observation.route", () => {
    const dest = "/Archive/Backup";
    const obs = observation({
      route: { Transfer: { destination: dest, sources: { count: 2, representative: "notes.txt" } } },
    });
    expect(routeDestination(obs)).toBe(dest);
  });

  it("does not use a parked_on-shaped conflict path even when that string is nearby", () => {
    const conflictTarget = "/conflict/notes.txt";
    const routeDest = "/Archive/Backup";
    const obs = observation({
      route: { Transfer: { destination: routeDest, sources: { count: 1, representative: conflictTarget } } },
    });
    expect(routeDestination(obs)).toBe(routeDest);
    expect(routeDestination(obs)).not.toBe(conflictTarget);
  });

  it("is the honest placeholder when Observation has not loaded", () => {
    expect(routeDestination(undefined)).toBe("—");
  });

  it("reads Rename.to rather than the source path", () => {
    const from = "/src/old.txt";
    const to = "/src/new.txt";
    expect(
      routeDestination(observation({ route: { Rename: { from, to } } })),
    ).toBe(to);
  });
});

describe("preparingInto — the target pane's preparing cue", () => {
  const into = (destination: string, count = 3) =>
    observation({ phase: "Preparing", route: { Transfer: { destination, sources: { count, representative: "a" } } } });

  it("names a preparing transfer into this folder only", () => {
    expect(preparingInto([undefined, into("/S/Test", 135311)], "/S/Test")).toBe(
      `Preparing ${(135311).toLocaleString()} incoming items…`,
    );
    expect(preparingInto([into("/S/Other")], "/S/Test")).toBeNull();
  });

  it("goes quiet once the transfer runs", () => {
    expect(preparingInto([{ ...into("/S/Test"), phase: "Transferring" }], "/S/Test")).toBeNull();
  });
});
