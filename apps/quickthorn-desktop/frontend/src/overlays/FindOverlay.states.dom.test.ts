/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 3.4 — the Find dialog's states rendered for
 * real (jsdom) over the real controller and a fake core session: Ready,
 * Searching, Stopped (also after reopen), Complete, Finished with skipped
 * items (counts by reason and paged details), No matches, Failed with Retry,
 * and Stale rows after a failed refresh — each distinct, none presented as
 * another.
 */
import { afterEach, describe, expect, it } from "vitest";

import {
  byTestId,
  clickTestId,
  maybeTestId,
  mountFind,
  settle,
  shown,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";

afterEach(() => unmountAll());

const HITS = [{ path: "/search/a.txt" }, { path: "/search/sub/b.txt" }];

function footer(): string {
  return byTestId("find-footer").textContent?.trim() ?? "";
}

function rows(): HTMLElement[] {
  return [...byTestId("find-results").querySelectorAll<HTMLElement>('[role="option"]')];
}

async function searched(options: Parameters<typeof mountFind>[0]) {
  const mounted = mountFind({ activePanePath: "/search", ...options });
  await settle();
  await typeInto("find-name-input", "txt");
  await clickTestId("find-start");
  return mounted;
}

describe("Search progress", () => {
  it("counts processed files separately from entries and matches", async () => {
    await searched({ hits: HITS, complete: false, progress: {
      elapsed_ms: 5000, content: { processed: 100, discovered: 400, discovery_complete: true },
    } });
    const bar = byTestId("find-progress");
    expect(bar.getAttribute("aria-valuenow")).toBe("100");
    expect(bar.getAttribute("aria-valuemax")).toBe("400");
    const text = byTestId("find-progress-detail").textContent;
    expect(text).toContain("100 of 400 files");
    expect(text).toContain("25%");
    expect(text).toContain("15s left");
    expect(footer()).toContain("2 hits");
  });

  it("labels growing totals without claiming an overall percentage", async () => {
    await searched({ hits: [], complete: false, progress: {
      elapsed_ms: 5000, content: { processed: 100, discovered: 400, discovery_complete: false },
    } });
    expect(byTestId("find-progress").hasAttribute("aria-valuenow")).toBe(false);
    const text = byTestId("find-progress-detail").textContent;
    expect(text).toContain("100 of 400 files found so far");
    expect(text).not.toContain("%");
    expect(text).toContain("15s for known files");
  });

  it("keeps the final duration on an empty search after a draft edit", async () => {
    await searched({ hits: [], progress: { elapsed_ms: 65321 } });
    await typeInto("find-name-input", "another");
    expect(footer()).toContain("No matches");
    expect(footer()).toContain("1m 05s");
    expect(maybeTestId("find-progress")).toBeNull();
  });
});

describe("Ready", () => {
  it("invites a search without a fake zero-results state", async () => {
    mountFind({ hits: [], activePanePath: "/search" });
    await settle();
    expect(footer()).toBe("Ready");
    expect(shown(byTestId("find-state-ready"))).toBe(true);
    expect(shown(byTestId("find-results")), "no empty result list stands in for Ready").toBe(false);
    const dialog = byTestId("find-overlay").textContent ?? "";
    expect(dialog).not.toMatch(/0 hits|No matches/);
    expect(maybeTestId("find-error")).toBeNull();
  });
});

describe("Searching and Stopped", () => {
  it("offers Stop search while running and says Stopped after it, keeping the partial rows", async () => {
    const { backend } = await searched({ hits: HITS, complete: false });
    expect(footer()).toMatch(/^Searching…/);
    expect(shown(byTestId("find-progress"))).toBe(true);
    expect(byTestId("find-start").textContent?.trim()).toBe("Stop search");

    await clickTestId("find-start");
    expect(backend.executed()).toContain("find.stop");
    expect(footer()).toBe("Stopped · 2 hits · 6 scanned");
    expect(footer()).not.toContain("Complete");
    expect(rows()).toHaveLength(2);
    expect(maybeTestId("find-progress")).toBeNull();
    expect(byTestId("find-start").textContent?.trim()).toBe("Search");
  });

  it("still says Stopped when a stopped search is reopened", async () => {
    mountFind({ hits: HITS, live: true, outcome: "stopped", resumeOnMount: true, activePanePath: "/search" });
    await settle();
    expect(footer()).toMatch(/^Stopped · 2 hits/);
    expect(rows()).toHaveLength(2);
  });
});

describe("Complete, skipped items and No matches", () => {
  it("says Complete for an exhausted walk with full coverage", async () => {
    await searched({ hits: HITS });
    expect(footer()).toBe("Complete · 2 hits · 6 scanned");
    expect(maybeTestId("find-coverage")).toBeNull();
  });

  it("counts skipped items by reason and pages their details", async () => {
    const { backend } = await searched({
      hits: HITS,
      session: 4,
      coverage: { complete: false, skipped_unreadable: 2, skipped_listing_failures: 1 },
      skipped: [
        { path: { text: "/search/locked.txt", truncated: false }, reason: "unreadable" },
        { path: { text: "/search/secret", truncated: false }, reason: "listing_failed" },
      ],
    });
    expect(footer()).toBe("Finished, some items skipped · 2 hits · 6 scanned");
    const coverage = byTestId("find-coverage");
    expect(coverage.textContent).toContain("2 unreadable");
    expect(coverage.textContent).toContain("1 folder could not be listed");
    expect(maybeTestId("find-skipped")).toBeNull();

    await clickTestId("find-skipped-toggle");
    const list = byTestId("find-skipped");
    const entries = [...list.querySelectorAll("li")].map((item) => item.textContent);
    expect(entries).toEqual(["/search/locked.txt — unreadable", "/search/secret — could not be listed"]);
    expect(backend.queries).toContainEqual({ FindSkipped: { session: 4, offset: 0, len: 50 } });
    expect(rows(), "the results stay").toHaveLength(2);
  });

  it("shows a successful empty search with its scope and a route back to the criteria", async () => {
    await searched({ hits: [] });
    expect(footer()).toBe("No matches · 0 scanned");
    const empty = byTestId("find-state-empty");
    expect(shown(empty)).toBe(true);
    expect(empty.textContent).toContain("No matches");
    expect(empty.textContent).toContain("/search");
    expect(shown(byTestId("find-results")), "the panel replaces the empty list").toBe(false);
    await clickTestId("find-empty-edit");
    expect(document.activeElement).toBe(byTestId("find-name-input"));
  });
});

describe("Failed", () => {
  it("names the cause and retries the submitted search", async () => {
    const { backend } = await searched({
      hits: [],
      outcome: "failed",
      failure: { kind: "Vfs", reason: "path not found: /gone", target: "/gone" },
      coverage: { complete: false, roots: [{ state: "failed" }] },
    });
    expect(footer()).toBe("Failed: path not found: /gone");
    const error = byTestId("find-error");
    expect(error.textContent).toContain("path not found: /gone");
    expect(error.textContent?.toLowerCase()).toContain("failed");
    expect(maybeTestId("find-state-empty"), "never an empty-success substitute").toBeNull();
    expect(maybeTestId("find-coverage"), "the failure is the whole story, not a coverage gap").toBeNull();

    await typeInto("find-name-input", "edited");
    await clickTestId("find-retry");
    expect(backend.starts()).toEqual([
      { name: "txt", root: "/search" },
      { name: "txt", root: "/search" },
    ]);
  });
});

describe("Stale", () => {
  it("keeps rows labelled stale with a retry when a refresh fails, never as fresh", async () => {
    const { backend, controller } = await searched({ hits: HITS });
    backend.setFailing(new Error("bridge down"));
    await controller.refresh();
    await settle();

    expect(footer()).toBe("Not refreshed · 2 hits · 6 scanned");
    const banner = byTestId("find-stale");
    expect(banner.textContent).toContain("bridge down");
    expect(rows()).toHaveLength(2);
    expect(byTestId("find-results").dataset.stale).toBe("true");
    for (const row of rows()) expect(row.classList.contains("find-overlay__hit--stale")).toBe(true);

    backend.setFailing(null);
    await clickTestId("find-refresh");
    expect(footer()).toBe("Complete · 2 hits · 6 scanned");
    expect(maybeTestId("find-stale")).toBeNull();
    expect(byTestId("find-results").dataset.stale).toBeUndefined();
  });
});
