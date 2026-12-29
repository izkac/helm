/**
 * The drawer's History tab (queue-ui spec, design decision 8), built from the
 * approved mockup `design/history-tab/a-strip.html`.
 *
 * - A filter strip: status segments with core's counts (`historyCounts`), an
 *   operation-type menu, a path field and "loaded of total". Choosing a
 *   filter asks core for a new History window (`setHistoryFilter` in the
 *   store) — nothing here hides loaded rows.
 * - The loaded rows grouped under sticky day headings (`historyGroups.ts`).
 *   Headings are plain headings: never focusable, never the cursor.
 * - Two-line rows from `historyRow.ts`: operation icon, sentence title,
 *   route, status and finish time; a failure peek under retryable rows, and
 *   "Retry of …" / "Retried" links between a retry and its original.
 * - Row actions: an always-visible Retry N (or a disabled Retry carrying its
 *   reason), and Show source / Show destination / Details / Remove, shown on
 *   hover, on the keyboard cursor row and wherever focus is.
 * - Keys while the tab has focus: Enter, R, S, D, Delete, `/`, Up/Down. No key
 *   pressed in here reaches the panes' window-level key route; Escape alone
 *   goes on, so the drawer can close (after clearing the path field's text).
 * - Per-filter empty states that name the filter and offer Clear filters.
 *
 * Rows are keyed by job id, not by position or by reply object: every
 * History refresh delivers new `JobInfo` objects, and a keyed-by-object list
 * would rebuild every row (dropping keyboard focus) on each one.
 *
 * Runtime caller: `JobPanel.tsx`'s History tab, fed by `main.tsx` from the
 * queue store (`historyFilter`, `setHistoryFilter`, `historyCounts`,
 * `retryFailed`, `revealJobPath`, `dismissHistoryJob`, `openDetails`).
 */
import { For, Match, Show, Switch, createEffect, createMemo, createSignal, on, onCleanup, untrack } from "solid-js";

import type { JobErrorWindow, JobInfo, RevealWhich } from "../generated/api";
import { PHOSPHOR_VIEWBOX, phosphorPaths, type PhosphorIconName } from "../icons/phosphor";
import { claimsBrowserAccelerator } from "../keys/keyboardRoute";
import { displayPath, displayPathText } from "../nativePath";
import { hasMore, type QueueWindowState } from "./drawerPaging";
import { retryControl } from "./historyActions";
import {
  DEFAULT_FILTER,
  filtersEqual,
  HISTORY_TYPE_OPTIONS,
  historyEmptyText,
  isFiltered,
  type HistoryCountsView,
  type HistoryFilterState,
  type HistoryStatusFilter,
} from "./historyFilter";
import { groupHistory, type HistoryListItem } from "./historyGroups";
import { formatNumber, HISTORY_LOCALE, historyRowPresentation, historyTransferFacts } from "./historyRow";

/** How long typing in the path field pauses before core is asked. */
const PATH_FILTER_DELAY_MS = 150;
/** Failed items shown under a retryable row before "+N more". */
const PEEK_ITEMS = 2;

export interface HistoryTabProps {
  /** The loaded History window (`Query::QueueWindow` for History). */
  window: QueueWindowState | undefined;
  /**
   * The filter `window` was loaded under (`store.historyWindowFilter`). The
   * store sets it with every History window; when absent the window is
   * taken to match the current filter.
   */
  windowFilter?: HistoryFilterState;
  filter: HistoryFilterState;
  /** Status counts from the latest History reply; undefined until one lands. */
  counts: HistoryCountsView | undefined;
  /** The clock the day headings measure from; the real one by default. */
  now?: () => Date;
  errorsFor: (id: number) => JobErrorWindow | undefined;
  /** Ask for a job's failed items (`Query::JobErrors`) for its failure peek. */
  onNeedJobErrors?: (id: number) => void;
  /** A job outside the loaded window: undefined until asked, null when core no longer has it. */
  lookupJob?: (id: number) => JobInfo | null | undefined;
  /** Ask core about a job outside the loaded window (`Query::Job`). */
  onNeedJob?: (id: number) => void;
  onFilterChange: (next: HistoryFilterState) => void;
  onLoadMore: () => void;
  onOpenDetails: (id: number) => void;
  /** Retry a job's failed items (`Command::RetryFailed`). */
  onRetry?: (id: number) => void;
  /** Show a job's source or destination in a pane (`Command::RevealJobPath`). */
  onReveal?: (id: number, which: RevealWhich) => void;
  onRemove?: (id: number) => void;
  registerRow: (id: number, el: HTMLElement | null) => void;
}

const STATUS_SEGMENTS: readonly { status: HistoryStatusFilter; label: string }[] = [
  { status: "all", label: "All" },
  { status: "problems", label: "Problems" },
  { status: "completed", label: "Completed" },
  { status: "cancelled", label: "Cancelled" },
];

/** The hint line: every key the tab answers, as the spec lists them. */
const KEY_HINTS: readonly { key: string; label: string }[] = [
  { key: "Enter", label: "Details" },
  { key: "R", label: "Retry failed" },
  { key: "S", label: "Show source" },
  { key: "D", label: "Show destination" },
  { key: "Del", label: "Remove" },
  { key: "/", label: "Filter" },
];

function Icon(props: { name: PhosphorIconName; class?: string }) {
  return (
    <svg class={props.class} viewBox={PHOSPHOR_VIEWBOX} fill="currentColor" aria-hidden="true">
      <path d={phosphorPaths[props.name]} />
    </svg>
  );
}

function basename(path: string): string {
  const segments = path.split(/[/\\]+/).filter((segment) => segment.length > 0);
  return segments[segments.length - 1] ?? path;
}

const formatCount = formatNumber;

/** One filter's place in the list, so returning to it can restore where the user was. */
function filterKey(filter: HistoryFilterState): string {
  return JSON.stringify([filter.status, [...filter.kinds].sort(), filter.path.trim()]);
}

function isTextEntry(target: EventTarget | null): boolean {
  return target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement;
}

/** What a retry row says about its original, or an original about its retry. */
type Relation =
  | { kind: "loaded"; id: number; title: string }
  | { kind: "known"; title: string }
  | { kind: "gone" }
  | { kind: "asking" };

function HistoryRow(props: {
  job: JobInfo;
  cursor: boolean;
  errors: JobErrorWindow | undefined;
  /** A job in the loaded window, by id. */
  loaded: (id: number) => JobInfo | undefined;
  lookupJob?: (id: number) => JobInfo | null | undefined;
  onNeedJob?: (id: number) => void;
  onNeedJobErrors?: (id: number) => void;
  onJumpTo: (id: number) => void;
  onFocusRow: (id: number) => void;
  onOpenDetails: (id: number) => void;
  onRetry?: (id: number) => void;
  onReveal?: (id: number, which: RevealWhich) => void;
  onRemove?: (id: number) => void;
  registerRow: (id: number, el: HTMLElement | null) => void;
}) {
  const id = props.job.id;
  const view = () => historyRowPresentation(props.job);
  const retry = () => retryControl(props.job);
  const peek = () => props.job.failure_count > 0 && retry().kind === "available";
  const titleId = () => `history-row-${props.job.id}-title`;
  const statusId = () => `history-row-${props.job.id}-status`;
  const reasonId = () => `history-row-${props.job.id}-retry-reason`;
  /** Only the cursor row's controls are Tab stops; the rest are reached by moving the cursor. */
  const tabStop = () => (props.cursor ? 0 : -1);

  // The failure peek needs the job's failed items; ask once per row, not on
  // every refresh of the window that re-delivers the same job.
  let askedForErrors = false;
  createEffect(() => {
    if (!peek() || askedForErrors) return;
    askedForErrors = true;
    untrack(() => props.onNeedJobErrors?.(id));
  });

  const original = createMemo<Relation | undefined>(() => {
    const originalId = props.job.retry_of;
    if (originalId == null) return undefined;
    const loaded = props.loaded(originalId);
    if (loaded) return { kind: "loaded", id: originalId, title: historyRowPresentation(loaded).title };
    const known = props.lookupJob?.(originalId);
    if (known === null) return { kind: "gone" };
    if (known) return { kind: "known", title: historyRowPresentation(known).title };
    return { kind: "asking" };
  });
  let askedForOriginal = false;
  createEffect(() => {
    const relation = original();
    const originalId = props.job.retry_of;
    if (relation?.kind !== "asking" || originalId == null || askedForOriginal) return;
    askedForOriginal = true;
    untrack(() => props.onNeedJob?.(originalId));
  });

  onCleanup(() => props.registerRow(id, null));

  return (
    <div
      class="history-row job-panel__row"
      classList={{ "history-row--cursor": props.cursor }}
      role="group"
      aria-labelledby={`${titleId()} ${statusId()}`}
      data-job-id={props.job.id}
      data-job-state={props.job.state}
      tabindex={tabStop()}
      ref={(el) => props.registerRow(id, el)}
      onFocusIn={() => props.onFocusRow(id)}
      onClick={(event) => {
        // A click on the row itself (not one of its controls) moves the cursor there.
        if (event.target instanceof Element && event.target.closest("button")) return;
        props.onJumpTo(id);
      }}
    >
      <span
        class="history-row__op"
        classList={{
          "history-row__op--bad": view().iconTone === "bad",
          "history-row__op--muted": view().iconTone === "muted",
        }}
      >
        <Icon name={view().icon} />
      </span>
      <div class="history-row__main">
        <span class="history-row__title job-panel__title" id={titleId()} title={view().title}>
          {view().title}
        </span>
        <Show when={view().source}>
          {(source) => (
            <span class="history-row__route">
              <span class="history-row__path history-row__path--source" title={source().full}>
                <bdi dir="ltr">{source().text}</bdi>
              </span>
              <Show when={view().destination}>
                {(destination) => (
                  <>
                    <Icon name="arrowRight" class="history-row__route-arrow" />
                    <span class="history-row__path" title={destination().full}>
                      <bdi dir="ltr">{destination().text}</bdi>
                    </span>
                  </>
                )}
              </Show>
            </span>
          )}
        </Show>
        <Show when={original() || props.job.retried_as != null}>
          <span class="history-row__relation">
            <Switch>
              <Match when={original()?.kind === "loaded" ? (original() as Extract<Relation, { kind: "loaded" }>) : undefined}>
                {(relation) => (
                  <span class="history-row__relation-text">
                    Retry of{" "}
                    <button
                      type="button"
                      class="history__link"
                      tabindex={tabStop()}
                      title="Go to the original operation"
                      onClick={() => props.onJumpTo(relation().id)}
                    >
                      {relation().title}
                    </button>
                  </span>
                )}
              </Match>
              <Match when={original()?.kind === "known" ? (original() as Extract<Relation, { kind: "known" }>) : undefined}>
                {(relation) => <span class="history-row__relation-text">Retry of {relation().title}</span>}
              </Match>
              <Match when={original()?.kind === "gone"}>
                <span class="history-row__relation-text">Retry · original no longer in History</span>
              </Match>
              <Match when={original()?.kind === "asking"}>
                <span class="history-row__relation-text">Retry of an earlier operation</span>
              </Match>
            </Switch>
            <Show when={props.job.retried_as != null}>
              <span class="history-row__relation-text">{original() ? " · Retried" : "Retried"}</span>
            </Show>
          </span>
        </Show>
      </div>
      <span
        class="history-row__status"
        classList={{
          "history-row__status--bad": view().statusTone === "bad",
          "history-row__status--warn": view().statusTone === "warn",
        }}
        id={statusId()}
        title={view().status}
      >
        {view().status}
      </span>
      <span class="history-row__time">{view().finishTime}</span>
      <span class="history-row__actions">
        <Switch>
          <Match when={retry().kind === "available" && props.onRetry ? props.onRetry : undefined}>
            {(onRetry) => (
              <button
                type="button"
                class="history-btn history-btn--primary"
                data-action="retry"
                tabindex={tabStop()}
                aria-keyshortcuts="R"
                title="Retry the failed items (R)"
                onClick={() => onRetry()(id)}
              >
                <Icon name="arrowClockwise" />
                Retry {formatCount(retry().kind === "available" ? (retry() as { count: number }).count : 0)}
              </button>
            )}
          </Match>
          <Match when={retry().kind === "unavailable" ? (retry() as { reason: string }).reason : undefined}>
            {(reason) => (
              <>
                <button
                  type="button"
                  class="history-btn history-btn--primary"
                  data-action="retry"
                  tabindex={tabStop()}
                  aria-disabled="true"
                  aria-describedby={reasonId()}
                  title={reason()}
                >
                  <Icon name="arrowClockwise" />
                  Retry
                </button>
                <span class="history__sr" id={reasonId()}>
                  {reason()}
                </span>
              </>
            )}
          </Match>
        </Switch>
        <Show when={props.onReveal && props.job.source != null ? props.onReveal : undefined}>
          {(onReveal) => (
            <button
              type="button"
              class="history-btn history-btn--icon history-btn--quiet"
              data-action="reveal-source"
              tabindex={tabStop()}
              aria-label="Show source"
              aria-keyshortcuts="S"
              title="Show source (S)"
              onClick={() => onReveal()(id, "source")}
            >
              <Icon name="dir" />
            </button>
          )}
        </Show>
        <Show when={props.onReveal && props.job.destination != null ? props.onReveal : undefined}>
          {(onReveal) => (
            <button
              type="button"
              class="history-btn history-btn--icon history-btn--quiet"
              data-action="reveal-destination"
              tabindex={tabStop()}
              aria-label="Show destination"
              aria-keyshortcuts="D"
              title="Show destination (D)"
              onClick={() => onReveal()(id, "destination")}
            >
              <Icon name="arrowRight" />
            </button>
          )}
        </Show>
        <button
          type="button"
          class="history-btn history-btn--quiet"
          data-action="details"
          tabindex={tabStop()}
          aria-keyshortcuts="Enter"
          title="Details (Enter)"
          onClick={() => props.onOpenDetails(id)}
        >
          Details
        </button>
        <Show when={props.onRemove}>
          {(onRemove) => (
            <button
              type="button"
              class="history-btn history-btn--ghost history-btn--icon history-btn--quiet"
              data-action="dismiss"
              tabindex={tabStop()}
              aria-label="Remove from history"
              aria-keyshortcuts="Delete"
              title="Remove from history (Del)"
              onClick={() => onRemove()(id)}
            >
              <Icon name="close" />
            </button>
          )}
        </Show>
      </span>
      <Show when={historyTransferFacts(props.job).length > 0}>
        <ul class="history-row__transfer-facts" aria-label="Transfer outcomes">
          <For each={historyTransferFacts(props.job)}>{(fact) => <li>{fact}</li>}</For>
        </ul>
      </Show>
      <Show when={peek() && props.errors && props.errors.errors.length > 0 ? props.errors : undefined}>
        {(errors) => {
          const shown = () => errors().errors.slice(0, PEEK_ITEMS);
          const more = () => Math.max(0, errors().total - shown().length);
          return (
            <div class="history-row__peek">
              <For each={shown()}>
                {(error) => (
                  <span class="history-row__peek-item" title={`${displayPath(error.path)} — ${displayPathText(error.reason)}`}>
                    <Icon name="warning" class="history-row__peek-icon" />
                    {basename(error.path)} — {displayPathText(error.reason)}
                  </span>
                )}
              </For>
              <Show when={more() > 0}>
                <span class="history-row__peek-more">+{formatCount(more())} more</span>
              </Show>
            </div>
          );
        }}
      </Show>
    </div>
  );
}

export function HistoryTab(props: HistoryTabProps) {
  let listEl: HTMLDivElement | undefined;
  let pathInput: HTMLInputElement | undefined;
  let sectionEl: HTMLElement | undefined;
  let pathTimer: ReturnType<typeof setTimeout> | undefined;
  /** The path last handed to `onFilterChange`, so its echo does not overwrite newer typing. */
  let lastSentPath = props.filter.path;
  const [pathText, setPathText] = createSignal(props.filter.path);
  const rowEls = new Map<number, HTMLElement>();

  const items = createMemo<HistoryListItem[]>(() =>
    groupHistory(props.window?.jobs ?? [], { now: (props.now ?? (() => new Date()))(), locale: HISTORY_LOCALE }),
  );
  const itemKey = (item: HistoryListItem) => (item.kind === "heading" ? `h:${item.key}` : `r:${item.job.id}`);
  const byKey = createMemo(() => new Map(items().map((item) => [itemKey(item), item] as const)));
  const keys = createMemo(() => items().map(itemKey));
  /** Rows in list order — what Up/Down walk, so headings are never a stop. */
  const rowJobs = createMemo(() => items().flatMap((item) => (item.kind === "row" ? [item.job] : [])));
  const loadedById = createMemo(() => new Map(rowJobs().map((job) => [job.id, job] as const)));

  // The keyboard cursor. When its row leaves the list (removed, filtered
  // out), it lands on the row now at the same place, never back at the top.
  const [cursorId, setCursorId] = createSignal<number | undefined>();
  let cursorIndex = 0;
  const cursor = createMemo(() => {
    const jobs = rowJobs();
    const wanted = cursorId();
    let index = jobs.findIndex((job) => job.id === wanted);
    if (index < 0) index = Math.min(cursorIndex, jobs.length - 1);
    cursorIndex = Math.max(0, index);
    return jobs[index]?.id;
  });
  /** Set when the focused row is being removed, so focus follows the cursor to its neighbour. */
  let refocusCursor = false;

  function focusRow(id: number | undefined): void {
    if (id === undefined) return;
    setCursorId(id);
    rowEls.get(id)?.focus();
  }

  createEffect(() => {
    const id = cursor();
    if (!refocusCursor || id === undefined) return;
    const el = rowEls.get(id);
    if (!el) return;
    refocusCursor = false;
    if (!sectionEl?.contains(document.activeElement)) el.focus();
  });

  createEffect(
    on(
      () => props.filter.path,
      (path) => {
        if (path === lastSentPath) return;
        clearTimeout(pathTimer);
        lastSentPath = path;
        setPathText(path);
      },
      { defer: true },
    ),
  );
  onCleanup(() => clearTimeout(pathTimer));

  // Where each filter's list was scrolled, and how much of it was loaded, so
  // switching back (Problems → All) returns to the same place.
  const places = new Map<string, { scrollTop: number; loaded: number }>();
  const [restoring, setRestoring] = createSignal<{ key: string; scrollTop: number; loaded: number } | undefined>();
  /** Whether the window on screen was loaded under the filter now chosen. */
  const windowIsCurrent = () => props.windowFilter === undefined || filtersEqual(props.windowFilter, props.filter);

  function commit(next: HistoryFilterState): void {
    clearTimeout(pathTimer);
    pathTimer = undefined;
    lastSentPath = next.path;
    if (listEl) places.set(filterKey(props.filter), { scrollTop: listEl.scrollTop, loaded: props.window?.jobs.length ?? 0 });
    const saved = places.get(filterKey(next));
    setRestoring(saved ? { key: filterKey(next), ...saved } : undefined);
    props.onFilterChange(next);
  }

  // Until core's reply for this filter replaces the window, the previous
  // filter's rows are on screen: paging or scrolling them would be wrong.
  createEffect(() => {
    const restore = restoring();
    const window_ = props.window;
    if (!restore || !window_ || filterKey(props.filter) !== restore.key || !windowIsCurrent()) return;
    if (window_.jobs.length < restore.loaded && hasMore(window_)) {
      props.onLoadMore();
      return;
    }
    setRestoring(undefined);
    queueMicrotask(() => {
      if (listEl) listEl.scrollTop = restore.scrollTop;
    });
  });

  function onPathInput(value: string): void {
    setPathText(value);
    clearTimeout(pathTimer);
    pathTimer = setTimeout(() => {
      pathTimer = undefined;
      if (value === lastSentPath) return;
      commit({ ...props.filter, path: value });
    }, PATH_FILTER_DELAY_MS);
  }

  /** The strip's controls act on the filter as the user sees it, including path text not yet sent. */
  const current = (): HistoryFilterState => ({ ...props.filter, path: pathText() });

  function clearFilters(): void {
    setPathText("");
    commit(DEFAULT_FILTER);
  }

  function moveCursor(delta: number): void {
    const jobs = rowJobs();
    const at = jobs.findIndex((job) => job.id === cursor());
    const next = jobs[Math.min(jobs.length - 1, Math.max(0, at + delta))];
    focusRow(next?.id);
  }

  function remove(id: number): void {
    if (!props.onRemove) return;
    refocusCursor = sectionEl?.contains(document.activeElement) === true;
    props.onRemove(id);
  }

  /**
   * One handler for the whole tab. Escape goes on to the drawer (which
   * closes) unless it cleared the path field's text. Every other key stops
   * here: the panes' key route listens on the window, and a key aimed at
   * History must never also move, mark or delete files there.
   */
  function onKeyDown(event: KeyboardEvent): void {
    const target = event.target;
    if (event.key === "Escape") {
      if (target === pathInput && pathText() !== "") {
        event.preventDefault();
        event.stopPropagation();
        setPathText("");
        commit({ ...props.filter, path: "" });
      }
      return;
    }
    event.stopPropagation();
    // A reload accelerator (F5) the window route no longer sees must still not reload the page.
    if (claimsBrowserAccelerator(event)) event.preventDefault();
    if (event.isComposing || event.ctrlKey || event.altKey || event.metaKey) return;

    if (event.key === "/" && !isTextEntry(target)) {
      event.preventDefault();
      pathInput?.focus();
      return;
    }
    if (target === pathInput && event.key === "ArrowDown") {
      event.preventDefault();
      focusRow(cursor());
      return;
    }
    const rowEl = target instanceof Element ? target.closest<HTMLElement>(".history-row") : null;
    const job = rowEl ? loadedById().get(Number(rowEl.dataset.jobId)) : undefined;
    if (!rowEl || !job) return;

    switch (event.key) {
      case "ArrowDown":
      case "ArrowUp":
        event.preventDefault();
        moveCursor(event.key === "ArrowDown" ? 1 : -1);
        return;
      case "Enter":
        // Enter on a focused button is that button's own activation.
        if (target !== rowEl) return;
        event.preventDefault();
        props.onOpenDetails(job.id);
        return;
      case "Delete":
        event.preventDefault();
        remove(job.id);
        return;
    }
    switch (event.key.toLowerCase()) {
      case "r":
        event.preventDefault();
        if (retryControl(job).kind === "available") props.onRetry?.(job.id);
        return;
      case "s":
        event.preventDefault();
        if (job.source != null) props.onReveal?.(job.id, "source");
        return;
      case "d":
        event.preventDefault();
        if (job.destination != null) props.onReveal?.(job.id, "destination");
        return;
    }
  }

  const shownText = () => {
    const window_ = props.window;
    if (!window_) return "";
    return `${formatCount(window_.jobs.length)} of ${formatCount(window_.total)} loaded`;
  };

  const typeValue = () => (props.filter.kinds.length === 1 ? (props.filter.kinds[0] ?? "") : "");

  return (
    <section class="history" aria-label="History" ref={sectionEl} onKeyDown={onKeyDown}>
      <div class="history__strip" role="search" aria-label="Filter history">
        <div class="history__segments" role="group" aria-label="Status">
          <For each={STATUS_SEGMENTS}>
            {(segment) => {
              const count = () => props.counts?.[segment.status];
              return (
                <button
                  type="button"
                  class="history__segment"
                  data-status={segment.status}
                  aria-pressed={props.filter.status === segment.status}
                  onClick={() => commit({ ...current(), status: segment.status })}
                >
                  {segment.label}
                  {/* A real space, so the accessible name reads "Problems 2", not "Problems2". */}
                  {count() !== undefined ? " " : ""}
                  <Show when={count() !== undefined}>
                    <span
                      class="history__count"
                      classList={{ "history__count--bad": segment.status === "problems" && (count() ?? 0) > 0 }}
                    >
                      {formatCount(count() ?? 0)}
                    </span>
                  </Show>
                </button>
              );
            }}
          </For>
        </div>
        <label class="history__type">
          <span class="history__type-label">Type</span>
          <select
            aria-label="Operation type"
            onChange={(event) => {
              const kind = HISTORY_TYPE_OPTIONS.find((option) => (option.kind ?? "") === event.currentTarget.value)?.kind;
              commit({ ...current(), kinds: kind === undefined ? [] : [kind] });
            }}
          >
            <For each={HISTORY_TYPE_OPTIONS}>
              {(option) => (
                <option value={option.kind ?? ""} selected={(option.kind ?? "") === typeValue()}>
                  {option.label}
                </option>
              )}
            </For>
          </select>
        </label>
        <label class="history__path">
          <Icon name="magnifyingGlass" class="history__path-icon" />
          <input
            ref={pathInput}
            type="text"
            placeholder="Filter by path or name"
            aria-label="Filter by path or name"
            aria-keyshortcuts="/"
            autocomplete="off"
            spellcheck={false}
            value={pathText()}
            onInput={(event) => onPathInput(event.currentTarget.value)}
          />
          <kbd class="history__kbd" aria-hidden="true">
            /
          </kbd>
        </label>
        <span class="history__shown" aria-live="polite">
          {shownText()}
        </span>
      </div>

      <div class="history__list" ref={listEl}>
        <Show
          when={keys().length > 0 || props.window === undefined}
          fallback={
            <div class="history__empty empty-state">
              <Show
                when={isFiltered(props.filter)}
                fallback={
                  <>
                    <Icon name="emptyQueue" class="empty-state__icon" />
                    <p class="empty-state__title">No history yet</p>
                  </>
                }
              >
                <Icon name="magnifyingGlass" class="empty-state__icon" />
                <p class="empty-state__title">{historyEmptyText(props.filter)}</p>
                <div class="empty-state__actions">
                  <button type="button" class="empty-state__action" data-action="clear-filters" onClick={clearFilters}>
                    Clear filters
                  </button>
                </div>
              </Show>
            </div>
          }
        >
          <For each={keys()}>
            {(key) => {
              // A key's kind never changes; its content may (a refreshed job,
              // "Today" becoming "Yesterday"). Hold the last value so a row
              // being removed never renders from a missing entry.
              const entry = createMemo<HistoryListItem | undefined>(
                (previous) => byKey().get(key) ?? previous,
                untrack(() => byKey().get(key)),
              );
              const heading = () => {
                const value = entry();
                return value?.kind === "heading" ? value : undefined;
              };
              const job = () => {
                const value = entry();
                return value?.kind === "row" ? value.job : undefined;
              };
              return (
                <Show
                  when={job()}
                  fallback={
                    <Show when={heading()}>
                      {(day) => (
                        <h3 class="history__day">
                          <span class="history__day-label">{day().label}</span>
                          <Show when={day().date}>
                            <span class="history__day-date">{day().date}</span>
                          </Show>
                          <span class="history__day-rule" aria-hidden="true" />
                        </h3>
                      )}
                    </Show>
                  }
                >
                  {(rowJob) => (
                    <HistoryRow
                      job={rowJob()}
                      cursor={cursor() === rowJob().id}
                      errors={props.errorsFor(rowJob().id)}
                      loaded={(id) => loadedById().get(id)}
                      lookupJob={props.lookupJob}
                      onNeedJob={props.onNeedJob}
                      onNeedJobErrors={props.onNeedJobErrors}
                      onJumpTo={focusRow}
                      onFocusRow={setCursorId}
                      onOpenDetails={props.onOpenDetails}
                      onRetry={props.onRetry}
                      onReveal={props.onReveal}
                      onRemove={props.onRemove ? remove : undefined}
                      registerRow={(id, el) => {
                        if (el) rowEls.set(id, el);
                        else rowEls.delete(id);
                        props.registerRow(id, el);
                      }}
                    />
                  )}
                </Show>
              );
            }}
          </For>
          <Show when={props.window && hasMore(props.window) && windowIsCurrent()}>
            <button type="button" class="job-panel__load-more history__more" onClick={() => props.onLoadMore()}>
              Load more
            </button>
          </Show>
        </Show>
      </div>

      <div class="history__hints">
        <For each={KEY_HINTS}>
          {(hint) => (
            <span class="history__hint">
              <kbd class="history__kbd">{hint.key}</kbd>
              {" "}
              {hint.label}
            </span>
          )}
        </For>
      </div>
    </section>
  );
}
