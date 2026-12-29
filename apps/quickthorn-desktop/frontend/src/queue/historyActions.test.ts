import { describe, expect, it } from "vitest";

import type { JobInfo, RetryRefusal } from "../generated/api";
import { retryControl, retryOutcomeMessage, retryRefusalText, revealMessage } from "./historyActions";

function job(partial: Partial<JobInfo>): JobInfo {
  return {
    id: 1,
    verb: "copy",
    state: "CompletedWithErrors",
    progress: { items_done: 4, items_total: 4, bytes_done: 1, bytes_total: 1 },
    generation: 1,
    failure_count: 2,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    ...partial,
  };
}

describe("retryRefusalText — why Retry cannot run, in plain words", () => {
  it.each([
    ["DetailsUnavailable", "Failure details weren't recorded for this job"],
    ["Unsupported", "This kind of operation can't be retried"],
    ["NothingToRetry", "Nothing failed, so there is nothing to retry"],
    ["NotFinished", "The operation hasn't finished yet"],
    ["NotInHistory", "The operation is no longer in History"],
  ] as [RetryRefusal, string][])("%s", (reason, text) => {
    expect(retryRefusalText(reason)).toBe(text);
  });
});

describe("retryControl — what the row's Retry button shows", () => {
  it("is Retry N, N being the failures a retry covers", () => {
    expect(retryControl(job({ retry: { Available: { covered: 3, total: 4 } } }))).toEqual({ kind: "available", count: 3 });
  });

  it("is disabled with the reason when failures cannot be retried", () => {
    expect(retryControl(job({ retry: { Unavailable: { reason: "DetailsUnavailable" } } }))).toEqual({
      kind: "unavailable",
      reason: "Failure details weren't recorded for this job",
    });
  });

  it("is absent when nothing failed or the job says nothing about retry", () => {
    expect(retryControl(job({ retry: { Unavailable: { reason: "NothingToRetry" } } }))).toEqual({ kind: "none" });
    expect(retryControl(job({ retry: null }))).toEqual({ kind: "none" });
  });
});

describe("retryOutcomeMessage — what the status line says after Retry", () => {
  it("names a refusal", () => {
    expect(retryOutcomeMessage({ Refused: "DetailsUnavailable" })).toBe(
      "Couldn't retry: failure details weren't recorded for this job",
    );
  });

  it("says nothing on success: the new job appears in Active and the band", () => {
    expect(retryOutcomeMessage({ Submitted: { job: 9, covered: 3, total: 3 } })).toBeNull();
  });
});

describe("revealMessage — what the status line says after Show source/destination", () => {
  it("names what is gone and the folder shown instead", () => {
    expect(revealMessage({ folder: "/E/Backup", item: "/E/Backup/Lisbon/a.jpg", missing: "/E/Backup/Lisbon" })).toBe(
      "/E/Backup/Lisbon is no longer there. Showing /E/Backup instead.",
    );
  });

  it("says nothing when the item itself is shown", () => {
    expect(revealMessage({ folder: "/E/Backup", item: "/E/Backup/Lisbon" })).toBeNull();
    expect(revealMessage({ folder: "/E/Backup", item: "/E/Backup/Lisbon", missing: null })).toBeNull();
  });
});
