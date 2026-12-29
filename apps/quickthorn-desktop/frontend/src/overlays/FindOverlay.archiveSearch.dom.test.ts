/** @vitest-environment jsdom */
/**
 * archive-content-search task 2.2 — desktop Find dialog "Search archives"
 * checkbox, archive nesting depth validation, hide/reopen persistence, and
 * truthful archive coverage & skipped-item notices.
 */
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  argsFromQuery,
  coverageReasons,
  defaultFindForm,
  formFromCriteria,
  SKIP_REASON_LABEL,
  submittedSummary,
} from "./find";
import {
  byTestId,
  clickTestId,
  maybeTestId,
  mountFind,
  mountWith,
  settle,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";
import { draftFromArgs } from "./findTestBackend";

afterEach(() => unmountAll());

async function pressEscape(target: Element): Promise<KeyboardEvent> {
  const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  if (!event.defaultPrevented) {
    const host = target.closest("dialog");
    if (host != null) {
      const cancel = new Event("cancel", { cancelable: true });
      host.dispatchEvent(cancel);
      if (!cancel.defaultPrevented) host.close();
    }
  }
  await settle();
  return event;
}

describe("desktop Find dialog Search archives", () => {
  it("exposes Search archives checkbox, sends search_archives in find.start, and validates max_archive_depth", async () => {
    const { backend } = mountFind({
      hits: [{ path: "/search/bundle.zip/conf/app.toml", size: 64 }],
      activePanePath: "/search",
    });
    await settle();

    await clickTestId("find-advanced-toggle");
    const checkbox = byTestId<HTMLInputElement>("find-search-archives");
    expect(checkbox.type).toBe("checkbox");
    expect(checkbox.checked).toBe(false);

    checkbox.click();
    await settle();
    expect(checkbox.checked).toBe(true);

    // Invalid archive depth is refused inline before dispatching find.start.
    await typeInto("find-max-archive-depth", "9");
    await clickTestId("find-start");
    expect(backend.starts()).toHaveLength(0);
    expect(byTestId("find-max-archive-depth-error").textContent).toContain("1 and 8");

    // Valid depth dispatches search_archives + max_archive_depth.
    await typeInto("find-max-archive-depth", "3");
    await clickTestId("find-start");
    expect(backend.starts()).toHaveLength(1);
    expect(backend.starts()[0]).toMatchObject({
      search_archives: true,
      max_archive_depth: 3,
    });

    // Search page summarizes active Advanced option and submitted results header shows it.
    expect(byTestId("find-advanced-summary").textContent).toContain("Search archives");
  });

  it("preserves Search archives toggle and truthful archive coverage notice across Esc hide and reopen", async () => {
    const onClose = vi.fn();
    const { backend, controller, unmount } = mountFind({
      hits: [{ path: "/search/bundle.zip/conf/app.toml", size: 64 }],
      activePanePath: "/search",
      onClose,
      coverage: {
        complete: false,
        archives_inspected: 3,
        skipped_archives_encrypted: 1,
        skipped_archives_corrupt: 2,
        skipped_archives_truncated: 1,
        roots: [{ state: "partial" }],
      },
      skipped: [
        {
          path: { text: "/search/secret.zip", truncated: false },
          reason: "archive_encrypted",
          failure: null,
        },
        {
          path: { text: "/search/broken.zip", truncated: false },
          reason: "archive_corrupt",
          failure: null,
        },
        {
          path: { text: "/search/huge.zip", truncated: false },
          reason: "archive_truncated",
          failure: null,
        },
      ],
    });
    await settle();

    await clickTestId("find-advanced-toggle");
    byTestId<HTMLInputElement>("find-search-archives").click();
    await settle();
    await clickTestId("find-start");

    const startsBeforeHide = backend.starts().length;
    expect(startsBeforeHide).toBe(1);

    // Coverage notice reports encrypted, corrupt, and truncated archive counts truthfully.
    await clickTestId("find-tab-search");
    const notice = byTestId("find-coverage").textContent ?? "";
    expect(notice).toContain("1 encrypted archive");
    expect(notice).toContain("2 corrupt archives");
    expect(notice).toContain("1 truncated archive");

    // Skipped items list shows human labels for each archive skip reason.
    await clickTestId("find-skipped-toggle");
    const skippedList = byTestId("find-skipped").textContent ?? "";
    expect(skippedList).toContain(SKIP_REASON_LABEL.archive_encrypted);
    expect(skippedList).toContain(SKIP_REASON_LABEL.archive_corrupt);
    expect(skippedList).toContain(SKIP_REASON_LABEL.archive_truncated);

    // Hide with Esc and remount (Alt+F7 reopen) over the same controller.
    await pressEscape(byTestId("find-results"));
    expect(onClose).toHaveBeenCalledTimes(1);
    unmount();
    expect(maybeTestId("find-overlay")).toBeNull();

    mountWith(controller, { activePanePath: "/search", resumeOnMount: true, onClose });
    await settle();

    // Archive coverage notice and checked toggle survive without restarting the search.
    const reopenedNotice = byTestId("find-coverage").textContent ?? "";
    expect(reopenedNotice).toContain("1 encrypted archive");
    expect(reopenedNotice).toContain("2 corrupt archives");
    expect(reopenedNotice).toContain("1 truncated archive");
    expect(byTestId<HTMLInputElement>("find-search-archives").checked).toBe(true);
    expect(backend.starts()).toHaveLength(startsBeforeHide);
  });

  it("round-trips search_archives and archive coverage through controller helpers", () => {
    const reasons = coverageReasons({
      complete: false,
      archives_inspected: 4,
      skipped_archives_encrypted: 1,
      skipped_archives_corrupt: 1,
      skipped_archives_truncated: 2,
      roots: [{ state: "partial" }],
    });
    expect(reasons).toEqual([
      "1 encrypted archive",
      "1 corrupt archive",
      "2 truncated archives",
    ]);

    const criteria = draftFromArgs({
      name: "*.toml",
      search_archives: true,
      max_archive_depth: 4,
    });
    const loaded = formFromCriteria(criteria, [], defaultFindForm("/search"));
    expect("form" in loaded).toBe(true);
    if ("form" in loaded) {
      expect(loaded.form.searchArchives).toBe(true);
      expect(loaded.form.maxArchiveDepth).toBe("4");
    }

    const query = {
      name: { text: "*.toml", truncated: false },
      root: { text: "/search", truncated: false },
      roots: [{ path: { text: "/search", truncated: false } }],
      scope: "current_pane" as const,
      match_case: false,
      regex: false,
      whole_words: false,
      target: "all" as const,
      search_archives: true,
      max_archive_depth: 3,
    };
    expect(submittedSummary(query)).toContain("Search archives");
    expect(argsFromQuery(query)).toMatchObject({
      search_archives: true,
      max_archive_depth: 3,
    });
  });
});
