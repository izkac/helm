/** @vitest-environment jsdom */
/**
 * Task 6.3 — History row actions and keys (queue-ui spec "History rows show
 * what happened and offer direct actions" and "History rows are fully
 * keyboard operable"). Each action and key must reach the right callback
 * with the right job id, and no key pressed in History may reach the panes'
 * window-level key route.
 */
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { JobInfo, QueueSummary } from "../generated/api";
import { DEFAULT_FILTER } from "./historyFilter";
import { HistoryTab, type HistoryTabProps } from "./HistoryTab";
import { JobPanel } from "./JobPanel";

let dispose: (() => void) | undefined;
const windowKeys: string[] = [];
const recordWindowKey = (event: KeyboardEvent) => windowKeys.push(event.key);

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
  window.removeEventListener("keydown", recordWindowKey);
  windowKeys.length = 0;
});

const NOW = new Date(2026, 11, 6, 15, 0);
const DAY = 86_400_000;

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
    retry: { Unavailable: { reason: "NothingToRetry" } },
    ...partial,
  };
}

/** A failed delete with three retryable items, finished yesterday. */
const failedDelete = job(30, {
  verb: "delete",
  kind: "delete-and-trash",
  state: "CompletedWithErrors",
  failure_count: 3,
  destination: null,
  finish_time: NOW.getTime() - DAY,
  retry: { Available: { covered: 3, total: 3 } },
});

function mount(overrides: Partial<HistoryTabProps> = {}) {
  const props: HistoryTabProps = {
    window: { jobs: [job(1), job(2), failedDelete], total: 3 },
    filter: DEFAULT_FILTER,
    counts: { all: 3, problems: 1, completed: 2, cancelled: 0 },
    now: () => NOW,
    errorsFor: () => undefined,
    onFilterChange: vi.fn(),
    onLoadMore: () => {},
    onOpenDetails: vi.fn(),
    onRetry: vi.fn(),
    onReveal: vi.fn(),
    onRemove: vi.fn(),
    registerRow: () => {},
    ...overrides,
  };
  dispose = render(() => createComponent(HistoryTab, props), document.body);
  window.addEventListener("keydown", recordWindowKey);
  return props;
}

const text = (el: Element | null | undefined) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();
const row = (id: number) => document.querySelector<HTMLElement>(`.history-row[data-job-id="${id}"]`)!;
const cursorId = () => Number(document.querySelector<HTMLElement>(".history-row--cursor")?.dataset.jobId);
const action = (id: number, name: string) => row(id).querySelector<HTMLButtonElement>(`[data-action="${name}"]`);

function press(target: Element, key: string, init: KeyboardEventInit = {}): KeyboardEvent {
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  target.dispatchEvent(event);
  return event;
}

describe("History row actions", () => {
  it("always shows Retry N on a retryable row, and it retries that job", () => {
    const props = mount();
    const retry = action(30, "retry")!;
    expect(text(retry)).toBe("Retry 3");
    expect(retry.classList.contains("history-btn--quiet")).toBe(false);
    retry.click();
    expect(props.onRetry).toHaveBeenCalledWith(30);
    expect(action(1, "retry")).toBeNull();
  });

  it("shows Retry disabled, with the reason as its accessible description, when failures cannot be retried", () => {
    const old = job(40, {
      state: "CompletedWithErrors",
      failure_count: 2,
      retry: { Unavailable: { reason: "DetailsUnavailable" } },
    });
    const pack = job(41, {
      state: "Failed",
      failure_count: 1,
      verb: "pack",
      kind: "archive",
      retry: { Unavailable: { reason: "Unsupported" } },
    });
    const props = mount({ window: { jobs: [old, pack], total: 2 } });
    const retry = action(40, "retry")!;
    expect(retry.getAttribute("aria-disabled")).toBe("true");
    const description = document.getElementById(retry.getAttribute("aria-describedby") ?? "");
    expect(text(description)).toBe("Failure details weren't recorded for this job");
    retry.click();
    press(row(40), "R");
    expect(props.onRetry).not.toHaveBeenCalled();
    const unsupported = action(41, "retry")!;
    expect(text(document.getElementById(unsupported.getAttribute("aria-describedby") ?? ""))).toBe(
      "This kind of operation can't be retried",
    );
  });

  it("offers Show source, Show destination, Details and Remove, revealed on hover and the cursor row", () => {
    const props = mount();
    for (const name of ["reveal-source", "reveal-destination", "details", "dismiss"]) {
      expect(action(1, name)?.classList.contains("history-btn--quiet")).toBe(true);
    }
    expect(action(1, "reveal-source")!.getAttribute("aria-label")).toBe("Show source");
    expect(action(1, "reveal-destination")!.getAttribute("aria-label")).toBe("Show destination");
    expect(action(1, "dismiss")!.getAttribute("aria-label")).toBe("Remove from history");
    action(2, "reveal-source")!.click();
    expect(props.onReveal).toHaveBeenLastCalledWith(2, "source");
    action(2, "reveal-destination")!.click();
    expect(props.onReveal).toHaveBeenLastCalledWith(2, "destination");
    action(2, "details")!.click();
    expect(props.onOpenDetails).toHaveBeenCalledWith(2);
    action(2, "dismiss")!.click();
    expect(props.onRemove).toHaveBeenCalledWith(2);
  });

  it("has no Show destination when the operation has none", () => {
    mount();
    expect(action(30, "reveal-destination")).toBeNull();
    expect(action(30, "reveal-source")).not.toBeNull();
  });
});

describe("History cursor and Tab order", () => {
  it("puts the cursor row and its actions in the Tab order, and no other row's", () => {
    mount();
    expect(cursorId()).toBe(1);
    expect(row(1).tabIndex).toBe(0);
    expect(row(2).tabIndex).toBe(-1);
    expect(action(1, "details")!.tabIndex).toBe(0);
    expect(action(2, "details")!.tabIndex).toBe(-1);
    expect(action(30, "retry")!.tabIndex).toBe(-1);
  });

  it("moves the cursor to a row that receives focus", () => {
    mount();
    action(2, "details")!.focus();
    expect(cursorId()).toBe(2);
    expect(action(2, "details")!.tabIndex).toBe(0);
    expect(row(1).tabIndex).toBe(-1);
  });
});

describe("History keys", () => {
  it("Up/Down move the cursor between rows, skipping day headings", () => {
    mount();
    row(1).focus();
    press(row(1), "ArrowDown");
    expect(cursorId()).toBe(2);
    expect(document.activeElement).toBe(row(2));
    // Row 30 sits under the next day's heading.
    press(row(2), "ArrowDown");
    expect(cursorId()).toBe(30);
    expect(document.activeElement).toBe(row(30));
    press(row(30), "ArrowDown");
    expect(cursorId()).toBe(30);
    press(row(30), "ArrowUp");
    expect(cursorId()).toBe(2);
  });

  it("acts on the cursor row: R retries, S and D show, Enter opens Details, Delete removes", () => {
    const props = mount();
    row(1).focus();
    press(row(1), "ArrowDown");
    press(row(2), "ArrowDown");
    press(row(30), "R");
    expect(props.onRetry).toHaveBeenCalledWith(30);
    press(row(30), "s");
    expect(props.onReveal).toHaveBeenLastCalledWith(30, "source");
    press(row(30), "Enter");
    expect(props.onOpenDetails).toHaveBeenCalledWith(30);
    press(row(30), "Delete");
    expect(props.onRemove).toHaveBeenCalledWith(30);
    row(2).focus();
    press(row(2), "D");
    expect(props.onReveal).toHaveBeenLastCalledWith(2, "destination");
  });

  it("moves focus to the next row when the focused row is removed, or the previous one after the last", () => {
    const [jobs, setJobs] = createSignal([job(1), job(2), failedDelete]);
    dispose = render(
      () =>
        createComponent(HistoryTab, {
          get window() {
            return { jobs: jobs(), total: jobs().length };
          },
          filter: DEFAULT_FILTER,
          counts: undefined,
          now: () => NOW,
          errorsFor: () => undefined,
          onFilterChange: () => {},
          onLoadMore: () => {},
          onOpenDetails: () => {},
          onRemove: (id) => setJobs((current) => current.filter((j) => j.id !== id)),
          registerRow: () => {},
        }),
      document.body,
    );

    row(2).focus();
    press(row(2), "Delete");
    expect(document.activeElement).toBe(row(30));
    expect(cursorId()).toBe(30);

    // The last row: focus goes back to the row before it.
    press(row(30), "Delete");
    expect(document.activeElement).toBe(row(1));
    expect(cursorId()).toBe(1);
  });

  it("leaves Enter on a focused button to that button", () => {
    const props = mount();
    const reveal = action(1, "reveal-source")!;
    reveal.focus();
    press(reveal, "Enter");
    expect(props.onOpenDetails).not.toHaveBeenCalled();
  });

  it("ignores letter keys with a modifier", () => {
    const props = mount();
    press(row(30), "r", { ctrlKey: true });
    press(row(30), "s", { altKey: true });
    expect(props.onRetry).not.toHaveBeenCalled();
    expect(props.onReveal).not.toHaveBeenCalled();
  });

  it("/ focuses the path filter", () => {
    mount();
    row(1).focus();
    const event = press(row(1), "/");
    expect(document.activeElement).toBe(document.querySelector(".history__path input"));
    expect(event.defaultPrevented).toBe(true);
  });

  it("lists the keys in a hint line", () => {
    mount();
    expect([...document.querySelectorAll(".history__hint")].map((hint) => text(hint))).toEqual([
      "Enter Details",
      "R Retry failed",
      "S Show source",
      "D Show destination",
      "Del Remove",
      "/ Filter",
    ]);
  });
});

describe("History keys never reach the panes", () => {
  it("keeps every key pressed on a row from the window key route, and claims F5", () => {
    mount();
    row(1).focus();
    for (const key of ["R", "S", "D", "Delete", "Enter", "ArrowDown", "/", "Tab", "a", "F8"]) {
      press(document.activeElement ?? row(1), key);
    }
    const f5 = press(document.activeElement!, "F5");
    expect(windowKeys).toEqual([]);
    expect(f5.defaultPrevented).toBe(true);
  });

  it("keeps the strip's keys from the panes too", () => {
    mount();
    const input = document.querySelector<HTMLInputElement>(".history__path input")!;
    press(input, "Delete");
    press(document.querySelector('.history__segment[data-status="problems"]')!, "F8");
    expect(windowKeys).toEqual([]);
  });

  it("lets Escape on a row through, so the drawer can close", () => {
    mount();
    press(row(1), "Escape");
    expect(windowKeys).toEqual(["Escape"]);
  });

  it("Escape in the path field clears its text first, then closes", () => {
    const props = mount({ filter: { ...DEFAULT_FILTER, path: "lisbon" } });
    const input = document.querySelector<HTMLInputElement>(".history__path input")!;
    expect(input.value).toBe("lisbon");
    press(input, "Escape");
    expect(input.value).toBe("");
    expect(props.onFilterChange).toHaveBeenCalledWith(DEFAULT_FILTER);
    expect(windowKeys).toEqual([]);
    press(input, "Escape");
    expect(windowKeys).toEqual(["Escape"]);
  });
});

describe("Retry links", () => {
  it("says Retry of the original operation, and moves the cursor to it when it is loaded", () => {
    const original = job(5, { finish_time: NOW.getTime() - 3_600_000 });
    const retryJob = job(6, { retry_of: 5, finish_time: NOW.getTime() - 60_000 });
    mount({ window: { jobs: [retryJob, original], total: 2 } });
    const relation = row(6).querySelector(".history-row__relation")!;
    expect(text(relation)).toBe("Retry of Copied 4 items");
    relation.querySelector<HTMLButtonElement>("button")!.click();
    expect(cursorId()).toBe(5);
    expect(document.activeElement).toBe(row(5));
  });

  it("asks core about an original that is not loaded, and names it when found", () => {
    const retryJob = job(6, { retry_of: 99 });
    const onNeedJob = vi.fn();
    mount({
      window: { jobs: [retryJob], total: 1 },
      lookupJob: (id) => (id === 99 ? job(99, { verb: "move", kind: "move" }) : undefined),
      onNeedJob,
    });
    expect(text(row(6).querySelector(".history-row__relation"))).toBe("Retry of Moved 4 items");
  });

  it("says the original is no longer in History instead of linking", () => {
    const retryJob = job(6, { retry_of: 99 });
    const onNeedJob = vi.fn();
    mount({ window: { jobs: [retryJob], total: 1 }, lookupJob: () => null, onNeedJob });
    const relation = row(6).querySelector(".history-row__relation")!;
    expect(text(relation)).toBe("Retry · original no longer in History");
    expect(relation.querySelector("button")).toBeNull();
  });

  it("asks for an original it knows nothing about yet", () => {
    const onNeedJob = vi.fn();
    mount({ window: { jobs: [job(6, { retry_of: 99 })], total: 1 }, lookupJob: () => undefined, onNeedJob });
    expect(onNeedJob).toHaveBeenCalledWith(99);
  });

  it("marks an operation that was retried", () => {
    mount({ window: { jobs: [job(7, { retried_as: 8 })], total: 1 } });
    expect(text(row(7).querySelector(".history-row__relation"))).toBe("Retried");
  });
});

function summary(): QueueSummary {
  return {
    active_total: 0,
    history_total: 3,
    unreviewed_issue_total: 0,
    featured: [],
    counts: {
      running: 0,
      queued: 0,
      paused: 0,
      awaiting_decision: 0,
      completed: 3,
      completed_with_errors: 0,
      failed: 0,
      cancelled: 0,
    },
    order_generation: 1,
  };
}

describe("JobPanel passes History actions through", () => {
  it("dispatches Retry and Show from the History tab without switching tabs", () => {
    const onRetryFailed = vi.fn();
    const onRevealJobPath = vi.fn();
    dispose = render(
      () =>
        createComponent(JobPanel, {
          open: true,
          jobs: [],
          queueSummary: summary(),
          activeWindow: { jobs: [], total: 0 },
          historyWindow: { jobs: [failedDelete, job(2)], total: 2 },
          remainingParked: 0,
          errorsFor: () => undefined,
          observation: () => undefined,
          onNeedTransferDetail: () => {},
          pendingActions: {},
          onAction: () => {},
          onLoadWindow: () => {},
          onOpenDetails: () => {},
          onClose: () => {},
          onRetryFailed,
          onRevealJobPath,
          undo: undefined,
          onUndo: () => {},
        }),
      document.body,
    );
    window.addEventListener("keydown", recordWindowKey);
    const failed = row(30);
    failed.focus();
    press(failed, "R");
    press(failed, "S");
    expect(onRetryFailed).toHaveBeenCalledWith(30);
    expect(onRevealJobPath).toHaveBeenCalledWith(30, "source");
    const historyTab = [...document.querySelectorAll<HTMLElement>('[role="tab"]')].find((tab) =>
      /History/.test(tab.textContent ?? ""),
    );
    expect(historyTab?.getAttribute("aria-selected")).toBe("true");
    expect(windowKeys).toEqual([]);
  });
});
