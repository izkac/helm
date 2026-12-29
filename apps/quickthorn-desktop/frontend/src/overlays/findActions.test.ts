/**
 * workspace-find-redesign task 4.2 — the Find controller's dismissal
 * actions, over the fake core session.
 *
 * desktop-find "Jump, show in pane, hide and discard act through core
 * commands": Discard dispatches `find.cancel` and reports discarded only
 * after core accepted it; a refused Jump / Show in pane / Stop / Discard
 * keeps the last state, records why on the snapshot (the dialog shows it)
 * and stays retryable.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { createFindController, FIND_POLL_MS } from "./find";
import { apiError, findBackend, type FindBackendOptions } from "./findTestBackend";

const HITS = Array.from({ length: 4 }, (_, index) => ({ path: `/search/file-${index}.txt` }));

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

describe("Discard search", () => {
  for (const heldQuery of ["FindStatus", "FindResults"] as const) {
    it(`review UI-001: a late ${heldQuery} response cannot restore discarded results`, async () => {
      const backend = findBackend({ hits: HITS, complete: true });
      let hold = false;
      let release: () => void = () => undefined;
      let entered: () => void = () => undefined;
      const gate = new Promise<void>((resolve) => { release = resolve; });
      const seen = new Promise<void>((resolve) => { entered = resolve; });
      const controller = createFindController({
        query: async (query) => {
          const answer = await backend.query(query);
          if (hold && typeof query === "object" && heldQuery in query) {
            entered();
            await gate;
          }
          return answer;
        },
        dispatch: backend.dispatch,
      });
      controller.setOpen(true);
      controller.setForm({ name: "file", scope: "custom", root: "/search" });
      await controller.start();
      hold = true;
      const pending = controller.refresh();
      await seen;

      expect(await controller.discard()).toBe(true);
      release();
      await pending;

      expect(controller.snapshot().discarded).toBe(true);
      expect(controller.snapshot().session).toBeNull();
      expect(controller.snapshot().hits).toEqual([]);
      expect(controller.snapshot().polling).toBe(false);
      expect(controller.snapshot().form.name).toBe("file");
    });
  }

  it("dispatches find.cancel and reports discarded only after core accepts", async () => {
    const { backend, controller } = await searching();
    const release = backend.holdCommand("find.cancel");

    const pending = controller.discard();
    await vi.advanceTimersByTimeAsync(0);
    expect(backend.executed()).toContain("find.cancel");
    expect(controller.snapshot().discarded, "nothing is claimed before core answers").toBe(false);
    expect(controller.snapshot().session).toBe(backend.session);

    release();
    expect(await pending).toBe(true);
    const after = controller.snapshot();
    expect(after.discarded).toBe(true);
    expect(after.session).toBeNull();
    expect(after.hits).toEqual([]);
    expect(after.form.name, "the draft is kept").toBe("file");
    expect(after.draftChanged, "nothing submitted is on screen any more").toBe(false);
    expect(after.polling).toBe(false);
  });

  it("review UI-001: a response during pending discard cannot leave polling scheduled", async () => {
    const backend = findBackend({ hits: HITS, complete: false });
    let hold = false;
    let releasePage: () => void = () => undefined;
    let entered: () => void = () => undefined;
    const gate = new Promise<void>((resolve) => { releasePage = resolve; });
    const seen = new Promise<void>((resolve) => { entered = resolve; });
    const controller = createFindController({
      query: async (query) => {
        const answer = await backend.query(query);
        if (hold && typeof query === "object" && "FindResults" in query) {
          entered();
          await gate;
        }
        return answer;
      },
      dispatch: backend.dispatch,
    });
    controller.setOpen(true);
    controller.setForm({ name: "file", scope: "custom", root: "/search" });
    await controller.start();
    hold = true;
    const reading = controller.refresh();
    await seen;
    const releaseCancel = backend.holdCommand("find.cancel");
    const discarding = controller.discard();
    await vi.advanceTimersByTimeAsync(0);

    releasePage();
    await reading;
    releaseCancel();
    expect(await discarding).toBe(true);
    const queries = backend.queries.length;
    await vi.advanceTimersByTimeAsync(FIND_POLL_MS * 3);

    expect(backend.queries.length, "successful discard ends all observation").toBe(queries);
    expect(controller.snapshot().discarded).toBe(true);
    expect(controller.snapshot().session).toBeNull();
  });

  it("a refused discard keeps the session, rows and observation and says why", async () => {
    const { backend, controller } = await searching();
    const rows = controller.snapshot().hits;
    backend.failCommand("find.cancel", apiError("Internal", "core is busy"));

    expect(await controller.discard()).toBe(false);
    const after = controller.snapshot();
    expect(after.discarded).toBe(false);
    expect(after.session).toBe(backend.session);
    expect(after.hits).toEqual(rows);
    expect(after.actionError).toEqual({
      action: "discard",
      message: expect.stringContaining("core is busy"),
      hit: null,
      session: backend.session,
    });
    expect(after.polling, "the running search is still observed").toBe(true);

    backend.failCommand("find.cancel", null);
    expect(await controller.discard(), "the same action can be retried").toBe(true);
    expect(controller.snapshot().actionError).toBeNull();
    expect(controller.snapshot().discarded).toBe(true);
  });
});

describe("refused actions are recorded, not only logged", () => {
  const cases = [
    { action: "jump", id: "find.jump", run: (c: ReturnType<typeof createFindController>) => c.jump(1) },
    { action: "feed", id: "find.feed_to_listbox", run: (c: ReturnType<typeof createFindController>) => c.feedToListbox() },
    { action: "stop", id: "find.stop", run: (c: ReturnType<typeof createFindController>) => c.stop() },
  ] as const;

  for (const entry of cases) {
    it(`${entry.id} refused: the failure is on the snapshot and the search is still observed`, async () => {
      const { backend, controller } = await searching();
      const rows = controller.snapshot().hits;
      backend.failCommand(entry.id, apiError("Internal", `${entry.id} was refused`));

      expect(await entry.run(controller)).toBe(false);
      const after = controller.snapshot();
      // What was refused, with what it addressed — so any later mount of the
      // dialog can offer Try again for exactly that action.
      expect(after.actionError).toEqual({
        action: entry.action,
        message: expect.stringContaining(`${entry.id} was refused`),
        hit: entry.action === "jump" ? 1 : null,
        session: backend.session,
      });
      expect(after.hits).toEqual(rows);
      expect(after.polling, "a refused action does not stop observing the walk").toBe(true);

      backend.failCommand(entry.id, null);
      expect(await entry.run(controller)).toBe(true);
      expect(controller.snapshot().actionError).toBeNull();
    });
  }
});
