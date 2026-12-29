import { describe, expect, it } from "vitest";

import type { JobInfo, JobState } from "../generated/api";
import {
  VERB_GERUND,
  destinationFolder,
  operationSummary,
  stateNote,
  verbIconRole,
} from "./activitySummary";

function job(verb: string, extras: Partial<JobInfo> = {}): JobInfo {
  return {
    id: 1,
    verb,
    state: "Running" as JobState,
    progress: { items_done: 1, items_total: 2, bytes_done: 100, bytes_total: 500 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    ...extras,
  };
}

/**
 * Every verb `crates/quickthorn-ops/src/job.rs` `Job::verb()` can emit. Kept as a
 * literal list on purpose: it is the thing the map is supposed to agree with,
 * so deriving it from the map would make this test agree with itself.
 */
const CORE_VERBS = [
  "copy",
  "move",
  "delete",
  "trash",
  "rename",
  "multi-rename",
  "mkdir",
  "create-file",
  "create-links",
  "pack",
  "undo",
];

describe("operationSummary — the verb the strip speaks", () => {
  it("has a phrase for every verb core can emit, not just the common four", () => {
    for (const verb of CORE_VERBS) {
      expect(VERB_GERUND[verb], `no phrase for the core verb "${verb}"`).toBeDefined();
    }
  });

  it("never falls back to the capitalised raw verb for a known one", () => {
    // The fallback is what produced "Trash 3 files" for `file.trash` — the
    // shortcut bar's one danger-coloured action. Assert the *shape*: a known
    // verb's phrase must differ from simply capitalising it.
    for (const verb of CORE_VERBS) {
      const capitalised = `${verb.charAt(0).toUpperCase()}${verb.slice(1)}`;
      expect(
        operationSummary(job(verb)).startsWith(capitalised + " "),
        `"${verb}" is still reading as the capitalize fallback`,
      ).toBe(false);
    }
  });

  it("reads trash as a move to Trash, not as the raw verb", () => {
    expect(operationSummary(job("trash"))).toBe("Moving to Trash 2 files");
  });

  it("still degrades to the capitalised verb for a verb core does not have yet", () => {
    expect(operationSummary(job("teleport"))).toBe("Teleport 2 files");
  });

  it("says nothing about a count it does not have", () => {
    const noItems = job("copy", {
      progress: { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 },
    });
    expect(operationSummary(noItems)).toBe("Copying");
  });

  it("counts one file in the singular", () => {
    const single = job("copy", {
      progress: { items_done: 0, items_total: 1, bytes_done: 0, bytes_total: 9 },
    });
    expect(operationSummary(single)).toBe("Copying 1 file");
  });
});

describe("destinationFolder — a folder, never the conflicting file's path", () => {
  it("names the containing folder, not the item that collided", () => {
    // `JobConflict.target` is the conflicting item's full path. Appending it
    // raw read "Copying 2 files to /backup/settings.toml" — a file presented
    // as a destination folder.
    expect(destinationFolder("/home/irena/backup/settings.toml")).toBe("backup");
  });

  it("handles Windows separators the same way", () => {
    expect(destinationFolder("C:\\Users\\irena\\Backup\\notes.txt")).toBe("Backup");
  });

  it("tolerates repeated and trailing separators", () => {
    expect(destinationFolder("/srv//archive///report.pdf")).toBe("archive");
  });

  it("says nothing when there is no parent to name", () => {
    expect(destinationFolder("settings.toml")).toBeUndefined();
    expect(destinationFolder("/lonely")).toBeUndefined();
    expect(destinationFolder("/")).toBeUndefined();
    expect(destinationFolder("")).toBeUndefined();
    expect(destinationFolder(null)).toBeUndefined();
    expect(destinationFolder(undefined)).toBeUndefined();
  });

  it("appends the folder to the summary only when a parked job really has one", () => {
    const running = job("copy");
    expect(operationSummary(running)).toBe("Copying 2 files");

    const parked = job("copy", {
      state: "AwaitingDecision",
      parked_on: {
        target: "/mnt/backup/settings.toml",
        existing_is_dir: false,
        existing_size: 12,
        source: "/src/settings.toml",
      },
    });
    expect(operationSummary(parked)).toBe("Copying 2 files to backup");
    expect(operationSummary(parked)).not.toContain("settings.toml");
  });
});

describe("verbIconRole", () => {
  it("gives trash and delete the same destructive glyph rather than the generic file", () => {
    expect(verbIconRole("trash")).toBe("trash");
    expect(verbIconRole("delete")).toBe("trash");
  });

  it("covers the remaining core verbs without falling through to generic", () => {
    expect(verbIconRole("copy")).toBe("copy");
    expect(verbIconRole("move")).toBe("move");
    expect(verbIconRole("mkdir")).toBe("mkdir");
    expect(verbIconRole("rename")).toBe("rename");
    expect(verbIconRole("multi-rename")).toBe("rename");
  });

  it("is generic for a verb it has no artwork for", () => {
    expect(verbIconRole("pack")).toBe("generic");
    expect(verbIconRole("teleport")).toBe("generic");
  });
});

describe("stateNote — a job's real state, never quiet progress", () => {
  it("says nothing extra while a job is simply running", () => {
    expect(stateNote(job("copy"))).toBeUndefined();
  });

  it("distinguishes a recovered job from an ordinary queued one", () => {
    expect(stateNote(job("copy", { state: "Queued", awaiting_resume: true }))).toBe(
      "Recovered — needs resume",
    );
    expect(stateNote(job("copy", { state: "Queued" }))).toBe("Queued");
  });

  it("names paused and parked states rather than hiding them", () => {
    expect(stateNote(job("copy", { state: "Paused" }))).toBe("Paused");
    expect(stateNote(job("copy", { state: "AwaitingDecision" }))).toBe("Waiting on a conflict");
  });

  it("never prints a compound wire identifier at a user", () => {
    // `stateNote` used to fall through to `return job.state`, which was
    // harmless only while terminal states could not reach the strip. Making a
    // failed job addressable put a raw Rust variant — "CompletedWithErrors" —
    // in front of the user.
    //
    // The assertion is CamelCase, not inequality with the wire name: "Paused"
    // and "Failed" are both the variant AND ordinary English, and demanding
    // they differ would force worse copy for no reason. What no user should
    // ever see is a run-together identifier.
    const states: JobState[] = [
      "Queued",
      "Running",
      "Paused",
      "AwaitingDecision",
      "Completed",
      "CompletedWithErrors",
      "Failed",
      "Cancelled",
    ];
    for (const state of states) {
      const note = stateNote(job("copy", { state }));
      if (note === undefined) continue;
      expect(note, `"${state}" reaches the user as a wire identifier`).not.toMatch(
        /[a-z][A-Z]/,
      );
    }
  });

  it("counts the failures a job actually recorded, in the right plural", () => {
    expect(stateNote(job("copy", { state: "CompletedWithErrors", failure_count: 1 }))).toBe(
      "Finished with 1 error",
    );
    expect(stateNote(job("copy", { state: "CompletedWithErrors", failure_count: 4 }))).toBe(
      "Finished with 4 errors",
    );
  });
});
