import { describe, expect, it } from "vitest";

import type {
  FileOutcomeWindow,
  JobErrorWindow,
  JobInfo,
  Observation,
  Query,
  QueryResult,
  QueueSummary,
} from "../generated/api";
import { createQueueStore } from "./store";

function jobInfo(id: number, state: JobInfo["state"] = "Running"): JobInfo {
  return {
    id,
    verb: "copy",
    state,
    progress: { items_done: 1, items_total: 4, bytes_done: 10, bytes_total: 40 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
  };
}

function observation(partial: Partial<Observation> = {}): Observation {
  return {
    generation: 1,
    phase: "Transferring",
    route: { Transfer: { destination: "temp", sources: { count: 1, representative: "a.mp4" } } },
    total: { Known: 100 },
    unit: "Bytes",
    timing: { elapsed: { KnownMs: 1000 }, eta_ms: 4000, rate_bytes_per_sec: 1_000_000 },
    file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 1, split_known: true },
    current_item: null,
    ...partial,
  };
}

function filePage(partial: Partial<FileOutcomeWindow> = {}): FileOutcomeWindow {
  return {
    rows: [{ Settled: { path: "/a.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
    total: 4,
    retained_from: 1,
    generation: 1,
    ...partial,
  };
}

function summary(partial: Partial<QueueSummary> = {}): QueueSummary {
  return {
    counts: {
      queued: 0,
      running: 1,
      paused: 0,
      awaiting_decision: 0,
      completed: 0,
      completed_with_errors: 0,
      failed: 0,
      cancelled: 0,
    },
    active_total: 1,
    history_total: 0,
    featured: [7],
    unreviewed_issue_total: 0,
    order_generation: 3,
    ...partial,
  };
}

function namesPaneOrTab(q: Query): boolean {
  return typeof q === "object" && q !== null && ("ListWindow" in q || "PaneChrome" in q || "ExportFiles" in q);
}

function coreJobResult(q: Query, info: JobInfo): QueryResult | undefined {
  if (q === "Jobs") return { Jobs: [info] };
  if (q === "Undo") return { Undo: { state: "Empty", disabled_reason: "Nothing to undo" } };
  if (typeof q === "object" && "Job" in q) return { Job: info };
  return undefined;
}

async function waitUntil(predicate: () => boolean): Promise<void> {
  for (let attempt = 0; attempt < 50; attempt++) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
  throw new Error("timed out waiting for query to start");
}

describe("createQueueStore — Details refresh honesty", () => {
  it("onJobUpdated for the open Details job refreshes TransferDetail, loaded FileOutcomeWindow, and loaded JobErrors", async () => {
    const inspected = jobInfo(7);
    const firstObs = observation({
      generation: 1,
      current_item: { path: "/first.bin", total: "Unknown", transferred: "Unknown" },
    });
    const recoveredObs = observation({
      generation: 4,
      current_item: { path: "/recovered.bin", total: "Unknown", transferred: "Unknown" },
      timing: { elapsed: { KnownMs: 2000 }, eta_ms: null, rate_bytes_per_sec: null },
    });
    const firstFiles = filePage({
      rows: [{ Settled: { path: "/first.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      generation: 1,
    });
    const recoveredFiles = filePage({
      rows: [{ Settled: { path: "/recovered.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }, "Expired"],
      generation: 4,
      total: firstFiles.total,
    });
    const firstErrors: JobErrorWindow = { errors: [{ path: "/old", reason: "stale" }], total: 1 };
    const recoveredErrors: JobErrorWindow = { errors: [{ path: "/new", reason: "denied" }], total: 2 };

    let obs = firstObs;
    let files = firstFiles;
    let errors = firstErrors;
    const asked: Query[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        asked.push(q);
        const core = coreJobResult(q, inspected);
        if (core) return core;
        if (typeof q === "object" && "TransferDetail" in q) return { TransferDetail: obs };
        if (typeof q === "object" && "FileOutcomeWindow" in q) return { FileOutcomeWindow: files };
        if (typeof q === "object" && "JobErrors" in q) return { JobErrors: errors };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.openDetails(inspected.id);
    const loadedFiles = await store.refreshFileOutcomeWindow(inspected.id, 0, firstFiles.rows.length);
    await store.refreshJobErrors(inspected.id);
    expect(loadedFiles.rows).toEqual(firstFiles.rows);
    expect(store.fileOutcomeWindow(inspected.id)()?.generation).toBe(firstFiles.generation);
    expect(store.jobErrors(inspected.id)()).toEqual(firstErrors);
    expect(store.transferDetail(inspected.id)()?.timing.rate_bytes_per_sec).toBe(
      firstObs.timing.rate_bytes_per_sec,
    );

    obs = recoveredObs;
    files = recoveredFiles;
    errors = recoveredErrors;
    asked.length = 0;
    await store.onJobUpdated(inspected.id);

    expect(store.detailsJobId()).toBe(inspected.id);
    expect(store.transferDetail(inspected.id)()).toEqual(recoveredObs);
    expect(store.transferDetail(inspected.id)()?.timing.rate_bytes_per_sec).toBeNull();
    expect(store.transferDetail(inspected.id)()?.timing.rate_bytes_per_sec).not.toBe(
      firstObs.timing.rate_bytes_per_sec,
    );
    expect(store.fileOutcomeWindow(inspected.id)()).toEqual(recoveredFiles);
    expect(store.jobErrors(inspected.id)()).toEqual(recoveredErrors);

    const kinds = asked.map((q) =>
      typeof q === "object" && q !== null
        ? "TransferDetail" in q
          ? "TransferDetail"
          : "FileOutcomeWindow" in q
            ? "FileOutcomeWindow"
            : "JobErrors" in q
              ? "JobErrors"
              : Object.keys(q)[0]
        : q,
    );
    expect(kinds).toContain("TransferDetail");
    expect(kinds).toContain("FileOutcomeWindow");
    expect(kinds).toContain("JobErrors");
    expect(asked.some(namesPaneOrTab)).toBe(false);
  });

  it("a later onJobUpdated recovers a missed generation without listing queries", async () => {
    const inspected = jobInfo(11);
    const missed = observation({
      generation: 8,
      current_item: { path: "/after-reconnect.bin", total: "Unknown", transferred: "Unknown" },
    });
    let obs = observation({
      generation: 1,
      current_item: { path: "/before.bin", total: "Unknown", transferred: "Unknown" },
    });
    const asked: Query[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        asked.push(q);
        const core = coreJobResult(q, inspected);
        if (core) return core;
        if (typeof q === "object" && "TransferDetail" in q) return { TransferDetail: obs };
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.openDetails(inspected.id);
    expect(store.transferDetail(inspected.id)()?.generation).toBe(1);
    obs = missed;
    asked.length = 0;
    await store.onJobUpdated(inspected.id);

    expect(store.transferDetail(inspected.id)()).toEqual(missed);
    expect(store.transferDetail(inspected.id)()?.generation).toBe(missed.generation);
    expect(asked.some(namesPaneOrTab)).toBe(false);
  });

  it("closeDetails drops FileOutcomeWindow and a late TransferDetail / FileOutcomeWindow does not write", async () => {
    const inspected = jobInfo(7);
    const initial = observation({
      generation: 1,
      current_item: { path: "/keep.bin", total: "Unknown", transferred: "Unknown" },
    });
    const lateObs = observation({
      generation: 99,
      current_item: { path: "/late.bin", total: "Unknown", transferred: "Unknown" },
    });
    const initialFiles = filePage({
      rows: [{ Settled: { path: "/keep.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      generation: 1,
    });
    const lateFiles = filePage({
      rows: [{ Settled: { path: "/late.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      generation: 99,
    });

    let release: (() => void) | undefined;
    const hang = new Promise<void>((resolve) => {
      release = resolve;
    });
    let detailFetches = 0;
    let fileFetches = 0;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        const core = coreJobResult(q, inspected);
        if (core) return core;
        if (typeof q === "object" && "TransferDetail" in q) {
          detailFetches += 1;
          if (detailFetches === 1) return { TransferDetail: initial };
          await hang;
          return { TransferDetail: lateObs };
        }
        if (typeof q === "object" && "FileOutcomeWindow" in q) {
          fileFetches += 1;
          if (fileFetches === 1) return { FileOutcomeWindow: initialFiles };
          await hang;
          return { FileOutcomeWindow: lateFiles };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.openDetails(inspected.id);
    await store.refreshFileOutcomeWindow(inspected.id, 0, initialFiles.rows.length);
    expect(store.fileOutcomeWindow(inspected.id)()).toEqual(initialFiles);

    const lateDetail = store.refreshTransferDetail(inspected.id);
    const lateWindow = store.refreshFileOutcomeWindow(inspected.id, 0, initialFiles.rows.length);
    await waitUntil(() => detailFetches >= 2 && fileFetches >= 2);

    store.closeDetails();
    expect(store.detailsJobId()).toBeUndefined();
    expect(store.fileOutcomeWindow(inspected.id)()).toBeUndefined();

    release?.();
    await lateDetail;
    await lateWindow;

    expect(store.transferDetail(inspected.id)()).toEqual(initial);
    expect(store.transferDetail(inspected.id)()).not.toEqual(lateObs);
    expect(store.fileOutcomeWindow(inspected.id)()).toBeUndefined();
  });

  it("opening Details for job B while job A's fetch is in flight does not leave A's snapshot under B's id", async () => {
    const obsA = observation({
      generation: 1,
      current_item: { path: "/job-a.bin", total: "Unknown", transferred: "Unknown" },
    });
    const obsB = observation({
      generation: 2,
      current_item: { path: "/job-b.bin", total: "Unknown", transferred: "Unknown" },
    });
    let releaseA: (() => void) | undefined;
    const hangA = new Promise<void>((resolve) => {
      releaseA = resolve;
    });
    let aStarted = false;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        if (typeof q === "object" && "TransferDetail" in q) {
          if (q.TransferDetail.job === 7) {
            aStarted = true;
            await hangA;
            return { TransferDetail: obsA };
          }
          if (q.TransferDetail.job === 8) return { TransferDetail: obsB };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    const openingA = store.openDetails(7);
    await waitUntil(() => aStarted);
    await store.openDetails(8);

    expect(store.detailsJobId()).toBe(8);
    expect(store.transferDetail(8)()).toEqual(obsB);
    expect(store.transferDetail(8)()).not.toEqual(obsA);

    releaseA?.();
    await openingA;

    expect(store.detailsJobId()).toBe(8);
    expect(store.transferDetail(8)()).toEqual(obsB);
    expect(store.transferDetail(8)()?.current_item).toEqual(obsB.current_item);
  });

  it("two onJobUpdated calls before the first TransferDetail settles produce one extra fetch, not overlapping writes", async () => {
    const inspected = jobInfo(7);
    const first = observation({
      generation: 1,
      current_item: { path: "/open.bin", total: "Unknown", transferred: "Unknown" },
    });
    const refresh = observation({
      generation: 2,
      current_item: { path: "/refresh.bin", total: "Unknown", transferred: "Unknown" },
    });
    const extra = observation({
      generation: 3,
      current_item: { path: "/extra.bin", total: "Unknown", transferred: "Unknown" },
    });
    const pending: Array<() => void> = [];
    let inFlight = 0;
    let maxOverlap = 0;
    let detailFetches = 0;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        const core = coreJobResult(q, inspected);
        if (core) return core;
        if (typeof q === "object" && "TransferDetail" in q) {
          detailFetches += 1;
          if (detailFetches === 1) return { TransferDetail: first };
          inFlight += 1;
          maxOverlap = Math.max(maxOverlap, inFlight);
          await new Promise<void>((resolve) => pending.push(resolve));
          inFlight -= 1;
          return { TransferDetail: detailFetches === 2 ? refresh : extra };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.openDetails(inspected.id);
    expect(detailFetches).toBe(1);

    const firstUpdate = store.onJobUpdated(inspected.id);
    const secondUpdate = store.onJobUpdated(inspected.id);
    await waitUntil(() => pending.length >= 1);

    expect(detailFetches).toBe(2);
    expect(maxOverlap).toBe(1);

    pending[0]?.();
    await firstUpdate;
    await secondUpdate;
    await waitUntil(() => pending.length >= 2);
    pending[1]?.();
    await waitUntil(() => store.transferDetail(inspected.id)()?.generation === extra.generation);

    expect(detailFetches).toBe(3);
    expect(maxOverlap).toBe(1);
    expect(store.transferDetail(inspected.id)()).toEqual(extra);
  });

  it("two onJobUpdated calls before the first FileOutcomeWindow settles produce one extra fetch, not overlapping writes", async () => {
    const inspected = jobInfo(7);
    const first = filePage({
      rows: [{ Settled: { path: "/open.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
    });
    const refresh = filePage({
      rows: [{ Settled: { path: "/refresh.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      generation: first.generation + 1,
      total: first.total,
    });
    const extra = filePage({
      rows: [{ Settled: { path: "/extra.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      generation: refresh.generation + 1,
      total: first.total,
    });
    const pending: Array<() => void> = [];
    let inFlight = 0;
    let maxOverlap = 0;
    let fileFetches = 0;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        const core = coreJobResult(q, inspected);
        if (core) return core;
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: observation() };
        }
        if (typeof q === "object" && "FileOutcomeWindow" in q) {
          fileFetches += 1;
          if (fileFetches === 1) return { FileOutcomeWindow: first };
          inFlight += 1;
          maxOverlap = Math.max(maxOverlap, inFlight);
          await new Promise<void>((resolve) => pending.push(resolve));
          inFlight -= 1;
          return { FileOutcomeWindow: fileFetches === 2 ? refresh : extra };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.openDetails(inspected.id);
    await store.refreshFileOutcomeWindow(inspected.id, 0, first.rows.length);
    expect(fileFetches).toBe(1);

    const firstUpdate = store.onJobUpdated(inspected.id);
    const secondUpdate = store.onJobUpdated(inspected.id);
    await waitUntil(() => pending.length >= 1);

    expect(fileFetches).toBe(2);
    expect(maxOverlap).toBe(1);

    pending[0]?.();
    await firstUpdate;
    await secondUpdate;
    await waitUntil(() => pending.length >= 2);
    pending[1]?.();
    await waitUntil(() => store.fileOutcomeWindow(inspected.id)()?.generation === extra.generation);

    expect(fileFetches).toBe(3);
    expect(maxOverlap).toBe(1);
    expect(store.fileOutcomeWindow(inspected.id)()).toEqual(extra);
  });

  it("overlapping FileOutcomeWindow refreshes cannot apply an older generation last", async () => {
    const inspected = jobInfo(7);
    const first = filePage({
      rows: [{ Settled: { path: "/open.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
    });
    const newer = filePage({
      rows: [{ Settled: { path: "/newer.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      generation: first.generation + 4,
      total: first.total,
    });
    const older = filePage({
      rows: [{ Settled: { path: "/older.jpg", result: "Succeeded", transferred: { Known: 10 }, total: { Known: 10 } } }],
      generation: first.generation + 1,
      total: first.total,
    });
    expect(older.generation).toBeLessThan(newer.generation);
    const pending: Array<() => void> = [];
    let fileFetches = 0;
    let hungFinished = 0;
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        const core = coreJobResult(q, inspected);
        if (core) return core;
        if (typeof q === "object" && "TransferDetail" in q) {
          return { TransferDetail: observation() };
        }
        if (typeof q === "object" && "FileOutcomeWindow" in q) {
          const n = (fileFetches += 1);
          if (n === 1) return { FileOutcomeWindow: first };
          await new Promise<void>((resolve) => pending.push(resolve));
          hungFinished += 1;
          return { FileOutcomeWindow: n === 2 ? newer : older };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.openDetails(inspected.id);
    await store.refreshFileOutcomeWindow(inspected.id, 0, first.rows.length);

    const firstUpdate = store.onJobUpdated(inspected.id);
    const secondUpdate = store.onJobUpdated(inspected.id);
    await waitUntil(() => pending.length >= 1);

    pending[0]?.();
    await firstUpdate;
    await waitUntil(() => store.fileOutcomeWindow(inspected.id)()?.generation === newer.generation);
    await waitUntil(() => pending.length >= 2);
    pending[1]?.();
    await secondUpdate;
    await waitUntil(() => hungFinished >= 2);

    expect(store.fileOutcomeWindow(inspected.id)()).toEqual(newer);
    expect(store.fileOutcomeWindow(inspected.id)()).not.toEqual(older);
    expect(store.fileOutcomeWindow(inspected.id)()?.generation).toBe(newer.generation);
  });

  it("after closeDetails, a details-only TransferDetail cache is not refreshed when the drawer is open", async () => {
    const featured = jobInfo(7);
    const extraId = 99;
    const asked: Query[] = [];
    const store = createQueueStore({
      query: async (q: Query): Promise<QueryResult> => {
        asked.push(q);
        if (q === "QueueSummary") return { QueueSummary: summary({ featured: [featured.id] }) };
        const core = coreJobResult(q, featured);
        if (core) return core;
        if (typeof q === "object" && "TransferDetail" in q) {
          return {
            TransferDetail: observation({
              generation: q.TransferDetail.job,
              current_item: {
                path: `/job-${q.TransferDetail.job}.bin`,
                total: "Unknown",
                transferred: "Unknown",
              },
            }),
          };
        }
        throw new Error(`unexpected ${JSON.stringify(q)}`);
      },
    });

    await store.refreshQueueSummary();
    await store.openDetails(extraId);
    store.closeDetails();
    store.openPanel();
    asked.length = 0;
    await store.onJobUpdated(featured.id);

    const detailJobs = asked
      .filter((q): q is { TransferDetail: { job: number } } => typeof q === "object" && q !== null && "TransferDetail" in q)
      .map((q) => q.TransferDetail.job);
    expect(detailJobs).not.toContain(extraId);
    expect(asked.some(namesPaneOrTab)).toBe(false);
  });
});
