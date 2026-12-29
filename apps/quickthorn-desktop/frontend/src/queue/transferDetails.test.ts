import { describe, expect, it } from "vitest";

import type { JobInfo, JobState, Observation } from "../generated/api";
import { formatBytes } from "../panel/format";
import {
  copyDisplayedPath,
  currentFilePercent,
  detailsPresentation,
  overallPercent,
} from "./transferDetails";

function job(state: JobState = "Running", extras: Partial<JobInfo> = {}): JobInfo {
  return {
    id: 7,
    verb: "copy",
    state,
    progress: {
      items_done: 99,
      items_total: 4,
      bytes_done: 640_000_000,
      bytes_total: 1_000_000_000,
    },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    ...extras,
  };
}

function observation(partial: Partial<Observation> = {}): Observation {
  return {
    generation: 1,
    phase: "Transferring",
    route: {
      Transfer: {
        destination: "/home/irena/temp",
        sources: { count: 4, representative: "/Movies/Comedies" },
      },
    },
    total: { Known: 1_000_000_000 },
    unit: "Bytes",
    timing: { elapsed: { KnownMs: 32_000 }, eta_ms: 18_000, rate_bytes_per_sec: 20_000_000 },
    file_outcomes: { succeeded: 1, skipped: 0, failed: 0, pending: 3, split_known: true },
    current_item: {
      path: "/Movies/Comedies/sample-movie.mp4",
      total: { Known: 800_000_000 },
      transferred: { Known: 440_000_000 },
    },
    ...partial,
  };
}

describe("phase 3 small-file work", () => {
  it("does not label a skipped move or delete as copied work", () => {
    const obs = observation({ file_outcomes: { succeeded: 2, skipped: 1, failed: 0, pending: 0, split_known: true } });
    expect(detailsPresentation(job("CompletedWithErrors", { verb: "move", skipped: 1 }), obs).outcomeCounts).toBe("2 moved · 1 skipped · 0 failed");
    expect(detailsPresentation(job("CompletedWithErrors", { verb: "delete", skipped: 1 }), obs).outcomeCounts).toBe("2 succeeded · 1 skipped · 0 failed");
  });
  it("never gives a folder-only transfer a file percentage", () => {
    const folders = job("Completed", { progress: { items_done: 2, items_total: 2, bytes_done: 0, bytes_total: 0 } });
    const obs = observation({ phase: "Settled", unit: "Items", total: { Known: 2 }, current_item: null,
      file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 0, split_known: true },
    });
    const view = detailsPresentation(folders, obs);
    expect(view.currentFile.kind).toBe("omitted");
    expect(view.currentFile.percent).toBeUndefined();
  });

  it("shows measured file rate and ETA for empty files without a byte rate", () => {
    const running = job("Running", { progress: { items_done: 2, items_total: 100, bytes_done: 0, bytes_total: 0 } });
    const obs = observation({ unit: "Items", total: { Known: 100 },
      current_item: { path: "/dst/empty", total: { Known: 0 }, transferred: { Known: 0 } },
      file_outcomes: { succeeded: 2, skipped: 0, failed: 0, pending: 98, split_known: true },
      timing: { elapsed: { KnownMs: 500 }, rate_bytes_per_sec: null, rate_files_per_sec: 40, eta_ms: 2450 },
    });
    const view = detailsPresentation(running, obs);
    expect(view.speed).toBe("40 files/s");
    expect(view.currentFile.bytesText).toBe("2 of 100 files");
    expect(view.remaining).toBe("About 2 sec");
  });

  it("shows file progress and job-owned rates for short files", () => {
    // Two directory steps belong to item progress, not the file denominator.
    const running = job("Running", { progress: { items_done: 4, items_total: 102, bytes_done: 10_000, bytes_total: 500_000 } });
    const obs = observation({
      total: { Known: 500_000 },
      file_outcomes: { succeeded: 2, skipped: 0, failed: 0, pending: 98, split_known: true },
      current_item: { path: "/dst/small.txt", total: { Known: 5_000 }, transferred: { Known: 0 } },
      timing: { elapsed: { KnownMs: 500 }, rate_bytes_per_sec: 200_000, rate_files_per_sec: 40, eta_ms: 2450 },
    });
    const view = detailsPresentation(running, obs);
    expect(view.currentFile.label).toBe("Files processed");
    expect(view.currentFile.percent).toBe(2);
    expect(view.currentFile.bytesText).toBe("2 of 100 files");
    expect(view.speed).toBe(`${formatBytes(200_000)}/s · 40 files/s`);
  });

  it("includes skipped work without claiming it was copied", () => {
    const skipped = job("CompletedWithErrors", { skipped: 100, progress: { items_done: 100, items_total: 100, bytes_done: 0, bytes_total: 500_000, bytes_skipped: 500_000 } });
    const obs = observation({ total: { Known: 500_000 }, current_item: null });
    expect(overallPercent(skipped, obs)).toBe(100);
    const view = detailsPresentation(skipped, obs);
    expect(view.stateLabel).toBe("Finished · 100 skipped");
    expect(view.overall.bytesText).toContain("skipped");
  });
});

describe("overall vs current-file percent — two tracks, two numbers", () => {
  it("derives each percent from its own Observation fields, and they differ on a discriminating fixture", () => {
    const running = job();
    const obs = observation();
    const overallTotal = obs.total !== "Unknown" ? obs.total.Known : 0;
    const file = obs.current_item!;
    const fileTotal = file.total !== "Unknown" ? file.total.Known : 0;
    const fileDone = file.transferred !== "Unknown" ? file.transferred.Known : 0;

    const expectedOverall = Math.round((running.progress.bytes_done / overallTotal) * 100);
    const expectedCurrent = Math.round((fileDone / fileTotal) * 100);

    expect(expectedOverall).not.toBe(expectedCurrent);
    expect(overallPercent(running, obs)).toBe(expectedOverall);
    expect(currentFilePercent(obs)).toBe(expectedCurrent);
    expect(currentFilePercent(obs)).not.toBe(overallPercent(running, obs));
  });

  it("never substitutes items_done for overall byte percent", () => {
    const running = job("Running", {
      progress: { items_done: 3, items_total: 4, bytes_done: 250, bytes_total: 1000 },
    });
    const obs = observation({
      total: { Known: 1000 },
      current_item: { path: "/a.bin", total: { Known: 400 }, transferred: { Known: 100 } },
    });
    const fromBytes = Math.round((running.progress.bytes_done / 1000) * 100);
    const fromItems = Math.round((running.progress.items_done / running.progress.items_total) * 100);
    expect(fromBytes).not.toBe(fromItems);
    expect(overallPercent(running, obs)).toBe(fromBytes);
    expect(overallPercent(running, obs)).not.toBe(fromItems);
  });
});

describe("absent Observation fields — Unavailable / omit, never a guess", () => {
  it("omits From/To rather than inventing a placeholder path when Observation is missing", () => {
    const presented = detailsPresentation(job(), undefined);
    expect(presented.from).toBeUndefined();
    expect(presented.to).toBeUndefined();
    expect(presented.title).not.toMatch(/\/home\/|placeholder|unknown path/i);
  });

  it("falls back to the same '<verb> job <id>' text the band and drawer show when Observation is missing — one shared title, not a second copy", () => {
    const j = job();
    expect(detailsPresentation(j, undefined).title).toBe(`${j.verb} job ${j.id}`);
  });

  it("does not guess a byte rate when timing has none", () => {
    const obs = observation({
      timing: { elapsed: { KnownMs: 32_000 }, eta_ms: null, rate_bytes_per_sec: null },
    });
    const presented = detailsPresentation(job(), obs);
    expect(presented.speed).not.toMatch(/MB\/s|KB\/s|GB\/s|0 B\/s/);
    expect(presented.speed === undefined || presented.speed === "Calculating…").toBe(true);
  });

  it("renders elapsed Unavailable when the engine says so, never a fabricated 0 sec", () => {
    const obs = observation({
      timing: { elapsed: "Unavailable", eta_ms: null, rate_bytes_per_sec: null },
    });
    expect(detailsPresentation(job(), obs).elapsed).toBe("Unavailable");
  });

  it("omits the current-file name when current_item is absent — no placeholder filename", () => {
    const presented = detailsPresentation(job(), observation({ current_item: null }));
    expect(presented.currentFile.name).toBeUndefined();
    expect(presented.currentFile.kind).not.toBe("known");
  });

  it("unknown overall total is indeterminate, never 0% or 100%", () => {
    const presented = detailsPresentation(job(), observation({ total: "Unknown" }));
    expect(presented.overall.kind).toBe("indeterminate");
    expect(presented.overall.percent).toBeUndefined();
  });
});

describe("non-copy operations — real phase and units, no invented byte throughput", () => {
  it("a rename-shaped Observation does not show a byte speed", () => {
    const rename = job("Running", { verb: "rename" });
    const obs = observation({
      route: { Rename: { from: "/src/old.txt", to: "/src/new.txt" } },
      unit: "Items",
      total: { Known: 1 },
      timing: { elapsed: { KnownMs: 400 }, eta_ms: null, rate_bytes_per_sec: null },
      current_item: { path: "/src/old.txt", total: "Unknown", transferred: "Unknown" },
      file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 1, split_known: true },
    });
    const presented = detailsPresentation(rename, obs);
    expect(presented.speed).toBeUndefined();
    expect(presented.remaining).toBeUndefined();
  });

  it("a delete-shaped Observation does not show a byte speed even if a leftover rate sits on the wire", () => {
    const remove = job("Running", { verb: "delete" });
    const obs = observation({
      route: { Remove: { targets: { count: 2, representative: "/tmp/gone" } } },
      unit: "Items",
      total: { Known: 2 },
      timing: {
        elapsed: { KnownMs: 800 },
        eta_ms: null,
        rate_bytes_per_sec: 99_000_000,
      },
    });
    expect(detailsPresentation(remove, obs).speed).toBeUndefined();
  });
});

describe("file outcomes — Observation.file_outcomes, never items_done as files copied", () => {
  it("labels the succeeded count from file_outcomes even when items_done disagrees", () => {
    const running = job();
    const obs = observation();
    expect(running.progress.items_done).not.toBe(obs.file_outcomes.succeeded);
    const text = detailsPresentation(running, obs).outcomeCounts;
    expect(text).toContain(String(obs.file_outcomes.succeeded));
    expect(text).not.toContain(String(running.progress.items_done));
  });

  it("split_known false is Unavailable, not a fabricated 0 files copied", () => {
    const obs = observation({
      file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 0, split_known: false },
    });
    expect(detailsPresentation(job(), obs).outcomeCounts).toBe("Unavailable");
  });
});

describe("paused/blocked timing reuses speedEtaText's refusal to invent a rate", () => {
  it("suppresses speed and remaining while paused", () => {
    const presented = detailsPresentation(job("Paused"), observation());
    expect(presented.speed).toBeUndefined();
    expect(presented.remaining).toBeUndefined();
  });
});

describe("finalization shows the phase, not a frozen filename", () => {
  it("replaces the current-file name with the Finalizing phase", () => {
    const obs = observation({ phase: "Finalizing" });
    const presented = detailsPresentation(job(), obs);
    expect(presented.currentFile.phaseNote).toMatch(/finaliz/i);
    expect(presented.currentFile.name).toBeUndefined();
  });
});

describe("copyDisplayedPath writes the displayed path, no credentials", () => {
  it("writes exactly the From/To path the dialog shows", async () => {
    const path = detailsPresentation(job(), observation()).from!.path;
    const written: string[] = [];
    await copyDisplayedPath(path, async (text) => {
      written.push(text);
    });
    expect(written).toEqual([path]);
    expect(written[0]).not.toMatch(/password|passwd|credential/i);
  });

  it("does not invent a user:password@ host form the route never contained", async () => {
    const displayed = "/sftp/irena@atheneum.local/Movies";
    const written: string[] = [];
    await copyDisplayedPath(displayed, async (text) => {
      written.push(text);
    });
    expect(written).toEqual([displayed]);
    expect(written[0]).not.toContain(":");
  });
});

describe("route comes from Observation.route, never parked_on", () => {
  it("copies Transfer destination, not a conflict target sitting on the job", () => {
    const parked = job("AwaitingDecision", {
      parked_on: {
        source: "/conflict/src",
        target: "/conflict/notes.txt",
        existing_is_dir: false,
        existing_size: 12,
      },
    });
    const dest = "/home/irena/temp";
    const presented = detailsPresentation(
      parked,
      observation({
        route: { Transfer: { destination: dest, sources: { count: 1, representative: "/Movies" } } },
      }),
    );
    expect(presented.to?.path).toBe(dest);
    expect(presented.to?.path).not.toBe(parked.parked_on?.target);
  });
});

describe("byte text is formatted from the fixture, not a guessed unit", () => {
  it("overall bytesText uses formatBytes on the same counters as the percent", () => {
    const running = job();
    const obs = observation();
    const presented = detailsPresentation(running, obs);
    expect(presented.overall.bytesText).toContain(formatBytes(running.progress.bytes_done));
    expect(presented.overall.bytesText).toContain(formatBytes(obs.total !== "Unknown" ? obs.total.Known : 0));
  });
});

it("reports recursive file outcomes without conflating them with selected items or plan steps", () => {
  const running = job("Running", { progress: { items_done: 7902, items_total: 261320, bytes_done: 48, bytes_total: 2048 } });
  const obs = observation({ file_outcomes: { succeeded: 7902, skipped: 0, failed: 0, pending: 253411, split_known: true } });
  const view = detailsPresentation(running, obs);
  expect(view.outcomeCounts).toBe("7,902 of 261,313 files copied");
  expect(view.title).not.toContain("files");
  const single = observation({ file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 1, split_known: true } });
  expect(detailsPresentation(running, single).outcomeCounts).toBe("0 of 1 file copied");
  expect(detailsPresentation({ ...running, verb: "move" }, obs).outcomeCounts).toContain("files moved");
});

describe("waiting on a provider reconnect — N13 for one job (workspace-network-recovery, task 5.3)", () => {
  const retry = { attempt_id: 7, generation: 2, stage: "waiting" as const, next_retry_in_ms: 12_000 };

  it("surfaces the waiting copy from Observation.waiting, with the provider's next-retry hint", () => {
    const presented = detailsPresentation(job(), observation({ waiting: retry }));
    expect(presented.waiting).toEqual({ label: "Waiting for connection", hint: "Next retry in 12 s" });
    expect(presented.stateLabel).toBe("Waiting for connection");
  });

  it("is absent when the engine reports no wait — no invented waiting block", () => {
    const presented = detailsPresentation(job(), observation());
    expect(presented.waiting).toBeUndefined();
    expect(detailsPresentation(job(), undefined).waiting).toBeUndefined();
  });

  it("suppresses the live speed/remaining stats during the wait — a pre-interruption sample is not progress", () => {
    const presented = detailsPresentation(job(), observation({ waiting: retry }));
    expect(presented.speed).toBeUndefined();
    expect(presented.remaining).toBeUndefined();
    // Elapsed stays truthful — time genuinely passed.
    expect(presented.elapsed).toBeDefined();
  });
});
