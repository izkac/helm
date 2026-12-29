/**
 * workspace-find-redesign task 4.1 — the Find controller's hidden
 * (background) life, over the fake core session.
 *
 * desktop-find "Jump, show in pane, hide and discard act through core
 * commands" and "Desktop find has honest state and visual acceptance":
 * hiding the dialog never cancels; while hidden a running search is watched
 * with the rows-free `Query::FindStatus` only (never a `FindResults` window)
 * at a bounded cadence that stops once the walk settles; Stop works while
 * hidden and a reopened stopped search says Stopped.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Query } from "../generated/api";
import {
  createFindController,
  FIND_BACKGROUND_MAX_FAILURES,
  FIND_BACKGROUND_POLL_MS,
  FIND_POLL_MS,
  findFooterLabel,
  findViewState,
} from "./find";
import { apiError, findBackend, type FindBackendOptions } from "./findTestBackend";

const HITS = Array.from({ length: 4 }, (_, index) => ({ path: `/search/file-${index}.txt` }));

function kinds(queries: Query[]): string[] {
  return queries.map((q) => (typeof q === "string" ? q : Object.keys(q)[0]!));
}

async function searching(options: Partial<FindBackendOptions> = {}) {
  const backend = findBackend({ hits: HITS, complete: false, ...options });
  const controller = createFindController({
    query: backend.query,
    dispatch: backend.dispatch,
    pollMs: FIND_POLL_MS,
  });
  controller.setOpen(true);
  controller.setForm({ name: "file", scope: "custom", root: "/search" });
  await controller.start();
  expect(controller.snapshot().session, "the search started").toBe(backend.session);
  return { backend, controller };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("hidden dialog: background status", () => {
  it("watches a running search with FindStatus only, at a bounded cadence, until it settles", async () => {
    const { backend, controller } = await searching();
    const before = backend.queries.length;

    controller.hide();
    expect(controller.snapshot().open).toBe(false);
    expect(backend.executed(), "hiding never cancels").not.toContain("find.cancel");

    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS * 3);
    const hidden = kinds(backend.queries.slice(before));
    expect(hidden, "one status read per background tick").toEqual(["FindStatus", "FindStatus", "FindStatus"]);
    expect(hidden.filter((kind) => kind === "FindResults"), "no result rows while hidden").toHaveLength(0);
    expect(findViewState(controller.snapshot())).toBe("searching");
    expect(controller.snapshot().total).toBe(HITS.length);

    backend.settleAs("exhausted");
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS);
    expect(findViewState(controller.snapshot())).toBe("complete");
    const settled = backend.queries.length;
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS * 5);
    expect(backend.queries.length, "polling stops once the walk settled").toBe(settled);
  });

  it("does not poll a settled search it hides", async () => {
    const { backend, controller } = await searching({ complete: true });
    const before = backend.queries.length;
    controller.hide();
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS * 5);
    expect(backend.queries.length).toBe(before);
    expect(controller.snapshot().session, "retained results stay reopenable").toBe(backend.session);
  });

  it("stops while hidden with find.stop and FindStatus only; the reopened search says Stopped", async () => {
    const { backend, controller } = await searching();
    controller.hide();
    const before = backend.queries.length;

    await controller.stop();
    expect(backend.executed()).toContain("find.stop");
    expect(backend.executed()).not.toContain("find.cancel");
    const hidden = kinds(backend.queries.slice(before));
    expect(hidden).toContain("FindStatus");
    expect(hidden, "no result rows while hidden").not.toContain("FindResults");
    expect(findViewState(controller.snapshot())).toBe("stopped");

    // Reopen: the retained hits are read again and labelled Stopped.
    controller.setOpen(true);
    await controller.resume();
    const reopened = controller.snapshot();
    expect(findViewState(reopened)).toBe("stopped");
    expect(findFooterLabel(reopened)).toMatch(/^Stopped · 4 hits/);
    expect(reopened.hits.map((hit) => hit.path)).toEqual(HITS.map((hit) => hit.path));
  });

  it("reopening stops the background watch", async () => {
    const { backend, controller } = await searching();
    controller.hide();
    controller.setOpen(true);
    await controller.resume();
    controller.stopPolling();
    const before = backend.queries.length;
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS * 3);
    expect(backend.queries.length).toBe(before);
  });

  it("drops the background status when the workspace search is gone", async () => {
    const { backend, controller } = await searching();
    controller.hide();
    // Another client discarded it (core answers NoFindSession from now on).
    await backend.dispatch({ Execute: { id: "find.cancel" } });
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS);
    expect(controller.snapshot().session).toBeNull();
    const after = backend.queries.length;
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS * 3);
    expect(backend.queries.length).toBe(after);
  });

  it("hidden while the first result window is still loading: the watch starts when it lands", async () => {
    const backend = findBackend({ hits: HITS, complete: false });
    // Hold the first status read after find.start (the dialog's first window).
    let release: () => void = () => undefined;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });
    let holding = true;
    const controller = createFindController({
      query: async (q) => {
        if (holding && typeof q === "object" && "FindStatus" in q) {
          holding = false;
          await held;
        }
        return backend.query(q);
      },
      dispatch: backend.dispatch,
      pollMs: FIND_POLL_MS,
    });
    controller.setOpen(true);
    controller.setForm({ name: "file", scope: "custom", root: "/search" });
    const started = controller.start();
    await vi.advanceTimersByTimeAsync(0);
    expect(controller.snapshot().session, "the first window has not landed").toBeNull();

    controller.hide();
    release();
    await started;
    expect(controller.snapshot().session).toBe(backend.session);

    const before = backend.queries.length;
    backend.settleAs("stopped");
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS);
    expect(kinds(backend.queries.slice(before)), "the hidden search is watched").toEqual(["FindStatus"]);
    expect(findViewState(controller.snapshot()), "the statusbar does not freeze on Searching").toBe("stopped");
  });

  it("keeps watching through a transient status failure, and gives up only after a bounded run of them", async () => {
    const { backend, controller } = await searching();
    controller.hide();
    backend.setFailing(apiError("Internal", "core is busy"));
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS);
    expect(controller.snapshot().stale, "the note says the count is not fresh").toBe(true);
    expect(controller.snapshot().session, "the search is kept").toBe(backend.session);

    backend.setFailing(null);
    backend.settleAs("exhausted");
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS);
    expect(controller.snapshot().stale, "the next read recovers").toBe(false);
    expect(findViewState(controller.snapshot())).toBe("complete");

    // A run of failures past the bound ends the watch (no endless polling).
    const second = await searching();
    second.controller.hide();
    second.backend.setFailing(apiError("Internal", "core is gone"));
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS * FIND_BACKGROUND_MAX_FAILURES);
    const reads = second.backend.queries.length;
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS * 3);
    expect(second.backend.queries.length, "the watch stopped after the bound").toBe(reads);
    expect(second.controller.snapshot().stale).toBe(true);
  });
});
