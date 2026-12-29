import { describe, expect, it } from "vitest";

import type { JobInfo, JobState, Observation } from "../generated/api";
import { formatBytes } from "../panel/format";
import {
  OVERALL_TRACK_LABEL,
  bytesText,
  conflictReason,
  currentFileName,
  headline,
  hasJobErrors,
  operationIcon,
  percentText,
  rowPresentation,
  speedEtaText,
  stateCountsSummary,
  track,
  waitingCopy,
} from "./bandText";

it("shows archive finalization instead of a stuck 100% and a transfer ETA", () => {
  const pack = job("Running", {
    verb: "pack",
    progress: { items_done: 0, items_total: 1, bytes_done: 100, bytes_total: 100 },
  });
  const row = rowPresentation(pack, observation({ phase: "Finalizing", total: { Known: 100 } }));
  expect(row.headline).toBe("Finalizing archive…");
  expect(row.track).toEqual({ kind: "indeterminate" });
  expect(row.speedEta).toBeUndefined();
});

describe("phase 3 skipped outcomes", () => {
  it("uses a neutral tone for chosen skips and retains real failures", () => {
    expect(hasJobErrors(job("CompletedWithErrors", { skipped: 100, failure_count: 0 }))).toBe(false);
    expect(hasJobErrors(job("CompletedWithErrors", { skipped: 100, failure_count: 1 }))).toBe(true);
    expect(hasJobErrors(job("Failed", { failure_count: 0 }))).toBe(true);
  });
});

function job(state: JobState, extras: Partial<JobInfo> = {}): JobInfo {
  return {
    id: 1,
    verb: "copy",
    state,
    progress: { items_done: 3, items_total: 10, bytes_done: 640_000_000, bytes_total: 1_000_000_000 },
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
    route: { Transfer: { destination: "temp", sources: { count: 4, representative: "a.mp4" } } },
    total: { Known: 1_000_000_000 },
    unit: "Bytes",
    timing: { elapsed: { KnownMs: 1000 }, eta_ms: null, rate_bytes_per_sec: null },
    file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 0, split_known: true },
    current_item: null,
    ...partial,
  };
}

describe("OVERALL_TRACK_LABEL", () => {
  it("is the exact word OPERATIONS.md requires beside the compact track", () => {
    expect(OVERALL_TRACK_LABEL).toBe("Overall");
  });
});

describe("headline — the truthful-state table", () => {
  it("Preparing: reads 'Preparing files…' while the observed phase is Preparing", () => {
    expect(headline(job("Running"), observation({ phase: "Preparing" }))).toBe("Preparing files…");
  });

  it("Running: reads 'Running' once transferring", () => {
    expect(headline(job("Running"), observation({ phase: "Transferring" }))).toBe("Running");
  });

  it("Running: still reads 'Running' before Observation has loaded", () => {
    expect(headline(job("Running"), undefined)).toBe("Running");
  });

  it("Queued: plain 'Queued' without positive up-next evidence", () => {
    expect(headline(job("Queued"), undefined)).toBe("Queued");
  });

  it("Queued: 'Queued · Up next' only when the caller has independent evidence", () => {
    expect(headline(job("Queued"), undefined, { upNext: true })).toBe("Queued · Up next");
  });

  it("Paused: reads 'Paused'", () => {
    expect(headline(job("Paused"), undefined)).toBe("Paused");
  });

  it("Awaiting decision: reads the readable conflict reason, e.g. 'notes.txt already exists'", () => {
    const parked = job("AwaitingDecision", {
      parked_on: { source: "/src/notes.txt", target: "/dst/notes.txt", existing_is_dir: false, existing_size: 12 },
    });
    expect(headline(parked, undefined)).toBe("notes.txt already exists");
  });

  it("Awaiting decision: falls back to a generic reason when no target is known", () => {
    expect(headline(job("AwaitingDecision"), undefined)).toBe("Waiting on a decision");
  });

  it("Recovered (Queued + awaiting_resume): reads 'Interrupted · Resume required'", () => {
    expect(headline(job("Queued", { awaiting_resume: true }), undefined)).toBe(
      "Interrupted · Resume required",
    );
  });

  it("Completed with errors: separates the singular and plural error count", () => {
    expect(headline(job("CompletedWithErrors", { failure_count: 1 }), undefined)).toBe(
      "Finished with 1 error",
    );
    expect(headline(job("CompletedWithErrors", { failure_count: 4 }), undefined)).toBe(
      "Finished with 4 errors",
    );
  });

  it("Failed: reads 'Failed', never a success word", () => {
    expect(headline(job("Failed"), undefined)).toBe("Failed");
  });

  it("Cancelled: reads 'Cancelled'", () => {
    expect(headline(job("Cancelled"), undefined)).toBe("Cancelled");
  });
});

describe("conflictReason", () => {
  it("names only the conflicting file, not the full path", () => {
    const parked = job("AwaitingDecision", {
      parked_on: { source: "/src/a", target: "/backup/deep/path/notes.txt", existing_is_dir: false, existing_size: 3 },
    });
    expect(conflictReason(parked)).toBe("notes.txt already exists");
  });

  it("is undefined without a parked target", () => {
    expect(conflictReason(job("Running"))).toBeUndefined();
  });
});

describe("track — unknown is not zero, and fresh queued work is not-started", () => {
  it("is not-started for a fresh Queued job regardless of stray progress counters", () => {
    expect(track(job("Queued"), undefined)).toEqual({ kind: "not-started" });
  });

  it("is known, preserving progress, for a Recovered (awaiting_resume) Queued job", () => {
    const recovered = job("Queued", {
      awaiting_resume: true,
      progress: { items_done: 2, items_total: 4, bytes_done: 50, bytes_total: 100 },
    });
    expect(track(recovered, undefined)).toEqual({ kind: "known", percent: 50 });
  });

  it("is indeterminate — not 0% and not 100% — when Observation reports WorkTotal::Unknown", () => {
    const running = job("Running", { progress: { items_done: 0, items_total: 0, bytes_done: 999, bytes_total: 0 } });
    const result = track(running, observation({ total: "Unknown" }));
    expect(result).toEqual({ kind: "indeterminate" });
    expect(result).not.toEqual({ kind: "known", percent: 0 });
    expect(result).not.toEqual({ kind: "known", percent: 100 });
  });

  it("is known with an authoritative percent when Observation reports a Known total", () => {
    const running = job("Running", { progress: { items_done: 1, items_total: 4, bytes_done: 250, bytes_total: 1000 } });
    expect(track(running, observation({ total: { Known: 1000 }, unit: "Bytes" }))).toEqual({
      kind: "known",
      percent: 25,
    });
  });

  it("falls back to JobInfo's own counters before Observation has loaded, still indeterminate on a zero total", () => {
    const running = job("Running", { progress: { items_done: 0, items_total: 0, bytes_done: 5, bytes_total: 0 } });
    expect(track(running, undefined)).toEqual({ kind: "indeterminate" });
  });
});

describe("currentFileName — absent-filename degradation (finding F127)", () => {
  it("is undefined, never a placeholder, when Observation has no current item", () => {
    expect(currentFileName(observation({ current_item: null }))).toBeUndefined();
  });

  it("is undefined before Observation has loaded at all", () => {
    expect(currentFileName(undefined)).toBeUndefined();
  });

  it("is the basename only, never the full path", () => {
    expect(
      currentFileName(
        observation({
          current_item: { path: "/movies/Comedies/sample-movie.mp4", total: "Unknown", transferred: "Unknown" },
        }),
      ),
    ).toBe("sample-movie.mp4");
  });
});

describe("speedEtaText — suppressed while paused, never invented", () => {
  it("is undefined while Paused even when Observation has a live rate", () => {
    const paused = job("Paused");
    expect(speedEtaText(paused, observation({ timing: { elapsed: { KnownMs: 500 }, eta_ms: 4000, rate_bytes_per_sec: 1000 } }))).toBeUndefined();
  });

  it("is undefined before Observation has loaded", () => {
    expect(speedEtaText(job("Running"), undefined)).toBeUndefined();
  });

  it("reads 'Calculating…' while Running with no rate sample yet, never a fabricated number", () => {
    expect(
      speedEtaText(job("Running"), observation({ timing: { elapsed: { KnownMs: 100 }, eta_ms: null, rate_bytes_per_sec: null } })),
    ).toBe("Calculating…");
  });

  it("formats a known rate and ETA together", () => {
    const text = speedEtaText(
      job("Running"),
      observation({ timing: { elapsed: { KnownMs: 9000 }, eta_ms: 18_000, rate_bytes_per_sec: 20 * 1024 * 1024 } }),
    );
    expect(text).toContain("MB/s");
    expect(text).toContain("18s left");
  });

  it("is undefined while AwaitingDecision even when Observation still carries a live rate", () => {
    const rate = 20 * 1024 * 1024;
    const live = observation({
      timing: { elapsed: { KnownMs: 500 }, eta_ms: 4000, rate_bytes_per_sec: rate },
    });
    expect(speedEtaText(job("AwaitingDecision"), live)).toBeUndefined();
    // Same Observation still produces speed/ETA for Running — otherwise this
    // test could not tell "blocked suppresses" from "always undefined".
    expect(speedEtaText(job("Running"), live)).toBeDefined();
  });
});

describe("bytesText — no invented number on an unknown total", () => {
  it("reads 'Size unknown' rather than 0 B or a stray total", () => {
    expect(bytesText(job("Running"), observation({ total: "Unknown" }))).toBe("Size unknown");
  });

  it("reads bytes done of the authoritative Known total", () => {
    const bytesDone = 640_000_000;
    const bytesTotal = 1_000_000_000;
    const running = job("Running", { progress: { items_done: 1, items_total: 2, bytes_done: bytesDone, bytes_total: bytesTotal } });
    expect(bytesText(running, observation({ total: { Known: bytesTotal }, unit: "Bytes" }))).toBe(
      `${formatBytes(bytesDone)} of ${formatBytes(bytesTotal)}`,
    );
  });

  it("is undefined, not a stray zero, before Observation has loaded and JobInfo also has no total", () => {
    const running = job("Running", { progress: { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 } });
    expect(bytesText(running, undefined)).toBeUndefined();
  });
});

describe("stateCountsSummary — the two/many shared header", () => {
  it("joins only the non-zero groups, in a fixed order", () => {
    expect(
      stateCountsSummary({
        queued: 1,
        running: 1,
        paused: 0,
        awaiting_decision: 0,
        completed: 40,
        completed_with_errors: 0,
        failed: 0,
        cancelled: 0,
      }),
    ).toBe("1 running · 1 queued");
  });

  it("never mentions a group with a zero count", () => {
    expect(
      stateCountsSummary({
        queued: 0,
        running: 0,
        paused: 3,
        awaiting_decision: 2,
        completed: 0,
        completed_with_errors: 0,
        failed: 0,
        cancelled: 0,
      }),
    ).toBe("3 paused · 2 awaiting decision");
  });
});

describe("operationIcon — a distinct glyph per operation kind (task 8.2)", () => {
  it("copy and move use different glyphs — a discriminating fixture, not the same fallback for both", () => {
    expect(operationIcon("copy")).not.toBe(operationIcon("move"));
  });

  it("falls back to the generic file glyph for a verb with no dedicated icon, e.g. rename", () => {
    expect(operationIcon("rename")).toBe("file");
  });
});

describe("percentText — outside-the-fill percent text, never for a track with nothing known (task 8.2)", () => {
  it("reads the known percent as its own string, derived from the fixture's own track value", () => {
    const knownTrack = track(
      job("Running", { progress: { items_done: 1, items_total: 4, bytes_done: 80, bytes_total: 1000 } }),
      observation({ total: { Known: 1000 }, unit: "Bytes" }),
    );
    expect(knownTrack).toEqual({ kind: "known", percent: 8 });
    expect(percentText(knownTrack)).toBe("8%");
  });

  it("is undefined for a fresh queued (not-started) track — no stray '0%'", () => {
    expect(percentText({ kind: "not-started" })).toBeUndefined();
  });

  it("is undefined for an indeterminate track — never invents a number", () => {
    expect(percentText({ kind: "indeterminate" })).toBeUndefined();
  });
});

describe("rowPresentation — composes the above for one job", () => {
  it("carries every field a single-mode band row needs", () => {
    const running = job("Running", { progress: { items_done: 1, items_total: 4, bytes_done: 250, bytes_total: 1000 } });
    const obs = observation({
      total: { Known: 1000 },
      unit: "Bytes",
      current_item: { path: "/x/reel.mov", total: "Unknown", transferred: "Unknown" },
      timing: { elapsed: { KnownMs: 2000 }, eta_ms: 6000, rate_bytes_per_sec: 128 },
    });
    expect(rowPresentation(running, obs)).toEqual({
      headline: "Running",
      track: { kind: "known", percent: 25 },
      bytesText: "250 B of 1000 B",
      currentFile: "reel.mov",
      speedEta: "128 B/s · About 6s left",
    });
  });
});

describe("waiting on a provider reconnect — N13 band state (workspace-network-recovery, task 5.3)", () => {
  const retry = { attempt_id: 7, generation: 2, stage: "reconnecting" as const, next_retry_in_ms: null };

  it("headline reads 'Waiting for connection' while a Running job's Observation names a live retry", () => {
    expect(headline(job("Running"), observation({ waiting: retry }))).toBe("Waiting for connection");
  });

  it("headline reads plain 'Running' for the same job once the retry ref is gone", () => {
    expect(headline(job("Running"), observation({ waiting: null }))).toBe("Running");
  });

  it("never claims a wait before Observation has loaded — absent waiting degrades to ordinary state text", () => {
    expect(headline(job("Running"), undefined)).toBe("Running");
  });

  it("a Paused job still reads 'Paused' even if a stale Observation still names a retry", () => {
    expect(headline(job("Paused"), observation({ waiting: retry }))).toBe("Paused");
  });

  it("recovery never erases failure — Failed stays 'Failed' even if a stale Observation still names a retry", () => {
    expect(headline(job("Failed"), observation({ waiting: retry }))).toBe("Failed");
  });

  it("bytes stay at their frozen authoritative counters during the wait — the wait never invents progress", () => {
    const waiting = job("Running", { progress: { items_done: 1, items_total: 4, bytes_done: 250, bytes_total: 1000 } });
    expect(bytesText(waiting, observation({ waiting: retry, total: { Known: 1000 }, unit: "Bytes" }))).toBe(
      "250 B of 1000 B",
    );
  });

  it("speed/ETA are suppressed during the wait even when Observation still carries a pre-interruption rate", () => {
    const live = observation({
      waiting: retry,
      timing: { elapsed: { KnownMs: 500 }, eta_ms: 4000, rate_bytes_per_sec: 20 * 1024 * 1024 },
    });
    expect(speedEtaText(job("Running"), live)).toBeUndefined();
    // Same timing without the retry ref still produces speed/ETA — otherwise
    // this test could not tell "waiting suppresses" from "always undefined".
    expect(speedEtaText(job("Running"), { ...live, waiting: null })).toBeDefined();
  });

  it("rowPresentation carries the retry ref so rows can style/address the wait", () => {
    const presented = rowPresentation(job("Running"), observation({ waiting: retry }));
    expect(presented.waiting).toEqual(retry);
    expect(presented.headline).toBe("Waiting for connection");
    expect(rowPresentation(job("Running"), observation()).waiting).toBeUndefined();
  });

  it("waitingCopy phrases the provider's own next-retry observation, never a UI countdown", () => {
    expect(waitingCopy(retry)).toEqual({ label: "Waiting for connection", hint: undefined });
    expect(waitingCopy({ ...retry, stage: "waiting", next_retry_in_ms: 4200 })).toEqual({
      label: "Waiting for connection",
      hint: "Next retry in 5 s",
    });
    // Sub-second delays still read as a real upcoming retry, never "0 s".
    expect(waitingCopy({ ...retry, next_retry_in_ms: 200 }).hint).toBe("Next retry in 1 s");
  });
});
