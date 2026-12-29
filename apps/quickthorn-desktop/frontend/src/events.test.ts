import { describe, expect, it } from "vitest";

import {
  affectedFindSession,
  affectedJob,
  affectedLocationsGeneration,
  affectedRecoveryGeneration,
  affectedTab,
  isJobUpdated,
  routeCoreEvent,
} from "./events";
import type { Event as CoreEvent } from "./generated/api";

describe("reading an invalidation event", () => {
  it("names the tab for an update", () => {
    const event: CoreEvent = {
      ListingUpdated: { pane: "left", tab: 7, generation: 3, total: 42 },
    };
    expect(affectedTab(event)).toBe(7);
  });

  it("names the tab for an invalidation", () => {
    const event: CoreEvent = { ListingInvalidated: { pane: "right", tab: 9 } };
    expect(affectedTab(event)).toBe(9);
  });

  /**
   * Both variants must be handled. If a third is ever added, this fails to
   * compile rather than silently ignoring it at runtime — which for an
   * invalidation event would present as a panel that stops refreshing under
   * one particular kind of change, the hardest sort of bug to notice.
   */
  it("handles every variant the wire defines", () => {
    const variants: CoreEvent[] = [
      { ListingUpdated: { pane: "left", tab: 0, generation: 1, total: 0 } },
      { ListingInvalidated: { pane: "left", tab: 0 } },
      { JobUpdated: { job: 3, generation: 9 } },
      { LocationsChanged: { generation: 4 } },
      { ConnectionAttemptsChanged: { generation: 5 } },
      { RecoveryChanged: { generation: 6 } },
    ];
    expect(variants.map(affectedTab)).toEqual([0, 0, null, null, null, null]);
  });
});

describe("a job event is not a listing event", () => {
  // The wire gained `JobUpdated` when the operation queue landed, and this
  // narrowing stopped compiling — which is the drift trap working (ADR-0018).
  // What it must not do is start refetching a tab because *something*
  // happened: a job event names no tab, and answering it by re-querying one
  // would be a guess.
  it("concerns no tab", () => {
    expect(affectedTab({ JobUpdated: { job: 3, generation: 9 } })).toBeNull();
  });

  it("does not reach a listing subscriber", () => {
    const seen: number[] = [];
    const forward = (event: Parameters<typeof affectedTab>[0]) => {
      const tab = affectedTab(event);
      if (tab !== null) seen.push(tab);
    };

    forward({ ListingUpdated: { pane: "left", tab: 1, generation: 1, total: 4 } });
    forward({ JobUpdated: { job: 3, generation: 9 } });
    forward({ ListingInvalidated: { pane: "right", tab: 2 } });

    expect(seen).toEqual([1, 2]);
  });
});

describe("a job event invalidates job queries", () => {
  it("recognises JobUpdated", () => {
    expect(isJobUpdated({ JobUpdated: { job: 3, generation: 9 } })).toBe(true);
    expect(isJobUpdated({ ListingInvalidated: { pane: "left", tab: 0 } })).toBe(false);
  });

  it("names the job, not a tab", () => {
    expect(affectedJob({ JobUpdated: { job: 3, generation: 9 } })).toBe(3);
    expect(affectedJob({ ListingUpdated: { pane: "left", tab: 7, generation: 1, total: 0 } })).toBeNull();
  });

  it("routes JobUpdated to the job path and listings to the listing path", () => {
    const listings: number[] = [];
    const jobs: number[] = [];

    const events: CoreEvent[] = [
      { ListingUpdated: { pane: "left", tab: 1, generation: 1, total: 4 } },
      { JobUpdated: { job: 3, generation: 9 } },
      { ListingInvalidated: { pane: "right", tab: 2 } },
      { JobUpdated: { job: 8, generation: 2 } },
    ];
    for (const event of events) {
      routeCoreEvent(event, {
        onListing: (tab) => listings.push(tab),
        onJob: (job) => jobs.push(job),
        onLocations: () => undefined,
      });
    }

    expect(listings).toEqual([1, 2]);
    expect(jobs).toEqual([3, 8]);
  });

  it("does not invalidate listings solely from JobUpdated", () => {
    const listings: number[] = [];
    const jobs: number[] = [];

    routeCoreEvent({ JobUpdated: { job: 11, generation: 4 } }, {
      onListing: (tab) => listings.push(tab),
      onJob: (job) => jobs.push(job),
      onLocations: () => undefined,
    });

    expect(jobs).toEqual([11]);
    expect(listings).toEqual([]);
  });
});

describe("a locations event invalidates only the cached locations query", () => {
  it("carries only the generation address", () => {
    expect(affectedLocationsGeneration({ LocationsChanged: { generation: 12 } })).toBe(12);
    expect(affectedLocationsGeneration({ JobUpdated: { job: 3, generation: 9 } })).toBeNull();
  });

  it("routes LocationsChanged separately from listings and jobs", () => {
    const listings: number[] = [];
    const jobs: number[] = [];
    const locations: number[] = [];

    routeCoreEvent({ LocationsChanged: { generation: 12 } }, {
      onListing: (tab) => listings.push(tab),
      onJob: (job) => jobs.push(job),
      onLocations: (generation) => locations.push(generation),
    });

    expect(locations).toEqual([12]);
    expect(listings).toEqual([]);
    expect(jobs).toEqual([]);
  });
});

describe("a connection-attempts event reaches no desktop consumer yet", () => {
  /**
   * Group 4 of workspace-network-connections adds the attempt registry to the
   * wire; the desktop attempt view is group-5 scope. Until it exists this
   * event must not be mistaken for a listing, job, or locations change — the
   * failure mode would be a panel refetching on unrelated connection work.
   */
  it("routes to no listing, job, or locations path", () => {
    const listings: number[] = [];
    const jobs: number[] = [];
    const locations: number[] = [];

    routeCoreEvent({ ConnectionAttemptsChanged: { generation: 7 } }, {
      onListing: (tab) => listings.push(tab),
      onJob: (job) => jobs.push(job),
      onLocations: (generation) => locations.push(generation),
    });

    expect(listings).toEqual([]);
    expect(jobs).toEqual([]);
    expect(locations).toEqual([]);
  });
});

describe("a recovery event invalidates the recovery snapshots", () => {
  it("carries only the generation address", () => {
    expect(affectedRecoveryGeneration({ RecoveryChanged: { generation: 12 } })).toBe(12);
    expect(affectedRecoveryGeneration({ LocationsChanged: { generation: 12 } })).toBeNull();
  });

  it("routes RecoveryChanged to the recovery path and nowhere else", () => {
    const listings: number[] = [];
    const jobs: number[] = [];
    const locations: number[] = [];
    const recoveries: number[] = [];

    routeCoreEvent({ RecoveryChanged: { generation: 12 } }, {
      onListing: (tab) => listings.push(tab),
      onJob: (job) => jobs.push(job),
      onLocations: (generation) => locations.push(generation),
      onRecovery: (generation) => recoveries.push(generation),
    });

    expect(recoveries).toEqual([12]);
    expect(listings).toEqual([]);
    expect(jobs).toEqual([]);
    expect(locations).toEqual([]);
  });

  it("stays handled when no recovery consumer is registered", () => {
    // The shell surfaces consuming RecoveryChanged (task 5.1/5.2) mount after
    // the event listener exists; a consumer-less handler set must not turn
    // the event into an unhandled variant.
    expect(() =>
      routeCoreEvent({ RecoveryChanged: { generation: 3 } }, {
        onListing: () => undefined,
        onJob: () => undefined,
        onLocations: () => undefined,
      }),
    ).not.toThrow();
  });
});

it("routes a command dock invalidation to the addressed run", () => {
  const runs: [number, number][] = [];
  const unrelated: number[] = [];
  const event: CoreEvent = { CmdlineRunUpdated: { run: 71, generation: 13 } };

  routeCoreEvent(event, {
    onCmdlineRun: (run, generation) => runs.push([run, generation]),
    onListing: (tab) => unrelated.push(tab),
    onJob: (job) => unrelated.push(job),
    onLocations: (generation) => unrelated.push(generation),
  });

  expect(runs).toEqual([[71, 13]]);
  expect(unrelated).toEqual([]);
  expect(affectedTab(event)).toBeNull();
});

describe("enrichment invalidation", () => {
  it("names the tab so the pane re-reads its column cells and thumbnails", () => {
    const event: CoreEvent = { EnrichmentChanged: { tab: 4, generation: 2 } };
    expect(affectedTab(event)).toBe(4);
    const seen: number[] = [];
    routeCoreEvent(event, { onListing: (tab) => seen.push(tab), onJob: () => undefined, onLocations: () => undefined });
    expect(seen).toEqual([4]);
  });
});

describe("find invalidation", () => {
  it("carries only the session and generation address and routes to onFind", () => {
    const event: CoreEvent = { FindUpdated: { session: 19, generation: 4 } };
    expect(affectedFindSession(event)).toEqual({ session: 19, generation: 4 });
    expect(affectedTab(event)).toBeNull();
    expect(affectedJob(event)).toBeNull();
    const seen: [number, number][] = [];
    routeCoreEvent(event, {
      onListing: () => undefined,
      onJob: () => undefined,
      onLocations: () => undefined,
      onFind: (session, generation) => seen.push([session, generation]),
    });
    expect(seen).toEqual([[19, 4]]);
  });
});
