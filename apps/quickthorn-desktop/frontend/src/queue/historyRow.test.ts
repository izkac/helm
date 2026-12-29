import { describe, expect, it } from "vitest";

import type { JobInfo } from "../generated/api";
import { historyRowPresentation } from "./historyRow";

function job(partial: Partial<JobInfo> & { state: JobInfo["state"] }): JobInfo {
  return {
    id: 1,
    verb: "copy",
    kind: "copy",
    progress: { items_done: 4, items_total: 4, bytes_done: 400, bytes_total: 400 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    ...partial,
  };
}

/** History formats numbers in its UI language (en-GB), never the machine's locale. */
const n = (value: number) => new Intl.NumberFormat("en-GB").format(value);

describe("historyRowPresentation — a sentence title from the job itself", () => {
  it("counts plan items for a copy whose one source holds many files", () => {
    const j = job({
      state: "Completed",
      progress: { items_done: 214, items_total: 214, bytes_done: 1, bytes_total: 1 },
      source: { path: "/C/Users/Irena/Pictures/2026-11 Lisbon", count: 1 },
      destination: "/E/Backup/Pictures",
    });
    expect(historyRowPresentation(j).title).toBe(`Copied ${n(214)} items`);
  });

  it("does not describe failed or skipped parts of a copy as copied", () => {
    const row = historyRowPresentation(job({ state: "CompletedWithErrors", failure_count: 1, skipped: 1,
      source: { path: "/src", count: 1 } }));
    expect(row.title).toBe("Copy · 4 items");
    expect(row.status).toBe("1 failed · 2 copied · 1 skipped");
  });

  it("names the one file a single-file copy moved, and counts in the UI language's digits", () => {
    const single = job({
      state: "Completed",
      progress: { items_done: 1, items_total: 1, bytes_done: 1, bytes_total: 1 },
      source: { path: "/D/ISO/sample-desktop.iso", count: 1 },
      destination: "/D/backup",
    });
    expect(historyRowPresentation(single).title).toBe("Copied sample-desktop.iso");
    const many = job({
      state: "Completed",
      verb: "delete",
      kind: "delete-and-trash",
      progress: { items_done: 1208, items_total: 1208, bytes_done: 0, bytes_total: 0 },
      source: { path: "/D/tmp/build-cache", count: 1 },
    });
    // Pinned literally: the UI language groups thousands with a comma on any machine.
    expect(historyRowPresentation(many).title).toBe("Deleted 1,208 files");
  });

  it.each([
    ["move", "move", { path: "/C/Downloads/a.txt", count: 12 }, "/D/fixtures", 12, "Moved 12 items"],
    ["trash", "delete-and-trash", { path: "/D/scratch/a", count: 3 }, null, 3, "Moved 3 items to Trash"],
    ["rename", "rename", { path: "/D/Docs/draft-v3.md", count: 1 }, "/D/Docs/proposal.md", 1, "Renamed draft-v3.md to proposal.md"],
    ["mkdir", "new-folder", { path: "/D/Invoices/2026-12", count: 1 }, null, 1, "Created folder 2026-12"],
    ["create-file", "new-folder", { path: "/D/Notes/todo.md", count: 1 }, null, 1, "Created file todo.md"],
    ["change-attributes", "attributes", { path: "/D/Photos/Export/a.jpg", count: 40 }, null, 40, "Changed attributes of 40 files"],
    ["multi-rename", "rename", { path: "/D/Photos/a.jpg", count: 7 }, "/D/Photos/b.jpg", 7, "Renamed 7 items"],
  ] as const)("%s reads as a past-tense sentence", (verb, kind, source, destination, items, title) => {
    const j = job({
      state: "Completed",
      verb,
      kind,
      source: { ...source },
      destination,
      progress: { items_done: items, items_total: items, bytes_done: 0, bytes_total: 0 },
    });
    expect(historyRowPresentation(j).title).toBe(title);
  });
});

describe("historyRowPresentation — status names what happened", () => {
  it("counts failures beside what succeeded, in the danger tone", () => {
    const j = job({
      state: "CompletedWithErrors",
      failure_count: 3,
      progress: { items_done: 214, items_total: 214, bytes_done: 1, bytes_total: 1 },
    });
    const presentation = historyRowPresentation(j);
    expect(presentation.status).toBe(`3 failed · ${n(211)} copied`);
    expect(presentation.statusTone).toBe("bad");
    expect(presentation.iconTone).toBe("bad");
  });

  it("leaves skipped items out of the succeeded count", () => {
    const j = job({
      state: "CompletedWithErrors",
      verb: "delete",
      kind: "delete-and-trash",
      failure_count: 17,
      skipped: 8,
      progress: { items_done: 1208, items_total: 1208, bytes_done: 0, bytes_total: 0 },
    });
    expect(historyRowPresentation(j).status).toBe(`17 failed · ${n(1183)} deleted · 8 skipped`);
  });

  it("says Completed, or how many were skipped", () => {
    expect(historyRowPresentation(job({ state: "Completed" })).status).toBe("Completed");
    const skipped = historyRowPresentation(job({ state: "CompletedWithErrors", skipped: 2 }));
    expect(skipped.status).toBe("Completed · 2 skipped");
    expect(skipped.statusTone).toBe("normal");
  });

  it("says how far a cancelled job got, from bytes when known, in the attention tone", () => {
    const cancelled = historyRowPresentation(
      job({ state: "Cancelled", progress: { items_done: 0, items_total: 1, bytes_done: 621, bytes_total: 1000 } }),
    );
    expect(cancelled.status).toBe("Cancelled at 62%");
    expect(cancelled.statusTone).toBe("warn");
    expect(cancelled.iconTone).toBe("muted");
    const byItems = historyRowPresentation(
      job({ state: "Cancelled", progress: { items_done: 1, items_total: 4, bytes_done: 0, bytes_total: 0 } }),
    );
    expect(byItems.status).toBe("Cancelled at 25%");
    const unknown = historyRowPresentation(
      job({ state: "Cancelled", progress: { items_done: 0, items_total: 0, bytes_done: 0, bytes_total: 0 } }),
    );
    expect(unknown.status).toBe("Cancelled");
  });

  it("never reads a failed job as success", () => {
    expect(historyRowPresentation(job({ state: "Failed" })).status).toBe("Failed");
    expect(historyRowPresentation(job({ state: "Failed" })).statusTone).toBe("bad");
  });
});

describe("historyRowPresentation — the route", () => {
  it("shows a one-source item itself, and the folder of a many-source operation", () => {
    const folder = historyRowPresentation(
      job({ state: "Completed", source: { path: "/C/Pictures/Lisbon", count: 1 }, destination: "/E/Backup", progress: { items_done: 9, items_total: 9, bytes_done: 0, bytes_total: 0 } }),
    );
    expect(folder.source).toEqual({ text: "/C/Pictures/Lisbon", full: "/C/Pictures/Lisbon" });
    expect(folder.destination).toEqual({ text: "/E/Backup", full: "/E/Backup" });
    const many = historyRowPresentation(
      job({ state: "Completed", source: { path: "/C/Downloads/a.txt", count: 12 }, destination: "/D/fixtures" }),
    );
    expect(many.source).toEqual({ text: "/C/Downloads", full: "/C/Downloads/a.txt" });
  });

  it("shows the folder when the title already names the item", () => {
    const renamed = historyRowPresentation(
      job({ state: "Completed", verb: "rename", kind: "rename", source: { path: "/D/Docs/draft.md", count: 1 }, destination: "/D/Docs/final.md" }),
    );
    expect(renamed.source?.text).toBe("/D/Docs");
  });

  it("has no route parts the job does not carry", () => {
    const bare = historyRowPresentation(job({ state: "Completed" }));
    expect(bare.source).toBeUndefined();
    expect(bare.destination).toBeUndefined();
  });
});

describe("historyRowPresentation — finish time", () => {
  it("renders JobInfo.finish_time as local two-digit 24-hour time, whatever the machine locale", () => {
    const at = (hour: number, minute: number) => new Date(2024, 0, 1, hour, minute).getTime();
    expect(historyRowPresentation(job({ state: "Completed", finish_time: at(8, 5) })).finishTime).toBe("08:05");
    expect(
      historyRowPresentation(job({ state: "CompletedWithErrors", failure_count: 1, finish_time: at(23, 55) })).finishTime,
    ).toBe("23:55");
    expect(historyRowPresentation(job({ state: "Completed", finish_time: at(0, 5) })).finishTime).toBe("00:05");
  });

  it("shows a dash, never a guess, for a job with no finish time (its row sits under Time unknown)", () => {
    expect(historyRowPresentation(job({ state: "Completed", finish_time: null })).finishTime).toBe("—");
    expect(historyRowPresentation(job({ state: "Failed", finish_time: undefined })).finishTime).toBe("—");
  });
});

describe("historyRowPresentation — operation icon by type", () => {
  it.each([
    ["copy", "copy"],
    ["move", "arrowRight"],
    ["delete-and-trash", "emptyQueue"],
    ["rename", "wrench"],
    ["new-folder", "folderPlus"],
    ["create-links", "arrowRight"],
    ["attributes", "wrench"],
    ["archive", "provArchive"],
    ["other", "file"],
  ] as const)("%s uses the %s glyph", (kind, icon) => {
    expect(historyRowPresentation(job({ state: "Completed", kind })).icon).toBe(icon);
  });
});
