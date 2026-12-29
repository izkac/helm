import { describe, expect, it } from "vitest";

import type { JobInfo, JobState, Observation } from "../generated/api";
import { operationTitle } from "./operationTitle";

function job(state: JobState = "Running", extras: Partial<JobInfo> = {}): JobInfo {
  return {
    id: 24,
    verb: "copy",
    state,
    progress: { items_done: 1, items_total: 4, bytes_done: 640_000_000, bytes_total: 1_000_000_000 },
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
    route: { Transfer: { destination: "temp", sources: { count: 4, representative: "Movies" } } },
    total: { Known: 1_000_000_000 },
    unit: "Bytes",
    timing: { elapsed: { KnownMs: 1000 }, eta_ms: null, rate_bytes_per_sec: null },
    file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 0, split_known: true },
    current_item: null,
    ...partial,
  };
}

describe("operationTitle — one prose title, shared by band, drawer and dialog", () => {
  it("does not describe selected folders as a competing file total", () => {
    const obs = observation({ route: { Transfer: { destination: "/tmp/test", sources: { count: 135318, representative: "/Archive" } } } });
    expect(operationTitle(job(), obs)).toBe("Copying to test");
  });

  it("names the source file for a Rename route", () => {
    const title = operationTitle(job("Running", { verb: "rename" }), observation({ route: { Rename: { from: "/old/report.txt", to: "/old/report2.txt" } } }));
    expect(title).toContain("report.txt");
  });

  it("falls back to the honest '<verb> job <id>' wire text when no Observation is resident yet — never a guess", () => {
    const j = job("Running", { verb: "move", id: 31 });
    expect(operationTitle(j, undefined)).toBe(`${j.verb} job ${j.id}`);
  });

  it("does not read parked_on for the fallback destination even when the job is parked", () => {
    const parked = job("AwaitingDecision", {
      parked_on: { source: "/src/notes.txt", target: "/dst/notes.txt", existing_is_dir: false, existing_size: 12 },
    });
    const title = operationTitle(parked, undefined);
    expect(title).toBe(`${parked.verb} job ${parked.id}`);
    expect(title).not.toContain("notes.txt");
  });

  it("differs between two jobs with different ids/verbs sharing no Observation — the fallback stays per-job", () => {
    const a = operationTitle(job("Queued", { id: 5, verb: "copy" }), undefined);
    const b = operationTitle(job("Queued", { id: 6, verb: "move" }), undefined);
    expect(a).not.toBe(b);
  });
});

describe("operationTitle - prose verbs (UX-12)", () => {
  const create = (path: string) => observation({ route: { Create: { path } } });

  it("titles a folder creation 'Creating folder <name>', never 'Mkdiring'", () => {
    const title = operationTitle(job("Completed", { verb: "mkdir" }), create("/work/new_dir_test/sub_nested"));
    expect(title).toBe("Creating folder sub_nested");
  });

  it("titles the other awkward verbs in plain English", () => {
    expect(operationTitle(job("Running", { verb: "create-file" }), create("/work/notes.txt"))).toBe(
      "Creating file notes.txt",
    );
    expect(
      operationTitle(
        job("Running", { verb: "multi-rename" }),
        observation({ route: { MultiRename: { pairs: { count: 3, representative: "a" }, representative_to: "b" } } }),
      ),
    ).toBe("Renaming 3 items");
    expect(
      operationTitle(
        job("Running", { verb: "trash" }),
        observation({ route: { Remove: { targets: { count: 2, representative: "a" } } } }),
      ),
    ).toBe("Moving 2 items to Trash");
    expect(
      operationTitle(
        job("Running", { verb: "delete" }),
        observation({ route: { Remove: { targets: { count: 1, representative: "a" } } } }),
      ),
    ).toBe("Deleting 1 item");
  });
});
