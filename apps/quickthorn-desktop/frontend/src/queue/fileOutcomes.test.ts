import { describe, expect, it } from "vitest";

import type { CurrentItem, FileOutcomeRow, FileOutcomeWindow } from "../generated/api";
import { formatBytes } from "../panel/format";
import {
  FILE_OUTCOME_PAGE_SIZE,
  MAX_FILE_OUTCOME_WINDOW_LEN,
  fileOutcomeIcon,
  fileOutcomeIconTone,
  fileOutcomeName,
  fileOutcomeState,
  fileOutcomeTransferred,
  fileOutcomesEmptyNote,
  filesTabLabel,
  hasMoreFileOutcomes,
  issuesTabLabel,
  retainedRangeText,
} from "./fileOutcomes";

function window_(rows: FileOutcomeRow[], extras: Partial<FileOutcomeWindow> = {}): FileOutcomeWindow {
  return {
    rows,
    total: extras.total ?? rows.length,
    retained_from: extras.retained_from ?? 0,
    generation: extras.generation ?? 1,
  };
}

describe("file outcome state — Expired is never Waiting or Copied", () => {
  it("labels an Expired row Expired", () => {
    expect(fileOutcomeState("Expired", { verb: "copy" })).toBe("Expired");
  });

  it("does not relabel Expired as Waiting or Copied", () => {
    const label = fileOutcomeState("Expired", { verb: "copy" });
    expect(label).not.toBe("Waiting");
    expect(label).not.toBe("Copied");
    expect(label).not.toBe("Copying");
  });

  it("Pending is Waiting unless it is the current transferring path", () => {
    const pending: FileOutcomeRow = { Pending: { path: "/dst/notes.txt", total: { Known: 40 } } };
    expect(fileOutcomeState(pending, { verb: "copy" })).toBe("Waiting");
    expect(fileOutcomeState(pending, { verb: "copy", currentPath: "/dst/notes.txt" })).toBe("Copying");
    expect(fileOutcomeState(pending, { verb: "copy", currentPath: "/dst/other.txt" })).toBe("Waiting");
  });

  it("Settled Succeeded is Copied for a copy job, Skipped/Failed stay truthful", () => {
    const settled = (result: "Succeeded" | "Skipped" | "SkippedEncrypted" | "Failed"): FileOutcomeRow => ({
      Settled: {
        path: "/a",
        result,
        transferred: result === "Failed" ? "Unknown" : { Known: 10 },
        total: { Known: 10 },
      },
    });
    expect(fileOutcomeState(settled("Succeeded"), { verb: "copy" })).toBe("Copied");
    expect(fileOutcomeState(settled("Skipped"), { verb: "copy" })).toBe("Skipped");
    expect(fileOutcomeState(settled("SkippedEncrypted"), { verb: "copy" })).toBe("Skipped");
    expect(fileOutcomeState(settled("Failed"), { verb: "copy" })).toBe("Failed");
  });
});

describe("file outcome transferred bytes — a row's own, never borrowed or fabricated", () => {
  it("shows — for Expired, which retains no detail to report", () => {
    expect(fileOutcomeTransferred("Expired", undefined)).toBe("—");
  });

  it("reads a settled row's own transferred/total bytes, deriving the text from the fixture", () => {
    const succeeded: FileOutcomeRow = {
      Settled: {
        path: "/poster.jpg",
        result: "Succeeded",
        transferred: { Known: 204_800 },
        total: { Known: 204_800 },
      },
    };
    expect(fileOutcomeTransferred(succeeded, undefined)).toBe(
      `${formatBytes(204_800)} / ${formatBytes(204_800)}`,
    );
  });

  it("a skipped row shows a real zero transferred, not a dash", () => {
    const skipped: FileOutcomeRow = {
      Settled: { path: "/dupe.txt", result: "Skipped", transferred: { Known: 0 }, total: { Known: 512 } },
    };
    expect(fileOutcomeTransferred(skipped, undefined)).toBe(`${formatBytes(0)} / ${formatBytes(512)}`);
  });

  it("a failed row's Unknown transferred shows — rather than a fabricated zero", () => {
    const failed: FileOutcomeRow = {
      Settled: { path: "/broken.bin", result: "Failed", transferred: "Unknown", total: { Known: 512 } },
    };
    expect(fileOutcomeTransferred(failed, undefined)).toBe("—");
  });

  it("a non-streaming action's succeeded row shows — for transferred, not its planned size", () => {
    // A same-filesystem rename or a delete moved no bytes, so the engine
    // sends `transferred: "Unknown"` (task 9.3 fix round). The size is still
    // known; the amount transferred is not, and the column must say so.
    const renamed: FileOutcomeRow = {
      Settled: { path: "/new.txt", result: "Succeeded", transferred: "Unknown", total: { Known: 3_571 } },
    };
    expect(fileOutcomeTransferred(renamed, undefined)).toBe("—");
    expect(fileOutcomeTransferred(renamed, undefined)).not.toContain(formatBytes(3_571));
  });

  it("an item whose size nobody knows renders unknown, never 0 B", () => {
    // A trash item: the scan keeps no size, so both fields are unknown on the
    // wire. `0 B / 0 B` here would state, as a fact, that a real file with
    // real content is empty.
    const trashedPending: FileOutcomeRow = { Pending: { path: "/gone.bin", total: "Unknown" } };
    const trashedSettled: FileOutcomeRow = {
      Settled: { path: "/gone.bin", result: "Succeeded", transferred: "Unknown", total: "Unknown" },
    };
    expect(fileOutcomeTransferred(trashedPending, undefined)).toBe("—");
    expect(fileOutcomeTransferred(trashedSettled, undefined)).toBe("—");
    expect(fileOutcomeTransferred(trashedSettled, undefined)).not.toContain(formatBytes(0));
  });

  it("reads a pending row's own total, never a current_item value from a different row", () => {
    const current: CurrentItem = {
      path: "/Movies/sample-movie.mp4",
      total: { Known: 800_000_000 },
      transferred: { Known: 440_000_000 },
    };
    const other: FileOutcomeRow = { Pending: { path: "/Movies/notes.txt", total: { Known: 4_096 } } };
    // `current`'s own numbers must never leak into a non-matching row: a
    // not-yet-started pending row shows a real zero transferred against its
    // *own* total, not `current`'s path, transferred or total.
    expect(fileOutcomeTransferred(other, current)).toBe(`${formatBytes(0)} / ${formatBytes(4_096)}`);
    expect(fileOutcomeTransferred(other, current)).not.toBe(
      `${formatBytes(current.transferred !== "Unknown" ? current.transferred.Known : 0)} / ${formatBytes(current.total !== "Unknown" ? current.total.Known : 0)}`,
    );
  });

  it("the one legitimate live value: a pending row matching current_item's path shows its live so-far bytes", () => {
    const current: CurrentItem = {
      path: "/Movies/sample-movie.mp4",
      total: { Known: 800_000_000 },
      transferred: { Known: 440_000_000 },
    };
    const transferring: FileOutcomeRow = {
      Pending: { path: current.path, total: { Known: 800_000_000 } },
    };
    const expected = `${formatBytes(current.transferred !== "Unknown" ? current.transferred.Known : 0)} / ${formatBytes(current.total !== "Unknown" ? current.total.Known : 0)}`;
    expect(fileOutcomeTransferred(transferring, current)).toBe(expected);
  });
});

describe("Expired rows have no filename to invent", () => {
  it("names Expired as — rather than a placeholder path", () => {
    expect(fileOutcomeName("Expired")).toBe("—");
    expect(fileOutcomeName({ Pending: { path: "/dst/notes.txt", total: { Known: 10 } } })).toBe("notes.txt");
  });
});

describe("bounded paging — page size is under the API cap and loaded/total is visible", () => {
  it("uses a page size at most MAX_FILE_OUTCOME_WINDOW_LEN", () => {
    expect(MAX_FILE_OUTCOME_WINDOW_LEN).toBe(128);
    expect(FILE_OUTCOME_PAGE_SIZE).toBeLessThanOrEqual(MAX_FILE_OUTCOME_WINDOW_LEN);
    expect(FILE_OUTCOME_PAGE_SIZE).toBeGreaterThan(0);
  });

  it("reports retained range from the window fields, not a guessed slice", () => {
    const page = window_(
      [
        "Expired",
        {
          Settled: {
            path: "/kept.txt",
            result: "Succeeded",
            transferred: { Known: 10 },
            total: { Known: 10 },
          },
        },
      ],
      {
        total: 40,
        retained_from: 12,
      },
    );
    // rows[0] is absolute file 12 — the range names positions, not "from 0".
    expect(retainedRangeText(page, page.retained_from)).toBe(`Files 13–${12 + page.rows.length} of 40`);
    expect(hasMoreFileOutcomes(page, 40 - page.rows.length)).toBe(false);
    expect(hasMoreFileOutcomes(page, 12)).toBe(true);
  });
});

describe("tab labels carry the authoritative counts", () => {
  it("Files uses the outcome window total and Issues uses the error window total", () => {
    expect(filesTabLabel(4)).toBe("Files 4");
    expect(issuesTabLabel(0)).toBe("Issues 0");
    expect(issuesTabLabel(2)).toBe("Issues 2");
  });
});

describe("per-row status icon — one vendored glyph per distinct state, text stays too", () => {
  const settled = (result: "Succeeded" | "Skipped" | "Failed"): FileOutcomeRow => ({
    Settled: {
      path: "/a",
      result,
      transferred: result === "Failed" ? "Unknown" : { Known: 1 },
      total: { Known: 1 },
    },
  });

  it("uses a distinct icon for every reachable state — no two states collapse onto one glyph", () => {
    const pending: FileOutcomeRow = { Pending: { path: "/w.bin", total: { Known: 1 } } };
    const icons = [
      fileOutcomeIcon("Expired", {}),
      fileOutcomeIcon(pending, {}),
      fileOutcomeIcon(pending, { currentPath: "/w.bin" }),
      fileOutcomeIcon(settled("Succeeded"), {}),
      fileOutcomeIcon(settled("Skipped"), {}),
      fileOutcomeIcon(settled("Failed"), {}),
    ];
    expect(new Set(icons).size).toBe(icons.length);
  });

  it("the transferring pending row's icon differs from a merely-waiting one", () => {
    const pending: FileOutcomeRow = { Pending: { path: "/w.bin", total: { Known: 1 } } };
    expect(fileOutcomeIcon(pending, { currentPath: "/w.bin" })).not.toBe(
      fileOutcomeIcon(pending, { currentPath: "/other.bin" }),
    );
  });

  it("only a failed row's icon takes the danger tone", () => {
    expect(fileOutcomeIconTone(settled("Failed"))).toBe("danger");
    expect(fileOutcomeIconTone(settled("Succeeded"))).not.toBe("danger");
    expect(fileOutcomeIconTone(settled("Skipped"))).not.toBe("danger");
    expect(fileOutcomeIconTone("Expired")).not.toBe("danger");
  });

  it("labels delete, trash, and rename outcomes with their own verb", () => {
    const ok: FileOutcomeRow = {
      Settled: { path: "/tmp/a.txt", result: "Succeeded", transferred: "Unknown", total: { Known: 10 } },
    };
    expect(fileOutcomeState(ok, { verb: "delete" })).toBe("Deleted");
    expect(fileOutcomeState(ok, { verb: "trash" })).toBe("Moved to Trash");
    expect(fileOutcomeState(ok, { verb: "rename" })).toBe("Renamed");
  });

  it("explains empty file outcome panels clearly when nothing was retained or there are no files", () => {
    expect(fileOutcomesEmptyNote(window_([], { total: 537, retained_from: 537 }))).toBe(
      "Individual file rows weren't saved for this operation.",
    );
    expect(fileOutcomesEmptyNote(window_([], { total: 0, retained_from: 0 }))).toBe(
      "No file entries for this operation.",
    );
    expect(fileOutcomesEmptyNote(window_(["Expired"], { total: 1, retained_from: 1 }))).toBeUndefined();
  });
});
