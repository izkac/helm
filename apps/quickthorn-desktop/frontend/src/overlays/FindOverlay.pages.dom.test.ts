/** @vitest-environment jsdom */
/**
 * workspace-find-redesign task 3.1 — the Find dialog's header, main
 * Search / Advanced / Saved searches pages, Search-only narrow Criteria /
 * Results navigation, the shared footer and focus return, rendered for real
 * (jsdom) over the real controller and a fake core session.
 *
 * What a DOM render proves that the source-tree geometry test cannot:
 * that the pages actually switch, that the main tabs keep one tab stop and
 * follow arrows/Home/End, and that drafts, the result cursor and the result
 * scroll position survive a trip through another page without a search
 * being started.
 *
 * Chromium drops a scroller's offset while an ancestor is `display: none`;
 * jsdom keeps it. The scroll test therefore resets the list's offset whenever
 * the Search page (or its Results column) is hidden, so only a dialog that
 * remembers and restores the offset itself passes — as it must in WebView2.
 */
import { afterEach, describe, expect, it, vi } from "vitest";

import { returnFindFocus } from "./find";
import {
  byTestId,
  clickTestId,
  key,
  maybeTestId,
  mountFind,
  pageOf,
  settle,
  shown,
  typeInto,
  unmountAll,
} from "./findOverlayHarness";

afterEach(() => unmountAll());

const HITS = Array.from({ length: 12 }, (_, index) => ({
  path: `/search/dir${index % 3}/file-${index}.txt`,
  size: 100 + index,
}));

function mainTabs(): HTMLElement[] {
  const lists = [...document.querySelectorAll<HTMLElement>('[role="tablist"]')].filter(
    (list) => list.getAttribute("aria-label") === "Find pages",
  );
  expect(lists, "one main tablist labelled Find pages").toHaveLength(1);
  return [...lists[0]!.querySelectorAll<HTMLElement>('[role="tab"]')];
}

function selectedTab(): HTMLElement {
  const selected = mainTabs().filter((tab) => tab.getAttribute("aria-selected") === "true");
  expect(selected).toHaveLength(1);
  return selected[0]!;
}

function panelFor(tab: HTMLElement): HTMLElement {
  const id = tab.getAttribute("aria-controls");
  expect(id, "each main tab names the page it controls").toBeTruthy();
  const panel = document.getElementById(id!);
  expect(panel?.getAttribute("role")).toBe("tabpanel");
  return panel!;
}

/** Emulate Chromium: a hidden scroller loses its offset. */
function emulateHiddenScrollReset(): () => void {
  const observer = new MutationObserver(() => {
    const list = maybeTestId("find-results");
    if (list != null && !shown(list)) list.scrollTop = 0;
  });
  observer.observe(document.body, {
    subtree: true,
    attributes: true,
    attributeFilter: ["hidden"],
  });
  return () => observer.disconnect();
}

describe("header", () => {
  it("names the task and offers an accessible Close button, without a shortcut paragraph", async () => {
    mountFind({ hits: [] });
    await settle();
    const header = document.querySelector("dialog header")!;
    expect(header.querySelector("h2")?.textContent?.trim()).toBe("Find files");
    const close = byTestId("find-close");
    expect(header.contains(close), "Close lives in the header").toBe(true);
    expect(close.getAttribute("aria-label")).toBe("Close Find dialog");
    expect(close.tagName).toBe("BUTTON");
    expect(header.querySelector("p"), "no hint paragraph competes with the title").toBeNull();
  });
});

describe("main tabs", () => {
  it("offers Search, Advanced and Saved searches with one tab stop", async () => {
    mountFind({ hits: [] });
    await settle();
    const tabs = mainTabs();
    expect(tabs.map((tab) => tab.textContent?.trim().split(/\s/)[0])).toEqual([
      "Search",
      "Advanced",
      "Saved",
    ]);
    expect(tabs[2]!.textContent).toContain("Saved searches");
    expect(selectedTab()).toBe(tabs[0]);
    expect(tabs.map((tab) => tab.tabIndex)).toEqual([0, -1, -1]);
    for (const tab of tabs) {
      expect(shown(panelFor(tab))).toBe(tab === tabs[0]);
    }
  });

  it("moves between pages with arrows, Home and End, focusing the new tab", async () => {
    mountFind({ hits: [] });
    await settle();
    const [search, advanced, saved] = mainTabs() as [HTMLElement, HTMLElement, HTMLElement];
    search.focus();

    await key(search, "ArrowRight");
    expect(selectedTab()).toBe(advanced);
    expect(document.activeElement).toBe(advanced);
    expect(shown(panelFor(advanced))).toBe(true);
    expect(shown(panelFor(search))).toBe(false);
    expect(mainTabs().map((tab) => tab.tabIndex)).toEqual([-1, 0, -1]);

    await key(advanced, "End");
    expect(selectedTab()).toBe(saved);
    expect(document.activeElement).toBe(saved);

    await key(saved, "ArrowRight");
    expect(selectedTab(), "ArrowRight wraps to the first tab").toBe(search);

    await key(search, "ArrowLeft");
    expect(selectedTab(), "ArrowLeft wraps to the last tab").toBe(saved);

    await key(saved, "Home");
    expect(selectedTab()).toBe(search);
    expect(document.activeElement).toBe(search);
  });

  it("keeps drafts on every page and never starts a search by switching", async () => {
    const { backend } = mountFind({ hits: [], activePanePath: "/search" });
    await settle();
    await typeInto("find-name-input", "alpha");
    const [search, advanced, saved] = mainTabs() as [HTMLElement, HTMLElement, HTMLElement];

    advanced.click();
    await settle();
    await typeInto("find-size-min", "5K");
    saved.click();
    await settle();
    search.click();
    await settle();

    expect(byTestId<HTMLInputElement>("find-name-input").value).toBe("alpha");
    advanced.click();
    await settle();
    expect(byTestId<HTMLInputElement>("find-size-min").value).toBe("5K");
    expect(backend.executed(), "changing pages dispatches nothing").toEqual([]);
  });

  it("returns to the same highlighted hit and result scroll position", async () => {
    const stop = emulateHiddenScrollReset();
    try {
      const { backend } = mountFind({ hits: HITS, activePanePath: "/search" });
      await settle();
      await typeInto("find-name-input", "file");
      await clickTestId("find-start");
      expect(backend.executed()).toEqual(["find.start"]);

      const list = byTestId("find-results");
      await key(list, "ArrowDown");
      await key(list, "ArrowDown");
      const highlighted = () =>
        [...list.querySelectorAll('[role="option"]')]
          .filter((row) => row.getAttribute("aria-selected") === "true")
          .map((row) => row.getAttribute("data-testid"));
      expect(highlighted()).toEqual(["find-hit-2"]);
      list.scrollTop = 120;

      const [search, advanced] = mainTabs() as [HTMLElement, HTMLElement];
      advanced.click();
      await settle();
      expect(shown(list)).toBe(true);
      expect(list.scrollTop).toBe(120);
      mainTabs()[2]!.click();
      await settle();
      expect(shown(list)).toBe(true);
      expect(list.scrollTop).toBe(120);
      search.click();
      await settle();

      expect(list.scrollTop).toBe(120);
      expect(highlighted()).toEqual(["find-hit-2"]);
      expect(backend.executed().filter((id) => id === "find.start")).toHaveLength(1);
    } finally {
      stop();
    }
  });
});

describe("criteria preserved", () => {
  it("keeps every existing field exactly once, with the existing defaults", async () => {
    mountFind({ hits: [], activePanePath: "/home/user/work" });
    await settle();
    for (const id of [
      "find-name-input",
      "find-content-input",
      "find-root-input",
      "find-root-current",
      "find-match-case",
      "find-regex",
      "find-whole-words",
      "find-target-files",
      "find-target-dirs",
      "find-target-all",
      "find-size-min",
      "find-size-max",
      "find-modified",
      "find-max-depth",
    ]) {
      byTestId(id);
    }
    expect(byTestId<HTMLInputElement>("find-root-input").value).toBe("/home/user/work");
    expect(byTestId("find-target-all").getAttribute("aria-pressed")).toBe("true");
    expect(byTestId("find-target-files").getAttribute("aria-pressed")).toBe("false");
    for (const id of ["find-match-case", "find-regex", "find-whole-words"]) {
      expect(byTestId<HTMLInputElement>(id).checked).toBe(false);
    }
    expect(byTestId<HTMLSelectElement>("find-modified").value).toBe("");
    expect(byTestId<HTMLInputElement>("find-max-depth").value).toBe("");
  });
});

describe("shared footer", () => {
  it("keeps Search/Stop and the status outside every page", async () => {
    mountFind({ hits: [] });
    await settle();
    const start = byTestId("find-start");
    const status = byTestId("find-footer");
    expect(pageOf(start), "Search/Stop is on no single page").toBeNull();
    expect(pageOf(status), "the status line is on no single page").toBeNull();
    expect(start.textContent?.trim()).toBe("Search");
    for (const tab of mainTabs()) {
      tab.click();
      await settle();
      expect(shown(start)).toBe(true);
      expect(shown(status)).toBe(true);
    }
  });
});

describe("narrow Criteria / Results navigation", () => {
  it("lives only on the Search page", async () => {
    mountFind({ hits: [] });
    await settle();
    const sections = [...document.querySelectorAll<HTMLElement>('[role="tablist"]')].filter(
      (list) => list.getAttribute("aria-label") === "Search sections",
    );
    expect(sections).toHaveLength(1);
    const [search] = mainTabs() as [HTMLElement];
    expect(pageOf(sections[0]!)).toBe(panelFor(search));
    const names = [...sections[0]!.querySelectorAll('[role="tab"]')].map((tab) =>
      tab.textContent?.trim(),
    );
    expect(names[0]).toBe("Criteria");
    expect(names[1]).toMatch(/^Results\b/);
  });

  it("shows Results after a search starts and routes back through Edit criteria", async () => {
    mountFind({ hits: HITS, activePanePath: "/search" });
    await settle();
    const [search] = mainTabs() as [HTMLElement];
    const page = panelFor(search);
    expect(page.dataset.view).toBe("criteria");

    await typeInto("find-name-input", "file");
    await clickTestId("find-start");
    expect(page.dataset.view).toBe("results");
    const results = [...page.querySelectorAll<HTMLElement>('[role="tab"]')].find((tab) =>
      tab.textContent?.startsWith("Results"),
    )!;
    expect(results.getAttribute("aria-selected")).toBe("true");
    expect(results.textContent).toContain(String(HITS.length));

    await clickTestId("find-edit-criteria");
    expect(page.dataset.view).toBe("criteria");
    expect(document.activeElement).toBe(byTestId("find-name-input"));
  });
});

describe("focus return", () => {
  it("hands the invoking element back to the parent when the dialog closes", async () => {
    const invoker = document.createElement("button");
    invoker.textContent = "Find files";
    document.body.append(invoker);
    invoker.focus();
    const onClose = vi.fn();
    mountFind({ hits: [], onClose });
    await settle();
    await clickTestId("find-close");
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onClose.mock.calls[0]).toEqual([false, invoker]);
  });

  it("returnFindFocus focuses a connected invoker, else falls back to the pane", () => {
    const fallback = vi.fn();
    const invoker = document.createElement("button");
    document.body.append(invoker);
    returnFindFocus(invoker, fallback);
    expect(document.activeElement).toBe(invoker);
    expect(fallback).not.toHaveBeenCalled();

    invoker.remove();
    returnFindFocus(invoker, fallback);
    expect(fallback).toHaveBeenCalledTimes(1);
    returnFindFocus(null, fallback);
    expect(fallback).toHaveBeenCalledTimes(2);
  });
});
