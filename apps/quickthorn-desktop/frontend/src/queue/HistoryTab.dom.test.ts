/** @vitest-environment jsdom */
/**
 * Task 6.2 — the History tab rebuilt from `design/history-tab/a-strip.html`:
 * filter strip, day headings, two-line rows, failure peek and per-filter
 * empty states. Rendered for real (jsdom) so a broken wire between the
 * strip and the filter, or a heading that takes the cursor, fails here.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";

import { batch, createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { JobErrorWindow, JobInfo, QueueSummary } from "../generated/api";
import type { QueueWindowState } from "./drawerPaging";
import { DEFAULT_FILTER, type HistoryCountsView, type HistoryFilterState } from "./historyFilter";
import { HistoryTab, type HistoryTabProps } from "./HistoryTab";
import { JobPanel } from "./JobPanel";

let dispose: (() => void) | undefined;

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
  vi.useRealTimers();
});

const NOW = new Date(2026, 11, 6, 15, 0);
const DAY = 86_400_000;
/** History formats numbers in its UI language (en-GB), never the machine's locale. */
const n = (value: number) => new Intl.NumberFormat("en-GB").format(value);

function job(id: number, partial: Partial<JobInfo> = {}): JobInfo {
  return {
    id,
    verb: "copy",
    kind: "copy",
    state: "Completed",
    progress: { items_done: 4, items_total: 4, bytes_done: 1, bytes_total: 1 },
    generation: 1,
    failure_count: 0,
    skipped: 0,
    parked_on: null,
    awaiting_resume: false,
    finish_time: NOW.getTime() - 60_000 * id,
    source: { path: `/C/src/item-${id}`, count: 1 },
    destination: "/E/backup",
    ...partial,
  };
}

function mount(overrides: Partial<HistoryTabProps> = {}) {
  const props: HistoryTabProps = {
    window: { jobs: [job(1), job(2)], total: 2 },
    filter: DEFAULT_FILTER,
    counts: { all: 2, problems: 0, completed: 2, cancelled: 0 },
    now: () => NOW,
    errorsFor: () => undefined,
    onFilterChange: () => {},
    onLoadMore: () => {},
    onOpenDetails: () => {},
    registerRow: () => {},
    ...overrides,
  };
  dispose = render(() => createComponent(HistoryTab, props), document.body);
  return props;
}

const text = (el: Element | null | undefined) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();
const rows = () => [...document.querySelectorAll<HTMLElement>(".history-row")];
const headings = () => [...document.querySelectorAll<HTMLElement>(".history__day")];

describe("History tab — day headings", () => {
  it("groups rows under Today, Yesterday and the weekday, newest first, then Time unknown", () => {
    const today = job(1, { finish_time: NOW.getTime() - 3_600_000 });
    const yesterday = job(2, { finish_time: NOW.getTime() - DAY });
    const fiveAgo = job(3, { finish_time: NOW.getTime() - 5 * DAY });
    const legacy = job(4, { finish_time: null });
    mount({ window: { jobs: [legacy, today, yesterday, fiveAgo], total: 4 } });

    // Labels and dates in the UI language (en-GB), whatever the machine locale.
    const weekday = "Tuesday";
    expect(headings().map((h) => text(h.querySelector(".history__day-date")))).toEqual([
      "Sunday 6 December",
      "Saturday 5 December",
      "1 December",
      "", // Time unknown has no date.
    ]);
    expect(headings().map((h) => text(h.querySelector(".history__day-label")))).toEqual([
      "Today",
      "Yesterday",
      weekday,
      "Time unknown",
    ]);
    // Rows follow their own heading, in window order within the day.
    const order = [...document.querySelectorAll<HTMLElement>(".history__day, .history-row")].map((el) =>
      el.classList.contains("history__day") ? text(el.querySelector(".history__day-label")) : el.dataset.jobId,
    );
    expect(order).toEqual(["Today", "1", "Yesterday", "2", weekday, "3", "Time unknown", "4"]);
  });

  it("never makes a heading focusable or a cursor target", () => {
    mount();
    for (const heading of headings()) {
      expect(heading.hasAttribute("tabindex")).toBe(false);
      expect(heading.classList.contains("history-row--cursor")).toBe(false);
    }
    expect(rows().filter((row) => row.classList.contains("history-row--cursor"))).toHaveLength(1);
  });
});

describe("History tab — filter strip", () => {
  it("shows each status count from core, with a non-zero Problems count in the danger role", () => {
    const counts: HistoryCountsView = { all: 214, problems: 2, completed: 200, cancelled: 12 };
    mount({ counts });
    const segments = [...document.querySelectorAll<HTMLButtonElement>(".history__segment")];
    expect(segments.map((segment) => text(segment))).toEqual([
      `All ${n(214)}`,
      "Problems 2",
      `Completed ${n(200)}`,
      "Cancelled 12",
    ]);
    expect(segments[0]?.getAttribute("aria-pressed")).toBe("true");
    expect(segments[1]?.querySelector(".history__count--bad")).not.toBeNull();
    expect(segments[2]?.querySelector(".history__count--bad")).toBeNull();
  });

  it("formats counts in the UI language, whatever the machine locale", () => {
    mount({ counts: { all: 1208, problems: 0, completed: 1208, cancelled: 0 } });
    expect(text(document.querySelector('.history__segment[data-status="all"] .history__count'))).toBe("1,208");
  });

  it("keeps a zero Problems count out of the danger role", () => {
    mount({ counts: { all: 3, problems: 0, completed: 3, cancelled: 0 } });
    expect(document.querySelector(".history__count--bad")).toBeNull();
  });

  it("asks for the chosen status, keeping type and path", () => {
    const onFilterChange = vi.fn();
    const filter: HistoryFilterState = { status: "all", kinds: ["move"], path: "iso" };
    mount({ filter, onFilterChange });
    document.querySelector<HTMLButtonElement>('.history__segment[data-status="problems"]')!.click();
    expect(onFilterChange).toHaveBeenCalledWith({ status: "problems", kinds: ["move"], path: "iso" });
  });

  it("offers every operation type and asks for the chosen one", () => {
    const onFilterChange = vi.fn();
    mount({ onFilterChange, filter: { ...DEFAULT_FILTER, status: "problems" } });
    const select = document.querySelector<HTMLSelectElement>(".history__type select")!;
    expect([...select.options].map((option) => option.textContent)).toEqual([
      "All types",
      "Copy",
      "Move",
      "Delete & Trash",
      "Rename",
      "New folder",
      "Create links",
      "Attributes",
      "Archive",
      "Other",
    ]);
    select.value = "delete-and-trash";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    expect(onFilterChange).toHaveBeenLastCalledWith({ status: "problems", kinds: ["delete-and-trash"], path: "" });
    select.value = "";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    expect(onFilterChange).toHaveBeenLastCalledWith({ status: "problems", kinds: [], path: "" });
  });

  it("filters by path as the user types, once typing pauses", () => {
    vi.useFakeTimers();
    const onFilterChange = vi.fn();
    mount({ onFilterChange });
    const input = document.querySelector<HTMLInputElement>(".history__path input")!;
    for (const value of ["l", "li", "lisbon"]) {
      input.value = value;
      input.dispatchEvent(new InputEvent("input", { bubbles: true }));
    }
    expect(onFilterChange).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1000);
    expect(onFilterChange).toHaveBeenCalledTimes(1);
    expect(onFilterChange).toHaveBeenCalledWith({ ...DEFAULT_FILTER, path: "lisbon" });
  });

  it("reads loaded of total from the History reply", () => {
    mount({ window: { jobs: [job(1), job(2)], total: 214 } });
    expect(text(document.querySelector(".history__shown"))).toBe(`2 of ${n(214)} loaded`);
  });
});

describe("History tab — rows", () => {
  it("shows the operation icon, sentence title, route, status and time on two lines", () => {
    const failed = job(7, {
      state: "CompletedWithErrors",
      failure_count: 3,
      progress: { items_done: 214, items_total: 214, bytes_done: 1, bytes_total: 1 },
      source: { path: "/C/Users/Irena/Pictures/2026-11 Lisbon", count: 1 },
      destination: "/E/Backup/Pictures",
    });
    mount({ window: { jobs: [failed], total: 1 } });
    const row = rows()[0]!;
    expect(row.querySelector(".history-row__op svg")).not.toBeNull();
    expect(row.querySelector(".history-row__op--bad")).not.toBeNull();
    expect(text(row.querySelector(".history-row__title"))).toBe(`Copy · ${n(214)} items`);
    const paths = [...row.querySelectorAll<HTMLElement>(".history-row__path")];
    expect(paths.map((p) => text(p))).toEqual(["/C/Users/Irena/Pictures/2026-11 Lisbon", "/E/Backup/Pictures"]);
    expect(paths.map((p) => p.title)).toEqual(["/C/Users/Irena/Pictures/2026-11 Lisbon", "/E/Backup/Pictures"]);
    expect(text(row.querySelector(".history-row__status"))).toBe(`3 failed · ${n(211)} copied`);
    expect(row.querySelector(".history-row__status--bad")).not.toBeNull();
    // NOW is 15:00; job 7 finished seven minutes earlier. Two-digit 24-hour, on any machine.
    expect(text(row.querySelector(".history-row__time"))).toBe("14:53");
  });

  it("keeps the end of each route path visible, cutting from the start, with the full path in title", () => {
    const deep = "/S/cargo-tgt/history-tab-improvements/debug/build/quickthorn-ops-1/out";
    mount({ window: { jobs: [job(5, { source: { path: deep, count: 1 }, destination: "/E/backup/out" })], total: 1 } });
    const paths = [...rows()[0]!.querySelectorAll<HTMLElement>(".history-row__path")];
    // The text sits in a left-to-right isolate inside a right-to-left box: the
    // box clips and adds "…" on the left, the path itself keeps its order.
    for (const path of paths) {
      const isolate = path.querySelector("bdi");
      expect(isolate?.getAttribute("dir")).toBe("ltr");
      expect(text(isolate)).toBe(text(path));
    }
    expect(paths[0]!.title).toBe(deep);
    const css = readFileSync(join(__dirname, "../styles/history.css"), "utf8");
    const rule = /\.history-row__path \{([^}]*)\}/.exec(css)?.[1] ?? "";
    expect(rule).toMatch(/direction:\s*rtl/);
    expect(rule).toMatch(/text-overflow:\s*ellipsis/);
    expect(rule).toMatch(/text-align:\s*left/);
  });

  it("shows one full-strength cursor: History's while its list has focus, never the pane's too (9.2 critique)", () => {
    const css = readFileSync(join(__dirname, "../styles/history.css"), "utf8");
    // The active pane's cursor dims while focus is anywhere in History, as it does for the command dock.
    expect(css).toMatch(
      /\.app:has\(\.history:focus-within\) \.pane\[data-active="true"\] \{\s*--cursor-outline: var\(--cursor-outline-inactive\);\s*\}/,
    );
    // The row cursor is full strength only while the list itself has focus, not the filter strip.
    expect(css).toMatch(/\.history__list:focus-within \.history-row\.job-panel__row\.history-row--cursor \{/);
    expect(css).not.toMatch(/\.history:focus-within \.history-row/);
  });

  it("shows only transfer facts that say something: no 0-of-0 verify line", () => {
    const quiet = job(11, { transfer: { verified_files: 0, verify_failed_files: 0 } });
    const filtered = job(12, {
      transfer: { filter: { include: ["*.jpg"] }, verified_files: 0, verify_failed_files: 0 },
    });
    const verified = job(13, { transfer: { verified_files: 4, verify_failed_files: 1 } });
    mount({ window: { jobs: [quiet, filtered, verified], total: 3 } });
    const facts = (id: number) =>
      [...document.querySelectorAll(`.history-row[data-job-id="${id}"] .history-row__transfer-facts li`)].map((li) =>
        text(li),
      );
    expect(document.querySelector('.history-row[data-job-id="11"] .history-row__transfer-facts')).toBeNull();
    expect(facts(12)).toEqual(["Include files: *.jpg · Exclude files: none · Exclude folders: none"]);
    expect(facts(13)).toEqual(["4 files verified · 1 verification failures"]);
  });

  it("peeks at the first two failed items with their reasons and how many more", () => {
    const failed = job(7, {
      state: "CompletedWithErrors",
      failure_count: 3,
      retry: { Available: { covered: 3, total: 3 } },
    });
    const errors: JobErrorWindow = {
      total: 3,
      errors: [
        { path: "/C/p/IMG_4410.HEIC", reason: "file is in use" },
        { path: "/C/p/IMG_4411.HEIC", reason: "access denied" },
        { path: "/C/p/IMG_4412.HEIC", reason: "file is in use" },
      ],
    };
    const onNeedJobErrors = vi.fn();
    mount({
      window: { jobs: [failed, job(8)], total: 2 },
      errorsFor: (id) => (id === 7 ? errors : undefined),
      onNeedJobErrors,
    });
    expect(onNeedJobErrors).toHaveBeenCalledWith(7);
    expect(onNeedJobErrors).not.toHaveBeenCalledWith(8);
    const peek = rows()[0]!.querySelector(".history-row__peek")!;
    expect([...peek.querySelectorAll(".history-row__peek-item")].map((item) => text(item))).toEqual([
      "IMG_4410.HEIC — file is in use",
      "IMG_4411.HEIC — access denied",
    ]);
    expect(text(peek.querySelector(".history-row__peek-more"))).toBe("+1 more");
    expect(rows()[1]!.querySelector(".history-row__peek")).toBeNull();
  });

  it("shows paths inside a peek reason natively on Windows", () => {
    const windowsUa = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/131.0";
    Object.defineProperty(navigator, "userAgent", { value: windowsUa, configurable: true });
    try {
      const failed = job(7, {
        state: "CompletedWithErrors",
        failure_count: 1,
        retry: { Available: { covered: 1, total: 1 } },
      });
      const errors: JobErrorWindow = {
        total: 1,
        errors: [{ path: "/S/out/a.txt", reason: "path already exists: /S/cargo-tgt/out/a.txt" }],
      };
      mount({ window: { jobs: [failed], total: 1 }, errorsFor: () => errors });
      const item = document.querySelector<HTMLElement>(".history-row__peek-item")!;
      expect(text(item)).toBe("a.txt — path already exists: S:\\cargo-tgt\\out\\a.txt");
      expect(item.title).toBe("S:\\out\\a.txt — path already exists: S:\\cargo-tgt\\out\\a.txt");
    } finally {
      delete (navigator as { userAgent?: string }).userAgent;
    }
  });

  it("peeks only where a retry is available", () => {
    const unrecorded = job(9, {
      state: "CompletedWithErrors",
      failure_count: 2,
      retry: { Unavailable: { reason: "DetailsUnavailable" } },
    });
    const onNeedJobErrors = vi.fn();
    mount({ window: { jobs: [unrecorded], total: 1 }, onNeedJobErrors });
    expect(onNeedJobErrors).not.toHaveBeenCalled();
    expect(document.querySelector(".history-row__peek")).toBeNull();
  });
});

describe("History tab — empty states", () => {
  it("keeps the existing copy when History is empty and nothing is filtered", () => {
    mount({ window: { jobs: [], total: 0 }, counts: { all: 0, problems: 0, completed: 0, cancelled: 0 } });
    expect(text(document.querySelector(".history__empty .empty-state__title"))).toBe("No history yet");
    expect(document.querySelector('[data-action="clear-filters"]')).toBeNull();
  });

  it("names the active filter and offers Clear filters, which resets to the default", () => {
    const onFilterChange = vi.fn();
    mount({
      window: { jobs: [], total: 0 },
      filter: { status: "problems", kinds: [], path: "" },
      counts: { all: 214, problems: 0, completed: 200, cancelled: 14 },
      onFilterChange,
    });
    expect(text(document.querySelector(".history__empty .empty-state__title"))).toBe("No problems in History");
    document.querySelector<HTMLButtonElement>('[data-action="clear-filters"]')!.click();
    expect(onFilterChange).toHaveBeenCalledWith(DEFAULT_FILTER);
  });

  it("quotes a path filter that matches nothing", () => {
    mount({ window: { jobs: [], total: 0 }, filter: { ...DEFAULT_FILTER, path: "lisbon" } });
    expect(text(document.querySelector(".history__empty .empty-state__title"))).toBe('No History entries match "lisbon"');
    expect(document.querySelector('[data-action="clear-filters"]')).not.toBeNull();
  });
});

function summary(historyTotal: number): QueueSummary {
  return {
    active_total: 0,
    history_total: historyTotal,
    unreviewed_issue_total: 0,
    featured: [],
    counts: {
      running: 0,
      queued: 0,
      paused: 0,
      awaiting_decision: 0,
      completed: historyTotal,
      completed_with_errors: 0,
      failed: 0,
      cancelled: 0,
    },
    order_generation: 1,
  };
}

describe("JobPanel mounts the History tab", () => {
  it("renders the filter strip and rows from the History window and store filter", () => {
    const onHistoryFilterChange = vi.fn();
    dispose = render(
      () =>
        createComponent(JobPanel, {
          open: true,
          jobs: [],
          queueSummary: summary(2),
          activeWindow: { jobs: [], total: 0 },
          historyWindow: { jobs: [job(1), job(2)], total: 2 },
          historyFilter: DEFAULT_FILTER,
          historyCounts: { all: 2, problems: 0, completed: 2, cancelled: 0 },
          onHistoryFilterChange,
          remainingParked: 0,
          errorsFor: () => undefined,
          observation: () => undefined,
          onNeedTransferDetail: () => {},
          pendingActions: {},
          onAction: () => {},
          onLoadWindow: () => {},
          onOpenDetails: () => {},
          onClose: () => {},
          undo: undefined,
          onUndo: () => {},
        }),
      document.body,
    );
    expect(document.querySelector("#job-panel .history")).not.toBeNull();
    expect(rows().map((row) => row.dataset.jobId)).toEqual(["1", "2"]);
    document.querySelector<HTMLButtonElement>('.history__segment[data-status="cancelled"]')!.click();
    expect(onHistoryFilterChange).toHaveBeenCalledWith({ ...DEFAULT_FILTER, status: "cancelled" });
  });
});

describe("History tab — returning to a filter restores its place", () => {
  const PROBLEMS: HistoryFilterState = { ...DEFAULT_FILTER, status: "problems" };
  const ids = (from: number, count: number) => Array.from({ length: count }, (_, i) => job(from + i));

  /**
   * The store keeps the previous filter's window on screen until core's
   * reply for the new filter lands; `windowFilter` says which filter the
   * window on screen was loaded under.
   */
  function mountReactive(initial: QueueWindowState) {
    const [win, setWin] = createSignal(initial);
    const [filter, setFilter] = createSignal<HistoryFilterState>(DEFAULT_FILTER);
    const [windowFilter, setWindowFilter] = createSignal<HistoryFilterState | undefined>(DEFAULT_FILTER);
    /** The loaded length at each "load more" — where the next page starts. */
    const loads: number[] = [];
    dispose = render(
      () =>
        createComponent(HistoryTab, {
          get window() {
            return win();
          },
          get filter() {
            return filter();
          },
          get windowFilter() {
            return windowFilter();
          },
          counts: undefined,
          now: () => NOW,
          errorsFor: () => undefined,
          onFilterChange: (next) => setFilter(next),
          onLoadMore: () => loads.push(win().jobs.length),
          onOpenDetails: () => {},
          registerRow: () => {},
        }),
      document.body,
    );
    const list = document.querySelector<HTMLElement>(".history__list")!;
    let top = 0;
    const writes: number[] = [];
    Object.defineProperty(list, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (value: number) => {
        top = value;
        writes.push(value);
      },
    });
    return {
      loads,
      writes,
      scrollTo: (value: number) => (top = value),
      scrollTop: () => top,
      deliver: (next: QueueWindowState, loadedUnder: HistoryFilterState) =>
        batch(() => {
          setWin(next);
          setWindowFilter(loadedUnder);
        }),
      choose: (status: string) => document.querySelector<HTMLButtonElement>(`[data-status=${status}]`)!.click(),
    };
  }
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

  it("waits for the new filter's reply before restoring the scroll position", async () => {
    const tab = mountReactive({ jobs: ids(1, 3), total: 3 });
    tab.scrollTo(120);
    tab.choose("problems");
    tab.deliver({ jobs: [job(2)], total: 1 }, PROBLEMS);
    await settle();
    tab.writes.length = 0;

    tab.choose("all");
    await settle();
    // Problems' one-row list is still on screen: nothing to restore onto yet.
    expect(tab.writes).toEqual([]);
    expect(tab.loads).toEqual([]);

    tab.deliver({ jobs: ids(1, 3), total: 3 }, DEFAULT_FILTER);
    await settle();
    expect(tab.scrollTop()).toBe(120);
  });

  it("loads the missing pages from the new filter's window, never the old one, then restores", async () => {
    const tab = mountReactive({ jobs: ids(1, 100), total: 300 });
    tab.scrollTo(900);
    tab.choose("problems");
    tab.deliver({ jobs: ids(1, 50), total: 80 }, PROBLEMS);
    await settle();
    tab.writes.length = 0;

    tab.choose("all");
    await settle();
    // The Problems window (50 of 80) still on screen must not be paged under All.
    expect(tab.loads).toEqual([]);
    expect(tab.writes).toEqual([]);
    expect(document.querySelector(".history__more")).toBeNull();

    tab.deliver({ jobs: ids(1, 50), total: 300 }, DEFAULT_FILTER);
    await settle();
    expect(tab.loads).toEqual([50]);
    expect(tab.writes).toEqual([]);

    tab.deliver({ jobs: ids(1, 100), total: 300 }, DEFAULT_FILTER);
    await settle();
    expect(tab.loads).toEqual([50]);
    expect(tab.scrollTop()).toBe(900);
  });
});
