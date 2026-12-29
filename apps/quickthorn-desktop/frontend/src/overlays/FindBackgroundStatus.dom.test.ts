/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 4.1 — the compact background-search status
 * the workspace chrome shows while the Find dialog is hidden (FIND.md "Close
 * dialog / X / Escape … show a compact background-search status with
 * Reopen/Stop"; desktop-find "Escape hides a running find", "Reopen a
 * stopped search"; the open deferral 2.3: bounded `Query::FindStatus`, no
 * result rows while hidden).
 *
 * Rendered for real over the real controller and the fake core session.
 */
import { render } from "solid-js/web";
import { afterEach, describe, expect, it, vi } from "vitest";

import { createFindController, FIND_BACKGROUND_POLL_MS } from "./find";
import { FindBackgroundStatus } from "./FindBackgroundStatus";
import { findBackend, type FindBackendOptions } from "./findTestBackend";
import { byTestId, maybeTestId, settle } from "./findOverlayHarness";

const disposers: Array<() => void> = [];
afterEach(() => {
  while (disposers.length > 0) disposers.pop()!();
  document.body.innerHTML = "";
  vi.useRealTimers();
});

const HITS = Array.from({ length: 3 }, (_, index) => ({ path: `/search/hit-${index}.txt` }));

async function hiddenSearch(options: Partial<FindBackendOptions> = {}) {
  const backend = findBackend({ hits: HITS, complete: false, ...options });
  const controller = createFindController({ query: backend.query, dispatch: backend.dispatch, pollMs: 60_000 });
  controller.setOpen(true);
  controller.setForm({ name: "hit", scope: "custom", root: "/search" });
  await controller.start();
  controller.hide();
  const onReopen = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  disposers.push(render(() => FindBackgroundStatus({ controller, onReopen }), host));
  await settle();
  return { backend, controller, onReopen };
}

function resultsQueries(backend: ReturnType<typeof findBackend>): number {
  return backend.queries.filter((q) => typeof q === "object" && "FindResults" in q).length;
}

describe("FindBackgroundStatus", () => {
  it("shows a hidden running search's state and count with Reopen and Stop", async () => {
    const { onReopen } = await hiddenSearch();
    const status = byTestId("find-background");
    expect(status.getAttribute("role")).toBe("status");
    expect(status.textContent).toMatch(/Searching/);
    expect(status.textContent).toContain(`${HITS.length} hits`);
    byTestId("find-background-reopen").click();
    expect(onReopen).toHaveBeenCalledTimes(1);
    expect(maybeTestId("find-background-stop")).not.toBeNull();
  });

  it("repaints from FindStatus polls alone while hidden", async () => {
    // Only the poll clock is faked: the render helpers still settle on real ticks.
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    const { backend } = await hiddenSearch();
    const rowsBefore = resultsQueries(backend);
    backend.settleAs("exhausted");
    await vi.advanceTimersByTimeAsync(FIND_BACKGROUND_POLL_MS);
    expect(byTestId("find-background").textContent).toMatch(/Complete · 3 hits/);
    expect(maybeTestId("find-background-stop"), "a settled search has nothing to stop").toBeNull();
    expect(resultsQueries(backend), "zero FindResults while hidden").toBe(rowsBefore);
  });

  it("Stop dispatches find.stop and then reads Stopped, never a result window", async () => {
    const { backend } = await hiddenSearch();
    const rowsBefore = resultsQueries(backend);
    byTestId("find-background-stop").click();
    await settle();
    expect(backend.executed()).toContain("find.stop");
    expect(backend.executed()).not.toContain("find.cancel");
    expect(byTestId("find-background").textContent).toMatch(/Stopped · 3 hits/);
    expect(maybeTestId("find-background-stop")).toBeNull();
    expect(resultsQueries(backend)).toBe(rowsBefore);
  });

  it("renders nothing while the dialog is open or no search exists", async () => {
    const backend = findBackend({ hits: HITS });
    const controller = createFindController({ query: backend.query, dispatch: backend.dispatch, pollMs: 60_000 });
    const host = document.createElement("div");
    document.body.append(host);
    disposers.push(render(() => FindBackgroundStatus({ controller, onReopen: () => undefined }), host));
    await settle();
    expect(maybeTestId("find-background"), "no session").toBeNull();

    controller.setOpen(true);
    controller.setForm({ name: "hit", scope: "custom", root: "/search" });
    await controller.start();
    await settle();
    expect(maybeTestId("find-background"), "the dialog is showing the search itself").toBeNull();
  });
});
