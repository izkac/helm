/**
 * workspace-find-redesign task 3.4 — distinct, honest Find states from core's
 * authoritative observation, never from the legacy `complete` flag alone:
 *
 * Ready · Starting · Searching · Stopped (partial, `outcome: stopped`) ·
 * Complete (`exhausted` + `coverage.complete`) · Finished with skipped items
 * (`exhausted`, coverage incomplete — counts by reason, paged details) ·
 * No matches · Failed (with cause, Retry repeats the submitted search) ·
 * Stale (a refresh of prior results failed: the rows stay, labelled, with a
 * retry — never presented as fresh).
 */
import { describe, expect, it } from "vitest";

import type { FindCoverage, FindOutcome, FindQueryInfo } from "../generated/api";

import {
  argsFromQuery,
  coverageReasons,
  createFindController,
  findFooterLabel,
  findViewState,
  type FindSnapshot,
} from "./find";
import { findBackend } from "./findTestBackend";

type LabelInput = Parameters<typeof findFooterLabel>[0];

function observed(partial: Partial<LabelInput> & { outcome: FindOutcome | null }): LabelInput {
  return {
    failed: false,
    error: null,
    complete: partial.outcome !== "running",
    phase: partial.outcome === "running" ? "Streaming" : "Complete",
    total: 12,
    scanned: 340,
    currentDir: null,
    loading: false,
    polling: partial.outcome === "running",
    coverage: null,
    stale: false,
    ...partial,
  };
}

const COMPLETE: FindCoverage = { complete: true, roots: [{ state: "complete" }] };
const GAPS: FindCoverage = {
  complete: false,
  skipped_unreadable: 2,
  skipped_listing_failures: 1,
  roots: [{ state: "partial" }, { state: "failed" }],
};

describe("status wording follows the outcome core reports", () => {
  it("says Stopped for a stopped walk — never Complete", () => {
    const label = findFooterLabel(observed({ outcome: "stopped", coverage: { complete: false } }));
    expect(label).toBe("Stopped · 12 hits · 340 scanned");
  });

  it("says Complete only for an exhausted walk with complete coverage", () => {
    expect(findFooterLabel(observed({ outcome: "exhausted", coverage: COMPLETE }))).toBe(
      "Complete · 12 hits · 340 scanned",
    );
    expect(findFooterLabel(observed({ outcome: "exhausted", coverage: GAPS }))).toBe(
      "Finished, some items skipped · 12 hits · 340 scanned",
    );
    // Coverage unknown (an older core): finished, with no claim either way.
    expect(findFooterLabel(observed({ outcome: "exhausted", coverage: null }))).toBe(
      "Finished · 12 hits · 340 scanned",
    );
  });

  it("never relabels an unknown outcome as a completed search", () => {
    const label = findFooterLabel(observed({ outcome: "unknown", coverage: COMPLETE }));
    expect(label).not.toContain("Complete");
    expect(label).toBe("Finished · 12 hits · 340 scanned");
  });

  it("says No matches for a successful empty search", () => {
    expect(findFooterLabel(observed({ outcome: "exhausted", total: 0, coverage: COMPLETE }))).toBe(
      "No matches · 340 scanned",
    );
    expect(findFooterLabel(observed({ outcome: "exhausted", total: 0, coverage: GAPS }))).toBe(
      "No matches, some items skipped · 340 scanned",
    );
    expect(findFooterLabel(observed({ outcome: "stopped", total: 0 }))).toBe(
      "Stopped · 0 hits · 340 scanned",
    );
  });

  it("labels results a refresh failed to update as not refreshed", () => {
    expect(
      findFooterLabel(observed({ outcome: "exhausted", coverage: COMPLETE, stale: true, error: "bridge down" })),
    ).toBe("Not refreshed · 12 hits · 340 scanned");
  });

  it("keeps the running wording", () => {
    expect(findFooterLabel(observed({ outcome: "running", currentDir: "/tmp/big" }))).toBe(
      "Searching… 12 hits · 340 scanned · /tmp/big",
    );
  });
});

function snap(partial: Partial<FindSnapshot>): Pick<
  FindSnapshot,
  "failed" | "stale" | "error" | "errorField" | "loading" | "phase" | "session" | "polling" | "complete" | "outcome" | "coverage" | "total"
> {
  return {
    failed: false,
    stale: false,
    error: null,
    errorField: null,
    loading: false,
    phase: "Complete",
    session: 3,
    polling: false,
    complete: true,
    outcome: "exhausted",
    coverage: COMPLETE,
    total: 4,
    ...partial,
  };
}

describe("one view state per observation", () => {
  it("tells every state apart", () => {
    expect(findViewState(snap({ session: null, phase: null, complete: false, outcome: null, total: 0 }))).toBe(
      "ready",
    );
    expect(findViewState(snap({ session: null, phase: null, loading: true, complete: false, outcome: null }))).toBe(
      "starting",
    );
    expect(findViewState(snap({ outcome: "running", complete: false, polling: true, phase: "Streaming" }))).toBe(
      "searching",
    );
    expect(findViewState(snap({ outcome: "stopped" }))).toBe("stopped");
    expect(findViewState(snap({}))).toBe("complete");
    expect(findViewState(snap({ coverage: GAPS }))).toBe("incomplete");
    expect(findViewState(snap({ coverage: null }))).toBe("finished");
    expect(findViewState(snap({ outcome: "unknown" }))).toBe("finished");
    expect(findViewState(snap({ total: 0 }))).toBe("empty");
    expect(findViewState(snap({ failed: true, outcome: "failed", error: "gone" }))).toBe("failed");
    expect(findViewState(snap({ stale: true, error: "bridge down" }))).toBe("stale");
    expect(findViewState(snap({ session: null, error: "bridge down", outcome: null, total: 0 }))).toBe("error");
    // A field refusal leaves the results' own state in place.
    expect(findViewState(snap({ error: "Invalid max depth: -1", errorField: "maxDepth" }))).toBe("complete");
  });
});

describe("coverage counts by reason", () => {
  it("names each non-zero reason, and failed roots", () => {
    expect(coverageReasons(COMPLETE)).toEqual([]);
    expect(coverageReasons(GAPS)).toEqual(["2 unreadable", "1 folder could not be listed", "1 search folder failed"]);
    expect(
      coverageReasons({
        complete: false,
        skipped_binary: 1,
        skipped_invalid_encoding: 3,
        skipped_over_limit: 1,
        skipped_online_only: 5,
        skipped_unknown_metadata: 4,
        skipped_listing_failures: 2,
      }),
    ).toEqual([
      "3 not UTF-8 text",
      "1 binary",
      "1 too large to scan",
      "5 online only (not downloaded)",
      "4 without a modified time",
      "2 folders could not be listed",
    ]);
  });
});

function query(partial: Partial<FindQueryInfo> = {}): FindQueryInfo {
  return {
    name: { text: "*.txt", truncated: false },
    root: { text: "/a", truncated: false },
    roots: [{ path: { text: "/a", truncated: false } }],
    match_case: false,
    regex: false,
    whole_words: false,
    target: "all",
    ...partial,
  };
}

describe("repeating the submitted search", () => {
  it("rebuilds find.start args from the recorded query, roots and remote identity kept", () => {
    const remote = { protocol: "smb", host: "srv", share: "s", relative_path: "d" } as const;
    expect(
      argsFromQuery(
        query({
          roots: [
            { path: { text: "/a", truncated: false } },
            { path: { text: "/mnt/s/d", truncated: false }, remote },
          ],
          name_mode: "exact",
          name_match_case: true,
          content: { text: "x", truncated: false },
          content_mode: "not_contains",
          size_min: 10,
          modified: { kind: "older_than", amount: 2, unit: "days" },
          hidden: "exclude",
          exclude_folders: [".git"],
          extension_groups: ["code"],
          max_depth: 0,
          target: "files",
        }),
      ),
    ).toEqual({
      name: "*.txt",
      scope: "custom",
      roots: [{ path: "/a" }, { path: "/mnt/s/d", remote }],
      name_mode: "exact",
      name_match_case: true,
      content: "x",
      content_mode: "not_contains",
      target: "files",
      size_min: 10,
      modified: { kind: "older_than", amount: 2, unit: "days" },
      hidden: "exclude",
      exclude_folders: [".git"],
      extension_groups: ["code"],
      max_depth: 0,
    });
  });

  it("refuses to repeat a query core only kept a prefix of", () => {
    expect(argsFromQuery(query({ name: { text: "abc", truncated: true } }))).toBeNull();
  });
});

describe("controller states", () => {
  function controllerFor(backend: ReturnType<typeof findBackend>) {
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch, pollMs: 60_000 });
    find.setOpen(true);
    return find;
  }

  it("keeps prior rows, labelled stale, when a refresh fails — and clears it on a good refresh", async () => {
    const backend = findBackend({ hits: [{ path: "/search/a" }, { path: "/search/b" }] });
    const find = controllerFor(backend);
    find.setForm({ name: "x", root: "/search" });
    await find.start();
    const before = find.snapshot();
    expect(before.stale).toBe(false);

    backend.setFailing(new Error("bridge down"));
    await find.refresh();
    const stale = find.snapshot();
    expect(stale.stale).toBe(true);
    expect(stale.error).toBe("bridge down");
    expect(stale.hits).toEqual(before.hits);
    expect(stale.session).toBe(before.session);
    expect(stale.query).toEqual(before.query);
    expect(stale.polling).toBe(false);

    backend.setFailing(null);
    await find.refresh();
    expect(find.snapshot().stale).toBe(false);
    expect(find.snapshot().error).toBeNull();
    expect(find.snapshot().hits).toEqual(before.hits);
  });

  it("observes the stopped outcome right after Stop", async () => {
    const backend = findBackend({ hits: [{ path: "/search/a" }], complete: false });
    const find = controllerFor(backend);
    find.setForm({ name: "x", root: "/search" });
    await find.start();
    expect(find.snapshot().outcome).toBe("running");
    await find.stop();
    expect(find.snapshot().outcome).toBe("stopped");
    expect(find.snapshot().polling).toBe(false);
    expect(find.snapshot().hits).toHaveLength(1);
  });

  it("carries coverage and pages skipped details for the session", async () => {
    const backend = findBackend({
      hits: [],
      session: 9,
      coverage: GAPS,
      skipped: Array.from({ length: 60 }, (_, index) => ({
        path: { text: `/search/f${index}`, truncated: false },
        reason: "unreadable" as const,
      })),
    });
    const find = controllerFor(backend);
    find.setForm({ name: "x", root: "/search" });
    await find.start();
    expect(find.snapshot().coverage).toEqual(GAPS);

    await find.loadSkipped(0);
    const first = find.snapshot().skipped!;
    expect(first.entries.map((entry) => entry.path.text)).toEqual(
      Array.from({ length: 50 }, (_, index) => `/search/f${index}`),
    );
    await find.loadSkipped(50);
    expect(find.snapshot().skipped!.entries).toHaveLength(60);
    const asked = backend.queries.flatMap((q) => (typeof q === "object" && "FindSkipped" in q ? [q.FindSkipped] : []));
    expect(asked).toEqual([
      { session: 9, offset: 0, len: 50 },
      { session: 9, offset: 50, len: 50 },
    ]);
  });

  it("retries a failed search with the submitted criteria, not the edited draft", async () => {
    const backend = findBackend({
      hits: [],
      outcome: "failed",
      failure: { kind: "Vfs", reason: "no such folder", target: "/gone" },
    });
    const find = controllerFor(backend);
    find.setForm({ name: "x", root: "/gone" });
    await find.start();
    expect(find.snapshot().failed).toBe(true);
    find.setForm({ name: "edited" });
    await find.retry();
    expect(backend.starts()).toEqual([
      { name: "x", root: "/gone" },
      { name: "x", root: "/gone" },
    ]);
  });
});
